"""额外完整原件作为独立端到端对照。只在固定环境解析，原件哈希随输入清单保存在本地。"""
from pathlib import Path
import json,os,sys
from loguru import logger
sys.path.insert(0,str(Path(__file__).resolve().parent))
from flash_public import configured
import native_reference as ref
from docvortex.content.spans import inline_span_plain_text

OUT=ref.OUT/'pdf-public'


def draw_guide(analysis):
    """保留能复现标签版旧断言的整块、命令段和图像，继续执行断言之后的 Markdown 检查。"""
    doc=ref.api.postprocess(analysis)
    page=doc.to_dict()['pages'][373]
    figure=next(b for b in page['blocks']if b['type']=='image'and
                any(c['type']=='image_caption'and inline_span_plain_text(c['content'])=='Figure 362: Text Formatting toolbar'for c in b['content']))
    commands=[inline_span_plain_text(b['content'])for b in page['blocks']if b['type']=='text'and'17) Delete Row'in inline_span_plain_text(b['content'])]
    assert len(commands)==1
    target=OUT/'draw-guide-audit'
    target.mkdir(exist_ok=True,parents=True)
    from docvortex.api import render
    md=render(doc.middle_json,'markdown',assets=doc.assets).content.decode()
    n=md.splitlines().count(commands[0])
    data=dict(figure=figure,commands=commands[0],occurrences=n)
    (target/'observed.json').write_text(json.dumps(data,ensure_ascii=False,indent=1))
    for c in figure['content']:
        if 'image_path' in c:
            src=c['image_path']
            (target/Path(src).name).write_bytes(doc.assets[src])
    print('Draw Figure 362',figure['bbox'],'commands',n,flush=True)
    assert n==1


def main():
    """重放默认、强制文字及原始结构三种调用，额外保存元数据并对照完整中间协议。"""
    assert ref.dv.__version__=='0.11.2' and Path(ref.dv.__file__).is_relative_to(Path(sys.prefix))
    logger.remove()
    ref.SOURCES.mkdir(exist_ok=True,parents=True)
    OUT.mkdir(exist_ok=True,parents=True)
    original=[]
    if sys.argv[1:]==['--add-sandag']:
        original=json.loads((OUT/'index.json').read_bytes())
        assert len(original) in (36,40)
        for item in original:
            data=(OUT/item['key']).read_bytes()
            assert ref.digest(data)==item['key']
            ref.CASES[item['key']]=(data,item['tests'])
        assert 'DOCVORTEX_SANDAG_PDF' in configured()
    for op in ['analyze','extract_metadata']:ref.observe(ref.api,op)
    for path in sorted(map(Path,configured().values()),key=lambda p:(p.stem!='draw',p.name)):
        if original and path.stem!='sandag':continue
        os.environ['NATIVE_FIXTURE']='public-'+path.stem
        print(path.name,flush=True)
        ref.api.extract_metadata(path)
        for i,params in enumerate([dict(parse_mode='txt',pdf_structure='auto'),{},dict(parse_mode='txt',pdf_structure='off')]):
            try:
                out=ref.api.analyze(path,**params)
            except ref.DocumentError as e:
                print(path.stem,i,e.code,str(e)[:110],flush=True)
                continue
            if path.stem=='draw'and i==0:draw_guide(out)
        if original:
            assert len(ref.CASES)==40
            assert sum('public-sandag' in tests for _,tests in ref.CASES.values())==4
        ref.save(OUT)
    assert len(ref.CASES)==40


if __name__=='__main__':main()
