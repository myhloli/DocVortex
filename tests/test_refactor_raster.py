"""守卫按需 PDF 裁图和页面资源生命周期的行为边界。"""

from __future__ import annotations

from concurrent.futures import Future
from concurrent.futures.process import BrokenProcessPool
from unittest.mock import Mock

from copy import deepcopy
from io import BytesIO
from typing import Any

from PIL import Image
import pytest
from reportlab.pdfgen.canvas import Canvas

from docvortex import api
from docvortex.document.pdf import PDFDocument


def make_pdf(pages: int) -> bytes:
    """构造指定页数的真实 PDF，让抽页与调用者生命周期走实际输入路径。"""
    output = BytesIO()
    canvas = Canvas(output)
    for index in range(pages):
        canvas.drawString(60, 720, f"Page {index}")
        canvas.showPage()
    canvas.save()
    return output.getvalue()


def use_local_crop_worker(monkeypatch, raster):
    """在当前进程执行真实裁图 worker，仅替换底层页图，继续检查图片关闭语义。"""
    from docvortex.document.pdf import images

    def load(data, prepared_pages, **options):
        """将原测试页图源接到 worker 内部，模拟进程传输前的全部裁图处理。"""

        def core(pdf_bytes, dpi, start, end, image_type):
            """传递公开调度参数，供原有断言检查实际页面和配置。"""
            return raster(
                pdf_bytes,
                start_page_id=start,
                end_page_id=end,
                image_type=image_type,
                timeout=options.get("timeout"),
                threads=options.get("threads"),
            )

        with monkeypatch.context() as context:
            context.setattr(images, "load_images_from_pdf_core", core)
            return images._load_visual_crops_worker(
                data, 200, options["start_page_id"], options["end_page_id"], deepcopy(prepared_pages)
            )

    monkeypatch.setattr(images, "_load_visual_crops_from_pdf_bytes_range", load)


@pytest.mark.parametrize("page_range, expected_count", [("", 5), ("2-5", 4), ("r1", 1)])
def test_sparse_visual_pages_keep_physical_identity(
    monkeypatch: pytest.MonkeyPatch, page_range: str, expected_count: int
) -> None:
    """抽页后按所选 PDF 的物理索引裁图，保留对外页号映射且及时释放图片。"""
    from docvortex.analyzers.native.models import PdfModel
    from docvortex.document.pdf import visuals

    raw_pages = [
        [
            {
                "type": "image" if index % 2 == 0 else "text",
                "bbox": [0, 0, 1, 1],
                "index": 0,
                "content": "" if index % 2 == 0 else [{"type": "text", "content": "body"}],
            }
        ]
        for index in range(expected_count)
    ]
    expected = deepcopy(raw_pages)
    reference_images = [{"img_pil": Image.new("RGB", (16, 16), (index * 30, 0, 0))} for index in range(expected_count)]
    visuals.attach_visual_block_images(expected, reference_images)
    for item in reference_images:
        item["img_pil"].close()
    calls, created = [], []

    def predict(_model: object, document: PDFDocument) -> list:
        """保留真实抽页流程，仅以确定性视觉块替代语义分析。"""
        assert document.page_count == expected_count
        return deepcopy(raw_pages)

    def raster(
        _data: bytes,
        *,
        start_page_id: int,
        end_page_id: int,
        image_type: str,
        timeout: int | None = None,
        threads: int | None = None,
    ) -> list[dict[str, Any]]:
        """用带物理页颜色的图片检查稀疏调度和裁图匹配。"""
        calls.extend(range(start_page_id, end_page_id + 1))
        assert timeout is None and threads is None
        batch = [Image.new("RGB", (16, 16), (index * 30, 0, 0)) for index in range(start_page_id, end_page_id + 1)]
        created.extend(batch)
        return [{"img_pil": image} for image in batch]

    monkeypatch.setattr(PdfModel, "predict", predict)
    use_local_crop_worker(monkeypatch, raster)
    with PDFDocument(make_pdf(5)) as source:
        result = api.analyze(source, page_range=page_range, parse_mode="txt")
        assert source.page_count == 5
    assert calls == list(range(0, expected_count, 2))
    assert result.model_json.pages == expected
    if page_range:
        assert result.model_json.page_index_map == ([4] if page_range == "r1" else [1, 2, 3, 4])
    for image in created:
        with pytest.raises(ValueError):
            image.getpixel((0, 0))


def test_text_only_pdf_does_not_start_raster_pool(monkeypatch: pytest.MonkeyPatch) -> None:
    """强制原生解析无视觉块的稀疏文本 PDF，不应启动进程池。"""
    from docvortex.document.pdf import images

    def forbidden(*args: object, **kwargs: object) -> object:
        """任何页图请求均表示无图路径仍执行了无效渲染。"""
        raise AssertionError("Text-only PDF must not rasterize")

    monkeypatch.setattr(images, "load_images_from_pdf_bytes_range", forbidden)
    monkeypatch.setattr(images, "_load_visual_crops_from_pdf_bytes_range", forbidden)
    assert api.parse(make_pdf(1), parse_mode="txt").middle_json.pages


def test_visual_windows_and_container_preparation() -> None:
    """连续需裁图页保留 64 页窗口，image_block 在筛页前折叠并保留来源索引。"""
    from docvortex.document.pdf.visuals import _prepare_page_visual_blocks, _visual_page_ranges

    page = [{"type": "image_block", "bbox": [0, 0, 1, 1]}, {"type": "text", "bbox": [0.1, 0.1, 0.2, 0.2]}]
    prepared = _prepare_page_visual_blocks(page)
    assert len(page) == len(prepared) == 1
    assert page[0]["type"] == "image"
    pages = [prepared for _ in range(130)]
    pages[65] = []
    assert _visual_page_ranges(pages) == [(0, 63), (64, 64), (66, 127), (128, 129)]
    assert _visual_page_ranges([prepared] * 5, {index: 15 * 1024 * 1024 for index in range(5)}) == [(0, 1), (2, 3), (4, 4)]
    assert _visual_page_ranges([prepared] * 5, window_size=2) == [(0, 1), (2, 3), (4, 4)]
    assert _visual_page_ranges([prepared] * 2, {0: 40 * 1024 * 1024}) == [(0, 0), (1, 1)]


def test_crop_failure_releases_all_images(monkeypatch: pytest.MonkeyPatch) -> None:
    """整批裁图异常时也关闭已返回页图，并保留调用者持有的 PDFDocument。"""
    from docvortex.analyzers.native.models import PdfModel
    from docvortex.document.pdf import visuals

    image = Image.new("RGB", (8, 8))

    def predict(_model: object, _document: PDFDocument) -> list:
        """给真实输入安排一个需要裁图的视觉块。"""
        return [[{"type": "image", "bbox": [0, 0, 1, 1], "content": ""}]]

    def raster(*args: object, **kwargs: object) -> list:
        """返回可检查关闭状态的图片。"""
        return [{"img_pil": image}]

    def failure(*args: object, **kwargs: object) -> None:
        """在释放保护区域内模拟裁图异常。"""
        raise RuntimeError("crop failed")

    monkeypatch.setattr(PdfModel, "predict", predict)
    use_local_crop_worker(monkeypatch, raster)
    monkeypatch.setattr(visuals, "_attach_prepared_visual_block_images", failure)
    with PDFDocument(make_pdf(1)) as document:
        with pytest.raises(RuntimeError, match="crop failed"):
            api.analyze(document, parse_mode="txt")
        assert document.page_count == 1
    with pytest.raises(ValueError):
        image.getpixel((0, 0))


@pytest.mark.parametrize("window_size", [0, -1, True, 1.5, "2"])
def test_public_visual_raster_rejects_invalid_window_before_mutation(window_size: Any) -> None:
    """非法窗口必须在折叠容器或访问页图前失败。"""
    from docvortex.document.pdf.visuals import attach_visual_block_images_from_pdf

    pages = [[{"type": "image_block", "bbox": [0, 0, 1, 1]}]]
    expected = deepcopy(pages)
    with PDFDocument(make_pdf(1)) as document:
        with pytest.raises(ValueError, match="positive integer"):
            attach_visual_block_images_from_pdf(document, pages, window_size=window_size)
        assert document.page_count == 1
    assert pages == expected


def test_public_visual_raster_rejects_page_count_before_mutation() -> None:
    """错误页数不能提前折叠块或关闭调用者文档。"""
    from docvortex.document.pdf.visuals import attach_visual_block_images_from_pdf

    pages = [[{"type": "image_block", "bbox": [0, 0, 1, 1]}]]
    with PDFDocument(make_pdf(2)) as document:
        with pytest.raises(ValueError, match="page count mismatch"):
            attach_visual_block_images_from_pdf(document, pages)
        assert document.page_count == 2
    assert pages[0][0]["type"] == "image_block"


@pytest.mark.parametrize("timeout,threads", [(None, None), (17, 2)])
@pytest.mark.parametrize("invalid_bbox", [False, True])
def test_public_visual_raster_matches_eager_crops(
    monkeypatch: pytest.MonkeyPatch,
    timeout: int | None,
    threads: int | None,
    invalid_bbox: bool,
) -> None:
    """验证稀疏裁图与全页裁图的一致性，以及无效素材报错后的资源释放。"""
    from docvortex.document.pdf import visuals

    pages = [
        [{"type": "text", "content": [{"type": "text", "content": "body"}]}],
        [{"type": "image_block", "bbox": [0, 0, 1, 1]}, {"type": "text", "bbox": [0.1, 0.1, 0.2, 0.2]}],
        [{"type": "chart", "bbox": [0.1, 0.1, 0.9, 0.9], "angle": 90}],
        [{"type": "table", "bbox": [-0.1, -0.1, 1.1, 1.1]}],
        [{"type": "equation", "bbox": [0.1, 0.1, 0.9, 0.9], "angle": 270}],
        [{"type": "image", "bbox": [0.5, 0.5, 0.5 if invalid_bbox else 0.8, 0.8]}],
        [],
    ]

    def page_image(index: int) -> Image.Image:
        """创建带方向与物理页颜色的页图，防止截图错页或旋转被掩盖。"""
        image = Image.new("RGB", (32, 16), (index * 30, 20, 100))
        image.paste((0, 255, 0), (0, 0, 10, 8))
        return image

    expected = deepcopy(pages)
    reference = [{"img_pil": page_image(i)} for i in range(len(pages))]
    if invalid_bbox:
        with pytest.raises(ValueError, match="generation failed: page=5, block=0"):
            visuals.attach_visual_block_images(expected, reference)
    else:
        visuals.attach_visual_block_images(expected, reference)
    for item in reference:
        item["img_pil"].close()
    calls: list[tuple[int, int]] = []
    created: list[Image.Image] = []

    def raster(data: bytes, **options: Any) -> list[dict[str, Any]]:
        """记录调度配置并返回与全页参考相同的独立页图。"""
        assert data.startswith(b"%PDF")
        assert options["timeout"] == timeout and options["threads"] == threads
        start, end = options["start_page_id"], options["end_page_id"]
        calls.append((start, end))
        batch = [page_image(i) for i in range(start, end + 1)]
        created.extend(batch)
        return [{"img_pil": image} for image in batch]

    use_local_crop_worker(monkeypatch, raster)
    with PDFDocument(make_pdf(len(pages))) as document:
        if invalid_bbox:
            with pytest.raises(ValueError, match="generation failed: page=5, block=0"):
                visuals.attach_visual_block_images_from_pdf(document, pages, window_size=2, timeout=timeout, threads=threads)
        else:
            visuals.attach_visual_block_images_from_pdf(document, pages, window_size=2, timeout=timeout, threads=threads)
        assert document.page_count == len(pages)
    assert calls == [(1, 1), (2, 3), (4, 5)]
    if not invalid_bbox:
        assert pages == expected
    for image in created:
        with pytest.raises(ValueError):
            image.getpixel((0, 0))


@pytest.mark.parametrize("failure", ["render", "count"])
def test_public_visual_raster_failure_releases_completed_batches(
    monkeypatch: pytest.MonkeyPatch,
    failure: str,
) -> None:
    """后续批次失败时既不泄漏前批页图，也不接管外部文档生命周期。"""
    from docvortex.document.pdf import visuals

    created: list[Image.Image] = []

    def raster(data: bytes, **options: Any) -> list[dict[str, Any]]:
        """第二批模拟加载失败或错误页数，检查已取得图片都能释放。"""
        if options["start_page_id"] == 1 and failure == "render":
            raise RuntimeError("render failed")
        batch = [Image.new("RGB", (8, 8)) for _ in range(2 if options["start_page_id"] == 1 else 1)]
        created.extend(batch)
        return [{"img_pil": image} for image in batch]

    use_local_crop_worker(monkeypatch, raster)
    pages = [[{"type": "image", "bbox": [0, 0, 1, 1]}] for _ in range(2)]
    with PDFDocument(make_pdf(2)) as document:
        with pytest.raises((RuntimeError, ValueError), match="render failed|page count mismatch"):
            visuals.attach_visual_block_images_from_pdf(document, pages, window_size=1)
        assert document.page_count == 2
    for image in created:
        with pytest.raises(ValueError):
            image.getpixel((0, 0))


@pytest.mark.parametrize("failure", (TimeoutError, BrokenProcessPool, ValueError))
def test_encoded_crop_failure_preserves_pool_recovery(monkeypatch, failure):
    """编码素材任务复用原超时和损坏池回收规则，普通计算异常保持原样传播。"""
    monkeypatch.setenv("DOCVORTEX_PDF_RENDER_BACKEND", "legacy")
    from docvortex.document.pdf import images

    executor = object()
    future = Future()
    if failure is not TimeoutError:
        future.set_exception(failure("worker failure"))
    monkeypatch.setattr(images, "_get_render_process_plan", lambda *args: (1, [(0, 0)]))
    monkeypatch.setattr(images, "_get_pdf_render_executor", lambda: executor)
    monkeypatch.setattr(images, "_submit_pdf_render_task", lambda *args: future)
    if failure is TimeoutError:
        monkeypatch.setattr(images, "wait", lambda *args, **kwargs: (set(), {future}))
    recycle = Mock()
    monkeypatch.setattr(images, "_recycle_pdf_render_executor", recycle)
    with pytest.raises(failure):
        images._load_visual_crops_from_pdf_bytes_range(b"pdf", [[]], 0, 0, 1, 1)
    if failure in (TimeoutError, BrokenProcessPool):
        recycle.assert_called_once_with(executor, terminate_processes=True)
    else:
        recycle.assert_not_called()


def test_encoded_crop_results_keep_page_order_and_pool(monkeypatch):
    """逆序提交并重复请求时仍按页回填，已编码数据不经过 PIL 清理或重新编码。"""
    monkeypatch.setenv("DOCVORTEX_PDF_RENDER_BACKEND", "legacy")
    from docvortex.document.pdf import images

    monkeypatch.setenv("DOCVORTEX_PDF_RENDER_DPI", "100")
    monkeypatch.setenv("DOCVORTEX_PDF_AUTO_UPSCALE", "off")
    monkeypatch.setenv("DOCVORTEX_PDF_MAX_UPSCALE_DPI", "220")
    executor = object()
    submitted = []

    def submit(pool, worker, payload, dpi, start, end, prepared, auto_upscale, max_upscale_dpi):
        """返回独立完成的 Future，记录实际传入的 worker 和切片索引。"""
        assert (dpi, auto_upscale, max_upscale_dpi) == (100, False, None)
        assert pool is executor and worker is images._load_visual_crops_worker
        submitted.append((start, prepared))
        future = Future()
        future.set_result([[(0, f"page-{start}")]])
        return future

    monkeypatch.setattr(images, "_get_render_process_plan", lambda *args: (2, [(1, 1), (0, 0)]))
    monkeypatch.setattr(images, "_get_pdf_render_executor", lambda: executor)
    monkeypatch.setattr(images, "_submit_pdf_render_task", submit)
    recycle = Mock()
    monkeypatch.setattr(images, "_recycle_pdf_render_executor", recycle)
    prepared = [[{"bbox": [0, 0, 1, 1]}], []]
    for _ in range(2):
        assert images._load_visual_crops_from_pdf_bytes_range(b"pdf", prepared, 0, 1, 1, 2) == [
            [(0, "page-0")],
            [(0, "page-1")],
        ]
    assert submitted == [(1, [[]]), (0, [prepared[0]])] * 2
    recycle.assert_not_called()
