"""各导出入口共享的图片命名、冲突分配与引用改写。"""

from __future__ import annotations

import html
import re
from collections.abc import Callable
from io import BytesIO
from pathlib import PurePosixPath
from urllib.parse import unquote

from ..assets import AssetStore, parse_image_data_uri_strict, validate_image_payload, validate_image_sidecar_path
from ..content.tree import iter_child_blocks, iter_image_payloads
from ..foundation._image_payload import validate_decoded_raster_size
from ..foundation.image_encoding import encode_webp_for_export
from ..schema import (
    AlgorithmBodyBlock,
    BlockBase,
    ChartBlock,
    ChartBodyBlock,
    CodeBlock,
    CodeBodyBlock,
    ImageBlock,
    ImageBodyBlock,
    ImagePayloadBlock,
    MiddleJson,
    TableBlock,
    TableBodyBlock,
)

_HTML_IMAGE_SOURCE_RE = re.compile(
    r"(?P<prefix><img\b(?:[^>\"']|\"[^\"]*\"|'[^']*')*?\s+src\s*=\s*)"
    r"(?:(?P<quote>[\"'])(?P<quoted>.*?)(?P=quote)|(?P<unquoted>[^\s>]+))",
    re.IGNORECASE | re.DOTALL,
)
_IMAGE_EXTENSIONS = frozenset({"jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "svg"})


def _register_image(
    assets: AssetStore,
    payload: bytes,
    extension: str,
    *,
    page_idx: int,
    owner: BlockBase,
    ordinal: int | None = None,
) -> str:
    """按原始页和视觉父块命名，冲突后缀独立于正文图片序号。"""
    extension = extension.lower().lstrip(".") or "jpg"
    if extension not in _IMAGE_EXTENSIONS:
        raise ValueError(f"Unsupported image extension: {extension}")
    validate_image_payload(payload, extension)
    if owner.index is None:
        raise ValueError("Image owner must have a block index")
    kind = str(owner.type)
    if ordinal is not None and kind != "image":
        kind += "_image"
    suffix = f"_{ordinal}" if ordinal is not None else ""
    return _add_image(assets, f"images/page_{page_idx}_{kind}_{owner.index}{suffix}", extension, payload)


def _add_image(assets: AssetStore, stem: str, extension: str, payload: bytes, *, occupied: set[str] | None = None) -> str:
    """为原图与转码副本统一分配无冲突的相对路径。"""
    for attempt in range(10000):
        duplicate = f"_duplicate_{attempt}" if attempt else ""
        path = validate_image_sidecar_path(f"{stem}{duplicate}.{extension}")
        if occupied is not None and path.casefold() in occupied and path not in assets:
            continue
        if path not in assets or assets[path] == payload:
            assets.add(path, payload)
            if occupied is not None:
                occupied.add(path.casefold())
            return path
    raise ValueError("Too many conflicting image assets")


def _rewrite_markup_sources(content: str, resolve: Callable[[str, int], str | None]) -> str:
    """按出现顺序解析 img 的 src，原样保留未命中的地址与标签其它部分。"""
    ordinal = 0

    def replace_source(match: re.Match[str]) -> str:
        """外链也计入图片序号，只替换命中的属性值。"""
        nonlocal ordinal
        ordinal += 1
        group = "quoted" if match.group("quote") else "unquoted"
        path = resolve(html.unescape(match.group(group)).strip(), ordinal)
        if path is None:
            return match.group(0)
        start, end = match.span(group)
        original = match.group(0)
        return original[: start - match.start()] + html.escape(path) + original[end - match.start() :]

    return _HTML_IMAGE_SOURCE_RE.sub(replace_source, content)


def _prepare_latex_images(document: MiddleJson, assets: AssetStore) -> AssetStore:
    """仅改写本次 TeX 导出的独占副本，保留其它格式所用的 WebP 原件。"""
    webp = {path for path in assets if path.lower().endswith(".webp")}
    if not webp:
        return assets
    from PIL import Image

    result = AssetStore({path: data for path, data in assets.items() if path not in webp})
    # 导出文件或解压到大小写不敏感的卷时，转码副本也不能覆盖已有素材。
    occupied = {path.casefold() for path in result}
    paths: dict[str, str] = {}

    def converted_path(path: str) -> str:
        """按需转码本地 WebP，同一素材的多处引用共用一份 JPEG 或 PNG。"""
        if path not in paths:
            data = assets[path]
            validate_image_payload(data, "webp")
            with BytesIO(data) as source, Image.open(source, formats=["WEBP"]) as image:
                validate_decoded_raster_size(*image.size)
                artifact = encode_webp_for_export(image, data)
            paths[path] = _add_image(result, path.rsplit(".", 1)[0], artifact.extension, artifact.data, occupied=occupied)
        return paths[path]

    def resolve_source(source: str, _ordinal: int) -> str | None:
        """只处理素材集合内的 WebP，不解引用外部资源。"""
        if not source.lower().endswith(".webp"):
            return None
        try:
            path = validate_image_sidecar_path(unquote(source))
        except ValueError:
            return None
        return converted_path(path) if path in webp else None

    for page in document.pages:
        for block in page.blocks:
            for image in iter_image_payloads(block):
                if image.image_path and image.image_path in webp:
                    image.image_path = converted_path(image.image_path)
                if isinstance(image, (ImageBodyBlock, TableBodyBlock, ChartBodyBlock)):
                    image.content = _rewrite_markup_sources(image.content, resolve_source)
    return result


def _materialize_markup(
    content: str,
    assets: AssetStore,
    *,
    page_idx: int,
    owner: BlockBase,
    asset_resolver: Callable[[str], bytes] | None,
) -> str:
    """按所有 img src 的出现顺序编号，仅替换图片引用的值。"""

    def resolve_source(source: str, ordinal: int) -> str | None:
        """内嵌图片及宿主提供的相对路径按原顺序物化。"""
        if source.startswith("data:"):
            payload, extension = parse_image_data_uri_strict(source)
        elif re.match(r"^[A-Za-z][A-Za-z0-9+.-]*:", source) or asset_resolver is None:
            return None
        else:
            safe_path = validate_image_sidecar_path(unquote(source))
            payload = asset_resolver(safe_path)
            extension = PurePosixPath(safe_path).suffix.lstrip(".")
        return _register_image(assets, payload, extension, page_idx=page_idx, owner=owner, ordinal=ordinal)

    return _rewrite_markup_sources(content, resolve_source)


def _materialize_images(
    middle_json: MiddleJson,
    assets: AssetStore | None = None,
    *,
    image_resolver: Callable[[ImagePayloadBlock, int], tuple[bytes, str] | None] | None = None,
    asset_resolver: Callable[[str], bytes] | None = None,
) -> tuple[MiddleJson, AssetStore]:
    """先复制调用方文档，再在独占副本上完成素材命名和引用回填。"""
    return _materialize_owned_images(
        middle_json.model_copy(deep=True), assets, image_resolver=image_resolver, asset_resolver=asset_resolver
    )


def _materialize_owned_images(
    document: MiddleJson,
    assets: AssetStore | None = None,
    *,
    image_resolver: Callable[[ImagePayloadBlock, int], tuple[bytes, str] | None] | None = None,
    asset_resolver: Callable[[str], bytes] | None = None,
) -> tuple[MiddleJson, AssetStore]:
    """原地物化内部独占文档，始终复制素材索引；失败后的局部文档由调用方丢弃。"""
    result = assets.copy() if assets is not None else AssetStore()
    for page in document.pages:
        pending = [(block, block) for block in reversed(page.blocks)]
        while pending:
            block, owner = pending.pop()
            if isinstance(block, (CodeBlock, CodeBodyBlock, AlgorithmBodyBlock)):
                continue
            if isinstance(block, (ImageBlock, TableBlock, ChartBlock)):
                owner = block
            if isinstance(block, ImagePayloadBlock):
                resolved = None
                if image_resolver is not None:
                    resolved = image_resolver(block, page.page_idx)
                elif block.image_base64 is not None:
                    resolved = parse_image_data_uri_strict(block.image_base64)
                if resolved is not None:
                    payload, extension = resolved
                    block.image_path = _register_image(result, payload, extension, page_idx=page.page_idx, owner=owner)
                    block.image_base64 = None
                    block.image_url = None
                elif image_resolver is None and block.image_path and block.image_path in result:
                    block.image_url = None
            if isinstance(block, (ImageBodyBlock, TableBodyBlock, ChartBodyBlock)):
                block.content = _materialize_markup(
                    block.content, result, page_idx=page.page_idx, owner=owner, asset_resolver=asset_resolver
                )
            pending.extend((child, owner) for child in reversed(list(iter_child_blocks(block))))
    return document, result
