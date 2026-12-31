"""按原版实际试排和绘制顺序采集几何轨迹，供 PDF 差异逐块定位。"""
from pathlib import Path
from dataclasses import asdict
from concurrent.futures import ProcessPoolExecutor
from hashlib import sha256
import sys
import json
from docvortex.render._internal.pdf.original import OriginalPdfRenderer
from docvortex.render._internal.pdf.renderer import _PdfRenderer
from docvortex.render._internal.pdf.formula import FormulaRenderer
from docvortex.render._internal.pdf.diagnostics import collect_pdf_diagnostics
from docvortex.render import render_pdf,PdfLayout
import docvortex as dv
from docvortex.schema import MiddleJson
from reportlab.platypus.flowables import Flowable
from loguru import logger

ROOT=Path(__file__).resolve().parents[1]
OUTPUT=ROOT/'output/exports'
DEST=OUTPUT/'trace'
DIRECT=OUTPUT/'direct'


def trace(middle,options):
    """绘制时读取不可变字段，不修改测量值或流内容。"""
    fitted=[]
    drawn=[]
    math=[]
    original=OriginalPdfRenderer._draw_fitted
    original_flow=Flowable.drawOn
    original_formula=FormulaRenderer.render
    depth=0

    def fit(self,canvas,item):
        """保留每块缩放前后的实际矩形及每个流式子项的尺寸。"""
        data=item.fit
        fitted.append(dict(page=item.page_idx,index=item.block.index,type=item.block.type,
                           scale=data.scale,w=data.width,h=data.height,small=data.small_text,original=item.original_rect,
                           rect=item.draw_rect,group=item.group,body=item.body_font_size,target=item.target_font_size,
                           sizes=[(type(o).__name__,w,h,gap) for o,w,h,gap in data.measurements]))
        return original(self,canvas,item)

    def draw(self,canvas,x,y,*args,**kwargs):
        """记录最外层排版项及源文字开头，避免重复收集表格内部文本。"""
        nonlocal depth
        if not depth:
            text=self.getPlainText()[:32] if hasattr(self,'getPlainText') else ''
            drawn.append((canvas.getPageNumber(),type(self).__name__,x,y,getattr(self,'width',None),getattr(self,'height',None),text))
        depth+=1
        try:
            return original_flow(self,canvas,x,y,*args,**kwargs)
        finally:
            depth-=1

    def vector(self,latex,**kwargs):
        """记录允许的原始公式高度、宽度和视觉基线，用于定位分页差异。"""
        result=original_formula(self,latex,**kwargs)
        math.append(dict(latex=latex,**kwargs,**{k:getattr(result,k) for k in ('width','height','ascent','descent','axis_height','multiline')}))
        return result

    OriginalPdfRenderer._draw_fitted=fit
    Flowable.drawOn=draw
    FormulaRenderer.render=vector
    try:
        with collect_pdf_diagnostics() as diagnostics:
            data=render_pdf(middle,**options)
        return dict(sha256=sha256(data).hexdigest(),fitted=fitted,drawn=drawn,math=math,diagnostics=[asdict(v) for v in diagnostics])
    finally:
        OriginalPdfRenderer._draw_fitted=original
        Flowable.drawOn=original_flow
        FormulaRenderer.render=original_formula


def task(params):
    """分别重建 SDK 及单元测试原始调用，故障注入差异在报告中单列。"""
    logger.disable('docvortex')
    key,variant,case=params
    if case:
        wanted=case
        p=case['params']
        try:
            middle=MiddleJson.from_dict(p['middle_json'])
        except ValueError as error:
            # 仅还原原版测试在构造完成后清除首块 bbox 的故障注入。
            assert 'Fixed-layout top-level block requires bbox' in str(error) and 'incomplete_geometry' in case['suite']
            p['middle_json']['pages'][0]['blocks'][0]['bbox']=[0.,0.,1.,1.]
            middle=MiddleJson.from_dict(p['middle_json'])
            middle.pages[0].blocks[0].bbox=None
        def resolve(name):
            """只按已记录的资源请求提供明确文件，缺失项保持失败。"""
            item=next((r for r in case['calls'] if r["path"]==name),{})
            if 'sha256' not in item:
                raise FileNotFoundError(name)
            return (DIRECT/'assets'/item['sha256']).read_bytes()
        options=dict(layout=PdfLayout(p['layout']),document_title=p['document_title'],asset_resolver=resolve if case['resolver'] else None)
    else:
        wanted=json.loads((OUTPUT/'reference'/key/'manifest.json').read_text())[variant+'.pdf']
        doc=dv.load_bundle(ROOT/'output/oracle/reference'/key/'bundle')
        middle=doc.middle_json
        options=dict(layout=PdfLayout.REFLOW if variant=='reflow' else PdfLayout.AUTO,document_title="A & B_中文 100%" if variant=='reflow' else None,asset_resolver=doc.assets.__getitem__)
    try:
        result=trace(middle,options)
    except Exception as e:
        result=dict(error=repr(e))
    result.update(original=wanted["sha256"],matches=result.get('sha256')==wanted["sha256"],diagnostics_match=result.get('diagnostics')==wanted['diagnostics'])
    (DEST/(key+'.'+variant+'.json')).write_text(json.dumps(result,ensure_ascii=False))
    return dict(key=key,variant=variant,identical=result['matches'],diagnostics=result['diagnostics_match'],error=result.get('error'))


def main():
    """并行重放已有的完整 PDF 记录，抽查钩子对文档字节和诊断没有影响。"""
    assert dv.__version__=='0.11.2'
    DEST.mkdir(exist_ok=True)
    tasks=[]
    for manifest in sorted((OUTPUT/'reference').glob('*/manifest.json')):
        key=manifest.parent.name
        if key=='pressure-csv-10000x10':
            continue
        for variant in ['default','reflow']:
            if variant+'.pdf' in json.loads(manifest.read_text()) and (variant=='default' or key.startswith('pdf-')):
                tasks.append((key,variant,None))
    for case in json.loads((DIRECT/'cases.json').read_text()):
        if case['suffix']=='pdf' and 'sha256' in case:
            tasks.append(('case-'+case['id'][:10],'default',case))
    with ProcessPoolExecutor(4) as pool:
        report=list(pool.map(task,tasks))
    (DEST/'report.json').write_text(json.dumps(report,indent=2))
    print(len(report),sum(r['identical'] for r in report),sum(r['diagnostics'] for r in report),[r['error'] for r in report if r['error']][:4])


if __name__=='__main__':
    main()
