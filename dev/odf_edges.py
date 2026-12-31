"""把表格重复、跨度与扩展预算放回 ODT、ODS 包，从原生模型及公开入口对照。"""

from contextlib import nullcontext
from io import BytesIO
from pathlib import Path
import os
import sys
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from odf_documents import PREFIX, TYPES, build_odf_package, logger, ref
from docvortex.analyzers.native.office.odf import table


def row(content, repeat=1):
    """构造带行重复的表格行。"""
    return f'<table:table-row table:number-rows-repeated="{repeat}">{content}</table:table-row>'


def cell(content="x", repeat=1, w=1, h=1):
    """保留明确的重复列、合并跨度与空单元格。"""
    return f'<table:table-cell table:number-columns-repeated="{repeat}" table:number-columns-spanned="{w}" table:number-rows-spanned="{h}"><text:p>{content}</text:p></table:table-cell>'


def boundaries():
    """分别复验预算临界两侧、跨表累加、覆盖占位和尾部大段空白。"""
    yield "filler", [row("".join(map(cell, "abcd")) + cell("", 16380)) + row(cell("", 16384), 1048574)], {}
    yield "space", [row(cell('甲<text:s text:c="' + "9" * 100000 + '"/>乙'))], {}
    yield "oversize", [row(cell(), "9" * 100000)], {}
    yield (
        "wide",
        [row(cell("A", w=3) + '<table:covered-table-cell table:number-columns-repeated="2"/>' + cell("B"))],
        {},
    )
    for n in [1, 2]:
        for slots in [3, 4, 7, 8]:
            yield f"grid-{n}-{slots}", [row(cell(repeat=2), 2)] * n, dict(MAX_GRID_SLOTS=slots)
            yield f"span-{n}-{slots}", [row(cell(w=2, h=2))] * n, dict(MAX_GRID_SLOTS=slots)
        for value in ["abc", "汉", "&amp;"]:
            for count in [2, 3, 5, 6, 9, 10]:
                yield (
                    f"text-{value}-{n}-{count}",
                    [row(cell(value, 2))] * n,
                    dict(MAX_EXPANSION_TEXT_BYTES=count),
                )
    for n, template in enumerate(
        [
            row(cell("a", 2)) + row(cell("b", h=2)),
            row(cell("a", w=2) + cell("b", w=2)),
            row(cell("a", w=2, h=2) + "<table:covered-table-cell/>" + cell("b")) + row(cell("c")),
            row(cell("a")) + row(cell("", 2), 2) + row(cell("b")),
        ]
    ):
        for slots in [4, 6, 8]:
            yield f"extent-{n}-{slots}", [template], dict(MAX_GRID_SLOTS=slots)


def main():
    """独立冻结两端要接收的文档字节、参数、正常结果及资源错误。"""
    assert ref.dv.__version__ == "0.11.2"
    logger.remove()
    for name in ["MAX_GRID_SLOTS", "MAX_EXPANSION_TEXT_BYTES"]:
        ref.LIMITS["odf.table." + name] = (table, name, getattr(table, name))
    place = ref.OUT / "office-odf-edges"
    place.mkdir(parents=True, exist_ok=True)
    ref.SOURCES.mkdir(exist_ok=True)
    ref.observe(ref.api, "analyze")
    for ext in ["odt", "ods"]:
        cls = getattr(ref.models, ext.capitalize() + "Model")
        ref.observe(cls, "predict", ext)
        for label, contents, limits in boundaries():
            kind = TYPES[ext]
            body = "".join(f'<table:table table:name="S{i}">{v}</table:table>' for i, v in enumerate(contents))
            xml = PREFIX + f"<office:{kind}>{body}</office:{kind}></office:body></office:document-content>"
            data = build_odf_package(ext, xml)
            os.environ["NATIVE_FIXTURE"] = f"{ext}/boundaries-{label}"
            with patch.multiple(table, **limits) if limits else nullcontext():
                try:
                    cls().predict(BytesIO(data))
                except Exception as error:
                    if "resource limit exceeded" not in str(error).lower():
                        raise
                try:
                    ref.api.analyze(data, file_suffix=ext)
                except Exception as error:
                    if "resource limit exceeded" not in str(error).lower():
                        raise
    assert len(ref.CASES) == 272
    ref.save(place)


if __name__ == "__main__":
    main()
