"""嵌入字体短批次的完整几何、预算和原生调用回归。"""

from dataclasses import asdict

from lxml import etree
import pytest

from _native_nonpdf_golden import nonpdf_golden
from _ofd_test_utils import build_ofd_package, page_xml
from docvortex._compute_backend import get_native
from docvortex.analyzers.native.ofd import text
from docvortex.analyzers.native.ofd.geometry import Affine
from docvortex.analyzers.native.ofd.models import FontResource, ResourceRegistry
from docvortex.analyzers.native.ofd.package import OfdPackage
from test_native_ofd_text_geometry import _exact, _historical_line_fields


@pytest.mark.parametrize("embedded", [False, True])
@pytest.mark.parametrize("count", [7, 8, 16, 24, 31, 32, 33, 63, 64, 65, 255, 256, 257])
def test_dispatch_keeps_complete_glyphs_and_independent_budgets(embedded: bool, count: int) -> None:
    """所有长度统一使用原生批次，字形、坐标、类型、样式及全部预算保持一致。"""
    content = (
        f'<TextObject ID="1" Boundary="0 0 1000 20" Font="1" Size="3"><TextCode X="1" Y="5" DeltaX="g {count - 1} 0.7">'
        + "中" * count
        + '</TextCode><CGTransform CodePosition="1" CodeCount="3"><Glyphs>2 3</Glyphs></CGTransform></TextObject>'
    ).encode()
    font = FontResource(1, "Fixture", "Fixture", "missing.ttf" if embedded else None)
    native = get_native()
    before = native.ofd_glyph_geometry_stats()
    with OfdPackage(build_ofd_package([("Pages/Page_0/Content.xml", page_xml(""))])) as package:
        budget = text.OfdTextBudget()
        metrics = text.FontMetricResolver(package)
        lines = text.build_text_lines(
            etree.fromstring(content),
            parent_transform=Affine(),
            parent_clip=(0.0, 0.0, 1000.0, 20.0),
            resources=ResourceRegistry(fonts={1: font}),
            package=package,
            font_metrics=metrics,
            budget=budget,
            paint_order=2,
            layer_type="Body",
            template_id=3,
        )
        actual = ([_historical_line_fields(line) for line in lines], asdict(budget))
        metrics.close()
    after = native.ofd_glyph_geometry_stats()
    assert _exact(actual) == _exact(nonpdf_golden()["glyphs"][str(count)])
    assert after[1] - before[1] == count
