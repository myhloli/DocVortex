"""宽幅图片的分隔证据、无损切片和横向计划重放。"""

from contextlib import closing
from dataclasses import replace
from io import BytesIO
import json

import numpy as np
from PIL import Image, ImageDraw
from pypdf import PdfReader, PdfWriter
import pytest

from docvortex.document.image_pagination import (
    ImagePaginationOptions,
    ImagePaginationPlan,
    prepare_image_pdf,
    read_single_image_rgb,
    replay_image_pdf,
)
from docvortex.document.pdf_pagination import prepare_long_page_pdf


def _sheet(style: str = "solid", *, encoding: str = "PNG") -> bytes:
    """四个带内部双栏的折面，另生成共用插图、横向表格和不等距分隔等对照。"""
    with Image.new("RGB", (1280, 640), "#fff5de") as image, BytesIO() as data:
        draw = ImageDraw.Draw(image)
        for i in range(4):
            for y in range(40, 590, 19):
                for left in (18, 182):
                    draw.text((320 * i + left, y), f"Panel {i + 1}, row {y}", fill="black")
        if style != "blank":
            for x in (320, 640, 960):
                if style == "irregular" and x == 640:
                    x += 48
                if style == "dashed":
                    for y in range(0, 640, 20):
                        draw.line((x, y, x, y + 8), fill="black", width=2)
                else:
                    draw.line((x, 0, x, 639), fill="black", width=2)
        if style == "crossing":
            draw.ellipse((480, 190, 780, 490), fill="navy")
            draw.line((640, 0, 640, 639), fill="black", width=2)
        if style in {"table", "light_table"}:
            for y in range(20, 620, 24):
                draw.line((0, y, 1279, y), fill="#ccc" if style == "light_table" else "black")
        if style == "two_rows":
            draw.rectangle((0, 282, 1279, 357), fill="white")
        image.save(data, format=encoding)
        return data.getvalue()


@pytest.mark.parametrize("style", ["solid", "dashed"])
def test_horizontal_pixel_coverage_and_replay(style: str) -> None:
    """各面保持纵向朝向与源像素，回放不重新选点，面内双栏不会被拆开。"""
    source = _sheet(style)
    output = prepare_image_pdf(source, pagination=ImagePaginationOptions(dpi=72))
    plan = output.plan
    assert (plan.axis, plan.schema_version, plan.page_count) == ("x", 2, 4)
    assert plan.cuts == (0, 321, 641, 961, 1280)
    restored = ImagePaginationPlan.from_dict(json.loads(plan.to_json()))
    assert restored.sha256 == plan.sha256
    assert replay_image_pdf(source, plan=restored).pdf_bytes == output.pdf_bytes
    with Image.open(BytesIO(source)) as original, BytesIO(output.pdf_bytes) as stream:
        for page, (x0, y0, x1, y1) in zip(PdfReader(stream).pages, plan.source_rects, strict=True):
            assert (y0, y1) == (0, 640)
            assert (page.mediabox.width, page.mediabox.height) == (x1 - x0, 640)
            assert np.array_equal(np.asarray(page.images[0].image), np.asarray(original)[:, x0:x1])
    with pytest.raises(ValueError, match="schema"):
        replace(plan, schema_version=1)
    with pytest.raises(ValueError, match="cover"):
        replace(plan, cuts=(0, 320, 640))


@pytest.mark.parametrize("style", ["blank", "crossing", "table", "light_table", "irregular", "two_rows"])
def test_ambiguous_columns_stay_whole(style: str) -> None:
    """有普通栏缝、跨折主体、表格行或间距冲突时保持旧的单页计划身份。"""
    prepared = prepare_image_pdf(_sheet(style), pagination=ImagePaginationOptions())
    assert prepared.plan.cuts == (0, 640)
    assert "axis" not in prepared.plan.to_dict()


@pytest.mark.parametrize("options", [dict(max_analysis_pixels=1000), dict(max_pages=3), dict(mode="none")])
def test_wide_planning_limits(options: dict) -> None:
    """预算不足或显式禁用时不截取不完整的折面组。"""
    assert prepare_image_pdf(_sheet(), pagination=ImagePaginationOptions(**options)).plan.page_count == 1


def test_narrow_panels_are_not_paginated_twice() -> None:
    """窄折面达到纵向长图阈值时，预览 PDF 和重新选出的单页仍保持原样。"""
    with Image.new("RGB", (1400, 640), "white") as im, BytesIO() as data:
        draw = ImageDraw.Draw(im)
        for i in range(5):
            if i:
                draw.line((280 * i, 0, 280 * i, 639), fill="black", width=2)
            for y in range(10, 620, 20):
                draw.text((280 * i + 12, y), f"Document {i}, line {y}", fill="black")
        im.save(data, format="PNG")
        options = ImagePaginationOptions()
        output = prepare_image_pdf(data.getvalue(), pagination=options)
    assert output.plan.page_count == 5
    with PdfWriter() as writer, BytesIO() as single:
        writer.add_page(PdfReader(BytesIO(output.pdf_bytes)).pages[2])
        writer.write(single)
        for data in (single.getvalue(), output.pdf_bytes):
            assert prepare_long_page_pdf(data, pagination=options).pdf_bytes == data


@pytest.mark.parametrize("encoding", ["PNG", "JPEG"])
def test_verified_source_pixels(encoding: str) -> None:
    """仅完整无旋转的单页图可复用源坐标，限制在解码前检查。"""
    source = _sheet("blank", encoding=encoding)
    pdf = prepare_image_pdf(source, pagination=ImagePaginationOptions()).pdf_bytes
    limits = dict(min_width=1000, max_pixels=1_000_000)
    with Image.open(BytesIO(source)) as original, closing(read_single_image_rgb(pdf, **limits)) as restored:
        assert restored.size == original.size and restored.tobytes() == original.tobytes()
    assert read_single_image_rgb(pdf, min_width=1300, max_pixels=1_000_000) is None
    assert read_single_image_rgb(pdf, min_width=1000, max_pixels=100) is None
    with PdfWriter() as writer, BytesIO() as rotated:
        writer.add_page(PdfReader(BytesIO(pdf)).pages[0].rotate(90))
        writer.write(rotated)
        assert read_single_image_rgb(rotated.getvalue(), **limits) is None
    split = prepare_image_pdf(_sheet(), pagination=ImagePaginationOptions()).pdf_bytes
    assert read_single_image_rgb(split, **limits) is None
