"""在有界内容流中按视觉纵向位置分配绘制指令，共享原字体、图像与字形编码。"""

from __future__ import annotations

import base64
from bisect import bisect_left, bisect_right
from collections import defaultdict
from contextlib import closing
from dataclasses import dataclass, field, replace
from io import BytesIO
from itertools import chain
import math
import zlib

from pypdf import PdfWriter
from pypdf.errors import PdfReadError
from pypdf.generic import ContentStream, DictionaryObject, NameObject, NullObject, NumberObject, RectangleObject, StreamObject

from ._single_image_pdf import _NotApplicable, _bounded_stream, _entry, _inflate
from .image_pagination import ImagePaginationLimitError
from .pdf.native_coordinates import _multiply_pdf_matrices as _compose, _normalize_pdf_page_bbox

_IDENTITY = (1, 0, 0, 1, 0, 0)
_MAX_STREAM = 64 * 1024 * 1024
_MAX_OPS = 100_000
_MAX_STREAM_COUNT = 1024
_MAX_GLYPH_STREAMS = 32_768
_MAX_SLICE_BYTES = 256 * 1024 * 1024
_SHOW = {b"Tj", b"TJ", b"'", b'"'}
_PATH = {b"m", b"l", b"c", b"v", b"y", b"h", b"re"}
_PAINT = {b"S", b"s", b"f", b"F", b"f*", b"B", b"B*", b"b", b"b*"}
_STATE = set(b"Tf TL Tc Tw Tz Tr Ts rg RG g G k K sc SC scn SCN cs CS gs w J j M d ri i".split())


class VectorUnsupported(ValueError):
    """标记当前页无法验证为无损矢量切片的具体原因。"""


class SourceStructureError(Exception):
    """原件资源结构无法由 pypdf 安全克隆。"""


@dataclass
class _Budget:
    """所有页面内容及嵌套 Form 共用一次解析预算。"""

    remaining_bytes: int
    remaining_encoded: int
    remaining_streams: int
    remaining_ops: int
    remaining_glyph_streams: int = _MAX_GLYPH_STREAMS


def _read_streams(contents, budget, retain, *, glyph=False):
    """在同一页预算内解码内容流，仅为后续矢量解析保留字节。"""
    streams = contents if isinstance(contents, list) else [contents]
    if glyph:
        budget.remaining_glyph_streams -= len(streams)
        if budget.remaining_glyph_streams < 0:
            raise ImagePaginationLimitError("content_stream_count")
    else:
        budget.remaining_streams -= len(streams)
        if budget.remaining_streams < 0:
            raise ImagePaginationLimitError("content_stream_count")
    streams = [ref.get_object() for ref in streams]
    budget.remaining_encoded -= sum(len(stream._data) for stream in streams)
    if budget.remaining_encoded < 0:
        raise ImagePaginationLimitError("content_byte_budget")
    data = BytesIO() if retain else None
    for stream in streams:
        limit = budget.remaining_bytes - 1
        if limit < 0:
            raise ImagePaginationLimitError("content_byte_budget")
        ascii85 = _entry(stream, "/Filter") == ["/ASCII85Decode", "/FlateDecode"] and not _entry(stream, "/DecodeParms")
        if ascii85:
            # ReportLab 的 ASCII85 外层可能用 z 压缩四个零字节，解码前核对扩展上界。
            encoded = stream._data
            if len(encoded) + 4 * encoded.count(b"z") > _MAX_STREAM:
                raise ImagePaginationLimitError("ascii85_byte_budget")
        try:
            decoded = _inflate(base64.a85decode(encoded, adobe=True), limit) if ascii85 else _bounded_stream(stream, limit)
        except ImagePaginationLimitError as exc:
            raise ImagePaginationLimitError("content_byte_budget") from exc
        budget.remaining_bytes -= len(decoded) + 1
        if data is not None:
            data.write(decoded)
            data.write(b"\n")
    return data


def _parse(data, reader, budget, visit):
    """解析已核验的字节并保留操作边界，超过操作预算时放弃矢量切片。"""
    raw = memoryview(data.getvalue())
    start = 0

    class Operations:
        """接收解析器逐条读出的操作，在物化完整操作列表前执行预算检查。"""

        def append(self, operation):
            """记录当前操作在原流中的精确字节边界。"""
            nonlocal start
            budget.remaining_ops -= 1
            if budget.remaining_ops < 0:
                raise VectorUnsupported("content_operation_budget")
            end = data.tell()
            visit(*operation, raw[start:end])
            start = end

    parser = ContentStream(None, reader, forced_encoding="bytes")
    parser._operations = Operations()
    parser._parse_content_stream(data)


def _is_null(value):
    """PDF 字典中的显式空值与缺失条目等价。"""
    return value is None or isinstance(value, NullObject)


def _dict(mapping, key):
    """解引用可选的 PDF 字典，将缺失或空值视为没有资源。"""
    value = _entry(mapping, key) if isinstance(mapping, dict) else None
    return value if isinstance(value, dict) else {}


def _resource_streams(resources, *, include_fonts=False):
    """列出可执行的绘图资源；预算遍历还需进入 Type 3 字体及其字形资源。"""
    for key, kind, value in (("/XObject", "/Subtype", "/Form"), ("/Pattern", "/PatternType", 1)):
        for ref in _dict(resources, key).values():
            obj = ref.get_object()
            if _entry(obj, kind) == value:
                yield obj
    for ref in _dict(resources, "/ExtGState").values():
        gs = ref.get_object()
        if not isinstance(gs, dict):
            continue
        mask = _entry(gs, "/SMask")
        if isinstance(mask, dict) and "/G" in mask:
            yield mask["/G"]
        gs_font = _entry(gs, "/Font") if include_fonts else None
        if isinstance(gs_font, list) and gs_font:
            font = gs_font[0].get_object()
            if isinstance(font, dict) and _entry(font, "/Subtype") == "/Type3":
                yield font
    if include_fonts:
        for ref in _dict(resources, "/Font").values():
            font = ref.get_object()
            if isinstance(font, dict) and _entry(font, "/Subtype") == "/Type3":
                yield font


def check_stream_budgets(page, *, retain=False):
    """累计核验所有可达绘图流的大小、层深和环路，只保留页面本身的字节。"""
    budget = _Budget(_MAX_STREAM, _MAX_STREAM, _MAX_STREAM_COUNT, _MAX_OPS, _MAX_GLYPH_STREAMS)
    page_data = _read_streams(_entry(page, "/Contents", []), budget, retain)
    depths = {}

    def walk(obj, ancestors, *, glyph=False):
        """缓存子树深度，共用同一资源的不同路径也必须满足十六层限制。"""
        if not isinstance(obj, dict):
            raise _NotApplicable("invalid_resource_stream")
        key = id(obj)
        kind = "pattern" if "/PatternType" in obj else "form"
        if key in ancestors:
            raise _NotApplicable("cyclic_" + kind)
        if len(ancestors) + depths.get(key, 1) > 16:
            raise _NotApplicable(kind + "_depth")
        if key not in depths:
            children = ((child, False) for child in _resource_streams(_dict(obj, "/Resources"), include_fonts=True))
            if isinstance(obj, StreamObject):
                _read_streams(obj, budget, False, glyph=glyph)
            elif _entry(obj, "/Subtype") == "/Type3":
                glyphs = ((ref.get_object(), True) for ref in _dict(obj, "/CharProcs").values())
                children = chain(glyphs, children)
            else:
                raise _NotApplicable("invalid_resource_stream")
            depths[key] = 1 + max((walk(child, (*ancestors, key), glyph=is_glyph) for child, is_glyph in children), default=0)
        return depths[key]

    for obj in _resource_streams(_dict(page, "/Resources"), include_fonts=True):
        walk(obj, ())
    annotations = _entry(page, "/Annots", [])
    if not isinstance(annotations, list):
        raise _NotApplicable("invalid_annotations")
    for ref in annotations:
        annotation = ref.get_object()
        if not isinstance(annotation, dict):
            raise _NotApplicable("invalid_annotation_appearance")
        appearance = _dict(annotation, "/AP")
        for mode in ("/N", "/R", "/D"):
            state = _entry(appearance, mode)
            if isinstance(state, StreamObject):
                walk(state, ())
            elif isinstance(state, dict):
                for value in state.values():
                    stream = value.get_object()
                    if not isinstance(stream, StreamObject):
                        raise _NotApplicable("invalid_annotation_appearance")
                    walk(stream, ())
            elif state is not None:
                raise _NotApplicable("invalid_annotation_appearance")
    return budget, page_data


class _StopScan(Exception):
    """取得文字或非包装指令的证据后，立即结束当前流的解析。"""


def _form_has_text(obj, reader, budget, cache, inherited=None, ancestors=()):
    """按需检查已通过字节与环路预检的资源树，缓存结果并在首次遇到文字时返回。"""
    local = _dict(obj, "/Resources")
    inherits = not isinstance(local, DictionaryObject)
    resources = inherited if inherits else local
    key = (id(obj), id(resources))
    if key in ancestors or len(ancestors) >= 16:
        raise VectorUnsupported("cyclic_or_deep_form")
    if key not in cache:

        def check(args, op, raw):
            """遇到文字对象或显示指令就停止，不消耗后续操作的额度。"""
            if op == b"BT" or op in _SHOW:
                raise _StopScan
            if op == b"Do" and inherits:
                child = _dict(resources, "/XObject")[args[0]]
                if child["/Subtype"] == "/Form" and _form_has_text(child, reader, budget, cache, resources, (*ancestors, key)):
                    raise _StopScan

        data = _read_streams(obj, _Budget(_MAX_STREAM, _MAX_STREAM, 1, 0), True)
        try:
            _parse(data, reader, budget, check)
        except _StopScan:
            cache[key] = True
        else:
            del data
            children = _resource_streams(local)
            cache[key] = any(_form_has_text(child, reader, budget, cache, resources, (*ancestors, key)) for child in children)
    return cache[key]


def _unwrap_wrapper_form(obj, reader, budget):
    """只展开平衡的矩阵与子 Form 调用，允许原坐标下与自身页框一致的矩形裁剪。"""
    objects = _dict(_dict(obj, "/Resources"), "/XObject")
    if "/Group" in obj or "/OC" in obj or not objects:
        return None
    matrix = _IDENTITY
    stack, children = [], []
    clip = count = 0
    bbox = _normalize_pdf_page_bbox(obj["/BBox"])

    def visit(args, op, raw):
        """累计局部变换，遇到绘制、额外状态或非等价裁剪即保留原 Form。"""
        nonlocal matrix, clip, count
        count += 1
        if count > 4096:
            raise _StopScan
        if clip:
            if clip == 1 and op == b"h":
                clip = 2
            elif clip in (1, 2) and op in (b"W", b"W*"):
                clip = 3
            elif clip == 3 and op == b"n":
                clip = 0
            else:
                raise _StopScan
        elif op == b"q" and len(stack) < 256:
            stack.append(matrix)
        elif op == b"Q" and stack:
            matrix = stack.pop()
        elif op == b"cm":
            matrix = _compose(args, matrix)
        elif op == b"re" and matrix == _IDENTITY:
            x, y, w, h = args
            if _normalize_pdf_page_bbox((x, y, x + w, y + h)) != bbox:
                raise _StopScan
            clip = 1
        elif op == b"Do":
            child = objects[args[0]]
            if child["/Subtype"] != "/Form":
                raise _StopScan
            children.append((child, matrix))
        else:
            raise _StopScan

    try:
        data = _read_streams(obj, _Budget(256 * 1024, 256 * 1024, 1, 0), True)
        _parse(data, reader, budget, visit)
    except (ImagePaginationLimitError, _StopScan):
        return None
    return children if children and not stack and not clip else None


def _has_non_trivial_oc(reader):
    """仅接受默认全开且查看、打印均无关闭规则的可选内容配置。"""
    properties = _entry(reader.root_object, "/OCProperties")
    if _is_null(properties):
        return False
    if not isinstance(properties, dict):
        return True
    default = _entry(properties, "/D")
    if not isinstance(default, dict) or _entry(default, "/BaseState", "/ON") != "/ON":
        return True
    if any(_entry(default, key) for key in ("/OFF", "/RBGroups", "/AS")):
        return True
    ocgs = _entry(properties, "/OCGs")
    if not isinstance(ocgs, list):
        return not _is_null(ocgs)
    for ref in ocgs:
        ocg = ref.get_object()
        if not isinstance(ocg, dict):
            return True
        usage = _dict(ocg, "/Usage")
        for key in ("View", "Print"):
            if _entry(_dict(usage, "/" + key), "/" + key + "State") == "/OFF":
                return True
    return False


def _geometry(page):
    """先规范各页框的对角点，再求交集及正交转正矩阵。"""
    if not all(math.isfinite(value) for box in (page.mediabox, page.cropbox) for value in box):
        raise VectorUnsupported("page_geometry")
    media, crop = map(_normalize_pdf_page_bbox, (page.mediabox, page.cropbox))
    x0, y0 = map(max, media[:2], crop[:2])
    x1, y1 = map(min, media[2:], crop[2:])
    w, h = x1 - x0, y1 - y0
    rotation = _entry(page, "/Rotate", 0) % 360
    matrix = {
        0: (1, 0, 0, 1, -x0, -y0),
        90: (0, -1, 1, 0, -y0, x1),
        180: (-1, 0, 0, -1, x1, y1),
        270: (0, 1, -1, 0, y1, -x0),
    }.get(rotation)
    if matrix is None or not all(math.isfinite(length) and length > 0 for length in (w, h)):
        raise VectorUnsupported("page_geometry")
    return matrix, (w, h) if rotation in (0, 180) else (h, w)


@dataclass
class _State:
    """跟踪定位文字和描边所需的图形状态；其余设置由原始指令原样传递。"""

    ctm: tuple
    size: float = 0
    leading: float = 0
    rise: float = 0
    width: float = 1
    miter: float = 10

    def update(self, op, args, resources):
        """按原始次序记录会改变纵向文字位置或描边范围的持久设置。"""
        if op == b"Tf":
            self.size = args[1]
        elif op == b"TL":
            self.leading = args[0]
        elif op == b"Ts":
            self.rise = args[0]
        elif op == b"Tr" and args[0] >= 4:
            raise VectorUnsupported("text_clipping")
        elif op == b"w":
            self.width = args[0]
        elif op == b"M":
            self.miter = args[0]
        elif op == b"gs":
            gs = _dict(resources, "/ExtGState")[args[0]]
            self.width = gs.get("/LW", self.width)
            self.miter = gs.get("/ML", self.miter)
            if set(gs) - {
                "/Type",
                "/ca",
                "/CA",
                "/BM",
                "/AIS",
                "/SA",
                "/OP",
                "/op",
                "/OPM",
                "/RI",
                "/LW",
                "/ML",
                "/LJ",
                "/LC",
                "/BG2",
                "/UCR2",
                "/SM",
                "/SMask",
            }:
                raise VectorUnsupported("complex_graphics_state")


def _span(matrix, coords):
    """把路径控制点投影到转正后的纵轴，不以原坐标轴近似旋转物件。"""
    _, b, _, d, _, f = matrix
    ys = [x * b + y * d + f for x, y in zip(coords[::2], coords[1::2], strict=True)]
    return min(ys), max(ys)


def _corners(x0, y0, x1, y1):
    """列出矩形四角供旋转或剪切矩阵投影。"""
    return (x0, y0, x1, y0, x1, y1, x0, y1)


def document_vector_issue(reader):
    """非默认全开图层的外观须由 PDFium 绘制。"""
    if _has_non_trivial_oc(reader):
        return "document_layers"
    return None


def check_resources(page, reader):
    """在分配位图前核对页面与资源预算，并返回已解析的页面操作。"""
    budget, page_data = check_stream_budgets(page, retain=True)
    if issue := document_vector_issue(reader):
        raise VectorUnsupported(issue)
    if "/Group" in page:
        raise VectorUnsupported("page_group")
    resources = _dict(page, "/Resources")
    if patterns := _dict(resources, "/Pattern"):
        if _entry(page, "/Rotate", 0) % 360:
            raise VectorUnsupported("rotated_pattern")
        cache = {}
        for ref in patterns.values():
            pattern = ref.get_object()
            if _entry(pattern, "/PatternType") == 1 and _form_has_text(pattern, reader, budget, cache, resources):
                raise VectorUnsupported("text_in_pattern")
    operations = []

    def collect(args, op, raw):
        """保留已核对的页面操作，分配切片时不再解压和解析内容流。"""
        operations.append((args, op, raw))

    _parse(page_data, reader, budget, collect)
    for ref in _entry(page, "/Annots", []):
        annot = ref.get_object()
        border, bs = _entry(annot, "/Border"), _entry(annot, "/BS")
        zero_border = (
            isinstance(border, list)
            and len(border) in (3, 4)
            and all(isinstance(value, (int, float)) for value in border)
            and border[2] == 0
        )
        invisible = (
            zero_border
            if bs is None
            else (isinstance(bs, dict) and _entry(bs, "/W", 1) == 0 and (border is None or zero_border))
        )
        if annot.get("/Subtype") != "/Link" or _dict(annot, "/AP") or not invisible:
            raise VectorUnsupported("annotation_appearance")
    return operations


@dataclass
class _StitchedSpans:
    """收集叶 Form 页框及其余绘制的纵向范围，供拼页边界判定。"""

    leaves: list = field(default_factory=list)
    low: float = math.inf
    high: float = -math.inf

    def inline(self, lo, hi):
        """累计内联图像、路径和文字在转正页中的上下界。"""
        self.low, self.high = min(self.low, lo), max(self.high, hi)


def _cm(matrix):
    """以 PDF 定点数写出六个矩阵系数。"""
    return " ".join(f"{v:.10f}" for v in matrix) + " cm\n"


def _segments(page, reader, norm, height, cuts, operations, *, inspection=None):
    """把保留原词法的片段分配给连续切片，文字显示操作只分配一次。"""
    resources = _dict(page, "/Resources")
    segments = []
    wrappers, text_cache, extra_xobjects, names = {}, {}, {}, {}
    budget = _Budget(0, 0, 0, _MAX_OPS - len(operations))
    name_index = 0
    all_pages = (0, len(cuts) - 1)
    state = _State(norm)
    stack = []
    scopes = []
    tm = tlm = _IDENTITY
    in_text = False
    block = []
    path = bytearray()
    path_lo, path_hi = math.inf, -math.inf
    clip = False

    def extent(lo, hi):
        """边界相交的图形保留在两侧切片，由各页的裁剪框决定可见区域。"""
        return max(0, bisect_left(cuts, height - hi) - 1), min(all_pages[1], bisect_right(cuts, height - lo))

    def add(raw, pages=all_pages):
        """把状态片段和按页筛选的绘制片段按输入顺序保存。"""
        (block if in_text else segments).append((pages, raw))

    def painted(pages):
        """汇总当前 q/Q 范围的实际绘制页，允许整体跳过没有外部副作用的状态。"""
        if scopes:
            scope = scopes[-1]
            scope[1] = min(scope[1], pages[0])
            scope[2] = max(scope[2], pages[1])

    def form(obj, parent, raw, inherited, prefix="", depth=0):
        """单片 Form 保留原调用；跨片包装层逐级保留矩阵及隐式 BBox 裁剪。"""
        nonlocal name_index
        matrix = _entry(obj, "/Matrix", _IDENTITY)
        ctm = _compose(matrix, parent)
        x0, y0, x1, y1 = _normalize_pdf_page_bbox(obj["/BBox"])
        coords = _corners(x0, y0, x1, y1)
        lo, hi = _span(ctm, coords)
        top, bottom = height - hi, height - lo
        if bottom <= 0 or top >= height:
            return
        eps = min(0.05, max(0.0, (bottom - top) * 0.01))
        first = max(0, bisect_right(cuts, max(0.0, top) + eps) - 1)
        end = min(all_pages[1], bisect_left(cuts, min(height, bottom) - eps))
        if end <= first:
            end = min(all_pages[1], first + 1)
        if inspection is not None or end - first > 1:
            key = id(obj)
            if depth < 8:
                if key not in wrappers:
                    wrappers[key] = _unwrap_wrapper_form(obj, reader, budget)
                if wrappers[key] is not None:
                    clip = f"{x0:.10f} {y0:.10f} {x1 - x0:.10f} {y1 - y0:.10f} re W n\n"
                    for child, local in wrappers[key]:
                        budget.remaining_ops -= 1
                        if budget.remaining_ops < 0:
                            raise VectorUnsupported("content_operation_budget")
                        form(
                            child,
                            _compose(local, ctm),
                            None,
                            _dict(obj, "/Resources"),
                            prefix + _cm(matrix) + clip + _cm(local),
                            depth + 1,
                        )
                    return
            if inspection is not None:
                left, right = _span((0, ctm[0], 0, ctm[2], 0, ctm[4]), coords)
                inspection.leaves.append((top, bottom, left, right))
                return
            if _form_has_text(obj, reader, budget, text_cache, inherited):
                raise VectorUnsupported("text_in_form")
        if raw is None:
            scope = None if isinstance(_dict(obj, "/Resources"), DictionaryObject) else inherited
            key = (id(obj), id(scope))
            if key not in names:
                while (name := NameObject(f"/_DVF{name_index}")) in _dict(resources, "/XObject"):
                    name_index += 1
                name_index += 1
                names[key] = name
                extra_xobjects[name] = (obj, scope)
            raw = f"q\n{prefix}{names[key]} Do Q\n".encode()
        painted((first, end))
        add(raw, (first, end))

    def visit(args, op, raw):
        """解释图形与文字定位状态，保留隐藏显示操作对后续行定位的影响。"""
        nonlocal state, tm, tlm, in_text, path_lo, path_hi, clip
        if op in _PATH:
            coords = args
            if op == b"re":
                x, y, w, h = args
                coords = _corners(x, y, x + w, y + h)
            if coords:
                lo, hi = _span(state.ctm, coords)
                path_lo, path_hi = min(path_lo, lo), max(path_hi, hi)
            path.extend(raw)
            return
        if op in {b"W", b"W*"}:
            clip = True
            path.extend(raw)
            return
        if op in _PAINT or op == b"n":
            pages = all_pages
            if not clip and path_lo <= path_hi:
                stroke = op not in {b"f", b"F", b"f*", b"n"}
                pad = 2 + (abs(state.width) * max(1, state.miter) * math.hypot(state.ctm[1], state.ctm[3]) if stroke else 0)
                pages = extent(path_lo - pad, path_hi + pad)
            if op != b"n":
                if inspection is not None:
                    stroke = op not in {b"f", b"F", b"f*"}
                    margin = abs(state.width * state.miter) * math.hypot(state.ctm[1], state.ctm[3]) if stroke else 0
                    inspection.inline(path_lo - margin, path_hi + margin)
                painted(pages)
            path.extend(raw)
            add(bytes(path), pages)
            path.clear()
            path_lo, path_hi, clip = math.inf, -math.inf, False
            return
        if path:
            raise VectorUnsupported("interleaved_path")
        if op == b"q":
            if in_text:
                raise VectorUnsupported("graphics_scope_inside_BT")
            if len(stack) >= 256:
                raise VectorUnsupported("graphics_stack_depth")
            scopes.append([len(segments), all_pages[1], 0])
            stack.append(replace(state))
        elif op == b"Q":
            if in_text:
                raise VectorUnsupported("graphics_scope_inside_BT")
            state = stack.pop()
            start, first, end = scopes.pop()
            painted((first, end))
            # 遇到不在该状态范围内的切片，可以直接跳到其 Q 操作之后。
            segments[start] = ("scope", (first, end, len(segments) + 1, segments[start][1]))
        elif op == b"cm":
            state.ctm = _compose(args, state.ctm)
        elif op == b"BT":
            if in_text:
                raise VectorUnsupported("nested_BT")
            tm = tlm = _IDENTITY
            in_text = True
            return
        elif op == b"ET":
            if not in_text:
                raise VectorUnsupported("unmatched_ET")
            # 只含位置和显示操作的文字块，在无字切片整块省略。状态设置跨 ET 保留。
            in_text = False
            segments.append((None, block.copy()))
            block.clear()
            return
        elif op == b"Tm":
            tm = tlm = args
        elif op in {b"Td", b"TD", b"T*", b"'", b'"'}:
            if op == b"TD":
                state.leading = -args[1]
            dx, dy = args if op in {b"Td", b"TD"} else (0, -state.leading)
            tm = tlm = _compose((1, 0, 0, 1, dx, dy), tlm)
        elif op in _STATE:
            state.update(op, args, resources)
        elif op == b"Do":
            obj = _dict(resources, "/XObject")[args[0]]
            if obj["/Subtype"] == "/Form":
                form(obj, state.ctm, raw, resources)
                return
            if obj["/Subtype"] != "/Image":
                raise VectorUnsupported("unknown_xobject")
            lo, hi = _span(state.ctm, _corners(0, 0, 1, 1))
            if inspection is not None:
                inspection.inline(lo, hi)
            pages = extent(lo, hi)
            painted(pages)
            add(raw, pages)
            return
        elif op not in _SHOW and op not in {b"INLINE IMAGE", b"sh", b"BDC", b"BMC", b"EMC"}:
            raise VectorUnsupported("unsupported_operator_" + op.decode("ascii", "replace"))
        if op in _SHOW:
            if not in_text:
                raise VectorUnsupported("text_outside_BT")
            matrix = _compose(tm, state.ctm)
            y = matrix[5] + matrix[3] * (state.rise + 0.4 * state.size)
            if inspection is not None:
                if matrix[1]:
                    raise VectorUnsupported("rotated_inline_text")
                baseline = matrix[5] + matrix[3] * state.rise
                margin = abs(state.size * matrix[3])
                inspection.inline(baseline - margin, baseline + margin)
            owner = bisect_right(cuts, height - y) - 1
            if y == 0:
                owner = all_pages[1] - 1
            if op in {b"'", b'"'}:
                # 展开简写：行进和间距留在所有切片，字符串仍复用原始字节编码。
                if op == b'"':
                    add(f"\n{float(args[0]):.12f} Tw {float(args[1]):.12f} Tc".encode())
                block.append(("position", b"\nT*"))
                operand = BytesIO()
                args[-1].write_to_stream(operand)
                raw = b"\n" + operand.getvalue() + b" Tj"
            painted((owner, owner + 1))
            add(raw, (owner, owner + 1))
        else:
            if op in {b"sh", b"INLINE IMAGE"}:
                if inspection is not None:
                    lo, hi = (0, height) if op == b"sh" else _span(state.ctm, _corners(0, 0, 1, 1))
                    inspection.inline(lo, hi)
                painted(all_pages)
            # 位置操作仅影响当前文字块，可随空文字块一起省略。
            if in_text and op in {b"Tm", b"Td", b"T*"}:
                block.append(("position", raw))
            else:
                add(raw)

    for args, op, raw in operations:
        visit(args, op, raw)
    if in_text or stack or path:
        raise VectorUnsupported("unbalanced_content")
    return segments, extra_xobjects


def detect_stitched_form_cuts(page, reader, operations, pagination):
    """识别无缝铺满可见页的原始页 Form，可在首尾保留一页独立内联内容。"""
    objects = _dict(_dict(page, "/Resources"), "/XObject")
    if not any(_entry(ref.get_object(), "/Subtype") == "/Form" for ref in objects.values()):
        return None
    norm, (width, height) = _geometry(page)
    spans = _StitchedSpans()
    _segments(page, reader, norm, height, (0, height), operations, inspection=spans)
    leaves = sorted(spans.leaves)
    if not leaves or len(leaves) > pagination.max_pages:
        return None
    if any(
        min(width, right) - max(0, left) < width * 0.95 or not 0.4 <= (bottom - top) / width <= 2.5
        for top, bottom, left, right in leaves
    ):
        return None
    seams = []
    for previous, current in zip(leaves, leaves[1:]):
        if abs(previous[1] - current[0]) > 1:
            return None
        seams.append((previous[1] + current[0]) / 2)
    first, last = leaves[0][0], leaves[-1][1]
    if spans.low <= spans.high:
        if len(leaves) + 1 > pagination.max_pages:
            return None
        top, bottom = max(0.0, height - spans.high), min(height, height - spans.low)
        if abs(last - height) <= 1 and 0.4 <= first / width <= 2.5 and top >= -1 and bottom <= first + 1:
            seams.insert(0, first)
        elif abs(first) <= 1 and 0.4 <= (height - last) / width <= 2.5 and top >= last - 1 and bottom <= height + 1:
            seams.append(last)
        else:
            return None
    elif len(leaves) < 2 or abs(first) > 1 or abs(last - height) > 1:
        return None
    return (0.0, *seams, height)


def _slice_bytes(segments, index):
    """依次写入当前切片可见的操作和所有持久状态，省略空文字块。"""
    buf = BytesIO()
    cursor = 0
    while cursor < len(segments):
        pages, raw = segments[cursor]
        cursor += 1
        if pages == "scope":
            first, end, after, token = raw
            if first <= index < end:
                buf.write(token)
                buf.write(b"\n")
            else:
                cursor = after
        elif pages is None:
            if any(p != "position" and p[0] <= index < p[1] for p, _ in raw):
                buf.write(b"\nBT\n")
                for p, part in raw:
                    if p == "position" or p[0] <= index < p[1]:
                        buf.write(part)
                        buf.write(b"\n")
                buf.write(b"ET\n")
        elif pages[0] <= index < pages[1]:
            buf.write(raw)
            buf.write(b"\n")
    return buf.getvalue()


def copy_metadata(reader, writer):
    """复制原件的标准字符串描述，保留标题、作者等读者可见信息。"""
    keys = ("/Title", "/Author", "/Subject", "/Keywords", "/Creator")
    try:
        info = reader.metadata or {}
        metadata = {key: value for key in keys if key in info and isinstance(value := info[key], str)}
    except (PdfReadError, KeyError, IndexError, TypeError, AttributeError):
        # 后续切片共用此读取器，移除内存中的可选引用，避免 pypdf 再次解析失败对象时报循环引用。
        reader.trailer.pop("/Info", None)
        return
    if metadata:
        writer.add_metadata(metadata)


def _clone_source_object(obj, writer):
    """仅把克隆源对象时的读取异常标记为原件结构错误。"""
    try:
        return obj.clone(writer)
    except (PdfReadError, KeyError, IndexError, TypeError, AttributeError, UnicodeDecodeError) as exc:
        raise SourceStructureError from exc


def clone_resources(page, writer):
    """使用目标写入器的源对象映射，保证多个原页共用的字体和图片只克隆一次。"""
    resources = _clone_source_object(_dict(page, "/Resources") or DictionaryObject(), writer)
    return getattr(resources, "indirect_reference", None) or writer._add_object(resources)


def build_slices(page, reader, cuts, operations):
    """按源页视觉点区间平移原内容流，共用一次克隆的字体及图像资源。"""
    norm, (width, height) = _geometry(page)
    if not math.isclose(height, cuts[-1], abs_tol=0.01):
        raise VectorUnsupported("page_box_mismatch")
    cuts = (*cuts[:-1], height)
    segments, extra_xobjects = _segments(page, reader, norm, height, cuts, operations)
    # 多页装配会从临时 PDF 复制提升后的资源，使图层脱离原目录中的同一个 OCG。
    properties = _entry(reader.root_object, "/OCProperties")
    if extra_xobjects and not _is_null(properties) and len(reader.pages) > 1:
        raise VectorUnsupported("oc_wrapped_form")
    with PdfWriter() as writer, BytesIO() as output:
        writer.pdf_header = max(writer.pdf_header, reader.pdf_header)
        copy_metadata(reader, writer)
        if not _is_null(properties):
            writer.root_object[NameObject("/OCProperties")] = _clone_source_object(properties, writer)
        ref = clone_resources(page, writer)
        if extra_xobjects:
            objects = _dict(ref.get_object(), "/XObject")
            for name, (obj, scope) in extra_xobjects.items():
                if scope is not None:
                    # 提升缺少局部资源的子 Form 时，显式绑定调用处的字体与图形资源。
                    scoped = StreamObject()
                    scoped.update(obj)
                    scoped._data = obj._data
                    scoped[NameObject("/Resources")] = scope
                    obj = scoped
                objects[name] = writer._add_object(_clone_source_object(obj, writer))
        pattern = bool(_dict(_dict(page, "/Resources"), "/Pattern"))
        total = 0
        for i, (top, bottom) in enumerate(zip(cuts, cuts[1:])):
            h = bottom - top
            dest = writer.add_blank_page(width, h)
            if pattern:
                # 零旋转时 norm 的平移量就是可见页框原点的相反数。
                x, y = -norm[4], -norm[5] + height - bottom
                dest.mediabox = RectangleObject((x, y, x + width, -norm[5] + height - top))
                wrapper = f"q\n{x:.10f} {y:.10f} {width:.10f} {h:.10f} re W n\n".encode()
            else:
                matrix = (*norm[:5], norm[5] - (height - bottom))
                wrapper = f"q\n0 0 {width:.10f} {h:.10f} re W n\n{_cm(matrix)}".encode()
            dest.cropbox = dest.mediabox
            dest[NameObject("/Rotate")] = NumberObject(0)
            dest[NameObject("/Resources")] = ref
            content = _slice_bytes(segments, i)
            total += len(content)
            if total > _MAX_SLICE_BYTES:
                raise ImagePaginationLimitError("slice_content_byte_budget")
            encoded = StreamObject()
            encoded._data = zlib.compress(wrapper + content + b"\nQ\n", level=1)
            encoded[NameObject("/Filter")] = NameObject("/FlateDecode")
            dest[NameObject("/Contents")] = writer._add_object(encoded)
        writer.write(output)
        return output.getvalue()


def _reading_position(point):
    """将同一字符的多次出现按行及横坐标排序，容忍原点的浮点舍入。"""
    return round(point[1], 1), point[0]


def _verification_chars(document, index, stitched):
    """PDFium 会将行末断词的连字符报告为控制码；只还原引擎已确认的连字符。"""
    import pypdfium2.raw as raw

    chars = document.get_page_chars(index)
    hyphens = set()
    markers = [c["char_idx"] for c in chars if c["char"] == "\x02"] if stitched else []
    if markers:
        with document._open_page(index) as page, closing(page.get_textpage()) as text:
            hyphens = {i for i in markers if raw.FPDFText_IsHyphen(text, i) == 1}
    for char in chars:
        if char["char"].strip():
            yield "-" if char["char_idx"] in hyphens else char["char"], char


def verify_slices(original, source_index, payload, cuts, width, *, stitched=False):
    """逐页核对可见字符、数量及源坐标，最后实际渲染尾页以验证资源完整性。"""
    from .pdf import PDFDocument

    expected = [defaultdict(list) for _ in cuts[1:]]
    if original.page_char_count(source_index) > _MAX_OPS:
        raise VectorUnsupported("slice_character_budget")
    for key, char in _verification_chars(original, source_index, stitched):
        x0, y0, x1, y1 = char["bbox"]
        y = (y0 + y1) / 2
        if not 0 <= y <= cuts[-1] and y0 < cuts[-1] and y1 > 0 and x0 < width and x1 > 0:
            # 页框可能只露出一截字形，按中心剔除会丢像素，保留绘制又会出现页外字符。
            raise VectorUnsupported("partially_cropped_character")
        if 0 <= y <= cuts[-1]:
            i = min(bisect_right(cuts, y) - 1, len(expected) - 1)
            ox, oy = char["origin"]
            expected[i][key].append((ox, oy - cuts[i]))
    with PDFDocument(payload) as result:
        if result.page_count != len(expected):
            raise VectorUnsupported("slice_count_mismatch")
        for i, reference in enumerate(expected):
            height = cuts[i + 1] - cuts[i]
            if any(abs(a - b) > 0.02 for a, b in zip((width, height), result.page_size(i))):
                raise VectorUnsupported("slice_size_mismatch")
            actual = defaultdict(list)
            if result.page_char_count(i) > _MAX_OPS:
                raise VectorUnsupported("slice_character_budget")
            for key, char in _verification_chars(result, i, stitched):
                _, y0, _, y1 = char["bbox"]
                y = (y0 + y1) / 2
                if not -2 <= y <= height + 2:
                    raise VectorUnsupported("off_page_character")
                actual[key].append(char["origin"])
            if actual.keys() != reference.keys():
                raise VectorUnsupported("character_mismatch")
            for key, points in actual.items():
                # 先按纵轴再按横轴比较，保留相同 Unicode 的各个实际实例。
                a = sorted(points, key=_reading_position)
                b = sorted(reference[key], key=_reading_position)
                if len(a) != len(b) or any(math.dist(p, q) > 0.15 for p, q in zip(a, b)):
                    raise VectorUnsupported("character_geometry_mismatch")
        with result._open_page(result.page_count - 1) as page:
            with closing(page.render(scale=min(1, 256 / max(page.get_size())))):
                pass
