"""验证真实安装目录中的工作进程、跨线程会话与视觉裁剪。"""

import os
import subprocess
import sys
from io import BytesIO

import pytest
from PIL import Image
from reportlab.pdfgen.canvas import Canvas

import docvortex as dv
from docvortex.document.pdf import PDFDocument, PDFRenderSession
from docvortex.document.pdf.images import load_images_from_pdf_bytes_range, shutdown_pdf_render_executor
from docvortex.document.pdf.visuals import attach_visual_block_images, attach_visual_block_images_from_pdf


@pytest.fixture
def pdf_bytes():
    """生成可由 PDFium 直接读取的独立输入。"""
    buf = BytesIO()
    page = Canvas(buf, pagesize=(240, 240))
    page.drawString(12, 190, "An independent PDF render session")
    page.save()
    return buf.getvalue()


def test_cancel_and_release(pdf_bytes):
    """与异步窗口一样关闭渲染会话，再读取已交付的独立像素。"""
    with PDFRenderSession(pdf_bytes, threads=1, timeout=30) as session:
        assert session.threads == 1 and session.timeout == 30
        image = session.render(dpi=72)[0]["img_pil"]
        assert session.worker_diagnostics[0]["page_count"] == 1
        session.cancel()
        session.cancel()
        assert session.close_diagnostics[0]["input_released"]
        with pytest.raises(RuntimeError, match="closed"):
            session.render()
        with pytest.raises(ValueError):
            session.validate_input(pdf_bytes)
    assert image.getpixel((0, 0)) == (255, 255, 255)
    image.close()


def test_failure_mapping_and_backend(pdf_bytes, monkeypatch):
    """超时保持标准异常，临时任务按环境选择后端。"""
    with PDFRenderSession(pdf_bytes) as session:
        with pytest.raises(TimeoutError):
            session.render(timeout=1e-9)
        with pytest.raises(RuntimeError):
            session.render()
    monkeypatch.setenv("DOCVORTEX_PDF_RENDER_BACKEND", "invalid")
    with pytest.raises(ValueError, match="DOCVORTEX_PDF_RENDER_BACKEND"):
        load_images_from_pdf_bytes_range(pdf_bytes, dpi=72, auto_upscale=False)
    monkeypatch.setenv("DOCVORTEX_PDF_RENDER_BACKEND", "legacy")
    try:
        with load_images_from_pdf_bytes_range(pdf_bytes, dpi=72, auto_upscale=False)[0]["img_pil"] as image:
            assert image.size == (240, 240)
    finally:
        shutdown_pdf_render_executor()


def test_visual_page_access():
    """没有裁剪需求的页面不可读取位图，旧调用方无需额外提供 scale。"""
    model = [[] for _ in range(64)]
    attach_visual_block_images(model, [{} for _ in model])
    block = {"type": "image", "bbox": [10, 20, 750, 600]}
    with Image.new("RGB", (160, 160), "green") as image:
        attach_visual_block_images([[block]], [{"img_pil": image}])
        assert block["image_base64"].startswith("data:image/webp;base64,")
        assert image.getpixel((0, 0)) == (0, 128, 0)


@pytest.mark.parametrize("backend", ["legacy", "session"])
def test_document_visual_windows(pdf_bytes, monkeypatch, backend):
    """用真实工作进程核对两条后端路径的窗口裁片和原地写回。"""
    monkeypatch.setenv("DOCVORTEX_PDF_RENDER_BACKEND", backend)
    block = {"type": "image", "bbox": [0.0, 0.0, 1.0, 1.0]}
    try:
        with PDFDocument(pdf_bytes) as doc:
            attach_visual_block_images_from_pdf(doc, [[{"type": "text"}, block]], window_size=1, threads=1, timeout=30)
            assert block["image_base64"].startswith("data:image/webp;base64,")
            if backend == "session":
                assert doc.get_render_session().worker_diagnostics[0]["document_opens"] == 1
    finally:
        shutdown_pdf_render_executor()


def test_open_document_overrides_suffix(pdf_bytes):
    """已打开的 PDF 优先于路径或错误后缀提示。"""
    with PDFDocument(pdf_bytes) as doc:
        assert dv.extract_metadata(doc, file_suffix="csv").metadata.file_suffix == "pdf"
        assert dv.analyze(doc, file_suffix="csv", parse_mode="txt").model_json.metadata.file_suffix == "pdf"
        assert dv.parse(doc, file_suffix="csv", parse_mode="txt").middle_json.metadata.file_suffix == "pdf"


@pytest.mark.skipif(not hasattr(os, "fork"), reason="POSIX only")
def test_no_child_worker_access(pdf_bytes, tmp_path):
    """独立进程中验证 fork 后的拒绝与析构，超时或信号中止均判失败。"""
    src = tmp_path / "one.pdf"
    src.write_bytes(pdf_bytes)
    code = """
import gc, os, sys
from pathlib import Path
from threading import Event,Thread
from docvortex.document.pdf import PDFDocument,PDFRenderSession
from docvortex.document.pdf.images import shutdown_pdf_render_executor,load_images_from_pdf_bytes_range
data=Path(sys.argv[1]).read_bytes()
doc=PDFDocument(data)
assert doc.page_count==1
render=doc.get_render_session()
render.render(dpi=72)[0]["img_pil"].close()
worker=render.worker_diagnostics[0]["pid"]
entered=Event()
release=Event()

def hold_document():
    # 让子进程继承正在被其他线程占用的文档锁。
    with doc._lock:
        entered.set()
        release.wait(10)

thread=Thread(target=hold_document)
thread.start()
assert entered.wait(5)
pid=os.fork()
if pid==0:
    for operation in (lambda:doc.page_count,render.close,doc.close,lambda:PDFRenderSession(data),
                      lambda:load_images_from_pdf_bytes_range(data),shutdown_pdf_render_executor):
        try: operation()
        except RuntimeError as exc:
            if 'fork' not in str(exc): os._exit(2)
        else: os._exit(3)
    del operation,render,doc
    gc.collect()
    os._exit(0)
release.set()
thread.join()
assert os.waitpid(pid,0)[1]==0
assert doc.page_count==1
render.render(dpi=72)[0]["img_pil"].close()
assert [event["pid"] for event in render.worker_diagnostics]==[worker]
doc.close()
"""
    subprocess.run([sys.executable, "-IB", "-c", code, str(src)], check=True, timeout=30)


def test_cli_restores_log_level_for_sdk(pdf_bytes):
    """共享入口提前报错后，后续 SDK 渲染仍保持默认静默。"""
    code = """
import sys
from docvortex import cli
from docvortex.document.pdf import PDFRenderSession
sys.argv = ['docvortex', '--log-level', 'debug', 'classify', 'missing-input.pdf']
assert cli.main() == 2
with PDFRenderSession(sys.stdin.buffer.read()) as session:
    assert session.render(dpi=72)
"""
    result = subprocess.run([sys.executable, "-IB", "-c", code], input=pdf_bytes, capture_output=True)
    assert result.returncode == 0, result.stderr
    assert b"DEBUG PDF render worker" not in result.stderr
