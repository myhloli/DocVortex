"""逐件比较 Word 包的关系、资源、XML 版式与旧版回读。"""
from concurrent.futures import ProcessPoolExecutor
import json
from pathlib import Path
import sys
from zipfile import ZipFile
from docx import Document
from docvortex.analyzers.native.office.equation.omml import oMath2Latex
from lxml import etree as et
sys.path.insert(0,str(Path(__file__).parent.resolve()))
from word_geometry import reviewed
from binary_checks import OUTPUT,pairs,digest,image_key,diff,read

M='http://schemas.openxmlformats.org/officeDocument/2006/math'
R='http://schemas.openxmlformats.org/officeDocument/2006/relationships'
W='http://schemas.openxmlformats.org/wordprocessingml/2006/main'


def inspect(path):
    """独立打开文件，逐个验证媒体关系和对应的正文引用，保留所有字体及几何属性。"""
    summary={}
    with ZipFile(path) as z:
        names=z.namelist()
        assert len(set(names))==len(names) and z.testzip() is None
        rel='word/_rels/document.xml.rels'
        main='word/document.xml'
        parts={name:digest(z.read(name)) for name in names if not name.startswith('word/media/') and name not in (rel,main)}
        links=et.fromstring(z.read(rel))
        media={}
        for item in links:
            if item.get('Type').endswith('/image'):
                name='word/'+item.get('Target')
                data=z.read(name)
                assert name not in media
                media[name]=digest(data)
                item.set('Target',image_key(data)+Path(name).suffix)
        assert set(media)=={n for n in names if n.startswith('word/media/')}
        summary['relationships']=et.tostring(links,method='c14n').decode()
        summary['parts']=json.dumps(parts,sort_keys=True)
        metrics=dict(images=len(media),math=0)
        raw=z.read(main)
        formulas=[]
        if b'<m:oMath' in raw:
            doc=et.fromstring(raw)
            for formula in doc.iter('{'+M+'}oMath'):
                try:
                    latex=str(oMath2Latex(formula)).strip()
                except Exception as error:
                    latex=f"error {type(error).__name__} {error}"
                xml=et.tostring(formula,encoding='unicode',with_tail=False)
                formulas.append(dict(read=latex,xml=xml[xml.index('>')+1:]))
                formula.clear()
                formula.text=latex
            metrics['math']=len(formulas)
            summary['document']=et.tostring(doc,method='c14n').decode()
        else:
            summary['document']=raw.decode()
    # 重新开包，经公开 Word 对象读取段落、样式、表格、形状及关系。
    word=Document(path)
    refs={r.rId for r in word.part.rels.values() if r.reltype.endswith(('/image','/hyperlink'))}
    used={value for n in word.element.iter() for k,value in n.attrib.items() if k.startswith('{'+R+'}')}
    assert refs==used,(path,refs^used)
    metrics.update(paragraphs=len(word.paragraphs),tables=len(word.tables),shapes=len(word.inline_shapes),styles=len(word.styles))
    summary['word']=json.dumps(metrics,sort_keys=True)
    return summary,metrics,formulas,media


def check(item):
    """比较素材和正文，并核对固定版本 SDK 对两侧文档的独立分析结果。"""
    key,a,b,case=item
    entry=dict(key=key,suite=case.get('suite'),files=[digest(p.read_bytes()) for p in (a,b)])
    left,old,fa,media=inspect(a)
    right,new,fb,images=inspect(b)
    entry.update(**new,reencoded=sum(k in media and media[k]!=v for k,v in images.items()))
    entry['differences']={k:v for k in left if (v:=diff(left[k],right[k]))}
    if 'document' in entry['differences']:
        entry['geometry'] = reviewed(left['document'], right['document'])
        del entry['differences']['document']
    entry['identical_parts']=media==images and left['parts']==right['parts']
    entry['renamed']=sorted(set(media)^set(images))
    if fa!=fb:
        entry['formulas']=[dict(left=l,right=r) for l,r in zip(fa,fb) if l!=r]
        if len(fa)!=len(fb):entry['differences']['math-count']=[len(fa),len(fb)]
    del left,right
    if '--xml' not in sys.argv:
        l=read(a,'docx')
        r=read(b,'docx')
        entry['readback']=[digest(s.encode()) for s in (l,r)]
        entry['error']=l.startswith('{"error"')
        if l!=r:entry['differences']['readback']=diff(l,r)
    return entry


def main():
    """全量验收并保存原始差异，按输入标识复查个别用例时只写临时报告。"""
    items=list(pairs('docx'))
    assert len(items)==148
    keys={s for s in sys.argv[1:] if not s.startswith('--')}
    items=[item for item in items if not keys or item[0] in keys]
    assert items
    with ProcessPoolExecutor(4) as pool:
        rows=list(pool.map(check,items))
    name='docx-subset' if keys else 'docx-xml' if '--xml' in sys.argv else 'docx'
    (OUTPUT/(name+'-report.json')).write_text(json.dumps(rows,ensure_ascii=False,indent=2))
    diffrows=[v for v in rows if v['differences']]
    for r in diffrows[:8]:
        print(r['key'],list(r['differences']),str(next(iter(r['differences'].values())))[:175])
    print(len(rows),'archives',len(diffrows),'differences',sum(r.get('error',0) for r in rows),'readback errors',{k:sum(r[k] for r in rows) for k in ['images','reencoded','math','tables','shapes','paragraphs']})
    sys.exit(bool(diffrows) or any(r.get('error') for r in rows))


if __name__=='__main__':
    main()
