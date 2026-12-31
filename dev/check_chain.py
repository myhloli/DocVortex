"""从当前 Rust 解析结果出发，使用 v0.11.2 独立重载、校验每项输出与真实公式载体。"""
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from dataclasses import asdict
from pathlib import Path
import json
import sys
import docvortex as dv
from lxml import html
from loguru import logger

sys.path.insert(0,str(Path(__file__).resolve().parent))
from package import VERSION
from binary_checks import ROOT,OUTPUT,digest,image_key,diff

TYPES=dict(markdown="md",html="html",latex="tex",structured_content="json",docx="docx",epub="epub",pdf="pdf")


def load(p):
    """在本机验证目录中读取既有记录。"""
    return json.loads(p.read_bytes())


def check_files(src,report,suffix):
    """旧 SDK 读取新 Bundle 并核实完整记录，逐文件验证已写出的产物。"""
    raw=(src/("out."+suffix)).read_bytes()
    assert len(raw)==report['size'] and digest(raw)==report['sha256'],src
    assert sorted(p.relative_to(src).as_posix() for p in src.rglob('*') if p.is_file())==sorted(['out.'+suffix,*report['assets']])
    for name,sha in report["assets"].items():
        assert digest((src/name).read_bytes())==sha
    return raw


def math_carriers(content):
    """从实际页面提取公式，保留顺序、数学模式和两种引擎将收到的内容。"""
    tree=html.fromstring(content.decode('utf8'))
    formulas=[]
    for item in tree.xpath('//*[@data-docvortex-latex]'):
        display=item.get('data-formula-display')=='block'
        text=item.text_content()
        left,right=("\\[\n","\n\\]") if display else ("\\(","\\)")
        assert text.startswith(left) and text.endswith(right)
        formulas.append([display,item.get("data-docvortex-latex"),text[len(left):-len(right)]])
    return formulas


def align_bundle(expected,actual,group='office-parts'):
    """只按已回读的一对摘要对应内容寻址文件，文件名和文件内容均需与各自摘要一致。"""
    import re
    pairs=load(ROOT/'output/native'/group/'media-equivalents.json')
    changes={}
    updated={}
    for name,sha in expected['assets'].items():
        if name in actual:
            assert sha==actual[name] or [sha,actual[name]] in pairs,(name,sha,actual[name])
            updated[name]=actual[name]
            continue
        assert re.fullmatch(r'images/[a-f0-9]{64}\.[A-Za-z0-9]+',name) and Path(name).stem==sha,name
        options=[name.replace(x,y)for x,y in pairs if x==sha and actual.get(name.replace(x,y))==y]
        target,=options
        changes[name]=target
        updated[target]=actual[target]
    assert updated==actual and len(updated)==len(expected['assets'])
    def align(value):
        """只有原模型的图片引用允许跟随哈希改名，普通文本及路径不改写。"""
        if isinstance(value,list):
            for item in value:
                align(item)
        elif isinstance(value,dict):
            for name,item in value.items():
                if name=='image_path' and item in changes:
                    value[name]=changes[item]
                elif name=='content' and isinstance(item,str) and value.get('type') in ('table','chart'):
                    value[name]=re.sub(r'(<img src=")(images/[a-f0-9]{64}\.[A-Za-z0-9]+)(")',lambda m:m[1]+changes.get(m[2],m[2])+m[3],item)
                else:
                    align(item)
    align(expected['model']['pages'])
    expected['assets']=updated


def confirmation(doc,base,key,expected,group='office-parts'):
    """原始与加载后的两种模型都必须可读，比较时生产者版本单列。"""
    assert expected is not None
    actual={k:digest(data)for k,data in doc.assets.items()}
    if expected['assets']!=actual:
        assert base.name.startswith(('M5-','M6-','M8-'))
        align_bundle(expected,actual,group)
    for name,value in [('middle',doc.middle_json),('model',doc.model_json)]:
        old=expected[name]
        loaded=value.to_dict(skip_defaults=False)
        version=loaded["metadata"]["producer"]["version"]
        assert version==load(base/'parse'/key/'bundle'/(name+'.json'))["metadata"]["producer"]["version"]
        assert version==VERSION and old['metadata']['producer']['version']=="0.11.2"
        loaded['metadata']['producer']['version']="0.11.2"
        assert old==loaded,(key,name,diff(json.dumps(old,sort_keys=True),json.dumps(loaded,sort_keys=True)))
    assert [asdict(v) for v in doc.diagnostics]==expected['diagnostics']
    assert expected['assets']==actual


def check(job):
    """二进制使用专用开包器或已锁定的逐页回读，文本比较完整字节和旁文件。"""
    logger.remove()
    base,key,ref,tex,*extra=job
    corpus=extra[0] if extra else None
    src=base/'products'/key
    reports=load(src/'renders.json')
    assert set(reports)==(set(list(TYPES)[:4]) if tex else set(TYPES))
    doc=dv.load_bundle(base/'parse'/key/'bundle')
    expected=load(ref) if not corpus else None
    if tex:
        expected=expected['result']
    else:
        # Bundle 外置原模型中的数据 URI，分别对照两个打包产物。打包前已由 replay 逐字段验证。
        old=dv.load_bundle(ref.parent/'bundle')
        expected=dict(model=old.model_json.to_dict(skip_defaults=False),middle=old.middle_json.to_dict(skip_defaults=False),
                      assets={k:digest(v)for k,v in old.assets.items()},diagnostics=[asdict(v)for v in old.diagnostics])
    confirmation(doc,base,key,expected,corpus or ('ofd-real' if expected['model']['metadata']['file_suffix']=='ofd' else 'office-parts'))
    rows={}
    for fmt,record in reports.items():
        suffix=TYPES[fmt]
        if fmt=='pdf' and not corpus:
            # M3 已使用完整相同输入和选项对所有 Rust 默认 PDF 按 SHA 锁定。
            saved=next(r for r in load(OUTPUT/'rust/default.pdf_reflow.pdf_original.pdf.json')if r['case']==key and r['name']=='default.pdf')
            if 'error' in record:
                assert record['error']==saved['error']
                rows[fmt]=dict(error=record["error"])
                continue
            raw=check_files(src/fmt,record,suffix)
            assert raw==(OUTPUT/'rust'/key/'default.pdf').read_bytes()
            assert record['assets']=={} and record['mime']=='application/pdf'
            assert all(saved[k]==record[k]for k in ('sha256','diagnostics'))
            state='pdf-pages'
            if saved.get('unverified'):
                assert key=='pressure-csv-10000x10'
                state='pending'
            else:
                assert saved['assets']==record['assets'] and saved['mime']==record['mime']
                if key=='pressure-csv-10000x10':
                    state='pdf-pressure'
            rows[fmt]=dict(sha256=record['sha256'],readback=state,diagnostics=len(record['diagnostics']))
            continue
        try:
            artifact=dv.render_artifact(doc.middle_json,fmt,assets=doc.assets)
        except Exception as exc:
            assert 'error' in record and record['error']['message']==str(exc),(key,fmt,repr(exc),record)
            if record.get('exception') or type(exc).__name__=='UnrecognizedImageError':
                assert type(exc).__name__==record.get('exception')
            rows[fmt]=dict(error=record["error"],exception=type(exc).__name__)
            continue
        raw=check_files(src/fmt,record,suffix)
        assert artifact.mime_type==record['mime'] and [asdict(d)for d in artifact.diagnostics]==record['diagnostics'],(key,fmt)
        assert set(record['assets'])==set(artifact.assets)
        for name,data in artifact.assets.items():
            actual=(src/fmt/name).read_bytes()
            assert actual==data or (fmt=='latex' and name.endswith(".png")and image_key(actual)==image_key(data)),(key,fmt,name)
        row=dict(sha256=record['sha256'],assets=len(record['assets']))
        if fmt=='pdf':
            from check_corpus import pdf_pair
            assert not artifact.assets
            row['binary']=pdf_pair(src,artifact.content,raw)
        elif fmt in ('docx','epub'):
            import check_docx,check_epub
            prev=src/('reference.'+suffix)
            prev.write_bytes(artifact.content)
            inspect=check_docx if fmt=='docx' else check_epub
            row['binary']=inspect.check((key,prev,src/fmt/('out.'+suffix),{}))
            assert not row['binary']['differences'],(key,fmt,str(row['binary']['differences'])[:480])
        else:
            if raw!=artifact.content:
                (src/('reference.'+suffix)).write_bytes(artifact.content)
                row['diff']=diff(artifact.content.decode(),raw.decode())
            if fmt=='html':
                formulas=math_carriers(raw)
                assert formulas==math_carriers(artifact.content),(key,fmt,"formulas")
                row['formulas']=len(formulas)
                (src/'formulas.json').write_text(json.dumps(formulas,ensure_ascii=False))
        rows[fmt]=row
    return dict(key=key,formats=rows)


def main():
    """按 Rust 的执行清单逐件重放，所有未通过项目均保留差异记录。"""
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    base=Path(sys.argv[1]).resolve()
    root=base/'products'
    keys=load(root/'index.json')
    tex=base.name.startswith('tex-')
    if tex:
        folder=ROOT/'output/native'/base.name
        files={r["tests"][0].split('/')[0]:folder/r['key'] for r in load(folder/'index.json')if r['tests'][0].endswith('/analyze')}
        assert set(files)==set(keys)
    else:
        files={k:ROOT/'output/oracle/reference'/k/'record.json' for k in keys}
        assert load(base/'compare.json')['matched']>=len(keys)
    results=[]
    with ProcessPoolExecutor(max_workers=5)as pool:
        for r in pool.map(check,[(base,key,files[key],tex)for key in keys]):
            results.append(r)
            if len(results)%20==0:print(len(results),flush=True)
    issues=[(r['key'],k,row['diff'])for r in results for k,row in r['formats'].items()if 'diff' in row]
    totals=Counter(k for r in results for k in r['formats'])
    formulas=sum(r['formats']['html'].get('formulas',0) for r in results)
    report=dict(count=len(results),totals=totals,formulas=formulas,differences=issues,records=results)
    (base/'chain.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    print(len(results),totals,formulas,'formulas',len(issues),'differences',str(issues[:2])[:460],flush=True)
    sys.exit(bool(issues))


if __name__=='__main__':
    main()
