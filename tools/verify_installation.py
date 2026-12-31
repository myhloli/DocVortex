"""从安装目录调用公开 API、原生扩展和真实命令，完全隔离源码路径。"""

import hashlib
import subprocess
import sys
import sysconfig
from concurrent.futures import ThreadPoolExecutor
from importlib import import_module, metadata
from importlib.util import find_spec
from pathlib import Path
from tempfile import TemporaryDirectory

import docvortex as dv
from docvortex._compute_backend import get_native
from docvortex.analyzers.native import PdfModel
from docvortex.analyzers.pdf import prepare_text_evidence
from docvortex.document.detection import guess_suffix_by_bytes
from docvortex.document.pdf import PDFDocument
from docvortex.public_api import PUBLIC_API
from docvortex.render import RenderFormat
from docvortex.visualization import collect_layout_regions, render_layout_pdf


def check_installation():
    """验证安装来源、ABI、冻结协议及不依赖 Python 推理栈的真实模型调用。"""
    assert sys.implementation.name == "cpython" and not sysconfig.get_config_var("Py_GIL_DISABLED")
    native = Path(get_native().__file__).resolve()
    assert native.is_relative_to(Path(sys.prefix).resolve()), native
    assert dv.__version__ == metadata.version("docvortex") == get_native().VERSION
    for name in ("onnxruntime", "magika", "pypdfium2", "metafile_render"):
        assert find_spec(name) is None, name
    manifest = Path(dv.__file__).with_name("public_api.py").read_bytes().replace(b"\r\n", b"\n")
    assert hashlib.sha256(manifest).hexdigest() == "56051a0b563d33e128ca0b3b5f3d7ff9bf8687bbcb1c4e0e9e61d2ddd1e13201"
    for module, names in PUBLIC_API.items():
        target = import_module(module)
        for name in names:
            assert hasattr(target, name), (module, name)
    assert guess_suffix_by_bytes(b"def fibonacci(n):\n    return n if n < 2 else fibonacci(n-1)+fibonacci(n-2)\n") == "python"
    print(sys.version, native, dv.__version__, len(PUBLIC_API), sum(map(len, PUBLIC_API.values())))


def check_pdf(data):
    """验证渲染进程、并发读取、诊断以及关闭后的快照。"""
    with PDFDocument(data) as doc:
        page = doc[0]
        snapshot = page.get_snapshot()
        with ThreadPoolExecutor(max_workers=4) as pool:
            tasks = [pool.submit(doc.render_image, 0, scale=0.5) for _ in range(8)]
            assert len({task.result().data for task in tasks}) == 1
        session = doc.get_render_session(threads=2)
        assert session is doc.get_render_session()
        with session.render(0, 0, dpi=72)[0]["img_pil"] as image:
            assert min(image.size) > 0
        model = PdfModel()
        assert model.predict(doc, collect_layout_diagnostics=True) and model.layout_page_assessments
    doc.close()
    assert snapshot.get_lines()
    evidence = prepare_text_evidence(page, snapshot=snapshot, include_lines=True)
    assert any("Shanghai" in line.text for line in evidence.lines)


def check_pipeline(root):
    """完成转换、Bundle 往返、七种导出、二进制回读与真实命令行调用。"""
    src = root / "input.csv"
    csv = b"city,total\nShanghai,12\nLondon,8\n"
    src.write_bytes(csv)
    assert dv.extract_metadata(src) is not None
    analysis = dv.analyze(csv, file_suffix="csv")
    result = dv.postprocess_document(analysis, keep_model_json=True)
    assert result.model_json is analysis.model_json
    assert result.to_dict() == dv.parse(csv, file_suffix="csv").to_dict()
    result.save_bundle(root / "bundle")
    doc = dv.load_bundle(root / "bundle")
    assert doc.to_dict() == result.to_dict()
    assert len(RenderFormat) == 7
    for fmt in RenderFormat:
        artifact = dv.render_artifact(doc.middle_json, fmt, assets=doc.assets)
        assert artifact.content
        artifact.write(root / ("out." + fmt.value))
    dv.convert(src, root / "out.md")
    assert "Shanghai" in (root / "out.md").read_text(encoding="utf-8")
    for ext in ("docx", "epub", "html", "pdf"):
        pages = dv.parse(root / ("out." + ext), **({"parse_mode": "txt"} if ext == "pdf" else {})).middle_json.pages
        assert pages
    pdf = (root / "out.pdf").read_bytes()
    assert collect_layout_regions(pages)
    assert render_layout_pdf(pdf, pages).startswith(b"%PDF-")
    check_pdf(pdf)
    cli = Path(sysconfig.get_path("scripts")) / ("docvortex.exe" if sys.platform == "win32" else "docvortex")
    for command in ([cli], [sys.executable, "-I", "-m", "docvortex.cli"]):
        subprocess.run([*command, "--version"], check=True)
    subprocess.run([cli, "convert", src, "--formats", "markdown,html", "-o", root / "out"], check=True)
    assert "Shanghai" in (root / "out/document.md").read_text(encoding="utf-8")
    try:
        dv.parse(src, parse_mode="mock")
    except dv.errors.InvalidRequestError as exc:
        assert exc.code == "parse_mode_invalid" and exc.param == "parse_mode"
    else:
        raise AssertionError("Missing invalid parameter error")


if __name__ == "__main__":
    check_installation()
    with TemporaryDirectory() as temp:
        check_pipeline(Path(temp))
