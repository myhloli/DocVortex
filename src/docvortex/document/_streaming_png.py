"""以有界扫描行批次解码 PNG，在重叠窗口内规划并按原图坐标封装页面。"""

from __future__ import annotations

import hashlib
import math
import struct
import zlib
from bisect import bisect_right
from dataclasses import dataclass
from io import BytesIO
from tempfile import TemporaryFile

from pypdf import PdfWriter
from pypdf.generic import ArrayObject, StreamObject

from .._compute_backend import get_native
from . import image_pagination as ip

_SIGNATURE = b"\x89PNG\r\n\x1a\n"
_MODES = {0: "L", 2: "RGB", 3: "P", 4: "LA", 6: "RGBA"}
_CHANNELS = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}
_INPUT_CHUNK = 256 * 1024
_BATCH_BYTES = 1024 * 1024


@dataclass(frozen=True)
class PngInfo:
    """保存头部元数据与压缩块位置，避免复制 IDAT。"""

    width: int
    height: int
    bit_depth: int
    color_type: int
    compression: int
    filter_method: int
    interlace: int
    palette: bytes | None
    trns: bytes | None
    icc_profile: bytes | None
    orientation: int
    n_frames: int
    idat_start: int
    idat_end: int

    def idat_ranges(self, data):
        """按需返回连续 IDAT 的 (偏移, 长度)，即使切成大量小块也只用常量索引空间。"""
        pos = self.idat_start
        while pos < self.idat_end:
            (length,) = struct.unpack_from(">I", data, pos)
            yield pos + 8, length
            pos += length + 12

    @property
    def source_mode(self):
        """映射到 Pillow 的八位通道名称。"""
        return _MODES[self.color_type]

    def eligible(self, options: ip.ImagePaginationOptions) -> bool:
        """长图按窗口分页，普通竖图仅无损输出支持流式单页编码。"""
        return self.can_stream(options) and (options.encoding != "jpeg" or options._should_paginate(self.width, self.height))

    def can_stream(self, options: ip.ImagePaginationOptions) -> bool:
        """只检查流式解码条件，允许重放已冻结的历史切片。"""
        return (
            options.mode == "auto"
            and self.width * self.height > ip._STREAMING_THRESHOLD_PIXELS
            and self.width <= ip._STREAMING_MAX_WIDTH
            and self.height > self.width
            and self.bit_depth == 8
            and (self.interlace, self.compression, self.filter_method, self.orientation) == (0, 0, 0, 1)
        )


def _orientation(exif):
    """只读 TIFF 首个 IFD 的单值 SHORT 方向标签，损坏时交回 Pillow。"""
    endian = {b"II": "<", b"MM": ">"}.get(bytes(exif[:2]))
    if not endian:
        return 0
    try:
        magic, offset = struct.unpack_from(endian + "HI", exif, 2)
        if magic != 42 or offset < 8:
            return 0
        (count,) = struct.unpack_from(endian + "H", exif, offset)
        if offset + 2 + 12 * count + 4 > len(exif):
            return 0
        for i in range(count):
            tag, kind, size, value = struct.unpack_from(endian + "HHIH", exif, offset + 2 + i * 12)
            if tag == 274:
                return value if kind == 3 and size == 1 and 1 <= value <= 8 else 0
    except struct.error:
        return 0
    return 1


def _profile(chunk):
    """限制 ICC 名称、压缩输入批次和还原后的长度，再核验 RGB 配置。"""
    end = bytes(chunk[:80]).find(b"\x00")
    if end < 1 or end + 2 > len(chunk) or chunk[end + 1] != 0:
        raise ValueError("Malformed PNG iCCP")
    inflater = zlib.decompressobj()
    out = bytearray()
    try:
        for pos in range(end + 2, len(chunk), _INPUT_CHUNK):
            out.extend(inflater.decompress(chunk[pos : pos + _INPUT_CHUNK], 4 * 1024 * 1024 + 1 - len(out)))
            if len(out) > 4 * 1024 * 1024 or inflater.unused_data:
                raise ValueError("Unsupported or malformed RGB ICC profile")
    except zlib.error as exc:
        raise ValueError("Malformed PNG iCCP") from exc
    if not inflater.eof:
        raise ValueError("Truncated PNG iCCP")
    return ip._rgb_icc_profile(bytes(out))


def probe_png(data, max_pixels=None):
    """按块界限和 CRC 检查文件，记录图像信息，不解压任何像素。"""
    view = memoryview(data)
    if view[:8] != _SIGNATURE:
        raise ValueError("Invalid PNG signature")
    pos = 8
    header = None
    palette = trns = profile = None
    orientation = frames = 1
    idat_start = idat_end = 0
    has_frame_control = False
    while pos + 12 <= len(data):
        size, kind = struct.unpack_from(">I4s", view, pos)
        start, end = pos + 8, pos + 8 + size
        if end + 4 > len(data) or zlib.crc32(view[pos + 4 : end]) != int.from_bytes(view[end : end + 4], "big"):
            raise ValueError("Invalid PNG chunk length or checksum")
        chunk = view[start:end]
        if header is None:
            if kind != b"IHDR" or size != 13:
                raise ValueError("Invalid PNG header")
            header = struct.unpack(">IIBBBBB", chunk)
            width, height, _, color_type, *_ = header
            if min(width, height) == 0 or color_type not in _MODES:
                raise ValueError("Invalid PNG dimensions or color type")
            if max_pixels is not None and width * height > max_pixels:
                raise ip.ImagePaginationLimitError("Decoded source exceeds max_source_pixels")
        elif kind == b"IHDR":
            raise ValueError("Duplicate PNG header")
        elif kind == b"IDAT":
            if idat_end and idat_end != pos:
                raise ValueError("Nonconsecutive PNG IDAT")
            idat_start = idat_start or pos
            idat_end = end + 4
        elif kind == b"IEND":
            if size or not idat_end:
                raise ValueError("Invalid PNG end or missing IDAT")
            return PngInfo(*header, palette, trns, profile, orientation, frames, idat_start, idat_end)
        elif kind == b"PLTE":
            if idat_end or palette is not None or not 0 < size <= 768 or size % 3:
                raise ValueError("Invalid PNG palette")
            palette = bytes(chunk)
        elif kind == b"tRNS":
            if idat_end or trns is not None or size > 256:
                raise ValueError("Invalid PNG transparency")
            trns = bytes(chunk)
        elif kind in (b"tEXt", b"zTXt", b"iTXt"):
            if bytes(chunk[:24]).startswith((b"XML:com.adobe.xmp\0", b"Raw profile type exif\0")):
                orientation = 0
        elif kind == b"eXIf" and orientation != 0:
            orientation = _orientation(chunk)
        elif kind == b"iCCP" and color_type in (2, 3, 6):
            profile = _profile(chunk)
        elif kind == b"acTL":
            if size != 8 or idat_end:
                raise ValueError("Invalid PNG animation control")
            frames = int.from_bytes(chunk[:4], "big")
            if frames != 1:
                raise ValueError("Image pagination supports single-frame sources only")
        elif kind == b"fcTL":
            if idat_end or has_frame_control:
                raise ValueError("Image pagination supports single-frame sources only")
            has_frame_control = True
        elif kind[:1].isupper():
            raise ValueError("Unsupported critical PNG chunk")
        pos = end + 4
    raise ValueError("Truncated PNG or missing IEND")


class PngBandReader:
    """从连续 IDAT 的 zlib 流还原整行，保留跨块和跨批次的状态。"""

    def __init__(self, data, info):
        """建立借用原字节的分片迭代器，并以零样本初始化第一行。"""
        self.info = info
        view = memoryview(data)
        self.chunks = (
            view[i : min(i + _INPUT_CHUNK, start + length)]
            for start, length in info.idat_ranges(view)
            for i in range(start, start + length, _INPUT_CHUNK)
        )
        self.decoder = zlib.decompressobj()
        self.prev = bytes(info.width * _CHANNELS[info.color_type])
        self.batch_rows = max(1, _BATCH_BYTES // max(len(self.prev) + 1, 3 * info.width))
        self.rows_read = 0
        self.digest = hashlib.sha256()

    def _inflate(self, count):
        """从剩余压缩数据中最多取指定字节，拒绝尾随的第二条流。"""
        out = bytearray()
        try:
            while len(out) < count:
                part = self.decoder.unconsumed_tail or next(self.chunks, b"")
                decoded = self.decoder.decompress(part, count - len(out))
                if self.decoder.unused_data:
                    raise ValueError("Trailing data in PNG zlib stream")
                out.extend(decoded)
                if not part and not decoded:
                    break
        except zlib.error as exc:
            raise ValueError("Corrupt PNG zlib stream") from exc
        return bytes(out)

    def read_rows(self, max_rows):
        """返回最多一个有界批次的 RGB，末行同时核验流结尾与总行数。"""
        count = min(max_rows, self.batch_rows, self.info.height - self.rows_read)
        if count <= 0:
            return b""
        need = count * (len(self.prev) + 1)
        scan = self._inflate(need)
        if len(scan) != need:
            raise ValueError("Truncated PNG scanlines")
        rgb, self.prev = get_native().png_unfilter_to_rgb(
            scan, self.prev, self.info.width, self.info.color_type, self.info.palette, self.info.trns
        )
        self.rows_read += count
        self.digest.update(rgb)
        if self.rows_read == self.info.height and (self._inflate(1) or not self.decoder.eof):
            raise ValueError("Incorrect PNG scanline length or truncated zlib stream")
        return rgb


def _page_bounds(width, options):
    """按原生规划器的取整规则计算请求的目标页高、下限和上限。"""
    raw = width * options.target_aspect_ratio
    if not math.isfinite(raw) or raw > (2**64 - 1) / 4:
        raise ValueError("target height overflow")
    raw_target = max(1, math.floor(raw + 0.5))
    target = raw_target
    upper = max(1, raw_target * 3 // 2)
    cap = options.max_page_height_px
    if cap is not None and upper > cap:
        upper = max(1, cap)
        target = min(raw_target, max(1, upper * 5 // 6))
    lower = min(upper, max(1, target * 3 // 5))
    return target, lower, upper


def _band_geometry(info, options):
    """按原规划器的目标页高计算窗口与重叠区，并限制分析网格和原像素缓冲。"""
    target, _, upper = _page_bounds(info.width, options)
    div = math.ceil(info.width / 768)
    aw = math.ceil(info.width / div)
    ram = min(36_000_000, ip._MAX_MONOLITHIC_PIXELS) // info.width
    by_analysis = max(1, options.max_analysis_pixels // aw) * div
    band = min(info.height, ram, max(min(max(6 * max(target, upper), 12_000), by_analysis), 2 * upper + 1, 256))
    return band, min(band // 2, 2 * max(upper, target))


class _StoredImage(StreamObject):
    """已编码页面共用一个临时文件，PdfWriter 仅持有各图像的压缩区间。"""

    def __init__(self, spool):
        """保留临时文件引用直至写完整个 PDF。"""
        super().__init__()
        self.spool = spool

    def set_data(self, data):
        """在提交页时暂存 Flate 或 JPEG 码流，立即释放其内存。"""
        self.offset = self.spool.tell()
        self.length = self.spool.write(data)

    def write_to_stream(self, stream, *args, **kwargs):
        """只为当前对象读回码流，沿用 pypdf 原有序列化以保证字节一致。"""
        self.spool.seek(self.offset)
        self._data = self.spool.read(self.length)
        try:
            super().write_to_stream(stream, *args, **kwargs)
        finally:
            self._data = b""


def _write_page(writer, spool, rgb, width, height, dpi, encoding, color, intent):
    """使用与整图路径相同的物理尺寸、编码参数与图像对象布局。"""
    ip._add_rgb_page(
        writer,
        rgb,
        (width, height),
        (width * 72.0 / dpi, height * 72.0 / dpi),
        encoding,
        color_space=color,
        intent=intent,
        image_stream=_StoredImage(spool),
    )


def _reserve_rows(buf, byte_count):
    """一次预留当前窗口的精确长度，避免逐批扩容造成多个大块驻留。"""
    pos = buf.tell()
    if byte_count > pos:
        buf.seek(byte_count - 1)
        buf.write(b"\0")
        buf.seek(pos)


def _write_single_page(writer: PdfWriter, reader: PngBandReader, dpi: float, color: ArrayObject | None, intent: str) -> None:
    """逐批压缩规范 RGB，整页只保留 Flate 码流，不为满足整图内存上限而切页。"""
    info = reader.info
    compressor = zlib.compressobj(level=1)
    with BytesIO() as encoded:
        while rows := reader.read_rows(info.height):
            encoded.write(compressor.compress(rows))
        encoded.write(compressor.flush())
        ip._add_rgb_page(
            writer,
            None,
            (info.width, info.height),
            (info.width * 72.0 / dpi, info.height * 72.0 / dpi),
            "flate_rgb",
            color_space=color,
            intent=intent,
            flate_source=encoded.getvalue(),
        )


def prepare_streaming_png(data, info, options, intent="/Perceptual"):
    """逐窗规划，立即编码已确认的切片；下一窗只保留未提交的原像素。"""
    reader = PngBandReader(data, info)
    if not options._should_paginate(info.width, info.height):
        with PdfWriter() as writer, BytesIO() as out:
            writer.add_metadata({"/Producer": "DocVortex image pagination"})
            _write_single_page(writer, reader, options.dpi, ip._pdf_color_space(writer, info.icc_profile), intent)
            diagnostics = ()
            if info.icc_profile and intent != "/Perceptual":
                diagnostics = (ip.PaginationDiagnostic("pdf_image_rendering_intent", intent),)
            plan = ip.ImagePaginationPlan(
                hashlib.sha256(data).hexdigest(),
                reader.digest.hexdigest(),
                info.width,
                info.height,
                (0, info.height),
                options,
                "not_needed",
                diagnostics,
                source_mode=info.source_mode,
                normalized_icc_sha256=hashlib.sha256(info.icc_profile).hexdigest() if info.icc_profile else None,
            )
            writer.write(out)
            return ip.PreparedImagePdf(out.getvalue(), plan)
    band, reserve = _band_geometry(info, options)
    limit = band
    stride = info.width * 3
    cuts = [0]
    table, soft = [], []
    summary = [0] * 6
    edges_left = options.max_search_edges
    max_rows = ip._MAX_MONOLITHIC_PIXELS // info.width
    buf = BytesIO()
    encoding = "slice_jpeg" if options.encoding == "jpeg" else "flate_rgb"

    def plan_window(window, height, pages_left, cap):
        """初次规划和重试共用剩余搜索预算，每次按原生统计扣除实际开销。"""
        nonlocal edges_left
        if edges_left <= 0:
            raise ip.ImagePaginationLimitError("resource_limit: search edge budget exceeded")
        try:
            result = get_native().image_partition_plan(
                window,
                info.width,
                height,
                options.target_aspect_ratio,
                options.max_analysis_pixels,
                options.max_candidates,
                edges_left,
                pages_left,
                protected_ranges=(),
                max_page_height=cap,
                stage_guards=None,
            )
        except MemoryError as exc:
            raise ip.ImagePaginationLimitError(str(exc)) from exc
        stats = result[3]
        edges_left -= stats[5]
        return result

    with TemporaryFile() as spool, PdfWriter() as writer:
        writer.add_metadata({"/Producer": "DocVortex image pagination"})
        color = ip._pdf_color_space(writer, info.icc_profile)
        while (origin := cuts[-1]) < info.height:
            _reserve_rows(buf, min(info.height - origin, limit) * stride)
            while reader.rows_read < min(info.height, origin + limit):
                buf.write(reader.read_rows(origin + limit - reader.rows_read))
            h = reader.rows_read - origin
            # BytesIO 的不可变快照可由 PyO3 零拷贝借用，避免复制整窗。
            window = memoryview(buf.getvalue())[: h * stride]
            pages_left = options.max_pages - (len(cuts) - 1)
            if pages_left <= 0:
                raise ip.ImagePaginationLimitError("resource_limit: output page budget exceeded")
            cap = options.max_page_height_px
            local, _, _, stats, tb, sb = plan_window(window, h, pages_left, cap)
            stop = h if reader.rows_read == info.height else next((c for c in reversed(local[1:-1]) if c <= h - reserve), 0)
            if not stop:
                if limit < max_rows:
                    del window
                    limit = min(max_rows, limit * 2)
                    continue
                # 满窗仍被当作单页时，仅收紧一次页高，让原规划器验证内部切点。
                if len(local) <= 2 and h > 64 and (cap is None or cap >= h):
                    forced_cap = max(64, min(round(info.width * options.target_aspect_ratio), h * 3 // 4))
                    local, _, _, stats, tb, sb = plan_window(window, h, pages_left, forced_cap)
                if len(local) <= 2:
                    raise ip.ImagePaginationLimitError("Single unpartitionable region exceeds streaming band pixel budget")
                stop = local[-2]
            for a, b in zip(local, local[1:]):
                if b > stop:
                    break
                _write_page(
                    writer, spool, window[a * stride : b * stride], info.width, b - a, options.dpi, encoding, color, intent
                )
                cuts.append(origin + b)
            table.extend((origin + a, origin + b) for a, b in tb if 0 < a <= stop)
            # 软切点在开区间内，证据可跨越本次提交的末行。
            for a, b in sb:
                index = bisect_right(local, a)
                if index < len(local) and local[index] < b and local[index] <= stop:
                    soft.append((origin + a, origin + b))
            # 记录实际提交区的最小分析宽度；计算工作量含各窗口的重叠区。
            summary[0] = min(summary[0] or stats[0], stats[0])
            summary[1] += math.ceil(stop / math.ceil(info.width / stats[0]))
            for i in range(2, 5):
                summary[i] += stats[i]
            del window
            if stop == h:
                buf.close()
                break
            tail = (h - stop) * stride
            with buf.getbuffer() as storage:
                storage[:tail] = storage[stop * stride : h * stride]
            buf.seek(tail)
            limit = band
        summary[5] = options.max_search_edges - edges_left
        _, lower, upper = _page_bounds(info.width, options)
        tall = [(a, b) for a, b in zip(cuts, cuts[1:]) if b - a > upper]
        short = [(a, b) for a, b in zip(cuts, cuts[1:]) if b - a < lower]
        status, diagnostics = ip._partition_diagnostics(cuts, tall, short, summary, table, soft)
        if info.icc_profile and intent != "/Perceptual":
            diagnostics.append(ip.PaginationDiagnostic("pdf_image_rendering_intent", intent))
        plan = ip.ImagePaginationPlan(
            hashlib.sha256(data).hexdigest(),
            reader.digest.hexdigest(),
            info.width,
            info.height,
            tuple(cuts),
            options,
            status,
            tuple(diagnostics),
            source_mode=info.source_mode,
            pixel_encoding=encoding,
            normalized_icc_sha256=hashlib.sha256(info.icc_profile).hexdigest() if info.icc_profile else None,
        )
        with BytesIO() as out:
            writer.write(out)
            return ip.PreparedImagePdf(out.getvalue(), plan)


def replay_streaming_png(data, info, plan):
    """按冻结切点重读行并逐页写入，核对规范像素和 ICC 摘要。"""
    if (info.width, info.height) != (plan.width_px, plan.height_px):
        raise ValueError("Image does not match the plan's normalized geometry")
    if plan.pixel_encoding not in {"flate_rgb", "slice_jpeg"}:
        raise ValueError("Unsupported streaming PNG encoding")
    profile = info.icc_profile
    # 未记录编码选项的历史计划可以没有 ICC 身份，重放时沿用其 DeviceRGB。
    if plan.normalized_icc_sha256 is None and "encoding" in plan._omitted_options:
        profile = None
    if (hashlib.sha256(profile).hexdigest() if profile else None) != plan.normalized_icc_sha256:
        raise ValueError("Image color profile does not match the frozen plan")
    reader = PngBandReader(data, info)
    with TemporaryFile() as spool, PdfWriter() as writer:
        writer.add_metadata({"/Producer": "DocVortex image pagination"})
        color = ip._pdf_color_space(writer, profile)
        intent = ip._plan_intent(plan)
        tallest = max(b - a for a, b in zip(plan.cuts, plan.cuts[1:]))
        if plan.status == "not_needed" and plan.pixel_encoding == "flate_rgb":
            _write_single_page(writer, reader, plan.options.dpi, color, intent)
        elif tallest * info.width > ip._MAX_MONOLITHIC_PIXELS:
            raise ip.ImagePaginationLimitError("Single unpartitionable region exceeds streaming band pixel budget")
        else:
            with BytesIO() as fragment:
                _reserve_rows(fragment, tallest * info.width * 3)
                for a, b in zip(plan.cuts, plan.cuts[1:]):
                    fragment.seek(0)
                    while reader.rows_read < b:
                        fragment.write(reader.read_rows(b - reader.rows_read))
                    with fragment.getbuffer() as rgb:
                        _write_page(
                            writer,
                            spool,
                            rgb[: fragment.tell()],
                            info.width,
                            b - a,
                            plan.options.dpi,
                            plan.pixel_encoding,
                            color,
                            intent,
                        )
        if reader.digest.hexdigest() != plan.normalized_sha256:
            raise ValueError("Image pixels do not match the frozen plan")
        with BytesIO() as out:
            writer.write(out)
            return ip.PreparedImagePdf(out.getvalue(), plan)
