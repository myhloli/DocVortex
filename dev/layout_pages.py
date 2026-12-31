"""核验标题排版、高分数、窄列、固定区域结构表的实际输出和单块绘制失败。"""
from collections import defaultdict
from hashlib import sha256
from pathlib import Path
import json,sys

sys.path.insert(0,str(Path(__file__).resolve().parent))
import pdf_readback as reader
import pdf_review as review

OUT=review.OUT/'layout-cases'
LEDGER=review.ROOT/'migration/layout-macos-arm64.json'


def audit(inspect):
    """逐份比较原版和 Rust 生成的 PDF，保留文件指纹和每个独立画面的双侧指纹。"""
    review.DEST=OUT/'pages'
    review.DEST.mkdir(exist_ok=True)
    records={}
    views=defaultdict(list)
    rows=json.loads((OUT/'cases.json').read_bytes())
    rust=json.loads((OUT/'rust/pdf.json').read_bytes())
    assert len(rows)==len(rust)==58
    for item,actual in zip(rows,rust,strict=True):
        key=item['id']
        assert key==actual['id'] and key not in records
        if not inspect:
            assert not actual['differences']
        pair=item['sha256'],actual['sha256']
        for file,digest in zip((OUT/'pdf'/pair[0],OUT/'rust/pdf'/key),pair,strict=True):
            assert sha256(file.read_bytes()).hexdigest()==digest
            reader.capture((file,digest))
        report=reader.compare(pair)
        docs=[json.loads((reader.CACHE/h/'record.json').read_bytes())for h in pair]
        label=actual['suite']
        if not inspect:
            assert report['counts'][0]==report['counts'][1]>0 and report['metadata']
            assert not report['content'] and not report['reading'], (label,report['content'],report['reading'])
        for page in report['pages']:
            i=page['index']
            rgb=tuple(d['pages'][i]['rgb']for d in docs)
            if not inspect:
                assert not any(k+'_diff' in page for k in ('visible','size','rotation','pixels'))
                assert page['links'][0]==page['links'][1]
                for x,y in zip(*(d['pages'][i]['links']for d in docs),strict=True):
                    if isinstance(x[0],str):assert x[0]==y[0]
                    else:assert x[0][:2]==y[0][:2]
                if 'test_drawing_failure' in label:
                    for d in docs:
                        p=d['pages'][i]
                        assert len(p['images'])==1 and 'PARTIAL TABLE' not in p['objects'] and 'CELL' not in p['objects']
            if rgb[0]!=rgb[1] or review.reasons(page):
                views[rgb].append(dict(page=i,sha=report['sha'],label=label,reasons=review.reasons(page)))
        records[key]=dict(suite=item['suite'],**report)
    sheets=review.cards(views)
    (OUT/'pages/report.json').write_text(json.dumps(dict(records=records,views=sheets),indent=1))
    pages=[p for r in records.values() for p in r['pages']]
    print(len(records),'documents',len(pages),'pages',sum(p['links'][0] for p in pages),'links',sum(p['rgb'] for p in pages),'same RGB',len(views),'unique pairs')
    marked={}
    for j,v in enumerate(records.values()):
        if not v['metadata'] or v['content'] or v['reading'] or v['counts'][0]!=v['counts'][1]:
            print('document',j,v['suite'].split('::')[-1][:45],v['counts'],str(v['content'])[:54],str(v['reading'])[:54])
        for p in v['pages']:
            reasons=review.reasons(p)
            if reasons:
                print('page',j,p['index'],v['suite'].split('::')[-1][:36],reasons,p.get('coords'),p.get('visual'))
                marked[f"{j}-{p['index']}"]=reasons
    evidence={k:[v['sha'],v['counts']] for k,v in records.items()}
    actual=dict(documents=evidence,views=[s['rgb']for s in sheets],marked=marked)
    (OUT/'pages/fingerprints.json').write_text(json.dumps(actual,indent=1))
    if not inspect:
        ledger=json.loads(LEDGER.read_bytes())
        assert ledger['evidence']==actual
        assert len(ledger['notes'])==len(sheets) and all(ledger['notes'])


if __name__=='__main__':
    audit('--inspect' in sys.argv)
