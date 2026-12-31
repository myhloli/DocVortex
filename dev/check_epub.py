"""核验归档约束、导航、清单、正文、公式、素材和旧 SDK 的重新解析。"""
from concurrent.futures import ProcessPoolExecutor
from datetime import datetime,timezone
import json
from pathlib import Path
import sys
from zipfile import ZipFile
from urllib.parse import unquote
from lxml import etree as et
from docvortex.content.mathml import mathml_to_latex
sys.path.insert(0,str(Path(__file__).parent.resolve()))
from binary_checks import OUTPUT,pairs,digest,image_key,diff,read


def figure_style(before, after):
    """完整样式表只允许审核过的一对摘要，旧样式必须逐字保留。"""
    record = Path(__file__).resolve().parents[1]/'migration/epub-figures-macos-arm64.json'
    values = [digest(text.encode()) for text in (before, after)]
    assert after.startswith(before) and values == json.loads(record.read_bytes())['styles']
    return values


def inspect(path,modified_at):
    """验证 EPUB 的独立结构，不以文本替换掩盖无效引用。"""
    with ZipFile(path) as z:
        names=z.namelist()
        assert names[:6]==['mimetype','META-INF/container.xml','EPUB/package.opf','EPUB/nav.xhtml','EPUB/text/content.xhtml','EPUB/styles/docvortex.css']
        assert names[6:]==sorted(set(names[6:]))
        mime=z.infolist()[0]
        assert mime.header_offset==0 and mime.compress_type==0 and not mime.extra
        assert z.read('mimetype')==b'application/epub+zip'
        assets={}
        for name in names[6:]:
            raw=z.read(name)
            assert name.startswith('EPUB/assets/') and digest(raw)==Path(name).stem
            assets[Path(name).name]=image_key(raw)+Path(name).suffix
        xml={}
        for name in names[1:5]:
            parser=et.XMLParser(resolve_entities=False,no_network=True,remove_blank_text=name!=names[4])
            xml[name]=et.fromstring(z.read(name),parser)
        package=xml[names[2]]
        content=xml[names[4]]
        manifest=package.find('{*}manifest')
        assert [c.get('href') for c in manifest]==['nav.xhtml','text/content.xhtml','styles/docvortex.css',*[n[5:] for n in names[6:]]]
        stamp=package.find('.//{*}meta[@property="dcterms:modified"]')
        modified=stamp.text
        dt=datetime.strptime(modified,'%Y-%m-%dT%H:%M:%SZ').replace(tzinfo=timezone.utc)
        if modified_at:
            assert datetime.fromisoformat(modified_at)==dt
        else:
            assert abs(path.stat().st_mtime-dt.timestamp())<86400
            stamp.text='verified'
        assert all(i.date_time==dt.replace(second=dt.second//2*2).timetuple()[:6] for i in z.infolist())
        items=list(manifest)[3:]
        for i,item in enumerate(items):
            assert item.get('id')==f'asset-{i+1}'
            item.set('href','assets/'+assets[item.get('href')[7:]])
        for i,item in enumerate(sorted(items,key=lambda c:c.get('href'))):
            item.set('id',f'asset-{i+1}')
            manifest.append(item)
        for img in content.iter('{*}img'):
            src=img.get('src')
            assert src.startswith('../assets/'),src
            img.set('src','../assets/'+assets[src[10:]])
        ids=[c.get('id') for c in content.iter() if c.get('id')]
        assert len(ids)==len(set(ids))
        for link in xml[names[3]].iter('{*}a'):
            base,_,fragment=link.get('href').partition('#')
            assert base=='text/content.xhtml' and unquote(fragment,errors='strict') in ids,(base,fragment)
        formulas=[]
        for formula in content.iter('{http://www.w3.org/1998/Math/MathML}math'):
            tex=mathml_to_latex(formula)
            formulas.append(dict(read=tex,xml=et.tostring(formula,encoding='unicode',with_tail=False)))
            for c in list(formula):
                formula.remove(c)
            formula.text=tex
        result={k:et.tostring(v,method='c14n').decode() for k,v in xml.items()}
        result['css']=z.read(names[5]).decode()
        return result,modified,assets,formulas


def check(item):
    """同一输入分别校验两侧包，并逐项登记语义、公式和内嵌图片差异。"""
    key,a,b,case=item
    timed=case.get('params',{}).get('modified_at')
    entry=dict(key=key,suite=case.get('suite'),files=[digest(p.read_bytes()) for p in (a,b)])
    parts,ma,assets,fa=inspect(a,timed)
    current,mb,images,fb=inspect(b,timed)
    entry.update(assets=len(images),reencoded=len(set(images)-set(assets)),math=len(fb))
    entry['figure_style']=figure_style(parts.pop('css'),current.pop('css'))
    entry['differences']={k:v for k in parts if (v:=diff(parts[k],current[k]))}
    if sorted(assets.values())!=sorted(images.values()):
        entry['differences']['images']=[len(assets),len(images)]
    if fa!=fb:
        entry['formulas']=[dict(left=l,right=r) for l,r in zip(fa,fb) if l!=r]
        if len(fa)!=len(fb):
            entry['differences']['math-count']=[len(fa),len(fb)]
    if '--xml' not in sys.argv:
        left=read(a,'epub',ma)
        right=read(b,'epub',mb)
        entry['readback']=[digest(s.encode()) for s in (left,right)]
        entry['error']=left.startswith('{"error"')
        if left!=right:
            entry['differences']['readback']=diff(left,right)
    return entry


def main():
    """保存每件原始文件和新文件的审计结果，有未解释差异则失败。"""
    items=list(pairs('epub'))
    assert len(items)==120
    with ProcessPoolExecutor(5) as pool:
        rows=list(pool.map(check,items))
    name='epub-xml' if '--xml' in sys.argv else 'epub'
    (OUTPUT/(name+'-report.json')).write_text(json.dumps(rows,ensure_ascii=False,indent=2))
    diffrows=[v for v in rows if v['differences']]
    for r in diffrows[:10]:
        print(r['key'],list(r['differences']),str(next(iter(r['differences'].values())))[:235])
    print(len(rows),'archives',len(diffrows),'differences',sum(r.get('error',0) for r in rows),'readback errors',{k:sum(r[k] for r in rows) for k in ['assets','reencoded','math']})
    sys.exit(bool(diffrows))


if __name__=='__main__':
    main()
