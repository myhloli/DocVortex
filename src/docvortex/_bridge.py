"""Python 协议类型与 Rust SDK 的转换边界，不在此实现解析或渲染。"""

from __future__ import annotations

import json
from dataclasses import asdict, fields
from pathlib import Path

from ._compute_backend import get_native
from .errors import DocumentError, InvalidRequestError, ResourceLimitError


def invoke(method, *args):
    """按稳定的错误类别和定位字段重建 Python 异常。"""
    native = get_native()
    try:
        return (getattr(native, method) if isinstance(method, str) else method)(*args)
    except native.SdkError as exc:
        kind, code, message, param, fmt, location = exc.args
        if location is not None:
            from .render.docx import DocxRenderError

            page, index, block = location
            raise DocxRenderError(
                message.rsplit(" (page_idx=", 1)[0], page_idx=page, block_index=index, block_type=block
            ) from None
        if code == "timeout":
            raise TimeoutError(message) from None
        if code == "cancelled":
            from concurrent.futures import CancelledError

            raise CancelledError(message) from None
        if code == "pdf_render_worker":
            raise RuntimeError(message) from None
        if fmt and fmt.startswith(("LegacyOffice", "Ofd", "Odf", "Html", "Epub")):
            from importlib import import_module

            from .analyzers.native import epub, html, ofd, office
            from .analyzers.native.office import odf

            for package in (office, ofd, odf, html, epub):
                errors = import_module(".errors", package.__name__)
                if hasattr(errors, fmt):
                    raise getattr(errors, fmt)(message) from None
        if fmt in {"MhtmlParseError", "MhtmlResourceLimitError"}:
            from .document import mhtml

            raise getattr(mhtml, fmt)(message) from None
        if fmt == "ImagePaginationLimitError":
            from .document.image_pagination import ImagePaginationLimitError

            raise ImagePaginationLimitError(message) from None
        if fmt == "UnidentifiedImageError":
            from PIL import UnidentifiedImageError

            raise UnidentifiedImageError(message) from None
        if fmt == "RuntimeError":
            raise RuntimeError(message) from None
        if fmt == "OverflowError":
            raise OverflowError(message) from None
        if kind == "AlreadyExists":
            raise FileExistsError(message) from None
        if kind == "Io":
            raise OSError(message) from None
        if kind == "ResourceLimit":
            raise ResourceLimitError(message, param) from None
        if kind == "InvalidRequest":
            raise InvalidRequestError(code, message, param) from None
        if kind == "InvalidData":
            raise ValueError(message) from None
        raise DocumentError(code, message, param) from None


def read(
    stage, source, file_suffix, source_context, page_range="", parse_mode="auto", pdf_structure="auto", keep_model_json=False
):
    """把路径、字节或外部 PDFDocument 的不可变内容交给 Rust，保留外部句柄所有权。"""
    if not isinstance(source, (str, Path, bytes)):
        from .document.pdf import PDFDocument

        if not isinstance(source, PDFDocument):
            raise TypeError("source must be a path, bytes, or PDFDocument")
        source = source.bytes
        file_suffix = "pdf"
    context = asdict(source_context) if source_context is not None else None
    if context and context["local_resource_root"] is not None:
        context["local_resource_root"] = str(context["local_resource_root"])
    options = dict(
        file_suffix=file_suffix,
        source_context=context,
        page_range=page_range or "",
        parse_mode=parse_mode,
        pdf_structure=pdf_structure,
        keep_model_json=keep_model_json,
    )
    return invoke("read_document", stage, source, json.dumps(options))


def encode_notes(diagnostics):
    """将带可选页号的诊断转换成 SDK 输入。"""
    return json.dumps([asdict(note) for note in diagnostics], ensure_ascii=False)


def notes(result):
    """依次恢复结果中的诊断元组。"""
    from .result import Diagnostic

    return tuple(Diagnostic(*item) for item in result["diagnostics"])


def document(result):
    """恢复可修改的 Pydantic 文档，不缓存会与用户修改脱节的原生副本。"""
    from .assets import AssetStore
    from .result import DocumentResult
    from .schema import MiddleJson, ModelJson

    model = ModelJson.from_json(result["model"]) if result["model"] is not None else None
    return DocumentResult(MiddleJson.from_json(result["middle"]), AssetStore(result["assets"]), model, notes(result))


def written(result):
    """将 Rust 写出路径转换为稳定的 pathlib 返回类型。"""
    from .result import ExportResult

    return ExportResult(Path(result[0]), tuple(map(Path, result[1])))


def render(value, target, options, assets=None, *, kind="raw"):
    """以原生返回类型或携带素材的产物调用 SDK；仅跨边界传递必要回调。"""
    from .render import contracts
    from .schema import BLOCK_ADAPTER, MiddleJson

    if kind != "block" and not isinstance(value, MiddleJson):
        raise TypeError("render expects a MiddleJson instance")
    fmt = contracts.RenderFormat(target)
    options_cls = getattr(contracts, "".join(part.title() for part in fmt.value.split("_")) + "RenderOptions")
    if options is not None and not isinstance(options, options_cls):
        raise TypeError(f"{fmt.name} output requires {options_cls.__name__}")
    params = {f.name: getattr(options, f.name) for f in fields(options)} if options is not None else {}
    callback = params.pop("asset_resolver", None)
    renderer = params.pop("image_renderer", None)
    if renderer is not None:
        # 仅在原生渲染器实际访问图片时构造对应的类型化块。
        def render_image(payload):
            """按公开协议交给用户回调，可返回空字符串以跳过图片。"""
            return renderer(BLOCK_ADAPTER.validate_json(payload))

        callback = render_image
    if params.get("modified_at") is not None:
        params["modified_at"] = params["modified_at"].isoformat()
    if params.get("latex_delimiters") is not None:
        params["latex_delimiters"] = params["latex_delimiters"].model_dump()
    result = invoke(
        "render_document",
        value.to_json(indent=None),
        fmt.value,
        json.dumps(params),
        list(assets.items()) if assets is not None else [],
        kind,
        callback,
    )
    if kind == "artifact":
        from .assets import AssetStore
        from .result import RenderArtifact

        return RenderArtifact(result["content"], fmt, result["mime"], AssetStore(result["assets"]), notes(result))
    if fmt.value in ("docx", "epub", "pdf"):
        return result["content"]
    if fmt.value == "structured_content":
        return json.loads(result["content"])
    return result["content"].decode("utf-8")
