"""独立论文的三种二进制阅读器回读和逐页位置、像素差异。"""
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
from dataclasses import asdict
import sys,json
from loguru import logger
import docvortex as dv
sys.path.insert(0,str(Path(__file__).resolve().parent))
import check_chain as chain
import check_docx,check_epub,pdf_readback
from binary_checks import digest,ROOT

BASE=ROOT/'output/illustrated'
KEYS=['2008.08511','2308.16221','1505.01631','1707.06957','2308.16461']


def one(key):
    """从真实重载的 Bundle 重新渲染。独立读取每一页，并记录全部不匹配的内容。"""
    logger.remove()
    path=BASE/'products'/key
    info=chain.load(path/'renders.json')
    bundle=BASE/'parse'/key/'bundle'
    doc=dv.load_bundle(bundle)
    origin=ROOT/'output/tex-blind'
    for name in ('model.json','middle.json'):
        assert (bundle/name).read_bytes()==(origin/'parse'/key/'bundle'/name).read_bytes()
    for fmt in ('html','latex','structured_content','markdown'):
        assert info[fmt]==chain.load(origin/'products'/key/'renders.json')[fmt]
    report={}
    for fmt,reader in [('docx',check_docx),('epub',check_epub),('pdf',pdf_readback)]:
        try:
            obj=dv.render_artifact(doc.middle_json,fmt,assets=doc.assets)
        except Exception as exc:
            assert info[fmt]['error']['message']==str(exc)
            report[fmt]=info[fmt]
            continue
        a,b=path/('reference.'+fmt),path/fmt/('out.'+fmt)
        a.write_bytes(obj.content)
        actual=chain.check_files(path/fmt,info[fmt],fmt)
        diagnostics=[asdict(item) for item in obj.diagnostics]
        assert obj.mime_type==info[fmt]['mime'] and not obj.assets
        if diagnostics!=info[fmt]['diagnostics']:
            report[fmt+'_diagnostics']=[diagnostics,info[fmt]['diagnostics']]
        if fmt=='pdf':
            pair=tuple(reader.capture((s,digest(data))) for s,data in ((a,obj.content),(b,actual)))
            report[fmt]=reader.compare(pair)
        else:
            report[fmt]=reader.check((key,a,b,{}))
    (path/'binary.json').write_text(json.dumps(report,ensure_ascii=False,indent=1))
    return key,report


def main():
    """逐项汇总证据；除非锁定本次回读差异，否则报告不通过。"""
    assert dv.__version__=='0.11.2' and Path(dv.__file__).is_relative_to(Path(sys.prefix))
    assert sorted(chain.load(BASE/'products/index.json'))==sorted(KEYS)
    with ProcessPoolExecutor(4)as pool:
        result=dict(pool.map(one,KEYS))
    report={}
    from pdf_review import reasons
    seen=[]
    for key,r in result.items():
        print(key,[k for k in r if k.endswith('diagnostics')])
        assert set(r)=={'pdf','epub','docx'}
        assert all(not r[k]['differences'] and not r[k].get('error') for k in ('epub','docx'))
        pdf=r['pdf']
        assert pdf['metadata'] and not pdf['reading'] and not pdf['content']
        assert pdf['counts'][0]==pdf['counts'][1]==len(pdf['pages'])
        docs=[chain.load(pdf_readback.CACHE/h/'record.json')['pages'] for h in pdf['sha']]
        for page in pdf['pages']:
            assert not any(k+'_diff' in page for k in ('visible','pixels','size','rotation','images'))
            if 'links_diff' in page:
                a,b=page['links_diff']
                for (url,box),(new,point) in zip(a,b,strict=True):
                    assert url==new and max(abs(x-y)for x,y in zip(box,point,strict=True))<.0001
            if why:=reasons(page):
                i=page['index']
                seen.append(([s[i]['rgb'] for s in docs],dict(label=key,page=i,sha=pdf['sha'],reasons=why)))
        report[key]={}
        for kind,info in r.items():
            if kind.endswith('diagnostics') or 'error' in info and info['error']:
                print(kind,str(info)[:100])
                row=info
            elif kind=='pdf':
                print('pdf',info['counts'],str(info['reading'])[:115],sum(not p['rgb'] for p in info['pages']))
                row=info
            else:
                print(kind,info['math'],list(info['differences']))
                row={k:v for k,v in info.items()if k!='files'}
                if kind=='epub':
                    # 样式对在回读记录中单列校验，旧版正文、公式和页面摘要仍按原字段逐项核实。
                    assert row.pop('figure_style')==chain.load(ROOT/'migration/epub-figures-macos-arm64.json')['styles']
            report[key][kind]=digest(json.dumps(row,sort_keys=True).encode())
    (BASE/'summary.json').write_text(json.dumps(report,indent=2))
    ledger=ROOT/'migration/tex-visual-macos-arm64.json'
    if not ledger.exists() or chain.load(ledger)['hashes']!=report:
        sys.exit("需要核实论文页及阅读器回读差异")
    for (rgb,ref),decision in zip(seen,chain.load(ledger)['views'],strict=True):
        assert decision['decision'] and rgb==decision['rgb'] and [ref]==decision['references']
    print(len(seen),'reviewed pages')


if __name__=='__main__':
    main()
