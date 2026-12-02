"""从公开入口执行真实 Rust 规划，独立检查保护区域和 PDF 像素覆盖。"""

from io import BytesIO
import hashlib

from PIL import Image, ImageDraw, ImageFont
from pypdf import PdfReader
import pytest

from docvortex.document.image_pagination import ImagePaginationLimitError, ImagePaginationOptions, prepare_image_pdf
from docvortex.document.pdf import PDFDocument


def _document(*, dark: bool = False, diagram: bool = False) -> tuple[bytes, list[tuple[int, int]]]:
    """生成已知文字行和完整图形保护区，避免把待测切点作为真值。"""
    background, ink = ("#101010", "#eeeeee") if dark else ("white", "black")
    protected = []
    with Image.new("RGB", (240, 1400), background) as image, BytesIO() as stream:
        draw = ImageDraw.Draw(image)
        for top in range(24, 1380, 24):
            if diagram and 144 <= top <= 1100:
                continue
            for x in range(20, 215, 12):
                draw.rectangle((x, top, x + 5, top + 9), fill=ink)
            protected.append((top, top + 10))
        if diagram:
            draw.rectangle((20, 150, 220, 1100), outline=ink, width=3)
            draw.line((20, 150, 220, 1100), fill=ink, width=3)
            protected.append((150, 1101))
        image.save(stream, format="PNG")
        return stream.getvalue(), protected


@pytest.mark.parametrize("dark", [False, True])
def test_public_pipeline_preserves_lines_pixels_and_reasonable_pages(dark: bool) -> None:
    """浅底深字和深底浅字均从 Rust 得到不穿行的多页结果，解码图片完整拼回。"""
    source, protected = _document(dark=dark)
    result = prepare_image_pdf(source, pagination=ImagePaginationOptions())
    assert result.plan.status == "partitioned"
    assert 3 <= result.plan.page_count <= 6
    assert all(not top < cut < bottom for cut in result.plan.cuts[1:-1] for top, bottom in protected)
    digest = hashlib.sha256()
    for page in PdfReader(BytesIO(result.pdf_bytes)).pages:
        digest.update(page["/Resources"]["/XObject"]["/Image0"].get_object().get_data())
    assert digest.hexdigest() == result.plan.normalized_sha256
    assert any(item.code == "analysis_summary" for item in result.plan.diagnostics)


def test_tall_diagram_remains_whole_while_neighboring_text_can_paginate() -> None:
    """图形主体高于目标页高时保留完整对象，不为满足比例横切对角线。"""
    source, protected = _document(diagram=True)
    result = prepare_image_pdf(source, pagination=ImagePaginationOptions())
    assert result.plan.status == "partitioned_with_tall_regions"
    assert result.plan.page_count >= 2
    assert all(not top < cut < bottom for cut in result.plan.cuts[1:-1] for top, bottom in protected)
    assert any(item.code == "tall_region" for item in result.plan.diagnostics)


def test_factory_keeps_legacy_default_and_supports_explicit_partitioning() -> None:
    """既有工厂默认仍是一页，显式配置才切换到共享准备入口。"""
    source, _ = _document()
    with PDFDocument.from_image(source) as legacy, PDFDocument.from_image(source, pagination=ImagePaginationOptions()) as paged:
        assert legacy.page_count == 1
        assert paged.page_count > 1
    assert prepare_image_pdf(source).plan.pixel_encoding == "legacy_jpeg"
    assert prepare_image_pdf(source, pagination=ImagePaginationOptions(mode="none")).plan.pixel_encoding == "flate_rgb"


@pytest.mark.parametrize(
    "options",
    [
        ImagePaginationOptions(max_pages=1),
        ImagePaginationOptions(max_analysis_pixels=100),
        ImagePaginationOptions(max_search_edges=1),
    ],
)
def test_resource_budgets_raise_instead_of_claiming_no_safe_partition(options: ImagePaginationOptions) -> None:
    """搜索、分析或页数预算不足均明确失败，不能回退单页后伪装成算法无解。"""
    source, _ = _document()
    with pytest.raises(ImagePaginationLimitError):
        prepare_image_pdf(source, pagination=options)


def test_short_source_is_lossless_without_running_partitioning() -> None:
    """正常纵横比图片保留一页，新入口仍以无损图像对象封装。"""
    with Image.new("RGB", (240, 300), "#ab1432") as image, BytesIO() as stream:
        image.save(stream, format="PNG")
        result = prepare_image_pdf(stream.getvalue(), pagination=ImagePaginationOptions())
    assert result.plan.status == "not_needed"
    assert result.plan.cuts == (0, 300)
    assert not result.plan.diagnostics


def test_repeat_calls_have_identical_plan_and_pdf() -> None:
    """同一规范源与配置重复运行应产生相同计划身份及无时间戳 PDF。"""
    source, _ = _document()
    first = prepare_image_pdf(source, pagination=ImagePaginationOptions())
    second = prepare_image_pdf(source, pagination=ImagePaginationOptions())
    assert first.plan.sha256 == second.plan.sha256
    assert first.pdf_bytes == second.pdf_bytes


@pytest.mark.parametrize("merged", [False, True])
@pytest.mark.parametrize("gray", [False, True])
def test_table_row_diagnostics_pixels_and_merged_cells(merged: bool, gray: bool) -> None:
    """公开入口只在完整行组边界分页，边框像素不重复且实际切点有明确诊断。"""
    font = ImageFont.load_default(size=20)
    with Image.new("RGB", (800, 3000), "white") as image, BytesIO() as stream:
        draw = ImageDraw.Draw(image)
        ink = "#a2a9b1" if gray else "black"
        if gray:
            draw.rectangle((40, 100, 760, 200), fill="#eaecf0")
            draw.rectangle((40, 100, 220, 2900), fill="#eaecf0")
            draw.rectangle((780, 0, 799, 2999), fill="#f8f9fa")
        for x in (40, 220, 500, 760):
            draw.line((x, 100, x, 2900), fill=ink, width=2)
        for index, y in enumerate(range(100, 2901, 100)):
            left = 220 if merged and index % 3 and y != 2900 else 40
            draw.line((left, y, 760, y), fill=ink, width=2)
            if y < 2900:
                draw.text((250, y + 30), f"Row {index + 1:02d} complete cell", fill="black", font=font)
                if not merged or index % 3 == 0:
                    draw.text((65, y + 30), "Merged" if merged else f"ID {index + 1:02d}", fill="black", font=font)
        source_pixels = image.tobytes()
        image.save(stream, format="PNG")
        result = prepare_image_pdf(stream.getvalue(), pagination=ImagePaginationOptions())
    assert result.plan.status == "partitioned"
    assert result.plan.page_count >= 2
    boundaries = [item.source_y_range for item in result.plan.diagnostics if item.code == "table_row_boundary"]
    assert sorted(start for start, _ in boundaries) == list(result.plan.cuts[1:-1])
    assert all((start - 100) % (300 if merged else 100) == 0 and end == start + 2 for start, end in boundaries)
    recovered = b"".join(
        page["/Resources"]["/XObject"]["/Image0"].get_object().get_data()
        for page in PdfReader(BytesIO(result.pdf_bytes)).pages
    )
    assert recovered == source_pixels


@pytest.mark.parametrize("height, cap, expected_pages", [(440, 3400, 1), (452, 3400, 1), (440, 300, 2), (1000, 3400, 4)])
def test_soft_split_is_limited_to_over_tall_frames(height, cap, expected_pages):
    """正常尺寸卡片保全；超高框内只能从已复核的安静带中心切开，文字像素不穿缝。"""
    with Image.new("RGB", (160, height), "white") as image, BytesIO() as stream:
        draw = ImageDraw.Draw(image)
        draw.rectangle((17, 0, 143, height - 1), outline="black", width=2)
        for y in range(20, height - 20, 48):
            for x in range(32, 134, 12):
                draw.rectangle((x, y, x + 6, y + 8), fill="#555555")
        image.save(stream, format="PNG")
        result = prepare_image_pdf(stream.getvalue(), pagination=ImagePaginationOptions(max_page_height_px=cap))
    assert result.plan.page_count == expected_pages
    bands = [d.source_y_range for d in result.plan.diagnostics if d.code == "soft_split_in_tall_block"]
    assert len(bands) == expected_pages - 1
    for cut, (start, end) in zip(result.plan.cuts[1:-1], bands, strict=True):
        assert start < cut < end and end - start >= 8
        assert all(not (y <= cut < y + 9) for y in range(20, height - 20, 48))


def test_soft_search_preserves_flat_sky_inside_confirmed_illustration():
    """超高插图的平坦天空不能触发软切，独立图形区域的保护优先于页高。"""
    with Image.new("RGB", (240, 1260), "white") as image, BytesIO() as stream:
        draw = ImageDraw.Draw(image)
        for y in range(150, 990):
            color = (65, 150, 220) if 420 <= y < 660 else (45 + y % 110, 100 + y % 80, 60 + y % 100)
            draw.line((0, y, 239, y), fill=color)
        draw.text((15, 30), "Single illustration", fill="black")
        draw.text((15, 1020), "After illustration", fill="black")
        image.save(stream, format="PNG")
        result = prepare_image_pdf(stream.getvalue(), pagination=ImagePaginationOptions())
    assert result.plan.page_count >= 2
    assert all(not 150 < y < 990 for y in result.plan.cuts)


def test_absolute_cap_triggers_portrait_planning_and_reports_wide_landscape():
    """同一像素上限能触发非长宽比超限的竖图规划，横图和显式禁用仍保留整页。"""
    with Image.new("RGB", (240, 370), "white") as image, BytesIO() as stream:
        draw = ImageDraw.Draw(image)
        for y in range(10, 360, 20):
            draw.text((20, y), "Source text for the planner", fill="black")
        image.save(stream, format="PNG")
        source = stream.getvalue()
        capped = prepare_image_pdf(source, pagination=ImagePaginationOptions(max_page_height_px=150))
        assert capped.plan.status == "partitioned"
        assert max(b - a for a, b in zip(capped.plan.cuts, capped.plan.cuts[1:])) <= 150
        assert prepare_image_pdf(source, pagination=ImagePaginationOptions(max_page_height_px=None)).plan.status == "not_needed"
        with image.transpose(Image.Transpose.ROTATE_90) as landscape, BytesIO() as output:
            landscape.save(output, format="PNG")
            for mode, codes in [("auto", ["wide_aspect_not_paginated"]), ("none", [])]:
                result = prepare_image_pdf(output.getvalue(), pagination=ImagePaginationOptions(mode=mode, max_page_height_px=150))
                assert result.plan.status == "not_needed"
                assert [d.code for d in result.plan.diagnostics] == codes
