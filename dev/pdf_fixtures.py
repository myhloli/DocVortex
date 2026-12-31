"""在原版测试中仅观察文档构造参数，再用无注入的进程采集公开证据。"""
from functools import wraps
from hashlib import sha256
from pathlib import Path
import json
import sys
import os
import tempfile
import pytest
from docvortex.document.pdf import PDFDocument
from loguru import logger
sys.path.insert(0,str(Path(__file__).resolve().parent))
from pdf_native_reference import P,ORACLE
BASE=ORACLE/'source'
SUITES={
    "tagged":["test_pdf_structure","test_pdf_tagged_geometric_order","test_pdf_tagged_caption_neighbors",
        "unittest/test_pdf_tagged_raster_visibility","unittest/test_pdf_tagged_frames","unittest/test_pdf_structured_tables",
        "unittest/test_pdf_visualization"],
    "classification":["test_native_classification","test_native_image_text_classification","test_pdf_classify_page_loading",
        "test_pdf_classify_resource_graph","unittest/test_pdf_classify","unittest/test_pdf_classify_image_text"],
    "scene":[
        "test_refactor_raster","test_native_annotation_geometry","test_rule_pixel_form_acceleration","test_pdf_structure",
        *["unittest/test_"+name for name in (
            'pdf_adaptive_raster pdf_form_containers pdf_linked_raster pdf_partial_raster_repaints pdf_raster_backdrops '
            'pdf_raster_occlusion pdf_raster_repaint pdf_tagged_raster_visibility raster_callouts '
            'captioned_repeated_rasters coincident_raster_placements covered_form_grids form_visibility_guard form_wrapper_invariance '
            'flash_r20_public_raster_ownership flash_r21_public_raster_repaints flash_pdf_visual_annotations flash_manual_annotations'
        ).split()]
    ],
    "unicode":["test_pdf_unicode_fallback","test_pdf_glyph_name_repair","test_pdf_symbol_normalization","test_pdf_font_weight","test_generated_cjk_spaces","test_ligature_spaces"],
    "graphics":["test_pdf_snapshot","test_pdf_drawing_lines_extraction","test_pdf_object_bridge","test_form_extent_reuse","test_native_text_snapshot","test_pdf_font_geometry","unittest/test_flash_pdf_text_visibility","unittest/test_pdf_demo_links","unittest/test_form_native_delivery"],
}


def main(names):
    """保存所有有真实 PDF 字节的测试文档和相应来源，避免将 Python 模拟对象当成 Rust 输入。"""
    logger.remove()
    os.chdir(BASE)
    dest=P/'inputs'
    dest.mkdir(parents=True,exist_ok=True)
    sources={}
    original=PDFDocument.__init__

    @wraps(original)
    def init(self,*args,**kwargs):
        """复制原始字节，不保留 PDFium 文档或句柄。"""
        original(self,*args,**kwargs)
        data=self.bytes
        if not isinstance(data,bytes)or b'%PDF-'not in data[:1029]:return
        key=sha256(data).hexdigest()
        if not(dest/key).exists():(dest/key).write_bytes(data)
        source=os.environ.get('PYTEST_CURRENT_TEST','collection').split(' (call)')[0]
        group=sources.setdefault(key,[])
        if source not in group:group.append(source)
    PDFDocument.__init__=init
    suites=[f'tests/{s}.py'for name in names for s in SUITES[name]]
    with tempfile.TemporaryDirectory(dir=P)as base:
        code=pytest.main(['-q','-p','no:cacheprovider','--basetemp',base,*suites])
    if code:sys.exit(code)
    print('pdf fixtures',len(sources))
    group=names[0] if len(names)==1 and names[0] in ("scene","classification","tagged") else "tests"
    (P/f'{group}-inputs.json').write_text(json.dumps(sources,ensure_ascii=False,indent=2))


if __name__=='__main__':
    main(sys.argv[1:]or ["unicode","graphics"])
