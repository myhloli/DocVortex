"""原生 PDF 的 NUL ToUnicode 回退：字体资源身份、原几何与两条读取路径。"""

import hashlib
import json
from io import BytesIO
from pathlib import Path
from unittest.mock import patch

import pytest
from pypdf import PdfWriter
from pypdf.generic import ArrayObject, DecodedStreamObject, DictionaryObject, NameObject, NumberObject

from docvortex.document.pdf import PDFDocument


def test_original_embedded_biomni_fonts_recover_both_symbols() -> None:
    """保留原件嵌入字体及损坏 CMap，在独立的合成页面中锁定两个真实错误。"""
    root = Path(__file__).parents[1]
    provenance = json.loads((root / "tests/fixtures/pdf_unicode_fallback_source.json").read_text(encoding="utf-8"))
    data = (root / provenance["fixture"]).read_bytes()
    assert hashlib.sha256(data).hexdigest() == provenance["fixture_sha256"]
    with PDFDocument(data) as document:
        for index, item in enumerate(provenance["pages"]):
            with patch.object(document, "_resolve_page_unicode", return_value={}):
                original = "".join(char["char"] for char in document[index].get_chars())
            assert "\0" in original
            assert "".join(char["char"] for char in document[index].get_chars()) == item["expected"]
            assert "".join(char["char"] for char in document[index].get_snapshot().text_geometry.chars) == item["expected"]


def _stream(data: bytes) -> DecodedStreamObject:
    """构造独立流对象，不依赖外部 PDF 文件或字体下载。"""
    stream = DecodedStreamObject()
    stream.set_data(data)
    return stream


def _font(writer: PdfWriter, mapping: bytes, names: tuple[str, ...] = ("beta", "similar", "greaterequal")):
    """让同名 Type1 字体具有明确的原字符码、glyph name 和故意损坏的 ToUnicode。"""
    cmap = b"begincmap\n1 begincodespacerange\n<00><FF>\nendcodespacerange\n" + mapping + b"\nendcmap"
    return writer._add_object(
        DictionaryObject(
            {
                NameObject("/Type"): NameObject("/Font"),
                NameObject("/Subtype"): NameObject("/Type1"),
                NameObject("/BaseFont"): NameObject("/Symbol"),
                NameObject("/Encoding"): DictionaryObject(
                    {
                        NameObject("/Differences"): ArrayObject(
                            [NumberObject(33), *(NameObject("/" + name) for name in names)]
                        ),
                    }
                ),
                NameObject("/FirstChar"): NumberObject(33),
                NameObject("/LastChar"): NumberObject(32 + len(names)),
                NameObject("/Widths"): ArrayObject([NumberObject(600) for _ in names]),
                NameObject("/ToUnicode"): writer._add_object(_stream(cmap)),
            }
        )
    )


def _pdf(
    mapping: bytes = b"2 beginbfrange\n<21><21><0000>\n<23><23><0000>\nendbfrange",
    *,
    names: tuple[str, ...] = ("beta", "similar", "greaterequal"),
    codes: bytes = b"2321",
    rotation: int = 0,
) -> bytes:
    """复现 Biomni 两个单字节 NUL 映射，正文内容与字体名称不参与修复判断。"""
    writer = PdfWriter()
    page = writer.add_blank_page(width=300, height=200)
    page[NameObject("/Resources")] = DictionaryObject(
        {
            NameObject("/Font"): DictionaryObject({NameObject("/F1"): _font(writer, mapping, names)}),
        }
    )
    page[NameObject("/Contents")] = writer._add_object(_stream(b"BT /F1 14 Tf 1 0 0 1 30 120 Tm <" + codes + b"> Tj ET"))
    page.rotate(rotation)
    output = BytesIO()
    writer.write(output)
    return output.getvalue()


@pytest.mark.parametrize("snapshot", [False, True])
def test_null_tounicode_recovers_named_symbols(snapshot: bool) -> None:
    """普通字符和紧凑快照都恢复 ≥、β，且修复不写回源 PDF。"""
    source = _pdf()
    with PDFDocument(source) as document:
        chars = document[0].get_snapshot().text_geometry.chars if snapshot else document[0].get_chars()
        assert "".join(char["char"] for char in chars) == "≥β"
        assert [char["source_indices"] for char in chars] == [(0,), (1,)]
        assert document.bytes == source


@pytest.mark.parametrize("rotation", [0, 90, 180, 270])
def test_fallback_keeps_geometry_and_source_members(rotation: int) -> None:
    """独立改变页面旋转，恢复后只有字符和原 Unicode 值变化，未移动或复制源成员。"""
    source = _pdf(rotation=rotation)
    with PDFDocument(source) as document:
        with patch.object(document, "_resolve_page_unicode", return_value={}):
            original = document[0].get_chars_with_geometry()
        repaired = document[0].get_chars_with_geometry()
        snapshot = document[0].get_snapshot().text_geometry
    assert json.dumps(repaired.chars, default=list, sort_keys=True) == json.dumps(snapshot.chars, default=list, sort_keys=True)
    assert repaired.tight_bboxes == original.tight_bboxes
    assert repaired.origins == original.origins
    assert repaired.loose_bboxes == original.loose_bboxes
    for before, after in zip(original.chars, repaired.chars, strict=True):
        assert before["char"] == "\0"
        assert after["char"] in "≥β"
        for key in set(before) - {"char", "raw_code"}:
            assert list(before[key]) == list(after[key]) if key == "bbox" else before[key] == after[key]


@pytest.mark.parametrize(
    "mapping",
    [
        b"2 beginbfchar\n<21><0000>\n<23><0000>\nendbfchar",
        b"1 beginbfrange\n<21><23>[<0000><0042><0000>]\nendbfrange",
        b"% 9 beginbfchar <21><0058> endbfchar\n2 beginbfchar\n<21> <00 00> % <23><0058>\n<23><0000>\nendbfchar",
    ],
)
def test_cmap_syntax_does_not_change_font_identity(mapping: bytes) -> None:
    """字符、范围数组、空白和注释三类合法写法均按原始字符码恢复。"""
    with PDFDocument(_pdf(mapping)) as document:
        assert "".join(char["char"] for char in document[0].get_chars()) == "≥β"


@pytest.mark.parametrize(
    ("mapping", "names", "expected"),
    [
        (b"2 beginbfchar <21><0058> <23><2265> endbfchar", ("beta", "similar", "greaterequal"), "≥X"),
        (b"2 beginbfchar <21><0000> <23><2265> endbfchar", ("notARealGlyph", "similar", "greaterequal"), "≥\0"),
        (b"2 beginbfchar <21><0000> <23><2265> endbfchar", ("f_f_i", "similar", "greaterequal"), "≥\0"),
        (b"2 beginbfchar <21><0002> <23><2265> endbfchar", ("beta", "similar", "greaterequal"), "≥\x02"),
        (b"2 beginbfchar <21><0000> <23><2265> endbfchar", ("uniE123", "similar", "greaterequal"), "≥\0"),
        (b"2 beginbfchar <21><0000> <23><2265> endbfchar", ("uniFFFD", "similar", "greaterequal"), "≥\0"),
    ],
)
def test_valid_control_and_unknown_mappings_are_preserved(mapping: bytes, names: tuple[str, ...], expected: str) -> None:
    """有效 ToUnicode 优先；U+0002、未知名称、私用字和多字符 ligature 均不扩大修复。"""
    with PDFDocument(_pdf(mapping, names=names)) as document:
        assert "".join(char["char"] for char in document[0].get_chars()) == expected
        assert "".join(char["char"] for char in document[0].get_snapshot().text_geometry.chars) == expected


def test_normal_page_never_reads_font_resources() -> None:
    """正常页面不创建 pypdf reader，保持普通字符和紧凑快照的快速路径。"""
    with PDFDocument(_pdf(b"2 beginbfchar <21><03b2> <23><2265> endbfchar")) as document:
        with patch.object(document, "_get_form_resource_page", side_effect=AssertionError("unnecessary resources")):
            assert "".join(char["char"] for char in document[0].get_chars()) == "≥β"
            assert "".join(char["char"] for char in document[0].get_snapshot().text_geometry.chars) == "≥β"
        assert not document._unicode_fallbacks


def test_recovery_is_cached_without_handles_and_close_keeps_snapshot() -> None:
    """跨普通读取与快照复用整数映射，关闭文档清理缓存后快照仍完整。"""
    with PDFDocument(_pdf()) as document:
        with patch.object(document, "_get_form_resource_page", wraps=document._get_form_resource_page) as read:
            document[0].get_chars()
            snapshot = document[0].get_snapshot()
            assert read.call_count == 1
        assert document._unicode_fallbacks == {0: {0: ord("≥"), 1: ord("β")}}
    assert not document._unicode_fallbacks
    assert "".join(char["char"] for char in snapshot.text_geometry.chars) == "≥β"


@pytest.mark.parametrize("form", [False, True])
def test_same_name_and_shared_cmap_keep_per_font_differences(form: bool) -> None:
    """同名字体甚至共享 ToUnicode 时仍按各自 Differences 恢复，覆盖 Form 内资源同名遮蔽。"""
    writer = PdfWriter()
    page = writer.add_blank_page(width=300, height=200)
    first = _font(writer, b"1 beginbfchar <21><0000> endbfchar", ("beta",))
    second = _font(writer, b"1 beginbfchar <21><0000> endbfchar", ("greaterequal",))
    second.get_object()[NameObject("/ToUnicode")] = first.get_object().raw_get("/ToUnicode")
    fonts = DictionaryObject({NameObject("/F1"): first, NameObject("/F2"): second})
    resources = DictionaryObject({NameObject("/Font"): fonts})
    if form:
        child = _stream(b"BT /F1 14 Tf 1 0 0 1 0 0 Tm <21> Tj ET")
        child.update(
            {
                NameObject("/Type"): NameObject("/XObject"),
                NameObject("/Subtype"): NameObject("/Form"),
                NameObject("/BBox"): ArrayObject([NumberObject(v) for v in [0, -10, 30, 30]]),
                NameObject("/Resources"): DictionaryObject(
                    {NameObject("/Font"): DictionaryObject({NameObject("/F1"): second})}
                ),
            }
        )
        # 两级 Form 都复用相同资源名，内容流 q/Q 和 cm 决定实例位置。
        parent = _stream(b"/Child Do")
        parent.update(
            {
                NameObject("/Type"): NameObject("/XObject"),
                NameObject("/Subtype"): NameObject("/Form"),
                NameObject("/BBox"): child["/BBox"],
                NameObject("/Resources"): DictionaryObject(
                    {NameObject("/XObject"): DictionaryObject({NameObject("/Child"): writer._add_object(child)})}
                ),
            }
        )
        resources[NameObject("/XObject")] = DictionaryObject({NameObject("/Form"): writer._add_object(parent)})
        content = b"BT /F1 14 Tf 1 0 0 1 30 120 Tm <21> Tj ET q 1 0 0 1 38.4 120 cm /Form Do Q"
    else:
        content = b"BT /F1 14 Tf 1 0 0 1 30 120 Tm <21> Tj /F2 14 Tf <21> Tj ET"
    page[NameObject("/Resources")] = resources
    page[NameObject("/Contents")] = writer._add_object(_stream(content))
    output = BytesIO()
    writer.write(output)
    source = output.getvalue()
    with PDFDocument(source) as document:
        chars = document[0].get_chars()
        assert "".join("".join(char["char"] for char in chars).split()) == "β≥"
        assert "".join("".join(char["char"] for char in document[0].get_snapshot().text_geometry.chars).split()) == "β≥"
        assert document.bytes == source
        # 原 reader 字典仍共享损坏的流；临时视图的修复没有污染其它消费者。
        original_fonts = document._get_form_resource_page(0)["/Resources"]["/Font"]
        assert b"<0000>" in original_fonts["/F1"]["/ToUnicode"].get_data()
        assert b"<0000>" in original_fonts["/F2"]["/ToUnicode"].get_data()


def test_unsupported_cmap_keeps_original_text() -> None:
    """无法完整解释的继承 CMap 保持未恢复，不丢字也不覆盖原提取器结果。"""
    mapping = b"/UnresolvedParent usecmap\n2 beginbfchar <21><0000> <23><0000> endbfchar"
    with PDFDocument(_pdf(mapping)) as document:
        assert "".join(char["char"] for char in document[0].get_chars()) == "\0\0"


@pytest.mark.parametrize("snapshot", [False, True])
def test_invalid_recovery_contract_propagates(snapshot: bool) -> None:
    """绑定层拒绝越界或改写正常位置的恢复结果，程序错误不能伪装成识别失败。"""
    with PDFDocument(_pdf()) as document:
        with patch.object(document, "_resolve_page_unicode", return_value={999: ord("β")}):
            with pytest.raises(ValueError, match="Unicode fallback"):
                document[0].get_snapshot() if snapshot else document[0].get_chars()


def _symbol_truetype(
    mac_cmap: bool,
    *,
    keep_names: bool = True,
    glyph_names=("Omega", "multiply", "divide", "greaterequal"),
    first_code: int = 0x21,
    windows_cmap=None,
    windows_encoding: int = 0,
) -> bytes:
    """构造可独立指定字形名、post 格式和平台 cmap 的嵌入字体。"""
    from fontTools.fontBuilder import FontBuilder
    from fontTools.pens.ttGlyphPen import TTGlyphPen
    from fontTools.ttLib.tables._c_m_a_p import CmapSubtable

    names = [".notdef", *glyph_names]
    builder = FontBuilder(1000, isTTF=True)
    builder.setupGlyphOrder(names)
    builder.setupCharacterMap(dict(enumerate(glyph_names, start=0x21)))
    pen = TTGlyphPen(None)
    pen.moveTo((20, 0))
    pen.lineTo((540, 0))
    pen.lineTo((280, 700))
    pen.closePath()
    outline = pen.glyph()
    builder.setupGlyf({name: outline for name in names})
    builder.setupHorizontalMetrics({name: (600, 0) for name in names})
    builder.setupHorizontalHeader(ascent=800, descent=-200)
    builder.setupNameTable({"familyName": "SymbolMT", "styleName": "Regular"})
    builder.setupOS2()
    builder.setupPost(keepGlyphNames=keep_names)
    cmap = CmapSubtable.newSubtable(4)
    cmap.platformID, cmap.platEncID = (1, 0) if mac_cmap else (3, 0)
    cmap.language = 0
    cmap.cmap = dict(enumerate(glyph_names, start=first_code if mac_cmap else 0xF000 | first_code))
    builder.font["cmap"].tables = [cmap]
    if windows_cmap is not None:
        windows = CmapSubtable.newSubtable(4)
        windows.platformID, windows.platEncID, windows.language = 3, windows_encoding, 0
        windows.cmap = windows_cmap
        builder.font["cmap"].tables.append(windows)
    output = BytesIO()
    builder.save(output)
    return output.getvalue()


def _symbol_pdf(
    font_name: str, subtype: str, destinations: list[int], *, embedded: bytes | None = None, encoding=None, first_code: int = 33
) -> bytes:
    """构造显式单字节或 CID 字体，声明非符号 Flags 以覆盖仅靠字体名识别的路径。"""
    writer = PdfWriter()
    page = writer.add_blank_page(width=300, height=150)
    composite = subtype == "/Type0"
    width = 2 if composite else 1
    if composite:
        first_code = 1
    sources = [i.to_bytes(width, "big").hex() for i in range(first_code, first_code + len(destinations))]
    entries = "\n".join(f"<{code}><{cp:04x}>" for code, cp in zip(sources, destinations, strict=True))
    cmap = (
        f"begincmap\n1 begincodespacerange <{'00' * width}><{'ff' * width}> endcodespacerange\n"
        f"{len(sources)} beginbfchar\n{entries}\nendbfchar\nendcmap"
    )
    name = NameObject("/" + font_name)
    descriptor = DictionaryObject(
        {
            NameObject("/Type"): NameObject("/FontDescriptor"),
            NameObject("/FontName"): name,
            NameObject("/Flags"): NumberObject(32),
            NameObject("/Ascent"): NumberObject(800),
            NameObject("/Descent"): NumberObject(-200),
            NameObject("/FontBBox"): ArrayObject([NumberObject(n) for n in (0, -200, 600, 800)]),
        }
    )
    if embedded is not None:
        descriptor[NameObject("/FontFile2")] = writer._add_object(_stream(embedded))
    font = DictionaryObject(
        {
            NameObject("/Type"): NameObject("/Font"),
            NameObject("/BaseFont"): name,
            NameObject("/Subtype"): NameObject(subtype),
            NameObject("/ToUnicode"): writer._add_object(_stream(cmap.encode())),
        }
    )
    if composite:
        from pypdf.generic import TextStringObject

        descendant = DictionaryObject(
            {
                NameObject("/Type"): NameObject("/Font"),
                NameObject("/Subtype"): NameObject("/CIDFontType2"),
                NameObject("/BaseFont"): name,
                NameObject("/FontDescriptor"): writer._add_object(descriptor),
                NameObject("/CIDSystemInfo"): DictionaryObject(
                    {
                        NameObject("/Registry"): TextStringObject("Adobe"),
                        NameObject("/Ordering"): TextStringObject("Identity"),
                        NameObject("/Supplement"): NumberObject(0),
                    }
                ),
            }
        )
        font[NameObject("/DescendantFonts")] = ArrayObject([writer._add_object(descendant)])
        font[NameObject("/Encoding")] = NameObject("/Identity-H")
    else:
        if encoding is not None:
            font[NameObject("/Encoding")] = encoding
        font[NameObject("/FontDescriptor")] = writer._add_object(descriptor)
        font[NameObject("/FirstChar")] = NumberObject(first_code)
        font[NameObject("/LastChar")] = NumberObject(first_code + len(sources) - 1)
        font[NameObject("/Widths")] = ArrayObject([NumberObject(600) for _ in sources])
    page[NameObject("/Resources")] = DictionaryObject(
        {NameObject("/Font"): DictionaryObject({NameObject("/F1"): writer._add_object(font)})}
    )
    content = f"BT /F1 14 Tf 1 0 0 1 20 80 Tm <{''.join(sources)}> Tj ET"
    page[NameObject("/Contents")] = writer._add_object(_stream(content.encode()))
    out = BytesIO()
    writer.write(out)
    return out.getvalue()


@pytest.mark.parametrize("mac_cmap", [True, False])
@pytest.mark.parametrize(
    "font,expected", [("ABCDEF+SymbolMT", "Ω×÷≥Ω\ue000"), ("Example", "W×÷³\uf057\ue000"), ("OpenSymbol", "W×÷³\uf057\ue000")]
)
def test_post2_symbol_glyphs_preserve_correct_mappings_and_marker(font, expected, mac_cmap):
    """高位字节仅凭真实字形修复；混合页面同时保留乘除号、已占私用码和源索引。"""
    source = _symbol_pdf(font, "/TrueType", [0x57, 0xD7, 0xF7, 0xB3, 0xF057, 0xE000], embedded=_symbol_truetype(mac_cmap))
    with PDFDocument(source) as pdf:
        with patch.object(pdf, "_resolve_page_unicode", return_value={}):
            assert "".join(c["char"] for c in pdf[0].get_chars()) == "W×÷³\uf057\ue000"
        for chars in [pdf[0].get_chars(), pdf[0].get_snapshot().text_geometry.chars]:
            assert "".join(c["char"] for c in chars) == expected
            assert [c["source_indices"] for c in chars] == [(i,) for i in range(6)]


@pytest.mark.parametrize(
    "embedded", [None, b"bad sfnt", _symbol_truetype(True, keep_names=False)], ids=["missing", "invalid", "no-glyph-names"]
)
@pytest.mark.parametrize("first,expected", [(0x57, "W"), (0xF057, "Ω")])
def test_symbol_without_glyph_proof_only_recovers_pua(embedded, first, expected):
    """没有 post 字形证据时保留普通字符，只恢复标准私用槽位。"""
    source = _symbol_pdf("SymbolMT", "/TrueType", [first, 0xB3, 0xD7, 0xF7, 0x35, 0x40, 0xF077], embedded=embedded)
    with PDFDocument(source) as pdf:
        for chars in (pdf[0].get_chars(), pdf[0].get_snapshot().text_geometry.chars):
            assert "".join(c["char"] for c in chars) == expected + "³×÷5@ω"


@pytest.mark.parametrize("destination", [0x57, 0xF057])
def test_symbol_winansi_preserves_tounicode(destination: int) -> None:
    """显式 WinAnsiEncoding 的 57 槽保留原有字母或私用码。"""
    source = _symbol_pdf("SymbolMT", "/TrueType", [destination], encoding=NameObject("/WinAnsiEncoding"), first_code=0x57)
    with PDFDocument(source) as pdf:
        for chars in (pdf[0].get_chars(), pdf[0].get_snapshot().text_geometry.chars):
            assert [c["char"] for c in chars] == [chr(destination)]


@pytest.mark.parametrize(
    "code,glyph_names,windows_encoding,windows_cmap,destination",
    [
        (0x21, ("Omega", "multiply"), 0, {0xF021: "multiply"}, 0xD7),
        (0x57, ("Omega", "W"), 1, {0x57: "W"}, 0x57),
        (0x21, ("multiply", "divide"), 0, {0xF021: "divide"}, 0xF057),
    ],
)
def test_disagreeing_symbol_cmaps_preserve_original_character(code, glyph_names, windows_encoding, windows_cmap, destination):
    """Mac 与 Windows 的符号或 Unicode 子表冲突时保留原映射，包括私用码。"""
    embedded = _symbol_truetype(
        True, glyph_names=glyph_names, first_code=code, windows_encoding=windows_encoding, windows_cmap=windows_cmap
    )
    source = _symbol_pdf("SymbolMT", "/TrueType", [destination], embedded=embedded, first_code=code)
    with PDFDocument(source) as pdf:
        for chars in (pdf[0].get_chars(), pdf[0].get_snapshot().text_geometry.chars):
            assert [c["char"] for c in chars] == [chr(destination)]


def test_symbol_greek_aliases_use_letter_codepoints() -> None:
    """嵌入字体的 Omega、Delta、mu 均恢复为希腊字母码位。"""
    embedded = _symbol_truetype(True, glyph_names=("Omega", "Delta", "mu"))
    source = _symbol_pdf("SymbolMT", "/TrueType", [0x57, 0x44, 0x6D], embedded=embedded)
    with PDFDocument(source) as pdf:
        for chars in (pdf[0].get_chars(), pdf[0].get_snapshot().text_geometry.chars):
            assert "".join(c["char"] for c in chars) == "ΩΔμ"


def test_type1_differences_prevent_direct_pua_repair() -> None:
    """Type1 显式指定乘号时，不凭字体名将私用码猜成 Ω。"""
    source = _pdf(b"1 beginbfchar <21><F057> endbfchar", names=("multiply",), codes=b"21")
    with PDFDocument(source) as pdf:
        for chars in (pdf[0].get_chars(), pdf[0].get_snapshot().text_geometry.chars):
            assert [c["char"] for c in chars] == ["\uf057"]


def test_explicit_symbol_encoding_precedes_embedded_cmap() -> None:
    """显式重编码保留乘号和字母，其余槽位也不能用原字体 cmap 推断。"""
    encoding = DictionaryObject({
        NameObject("/Differences"): ArrayObject([NumberObject(33), NameObject("/multiply"), NameObject("/W")]),
    })
    source = _symbol_pdf("SymbolMT", "/TrueType", [0xD7, 0x57, 0xB3, 0x57], embedded=_symbol_truetype(True), encoding=encoding)
    with PDFDocument(source) as pdf:
        for chars in (pdf[0].get_chars(), pdf[0].get_snapshot().text_geometry.chars):
            assert "".join(c["char"] for c in chars) == "×W³W"


def test_verified_symbol_glyphs_override_duplicate_private_use_destinations() -> None:
    """两个原码共用一个私用码时，按各自的嵌入字形恢复。"""
    source = _symbol_pdf("SymbolMT", "/TrueType", [0xF057, 0xF057], embedded=_symbol_truetype(True))
    with PDFDocument(source) as pdf:
        for chars in (pdf[0].get_chars(), pdf[0].get_snapshot().text_geometry.chars):
            assert "".join(c["char"] for c in chars) == "Ω×"


@pytest.mark.parametrize("subtype", ["/Type1", "/TrueType", "/Type0"])
@pytest.mark.parametrize("font,expected", [("SymbolMT", "Ω"), ("OpenSymbol", "\uf057")])
def test_symbol_private_use_with_and_without_reader(subtype, font, expected):
    """三类字体均可直接检查私用槽位，无 post 2.0 字形证据时不克隆页面。"""
    from contextlib import closing
    import pypdfium2 as pdfium

    from docvortex.document.pdf.unicode_fallback import recover_page_unicode

    embedded = _symbol_truetype(True, keep_names=subtype == "/Type0") if subtype != "/Type1" else None
    source = _symbol_pdf(font, subtype, [0xF057], embedded=embedded)
    with pdfium.PdfDocument(source) as pdf, closing(pdf[0]) as page, closing(page.get_textpage()) as tp:
        assert recover_page_unicode(tp, [-1, 0, 1000], None, {}) == ({0: ord("Ω")} if font == "SymbolMT" else {})
    with PDFDocument(source) as pdf, patch("pypdf.PdfWriter", wraps=PdfWriter) as writer:
        assert "".join(c["char"] for c in pdf[0].get_chars()) == expected
        assert "".join(c["char"] for c in pdf[0].get_snapshot().text_geometry.chars) == expected
        writer.assert_not_called()


def test_unrelated_icon_font_never_reads_font_resources() -> None:
    """无符号标记的图标字体保留私用码，两种读取入口均无需读取字体资源。"""
    source = _symbol_pdf("FontAwesome", "/TrueType", [0xF025])
    with PDFDocument(source) as pdf, patch.object(pdf, "_get_form_resource_page") as read:
        assert [c["char"] for c in pdf[0].get_chars()] == ["\uf025"]
        assert [c["char"] for c in pdf[0].get_snapshot().text_geometry.chars] == ["\uf025"]
        read.assert_not_called()


def test_ordinary_ascii_never_reads_font_resources() -> None:
    """非符号字体的 ASCII 和合法高位字符直接通过 Rust 快速路径。"""
    source = _symbol_pdf("Helvetica", "/TrueType", [0x57, 0x35, 0xD7, 0xF7])
    with PDFDocument(source) as pdf, patch.object(pdf, "_get_form_resource_page") as read:
        assert "".join(c["char"] for c in pdf[0].get_chars()) == "W5×÷"
        assert "".join(c["char"] for c in pdf[0].get_snapshot().text_geometry.chars) == "W5×÷"
        read.assert_not_called()


def test_probe_skips_occupied_markers_and_keeps_direct_repairs_on_failure() -> None:
    """同页已占用的私用码不能成为探测标记，探测失败也应保留独立恢复的符号。"""
    from docvortex.document.pdf import unicode_fallback

    source = _symbol_pdf("SymbolMT", "/TrueType", [0x57, 0xF057, 0xE000], embedded=_symbol_truetype(True))
    with (
        PDFDocument(source) as pdf,
        patch.object(unicode_fallback, "_utf16_cmap", wraps=unicode_fallback._utf16_cmap) as encode,
    ):
        assert "".join(c["char"] for c in pdf[0].get_chars()) == "Ω×\ue000"
        mapping, _ = encode.call_args.args
        assert mapping[33] != bytes.fromhex("e000")
    with PDFDocument(source) as pdf, patch("pypdf.PdfWriter.write", side_effect=ValueError("failed probe")):
        assert "".join(c["char"] for c in pdf[0].get_chars()) == "WΩ\ue000"
