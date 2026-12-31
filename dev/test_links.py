"""从差分采样清单反向建立上游 nodeid 至 Rust 回放输入的可追溯关系。一次调用覆盖不能当作原测试整项等价。"""
from collections import defaultdict,Counter
from pathlib import Path
from hashlib import sha256
import json

ROOT=Path(__file__).resolve().parents[1]
OUT=ROOT/'output'
NATIVE=OUT/'native'
PDF=NATIVE/'pdf'
PIPE='vectors containers rasters resplit early_math native_prose page_notes closing spatial_math display_math doc_notes profiles structural breaks assemble paragraphs association risks guards markers boundaries margins text_rules context_rules'
CALLS={
    'pipe':PIPE,
    'regions':'repair graphics geometry forms regions blocks',
    'tables':'normalize grids numeric table bands refine',
    'tagged':'order',
    'evidence':'inline ocr',
}


def read(file):
    """读取未裁剪的来源索引。"""
    return json.loads(file.read_bytes())


def sources():
    """按完整通过的阶段逐个枚举校验器实际消费过的输入清单。"""
    assert not read(OUT/'postprocess/report.json')['differences']
    for key in ('historical-bundles','semantic-assertions','asset-assertions','cjk'):
        assert read(OUT/key/'report.json')['code']==0
        yield key,OUT/key/'index.json'
    cjk = OUT/'cjk'
    assert read(cjk/'pages/fingerprints.json') == read(ROOT/'migration/cjk-macos-arm64.json')['evidence']
    yield 'cjk-wrap',cjk/'measure.json'
    yield 'word-image',ROOT/'crates/docvortex-render/tests/fixtures/docx-images.json'
    grid = read(OUT/'exports/grid-report.json')
    observed = OUT/'exports/grid-observed.json'
    assert not grid['differences'] and grid['counts'] == [313 + len(read(observed))] * 3
    yield 'grid',observed
    layouts=OUT/'exports/layout-cases'
    assert read(layouts/'capture.json')['code']==0
    assert not any(row['differences'] for row in read(layouts/'rust/pdf.json'))
    assert read(layouts/'pages/fingerprints.json')==read(ROOT/'migration/layout-macos-arm64.json')['evidence']
    yield 'pdf-layout',layouts/'cases.json'
    display=OUT/'display-options'
    options=read(display/'report.json')
    assert options['code']==0 and options['observed']==32 and not options['differences']
    for key,filename in [('sha256','index.json'),('rust_sha256','rust.json')]:
        assert options[key]==sha256((display/filename).read_bytes()).hexdigest()
    assert not read(display/'papers/report.json')['differences']
    yield 'pdf-display',display/'index.json'
    flow=OUT/'flow-pages'
    checked=read(flow/'report.json')
    assert checked['direct']==15 and checked['public']==145 and checked['pages']==376
    for key,filename in [('sha256','index.json'),('public_sha256','public.json')]:
        assert checked[key]==sha256((flow/filename).read_bytes()).hexdigest()
    yield 'pdf-flow',flow/'index.json'
    yield 'postprocess',OUT/'postprocess/operations.json'
    extra=OUT/'postprocess/extra'
    report=read(extra/'report.json')
    assert not report['differences'] and not report['pending'] and report['rejected']==1
    yield 'postprocess-extra',extra/'operations.json'
    yield 'postprocess-rejected',extra/'exceptions.json'
    assert not read(OUT/'detection/observed/report.json')['differences']
    yield 'detection',OUT/'detection/observed/index.json'
    assert not read(OUT/'zip-cases/report.json')['differences']
    yield 'zip',OUT/'zip-cases/index.json'
    report=read(OUT/'schema/observed/report.json')
    assert not report['differences'] and not report['messages']
    yield 'schema',OUT/'schema/observed/index.json'
    for name in ['paths','csv']:
        assert not read(OUT/'input-cases'/(name+'-report.json'))['differences']
        yield name,OUT/'input-cases'/(name+'.json')
    assert read(PDF/'annotations/report.json')['code']==0
    yield 'manual',PDF/'annotations/index.json'
    evidence=PDF/'formula-evidence'
    report=read(evidence/'report.json')
    assert report['code']==0 and report['totals']=={'passed':130} and report['calls']==41
    assert report['index']==sha256((evidence/'index.json').read_bytes()).hexdigest()
    yield 'pdf-formula-evidence',evidence/'index.json'
    assert not read(NATIVE/'pdf-history/report-all.json')['failures']
    yield 'history',NATIVE/'pdf-history/index.json'
    for key in ('ofd-components','ofd-numbers','ofd-boundary','pdf/overlay'):
        assert not read(NATIVE/key/'report.json')['differences']
        yield key,NATIVE/key/'index.json'
    for key in ('web-notes','web-chapters','html-namespace','metadata-declared','office-styles'):
        assert not read(NATIVE/key/'report-all.json')['failures']
        yield key,NATIVE/key/'index.json'
    contracts = NATIVE/'pagination/contracts'
    assert read(contracts/'report.json')['code']==0
    yield 'pagination-contracts',contracts/'index.json'
    for key in ('image','metadata','ofd','office','web','pdf-sdk'):
        yield key,NATIVE/key/'index.json'
    for key,sub in [('pagination','tests'),('long','long')]:
        yield key,NATIVE/'pagination'/(sub+'.json')
    yield 'office-parts',NATIVE/'office-parts/parts.json'
    legacy=NATIVE/'office-contracts'
    cases=legacy/'index.json'
    office=read(legacy/'report.json')
    assert not office['differences'] and sum(office['counts'].values())==len(read(cases))==73
    assert office['sha256']==sha256(cases.read_bytes()).hexdigest()
    yield 'office-contracts',cases
    for key,sub in [('render','render/cases'),('packaged','exports/direct/cases'),('latex','exports/latex-cases')]:
        yield key,OUT/(sub+'.json')
    for key in ('tests','scene','classification','tagged'):
        yield 'pdf-'+key,PDF/(key+'-inputs.json')
    options = PDF/'raster-options'
    raster = read(options/'report.json')
    rows = options/'index.json'
    assert raster['code']==0 and raster['observed']==32 and not raster['differences']
    assert raster['sha256']==sha256(rows.read_bytes()).hexdigest()
    yield 'raster-options',rows
    frozen=PDF/'calls/frozen-layouts'
    assert read(frozen/'report.json')['code']==0
    yield 'frozen-layouts',frozen/'index.json'
    for stage,groups in CALLS.items():
        for group in groups.split():
            assert read(PDF/'calls'/(group+'-skips.json'))==[]
            yield stage,PDF/'calls'/(group+'.json')


def index():
    """只接纳冻结收集清单中的完整 nodeid。保留具体文件与记录位置，便于按单一关联重新运行。"""
    ids=set(x for x in (OUT/'oracle/collect.log').read_text().splitlines() if x.startswith('tests/') and '::' in x)
    assert len(ids)==16958,len(ids)
    rows=defaultdict(lambda:defaultdict(list))
    stages={}
    unknown=set()
    for stage,src in sources():
        data=read(src)
        path=src.relative_to(ROOT).as_posix()
        stages[path]=dict(stage=stage,records=len(data))
        for idx,value in (data.items() if isinstance(data,dict) else enumerate(data)):
            if stage=='postprocess-rejected':
                tests=[value[1]]
            elif stage=='pdf/overlay':
                tests=[value['source']]
            elif isinstance(value,list):
                tests=value
            else:
                tests=value.get('tests',value.get('suites',[value.get('suite','')]))
            for test in tests:
                if not isinstance(test,str) or not test.startswith('tests/'):continue
                if test not in ids:
                    unknown.add(test)
                    continue
                rows[test][path].append(idx)
    summaries=defaultdict(Counter)
    for test,files in rows.items():
        for stage in set(stages[name]['stage'] for name in files):
            summaries[test.split('::')[0]][stage]+=1
    report=dict(nodeids=len(ids),direct_input_associations=len(rows),suites=len(summaries),
                unmatched_capture_labels=sorted(unknown),sources=stages,summary=summaries,tests=rows)
    (OUT/'m8-test-links.json').write_text(json.dumps(report,ensure_ascii=False,sort_keys=True))
    print(len(ids),'baseline nodeids,',len(rows),'input links,',len(summaries),'suites,',len(unknown),'other labels')
    assert not unknown,sorted(unknown)[:2]


if __name__=='__main__':
    index()
