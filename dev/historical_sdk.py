"""在真实历史测试的公开入口提取输入，同时检查原始分析、后处理、Markdown、HTML 和外置素材。"""
from pathlib import Path
from dataclasses import asdict
import sys,os,tempfile,json
from functools import wraps
from docvortex.analyzers.native.pdf import pipeline
from loguru import logger
sys.path.insert(0,str(Path(__file__).resolve().parent))
import native_reference as ref
from verify_upstream import identity
from flash_public import configured

OUT=ref.OUT/'pdf-history'
ANALYSIS=ref.outcome
SUITES='''flash_review_20261003 flash_review_20261004 flash_review_20261008 flash_review_20261011
flash_table_grid_repairs flash_table_caption_barriers flash_batch1_real_samples flash_manual_annotations
flash_round2_annotations flash_round3_annotations flash_pdf_layout_repairs flash_pdf_equation_images
pdf_callout_projection pdf_reverse_frames pdf_shadow_composites pdf_tagged_raster_visibility
pdf_banded_rowspan pdf_tagged_frames pdf_raster_occlusion pdf_raster_backdrops pdf_raster_repaint
pdf_linked_raster native_pdf_graphic_partitions native_pdf_table_preceding_headers native_pdf_table_column_groups
native_pdf_table_ruled_interleaved_bands native_pdf_table_rotated_headers native_pdf_table_period_amounts
native_pdf_table_body_tracks native_pdf_table_semantic_styles'''.split()


def outcome(op,value):
    """与原版公开接口重复解析后处理，输出和所有旁文件同时核对，编码必须为有效 UTF-8。"""
    result=ANALYSIS(op,value)
    if 'post_error' in result:return result
    doc=ref.api.postprocess(value)
    exports={}
    for fmt in ('markdown','html'):
        artifact=ref.api.render(doc.middle_json,fmt,assets=doc.assets)
        exports[fmt]=dict(content=artifact.content.decode(),mime=artifact.mime_type,
                          assets={k:ref.digest(b)for k,b in artifact.assets.items()},
                          diagnostics=[asdict(d)for d in artifact.diagnostics])
    result['exports']=exports
    return result


INJECTED={}


def tap_inputs():
    """在上游测试替换入口之前旁听它委托的原函数，仅采集替换函数实际写入的参数。"""
    raster=pipeline._build_raster_image_blocks
    materialize=pipeline._materialize_table_blocks

    @wraps(raster)
    def take_raster(source,blocks,members):
        """被测例额外追加的占位条才属于注入，其余容器由两边各自计算。"""
        if pipeline._build_raster_image_blocks.__name__=='intercept':
            assert not INJECTED and source.page_index==0
            extra=blocks[-1]
            assert extra['type'] in ('table','image')and not extra['content']
            INJECTED['reservation']=tuple(extra['bbox'])
        return raster(source,blocks,members)

    @wraps(materialize)
    def take_caption(source,candidates,**kw):
        """只携带单候选表格被强制指定的归属行，禁止拷贝候选、表格内容或其他检测输出。"""
        if pipeline._materialize_table_blocks.__name__=='with_detected_caption':
            assert not INJECTED and source.page_index==0
            [candidate]=candidates
            [(box,confirmed)]=kw['caption_owners'][id(candidate)]
            assert confirmed is True
            INJECTED['caption']=tuple(box)
        return materialize(source,candidates,**kw)

    pipeline._build_raster_image_blocks=take_raster
    pipeline._materialize_table_blocks=take_caption


def controls():
    """在撤销上游补丁后对同一字节和参数重新分析，另一侧也必须通过无注入对照。"""
    samples=[q for data,_ in ref.CASES.values() if 'pdf_fixture' in (q:=json.loads(data)['request'])]
    assert len(samples)==3,len(samples)
    for i,sample in enumerate(samples):
        params=sample['params'].copy()
        data=(ref.SOURCES/sample['input']).read_bytes()
        source=params.pop('path',data)
        if isinstance(source,str):assert Path(source).read_bytes()==data
        os.environ['NATIVE_FIXTURE']=f'no-intervention-{i}'
        ref.api.analyze(source,**params)
        assert not INJECTED
    del os.environ['NATIVE_FIXTURE']


def request(op):
    """标明本组同时需要两种正文导出。运行 Rust 时不传入参考结果。"""
    assert op=='analyze'
    if not INJECTED:return dict(exports=True)
    fixture=INJECTED.copy()
    INJECTED.clear()
    return dict(exports=True,pdf_fixture=fixture)


def main():
    """记录完整原始测试输入。已确认缺件的可选 PDF 仍由原版自动标记跳过。"""
    identity()
    logger.remove()
    os.environ.update(configured())
    OUT.mkdir(exist_ok=True)
    ref.SOURCES.mkdir(exist_ok=True,parents=True)
    tap_inputs()
    ref.outcome=outcome
    ref.observe(ref.api,'analyze',observe_injection=request)
    os.chdir(ref.ORIGINAL)
    code=ref.pytest.main(['-q','-rsf','-p','no:cacheprovider','--basetemp',tempfile.mkdtemp(dir=OUT),
                           *(f'tests/unittest/test_{s}.py' for s in SUITES)])
    if code:raise SystemExit(code)
    assert ref.CASES
    controls()
    ref.save(OUT)
    identity()


if __name__=='__main__':
    main()
