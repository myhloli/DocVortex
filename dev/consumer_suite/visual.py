"""直接调用公开裁图接口，比较写回的块、WebP 字节、有效裁片以及出错后的状态。"""

from pathlib import Path
import copy, json, os, subprocess, sys, shutil
from loguru import logger
from PIL import Image
import docvortex
from docvortex.document.pdf import PDFDocument
from docvortex.document.pdf.images import get_pdf_render_backend, shutdown_pdf_render_executor
from docvortex.document.pdf.render_session import shutdown_pdf_render_sessions
from docvortex.document.pdf.visuals import attach_visual_block_images, attach_visual_block_images_from_pdf

root = Path(os.environ["PROJ"])
sys.path.insert(0, str(root / "dev"))
from offline import SDK, DIST, digest, sandbox, validate_guards

source = root / "output/oracle/inputs/matrix-pdf.pdf"


def pixel_jobs():
    """调用方交付页图，覆盖连续块、嵌套区域、旋转、灰度、已有素材和缺失图像。"""
    jobs = []

    def add(label, blocks, images=None, pages=None):
        """保留调用者传入的原始顺序和类型。"""
        jobs.append(
            dict(
                label=label,
                pages=[blocks] if pages is None else pages,
                images=[3] if images is None else images,
            )
        )

    bbox = [0.01, 0.12, 0.67, 0.95]
    for kind in ["image", "image_block", "table", "chart", "equation", "text", "code", "figure", "title"]:
        for angle in [0, 90, 180, -90, 13, 45, 359.99, "90", None]:
            add("angle", [dict(type=kind, bbox=bbox, angle=angle)])
        for ready in [
            {"_pdf_structure": {"image_ready": True}},
            {"_native_image_ready": True},
            {"_native_image_ready": False},
        ]:
            add("ready", [dict(type=kind, bbox=bbox, image_base64="existing", **ready)])
        add("missing", [dict(type=kind, bbox=bbox)], [0])
    for kind in ["image", "image_block", "table", "chart", "equation"]:
        for box in [
            None,
            [],
            [0, 0],
            [0, 0, 1],
            [0, 0, 1, 1, 1],
            ["a", "b", "c", "d"],
            [0, None, 1, 1],
            [0, 0, 0, 0],
            [1, 1, 1, 1],
            [4, 9, 7, 14],
            [2, 15, 3, 8],
            [-100, -100, -20, -19],
            [95, 73, 99, 78],
            [-10, -10, 16, 32],
            [0, 0, 0.0001, 0.0002],
            ["0.1", "0.0", "0.9", "0.4"],
            [0.0, 0.0, 0.0, 0.0],
            [0.15, 0.1, 0.4, 0.99],
            [True, 0, 14, 32],
        ]:
            add("bbox", [dict(type=kind, bbox=box)])
            add(
                "partial",
                [
                    dict(type="text"),
                    dict(type="image", bbox=bbox),
                    dict(type=kind, bbox=box),
                    dict(type="image", bbox=bbox),
                ],
            )
        for x in (9.0, 9.999, 10.0, 10.0001, 11.0, 18.0):
            add(
                "containment",
                [
                    dict(type="image_block", bbox=[x, 0, 55, 55]),
                    dict(type=kind, bbox=[0, 0, 50, 50]),
                    dict(type="text", bbox=[0, 0, 50, 50]),
                    dict(type="table", bbox=[0, 0, 15, 8]),
                ],
            )
    add("mismatch", [], [])
    add("mismatch", [], [3, 3])
    add("mismatch", [], [3], pages=[])
    add("missing", [], [3, 0], pages=[[], [dict(type="table", bbox=bbox), dict(type="chart", bbox=bbox)]])

    for channels in range(1, 5):
        for angle in (0, 90, 180, 270):
            add(
                "channels",
                [dict(type="image", bbox=bbox, angle=angle), dict(type="chart", bbox=[2, 4, 22, 15])],
                [channels],
            )
    images = {}
    for n, name in enumerate(["L", "LA", "RGB", "RGBA"], 1):
        data = bytes((i * 17 + i // 7) % 256 for i in range(91 * 73 * n))
        images[n] = Image.frombytes(name, (91, 73), data)
    ref = []
    for request in jobs:
        model = copy.deepcopy(request["pages"])
        try:
            attach_visual_block_images(
                model, [dict(img_pil=images[flag]) if flag else {} for flag in request["images"]], 3
            )
            error = None
        except Exception as exc:
            error = str(exc)
        ref.append(dict(error=error, blocks=model))
    for image in images.values():
        image.close()
    return jobs, ref


def pdf_jobs(fresh):
    """生成有效裁片、受控失败、无需求、稀疏页及重用文档的参照。"""
    jobs = []
    ref = []
    with PDFDocument(source.read_bytes()) as doc:
        count = doc.page_count
        assert count == 2

        def add(label, pages, window=64):
            """保留调用前后的模型副本和完整错误。"""
            jobs.append(dict(label=label, pages=copy.deepcopy(pages), window=window))
            try:
                if fresh:
                    with PDFDocument(source.read_bytes()) as separate:
                        attach_visual_block_images_from_pdf(separate, pages, window_size=window)
                else:
                    attach_visual_block_images_from_pdf(doc, pages, window_size=window)
                error = None
            except Exception as e:
                error = str(e)
            ref.append(dict(blocks=copy.deepcopy(pages), error=error))
            assert doc.page_count == count

        ok = dict(type="image", bbox=[0.14, 0.2, 0.36, 0.33])
        add("no-pages", [])
        add("window", [[] for _ in range(count)], 0)
        add("empty", [[] for _ in range(count)])
        for window in (1, 2, 64):
            add(
                "valid-" + str(window),
                [[dict(ok, type="chart", angle=a) for a in (0, 90, 180, 270)] for i in range(count)],
                window,
            )
        for k, box in enumerate(
            [
                None,
                [],
                [0, 0, 0, 0],
                [0.5, 0.5, 0.5, 0.5],
                [1, 2, 3, 2],
                [-2, -3, -1, -1],
                [200000, 200000, 200001, 200001],
                [0, 0, 0.001, 0.001],
                ["0.2", "0.3", "0.45", "0.51"],
                [0.4, 0.9, 0.12, 0.72],
            ]
        ):
            pages = [[] for _ in range(count)]
            pages[-1] = [dict(type="text"), dict(ok), dict(type="table", bbox=box)]
            add(f"box-{k}", pages)
        add("final", [[dict(ok)] for _ in range(count)], 1)
    return jobs, ref


def main():
    """固定原件及两个运行文件，对照旧分片、会话重用和每次重新打开文档的输出。"""
    logger.remove()
    assert not sys.flags.optimize and docvortex.__version__ == "0.11.2"
    index = json.loads((root / "output/oracle/inputs.json").read_bytes())
    assert digest(source) == index["matrix-pdf"]["sha256"]
    work = Path(os.environ["CLIENT_SPACE"])
    app = work / "应用"
    program = app / "target/release/visual"
    runtime = work / SDK / "runtime"
    worker = runtime / "bin/docvortex-pdf-worker"
    scratch = work / "visual"
    scratch.mkdir()
    shutil.copy2(source, scratch / "sample.pdf")
    programs = [program, worker]
    validate_guards(scratch, programs)
    archive = digest(DIST / (SDK + ".tar.gz"))
    assert (work / "sdk-hash").read_text() == archive
    stats = {}
    for mode in ("pixels", "session", "fresh", "legacy"):
        folder = Path(mode)
        folder.mkdir()
        backend = "legacy" if mode == "legacy" else "session"
        os.environ["DOCVORTEX_PDF_RENDER_BACKEND"] = backend
        assert get_pdf_render_backend() == backend
        try:
            jobs, ref = pixel_jobs() if mode == "pixels" else pdf_jobs(mode == "fresh")
        finally:
            shutdown_pdf_render_sessions()
            shutdown_pdf_render_executor()
        data = json.dumps(jobs).encode()
        (folder / "jobs.json").write_bytes(data)
        (folder / "reference.json").write_text(json.dumps(ref))
        env = dict(
            PATH="/nonexistent",
            HOME=str(scratch),
            TMPDIR=str(scratch),
            DOCVORTEX_PDF_RENDER_BACKEND=backend,
        )
        raw = subprocess.check_output(
            [*sandbox(programs), program, runtime, mode], cwd=scratch, env=env, input=data, timeout=120
        )
        (folder / "actual.json").write_bytes(raw)
        actual = json.loads(raw)
        delta = [
            (i, q["label"], a["error"], b["error"])
            for i, (q, a, b) in enumerate(zip(jobs, ref, actual, strict=True))
            if a != b
        ]
        stats[mode] = dict(total=len(jobs), errors=sum(row["error"] is not None for row in ref))
        print(mode, stats[mode], len(delta), flush=True)
        assert not delta, delta[:4]
    report = dict(
        binary=digest(program),
        worker=digest(worker),
        sdk=archive,
        source=digest(app / "src/bin/visual.rs"),
        pdf=digest(source),
        counts=stats,
    )
    Path("verified.json").write_text(json.dumps(report, indent=1) + "\n")


if __name__ == "__main__":
    main()
