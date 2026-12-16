"""流式 PNG 路径的滤波、分页交接、资源上限和冻结重放验收。"""

import hashlib
import json
import struct
import warnings
import zlib
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from io import BytesIO
from threading import Barrier

import pytest
from PIL import Image, ImageDraw
from pypdf import PdfReader

from docvortex.document import _streaming_png as sp
from docvortex.document import image_pagination as ip


def _chunk(kind, data):
    """构造带真实长度和 CRC 的 PNG 块。"""
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def _png(width, height, kind, payload, *, depth=8, interlace=0, chunks=(), piece=233):
    """将现成的 zlib 流分成不与行边界对齐的 IDAT。"""
    header = struct.pack(">IIBBBBB", width, height, depth, kind, 0, 0, interlace)
    parts = [_chunk(b"IDAT", payload[i : i + piece]) for i in range(0, len(payload), piece)]
    return (
        sp._SIGNATURE
        + _chunk(b"IHDR", header)
        + b"".join(_chunk(k, v) for k, v in chunks)
        + b"".join(parts)
        + _chunk(b"IEND", b"")
    )


def _samples(kind):
    """独立编码五类行滤波，令像素值覆盖调色板端点、透明键和连续 alpha。"""
    width, height = 65, 257
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[kind]
    prev = bytes(width * channels)
    out = bytearray()
    for y in range(height):
        method = y % 5
        out.append(method)
        raw = bytes((v + y) % 256 for v in range(len(prev)))
        for x, v in enumerate(raw):
            a = raw[x - channels] if x >= channels else 0
            b = prev[x]
            c = prev[x - channels] if x >= channels else 0
            p = a + b - c
            pred = (0, a, b, (a + b) // 2, min((a, b, c), key=lambda n: abs(n - p)))[method]
            out.append((v - pred) % 256)
        prev = raw
    return width, height, zlib.compress(out)


@pytest.mark.parametrize("kind", [0, 2, 3, 4, 6])
def test_filtered_batches_match_pillow(kind, monkeypatch):
    """对照 Pillow，逐字节核验跨 IDAT、跨批次的解滤波、色键、合成与 ICC。"""
    w, h, payload = _samples(kind)
    profile = bytearray(128)
    profile[:4] = (128).to_bytes(4, "big")
    profile[16:20] = b"RGB "
    profile[36:40] = b"acsp"
    chunks = [(b"iCCP", b"RGB\0\0" + zlib.compress(profile))]
    if kind == 3:
        chunks += [(b"PLTE", bytes(range(256)) * 3), (b"tRNS", bytes(range(161)))]
    elif kind in (0, 2):
        chunks.append((b"tRNS", b"\0\x07" if kind == 0 else bytes((0, 1, 0, 2, 0, 3))))
    data = _png(w, h, kind, payload, chunks=chunks)
    with ip._normalized_image(data, w * h) as (im, mode, _):
        expected = im.tobytes()
        expected_profile = im.info.get("icc_profile")
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    monkeypatch.setattr(sp, "_INPUT_CHUNK", 31)
    monkeypatch.setattr(sp, "_BATCH_BYTES", 1000)
    info = sp.probe_png(data)
    reader = sp.PngBandReader(data, info)
    decoded = b"".join(iter(lambda: reader.read_rows(2), b""))
    assert (info.source_mode, info.icc_profile, decoded) == (mode, expected_profile, expected)
    assert reader.digest.hexdigest() == hashlib.sha256(expected).hexdigest()
    prepared = ip.prepare_image_pdf(data, pagination=ip.ImagePaginationOptions())
    pdf = PdfReader(BytesIO(prepared.pdf_bytes))
    images = [p["/Resources"]["/XObject"]["/Image0"] for p in pdf.pages]
    assert b"".join(im.get_data() for im in images) == expected
    if expected_profile:
        # 早期计划缺少编码选项和 ICC 身份，同一 PNG 应能重放为无 ICC 的历史 PDF。
        historical = prepared.plan.to_dict()
        del historical["options"]["encoding"], historical["normalized_icc_sha256"]
        old_plan = ip.ImagePaginationPlan.from_dict(historical)
        assert ip.replay_image_pdf(data, plan=old_plan).pdf_bytes == ip._encode_pdf(expected, old_plan)
        assert all(im["/ColorSpace"][1].get_object().get_data() == expected_profile for im in images)
    assert ip.replay_image_pdf(data, plan=prepared.plan).pdf_bytes == prepared.pdf_bytes


def test_all_white_matte_rounding_pairs():
    """穷举每种通道值与 alpha 的组合，核验与 Pillow 白底 paste 的舍入一致。"""
    raw = bytes(v for a in range(256) for c in range(256) for v in (c, a))
    scan = b"".join(b"\0" + raw[i : i + 512] for i in range(0, len(raw), 512))
    actual, _ = sp.get_native().png_unfilter_to_rgb(scan, bytes(512), 256, 4)
    with (
        Image.frombytes("LA", (256, 256), raw) as image,
        image.convert("RGBA") as rgba,
        Image.new("RGB", image.size, "white") as white,
    ):
        white.paste(rgba, mask=rgba.getchannel("A"))
        assert actual == white.tobytes()


def _article(width=96, height=2551):
    """在每个规划窗口前后都放置文字色块，令多个相邻窗口实际交接。"""
    with Image.new("RGB", (width, height), "white") as image, BytesIO() as out:
        draw = ImageDraw.Draw(image)
        for top in range(10, image.height, 23):
            draw.rectangle((8, top, width - 11, min(top + 5, image.height - 1)), fill=(10, 20, top % 128))
        image.save(out, format="PNG")
        return out.getvalue(), image.tobytes()


@pytest.mark.parametrize("threshold", [0, 50_000_000])
def test_ratio_gates_planning_before_slice_cap(monkeypatch: pytest.MonkeyPatch, threshold: int) -> None:
    """高宽比恰好到阈值时保持单页，超出一行后两种解码路径都遵守切片上限。"""
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", threshold)
    options = ip.ImagePaginationOptions(target_aspect_ratio=1.5, max_page_height_px=150)
    ordinary, _ = _article(240, 540)
    long_image, _ = _article(240, 541)
    assert ip.prepare_image_pdf(ordinary, pagination=options).plan.status == "not_needed"
    plan = ip.prepare_image_pdf(long_image, pagination=options).plan
    assert plan.status == "partitioned"
    assert max(b - a for a, b in zip(plan.cuts, plan.cuts[1:])) <= 150


@pytest.mark.parametrize("budget_rows", [200, 400])
def test_large_portrait_streams_one_lossless_page_and_replays_old_cuts(
    monkeypatch: pytest.MonkeyPatch, budget_rows: int
) -> None:
    """缩小整图预算，普通竖图应逐行封成一页，旧版已拆开的计划仍按原切点重放。"""
    data, rgb = _article(240, 370)
    options = ip.ImagePaginationOptions(max_page_height_px=150)
    reference = ip.prepare_image_pdf(data, pagination=options)
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", 240 * budget_rows)
    monkeypatch.setattr(sp, "_BATCH_BYTES", 4096)
    if budget_rows < 370:
        with pytest.raises(ip.ImagePaginationLimitError, match="in-memory"):
            ip.prepare_image_pdf(data, pagination=replace(options, encoding="jpeg"))
    monkeypatch.delattr(Image, "open")
    prepared = ip.prepare_image_pdf(data, pagination=options)
    assert prepared.plan.status == "not_needed" and prepared.plan.cuts == (0, 370)
    assert prepared.plan.normalized_sha256 == hashlib.sha256(rgb).hexdigest()
    # 分批和整图压缩可能产生不同的 Flate 码流，跨路径核对页面布局和解压后的原始像素。
    assert prepared.plan == reference.plan
    (page,) = PdfReader(BytesIO(prepared.pdf_bytes)).pages
    (expected,) = PdfReader(BytesIO(reference.pdf_bytes)).pages
    assert page.mediabox == expected.mediabox
    assert page.get_contents().get_data() == expected.get_contents().get_data()
    image = page["/Resources"]["/XObject"]["/Image0"]
    assert (image["/Width"], image["/Height"], image["/Filter"]) == (240, 370, "/FlateDecode")
    assert image.get_data() == rgb
    assert ip.replay_image_pdf(data, plan=prepared.plan).pdf_bytes == prepared.pdf_bytes
    old = replace(prepared.plan, algorithm_version="image-pagination-v8", cuts=(0, 125, 250, 370), status="partitioned")
    assert ip.replay_image_pdf(data, plan=old).pdf_bytes == ip._encode_pdf(rgb, old)
    with pytest.raises(ip.ImagePaginationLimitError, match="source|budget"):
        ip.prepare_image_pdf(data, pagination=replace(options, max_source_pixels=240 * 370 - 1))


@pytest.mark.parametrize("encoding", ["lossless", "jpeg"])
def test_windows_and_frozen_replay(monkeypatch, encoding):
    """强制多窗分页并禁止重放规划；核对交接像素、PDF 字节、诊断和身份错误。"""
    data, expected = _article()
    options = ip.ImagePaginationOptions(max_analysis_pixels=60_000, encoding=encoding)
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    native = sp.get_native()
    planner = native.image_partition_plan
    windows = []

    def track(rgb, width, height, *args, **kwargs):
        """核对窗口内容在原图中的实际起点与终点。"""
        assert bytes(rgb) in expected
        windows.append((width, height))
        return planner(rgb, width, height, *args, **kwargs)

    def forbidden(*args, **kwargs):
        """确保没有全图解码，冻结重放也不能调用规划函数。"""
        pytest.fail("unexpected Pillow decode or planner call")

    monkeypatch.setattr(Image, "open", forbidden)
    monkeypatch.setattr(native, "image_partition_plan", track)
    prepared = ip.prepare_image_pdf(data, pagination=options)
    plan = prepared.plan
    assert len(windows) > 2 and max(h for _, h in windows) <= 625
    assert plan.normalized_sha256 == hashlib.sha256(expected).hexdigest()
    assert plan.pixel_encoding == ("slice_jpeg" if encoding == "jpeg" else "flate_rgb")
    stats = json.loads(next(d.message for d in plan.diagnostics if d.code == "analysis_summary"))
    assert stats.keys() == {
        "analysis_width",
        "analysis_height",
        "components",
        "safe_candidates",
        "rejected_candidates",
        "search_edges",
    }
    assert stats["analysis_width"] == 96 and stats["analysis_height"] == plan.height_px
    monkeypatch.setattr(native, "image_partition_plan", forbidden)
    replay = ip.replay_image_pdf(data, plan=ip.ImagePaginationPlan.from_dict(plan.to_dict()))
    assert replay.pdf_bytes == prepared.pdf_bytes
    for result in (prepared, replay):
        assert PdfReader(BytesIO(result.pdf_bytes)).metadata.producer == "DocVortex image pagination"
    for kwargs, match in [
        (dict(normalized_sha256="0" * 64), "pixels"),
        (dict(normalized_icc_sha256="0" * 64), "color profile"),
        (dict(width_px=95), "geometry"),
    ]:
        with pytest.raises(ValueError, match=match):
            ip.replay_image_pdf(data, plan=replace(plan, **kwargs))


def test_capped_window_retries_safe_cuts_and_charges_every_attempt(monkeypatch):
    """宽幅窗口填满也可能只选一页；逐次核对扩窗、重试的边预算和实际切点处的像素。"""
    width, height, max_rows = 350, 1150, 571
    data, rgb = _article(width, height)
    options = ip.ImagePaginationOptions(max_page_height_px=None)
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", width * max_rows)
    # 缩小首窗以在同一小样中触发多次扩窗，再达到等比缩小的 7000 像素宽样本的窗口上限。
    monkeypatch.setattr(sp, "_band_geometry", lambda *_: (128, 64))
    native = sp.get_native()
    planner = native.image_partition_plan
    attempts = []

    def track(window, w, h, ratio, analysis, candidates, edges, pages, **kwargs):
        """记录原生调用消耗的实际边数，包含最终没有提交页面的尝试。"""
        result = planner(window, w, h, ratio, analysis, candidates, edges, pages, **kwargs)
        attempts.append((h, kwargs["max_page_height"], edges, result[3][5], result[0]))
        return result

    monkeypatch.setattr(native, "image_partition_plan", track)
    plan = ip.prepare_image_pdf(data, pagination=options).plan
    assert [a[0] for a in attempts[:5]] == [128, 256, 512, max_rows, max_rows]
    assert attempts[3][1] is None and attempts[3][4] == [0, max_rows]
    assert 64 <= attempts[4][1] < max_rows and len(attempts[4][4]) > 2
    assert plan.cuts[1] == attempts[4][4][-2]
    assert plan.cuts[-1] == height
    # 原请求的目标页高为 495，下限为 297，重试时临时收紧的页高不改变诊断。
    expected_short = [(a, b) for a, b in zip(plan.cuts, plan.cuts[1:]) if b - a < 297]
    assert expected_short
    assert [d.source_y_range for d in plan.diagnostics if d.code == "short_region"] == expected_short
    for cut in plan.cuts[1:-1]:
        assert rgb[(cut - 1) * width * 3 : (cut + 1) * width * 3] == b"\xff" * (2 * width * 3)
    remaining = options.max_search_edges
    for _, _, budget, used, _ in attempts:
        assert budget == remaining
        remaining -= used
    stats = json.loads(next(d.message for d in plan.diagnostics if d.code == "analysis_summary"))
    assert stats["search_edges"] == options.max_search_edges - remaining
    # 正好用完前四次调用的预算时，强制页高的重试也必须被拦住。
    budget = sum(a[3] for a in attempts[:4])
    attempts.clear()
    with pytest.raises(ip.ImagePaginationLimitError, match="search edge budget exceeded"):
        ip.prepare_image_pdf(data, pagination=replace(options, max_search_edges=budget))
    assert len(attempts) == 4


def test_search_budget_shared_between_committed_windows(monkeypatch):
    """每个窗口的搜索都可单独完成，但多个已提交窗口的总开销不能超过请求预算。"""
    data, _ = _article()
    options = ip.ImagePaginationOptions(max_analysis_pixels=60_000, max_search_edges=2000)
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    with pytest.raises(ip.ImagePaginationLimitError, match="search edge budget exceeded"):
        ip.prepare_image_pdf(data, pagination=options)


@pytest.mark.parametrize(
    "payload",
    [
        zlib.compress(b"\0" * 21)[:-2],
        zlib.compress(b"\0" * 20),
        zlib.compress(b"\0" * 22),
        zlib.compress(b"\0" * 21) + b"x",
        zlib.compress(b"\0" * 21) + zlib.compress(b""),
        b"not-zlib",
    ],
)
def test_rejects_corrupt_idat(payload, monkeypatch):
    """截断、缺行、多行、尾部字节及第二个流必须失败，包括跨块的尾部。"""
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    with pytest.raises(ValueError, match="PNG"):
        ip.prepare_image_pdf(_png(2, 7, 0, payload, piece=1), pagination=ip.ImagePaginationOptions())


def test_chunk_preflight_and_resource_precedence(monkeypatch):
    """损坏头链必须拒绝；超源预算、多帧和整图预算依序生效且不触及像素。"""
    opts = ip.ImagePaginationOptions()
    actl = ((b"acTL", struct.pack(">II", 2, 0)),)
    invalid_pixels = b"not decoded"
    for size, chunks, error in [
        ((20_000, 20_000), actl, "Decoded source"),
        ((16_000, 16_000), actl, "single-frame"),
        ((16_000, 16_000), (), "in-memory"),
    ]:
        with pytest.raises(ValueError, match=error):
            ip.prepare_image_pdf(_png(*size, 2, invalid_pixels, chunks=chunks), pagination=opts)
    data = _png(1, 1, 2, zlib.compress(b"\0" * 4))
    for damaged in [data[:-1], data[:33] + data[-12:], data[:8] + data[33:], data[:-13] + b"\x08" + data[-12:]]:
        with pytest.raises(ValueError, match="PNG"):
            sp.probe_png(damaged)
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    assert not sp.probe_png(_png(20, 101, 2, invalid_pixels, interlace=1)).eligible(opts)
    assert not sp.probe_png(_png(20, 101, 0, invalid_pixels, depth=16)).eligible(opts)
    assert not sp.probe_png(_png(8193, 24000, 2, invalid_pixels)).eligible(opts)
    assert not sp.probe_png(_png(20, 101, 2, invalid_pixels, chunks=((b"eXIf", b"broken"),))).eligible(opts)
    assert not sp.probe_png(_png(20, 101, 2, invalid_pixels)).eligible(replace(opts, mode="none"))


def test_rejects_oversized_icc_and_grayscale_drops_profile():
    """ICC 解压结果有独立上限；灰度源不绑定 RGB 配置。"""
    chunk = ((b"iCCP", b"RGB\0\0" + zlib.compress(bytes(4 * 1024 * 1024 + 1))),)
    with pytest.raises(ValueError, match="ICC"):
        sp.probe_png(_png(1, 2, 2, b"x", chunks=chunk))
    assert sp.probe_png(_png(1, 2, 0, b"x", chunks=chunk)).icc_profile is None


def test_monolithic_and_pdf_guards(monkeypatch):
    """用缩小的整图预算验证 BMP、禁用分页及 PDF 解码在像素分配前退出。"""
    from docvortex.document import _single_image_pdf as single, pdf_pagination as pdf

    opts = ip.ImagePaginationOptions()
    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", 100)
    monkeypatch.setattr(single, "_MAX_MONOLITHIC_PIXELS", 100)
    monkeypatch.setattr(pdf, "_MAX_MONOLITHIC_PIXELS", 100)
    with Image.new("RGB", (10, 20)) as im, BytesIO() as out:
        im.save(out, format="BMP")
        for budget, msg in [(1000, "in-memory"), (50, "Decoded source")]:
            with pytest.raises(ip.ImagePaginationLimitError, match=msg):
                ip.prepare_image_pdf(out.getvalue(), pagination=replace(opts, max_source_pixels=budget))
        with pytest.raises(ip.ImagePaginationLimitError):
            ip.prepare_image_pdf(out.getvalue())
    image = {"/Filter": "/FlateDecode", "/Width": 10, "/Height": 20, "/BitsPerComponent": 8}
    with pytest.raises(single._NotApplicable, match="in_memory"):
        single._extract_image(image, (10, 0, 0, 20, 0, 0), "/Perceptual", opts)
    with pytest.raises(ip.ImagePaginationLimitError, match="PDF image exceeds max_source_pixels"):
        single._extract_image(image, (10, 0, 0, 20, 0, 0), "/Perceptual", replace(opts, max_source_pixels=50))
    with pytest.raises(ip.ImagePaginationLimitError, match="PDF raster"):
        pdf._render_geometry((10, 20), opts, 10)
    assert pdf._render_geometry((10, 20), opts, 10, whole_page=False) == (1, 10, 20)


def test_planning_limits_and_window_growth(monkeypatch):
    """验证分析与全局页数上限；无切点时扩窗至末行或受整窗像素预算限制。"""
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    data, _ = _article()
    for opts, error in [
        (ip.ImagePaginationOptions(max_analysis_pixels=100), "analysis budget"),
        (ip.ImagePaginationOptions(max_pages=2), "page budget"),
    ]:
        with pytest.raises(ip.ImagePaginationLimitError, match=error):
            ip.prepare_image_pdf(data, pagination=opts)
    blank = _png(192, 1600, 0, zlib.compress((b"\0" + b"\xff" * 192) * 1600))
    opts = ip.ImagePaginationOptions(max_analysis_pixels=192 * 900)
    with warnings.catch_warnings():
        warnings.simplefilter("error", Image.DecompressionBombWarning)
        retained = ip.prepare_image_pdf(blank, pagination=opts)
        assert retained.plan.status == "no_safe_partition"
        with monkeypatch.context() as replay:
            replay.delattr(Image, "open")
            assert ip.replay_image_pdf(blank, plan=retained.plan).pdf_bytes == retained.pdf_bytes
        monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", 192 * 1000)
        with pytest.raises(ip.ImagePaginationLimitError, match="unpartitionable"):
            ip.prepare_image_pdf(blank, pagination=opts)


@pytest.mark.parametrize("endian,order", [("<", b"II"), (">", b"MM")])
def test_exif_and_protected_sources_use_monolithic_path(monkeypatch, endian, order):
    """两个字节序的 EXIF 方向和 PDF 原生保护参数均保留整图规范化。"""
    data, _ = _article()
    exif = order + struct.pack(endian + "HIHHHIH2xI", 42, 8, 1, 274, 3, 1, 6, 0)
    rotated = data[:33] + _chunk(b"eXIf", exif) + data[33:]
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)

    def forbidden(*args):
        """这些源若被送入流式路径会跳过方向修正或 PDF 区间保护。"""
        pytest.fail("unexpected streaming path")

    monkeypatch.setattr(sp, "prepare_streaming_png", forbidden)
    options = ip.ImagePaginationOptions()
    assert sp.probe_png(rotated).orientation == 6
    plan = ip.prepare_image_pdf(rotated, pagination=options).plan
    assert (plan.width_px, plan.height_px, plan.source_orientation) == (2551, 96, 6)
    for kwargs in (dict(protected_ranges=((10, 20),)), dict(stage_guards=((), ()))):
        assert ip._prepare_image_pdf(data, pagination=options, **kwargs).plan.page_count > 1


@pytest.mark.parametrize("kind", [b"iTXt", b"tEXt", b"zTXt"])
def test_text_orientation_falls_back_and_replays_rotated_pixels(monkeypatch, kind):
    """XMP 和原始 EXIF 文本均交给 Pillow 转正；后续普通 eXIf 也不能重新启用流式处理。"""
    data, rgb = _article()
    exif = Image.Exif()
    exif[274] = 6
    if kind == b"iTXt":
        payload = b"XML:com.adobe.xmp\0\0\0\0\0<tiff:Orientation>6</tiff:Orientation>"
    else:
        raw = exif.tobytes()
        profile = f"\nexif\n{len(raw)}\n{raw.hex()}\n".encode()
        payload = b"Raw profile type exif\0" + (profile if kind == b"tEXt" else b"\0" + zlib.compress(profile))
    text_chunk = _chunk(kind, payload)
    exif[274] = 1
    neutral = _chunk(b"eXIf", exif.tobytes()[6:])
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    options = ip.ImagePaginationOptions()
    for chunks in (text_chunk, text_chunk + neutral, neutral + text_chunk):
        info = sp.probe_png(data[:33] + chunks + data[33:])
        assert info.orientation == 0 and not info.eligible(options)
    source = data[:33] + text_chunk + data[33:]
    prepared = ip.prepare_image_pdf(source, pagination=options)
    plan = prepared.plan
    assert (plan.width_px, plan.height_px, plan.source_orientation) == (2551, 96, 6)
    with Image.frombytes("RGB", (96, 2551), rgb) as original, original.transpose(Image.Transpose.ROTATE_270) as rotated:
        assert plan.normalized_sha256 == hashlib.sha256(rotated.tobytes()).hexdigest()
    assert ip.replay_image_pdf(source, plan=plan).pdf_bytes == prepared.pdf_bytes


def test_png_preflight_skips_full_probe_for_pillow_and_source_limit(monkeypatch):
    """阈值处保留 Pillow 对 IEND 的容忍；源预算超限及受保护入口也无需校验整条块链。"""
    data, _ = _article()
    data = data[:-1] + bytes([data[-1] ^ 1])
    pixels = 96 * 2551
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", pixels)

    def forbidden(*args):
        """这些路径只需头部尺寸，整份文件校验会引入额外开销和拒绝条件。"""
        pytest.fail("unexpected full PNG probe")

    monkeypatch.setattr(sp, "probe_png", forbidden)
    options = ip.ImagePaginationOptions(max_source_pixels=pixels)
    prepared = ip.prepare_image_pdf(data, pagination=options)
    assert ip.replay_image_pdf(data, plan=prepared.plan).pdf_bytes == prepared.pdf_bytes
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    with pytest.raises(ip.ImagePaginationLimitError, match="max_source_pixels"):
        ip.prepare_image_pdf(data, pagination=replace(options, max_source_pixels=pixels - 1))
    for kwargs in (dict(protected_ranges=((10, 20),)), dict(stage_guards=((), ()))):
        assert ip._prepare_image_pdf(data, pagination=options, **kwargs).plan.page_count > 1


def test_guarded_png_replay_with_bad_iend_checksum(monkeypatch):
    """受保护入口经 Pillow 接受的坏 IEND，在整图预算内可按原切点重放，超限时保留校验错误。"""
    data, _ = _article()
    data = data[:-1] + bytes([data[-1] ^ 1])
    monkeypatch.setattr(ip, "_STREAMING_THRESHOLD_PIXELS", 0)
    prepared = ip._prepare_image_pdf(data, pagination=ip.ImagePaginationOptions(), protected_ranges=((10, 20),))
    pixels = prepared.plan.width_px * prepared.plan.height_px
    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", pixels)
    assert ip.replay_image_pdf(data, plan=prepared.plan).pdf_bytes == prepared.pdf_bytes
    monkeypatch.setattr(ip, "_MAX_MONOLITHIC_PIXELS", pixels - 1)
    with pytest.raises(ValueError, match="checksum"):
        ip.replay_image_pdf(data, plan=prepared.plan)


def test_concurrent_normalization_preserves_warning_filters(monkeypatch):
    """令两次实际解码同时进入 Image.open，并在调用期间和结束后核对告警过滤器。"""
    data, _ = _article()
    original_open = Image.open
    filters, snapshot = warnings.filters, list(warnings.filters)
    opening = Barrier(2)

    def checked_open(*args, **kwargs):
        """两次读头重叠时也应看到调用方的原始过滤器。"""
        opening.wait(timeout=5)
        assert warnings.filters is filters and warnings.filters == snapshot
        return original_open(*args, **kwargs)

    def normalized_size():
        """经公共规范化流程完成一幅图片解码。"""
        with ip._normalized_image(data, 96 * 2551) as (image, _, _):
            return image.size

    monkeypatch.setattr(Image, "open", checked_open)
    with ThreadPoolExecutor(max_workers=2) as pool:
        futures = [pool.submit(normalized_size) for _ in range(2)]
        assert [f.result() for f in futures] == [(96, 2551)] * 2
    assert warnings.filters is filters and warnings.filters == snapshot


def test_bmp_size_errors_before_monolithic_decode():
    """Pillow 先行发现的超大 BMP 也返回正确预算错误，不传播默认尺寸告警。"""
    with Image.new("RGB", (3, 4)) as image, BytesIO() as out:
        image.save(out, format="BMP")
        tiny = out.getvalue()
    for side, match in [(10_000, "in-memory"), (16_000, "in-memory"), (20_000, "Decoded source")]:
        hdr = bytearray(tiny)
        struct.pack_into("<ii", hdr, 18, side, side)
        with warnings.catch_warnings(record=True) as seen:
            warnings.simplefilter("always")
            with pytest.raises(ip.ImagePaginationLimitError, match=match):
                ip.prepare_image_pdf(bytes(hdr), pagination=ip.ImagePaginationOptions())
            assert not seen


def test_idat_ranges_skip_empty_blocks_and_reject_gaps():
    """零长度块夹在有效块中仍可解码，不允许用辅助块打断压缩块链。"""
    w, h = 2, 4
    zipped = zlib.compress((b"\0\x83\x12") * h)
    head = _png(w, h, 0, zipped)[:33]
    end = _chunk(b"IEND", b"")
    for middle, valid in [(_chunk(b"IDAT", b""), True), (_chunk(b"tEXt", b"k\0v"), False)]:
        data = head + _chunk(b"IDAT", zipped[:3]) + middle + _chunk(b"IDAT", zipped[3:]) + end
        if valid:
            info = sp.probe_png(data)
            assert [n for _, n in info.idat_ranges(data)] == [3, 0, len(zipped) - 3]
            assert sp.PngBandReader(data, info).read_rows(h) == (b"\x83" * 3 + b"\x12" * 3) * h
        else:
            with pytest.raises(ValueError, match="Nonconsecutive"):
                sp.probe_png(data)
