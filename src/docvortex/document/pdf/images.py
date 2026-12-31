"""PDF 页图和裁片的 Python 数据边界。"""

from PIL import Image

from ..._bridge import invoke
from .raster import DEFAULT_MAX_RENDER_EDGE, DEFAULT_PDF_IMAGE_DPI
from .render_session import _crop_specs, _pages


class ImageType:
    """旧接口支持的两种返回类型。"""

    PIL = "pil_img"
    BASE64 = "base64_img"


def get_pdf_render_backend() -> str:
    """返回原生库实际解析出的渲染方式。"""
    return invoke("get_pdf_render_backend")


def shutdown_pdf_render_executor():
    """等待旧后端的工作进程关闭。"""
    invoke("shutdown_pdf", False)


def pdf_page_to_image(page, dpi=None, image_type=ImageType.PIL, *, auto_upscale=None, max_upscale_dpi=None):
    """按指定输出形态单独渲染一页。"""
    if image_type == ImageType.PIL:
        from .raster import page_to_image

        image, scale = page_to_image(page, dpi, auto_upscale=auto_upscale, max_upscale_dpi=max_upscale_dpi)
        return {"scale": scale, "img_pil": image}
    return load_images_from_pdf_core(
        page.pdf_doc.bytes, dpi, page._idx, page._idx, image_type, auto_upscale=auto_upscale, max_upscale_dpi=max_upscale_dpi
    )[0]


def load_images_from_pdf_core(
    pdf_bytes, dpi=None, start_page_id=0, end_page_id=None, image_type=ImageType.PIL, *, auto_upscale=None, max_upscale_dpi=None
):
    """使用本进程顺序生成连续页图。"""
    opts = (dpi, DEFAULT_MAX_RENDER_EDGE, auto_upscale, max_upscale_dpi)
    return _pages(invoke("load_pdf_core", pdf_bytes, start_page_id, end_page_id, opts, image_type))


def load_images_from_pdf_bytes_range(
    pdf_bytes,
    dpi=None,
    start_page_id=0,
    end_page_id=0,
    image_type=ImageType.PIL,
    timeout=None,
    threads=None,
    *,
    session=None,
    auto_upscale=None,
    max_upscale_dpi=None,
):
    """按闭区间批量渲染，复用既有会话时核对输入。"""
    if session is not None:
        session.validate_input(pdf_bytes)
        return session.render(
            start_page_id,
            end_page_id,
            dpi=dpi,
            image_type=image_type,
            timeout=timeout,
            auto_upscale=auto_upscale,
            max_upscale_dpi=max_upscale_dpi,
        )
    if end_page_id < start_page_id:
        return []
    if start_page_id < 0:
        raise ValueError("start_page_id must be nonnegative")
    opts = (dpi, DEFAULT_MAX_RENDER_EDGE, auto_upscale, max_upscale_dpi)
    return _pages(invoke("load_pdf_range", pdf_bytes, start_page_id, end_page_id, opts, image_type, (threads, timeout)))


def _close_image_dicts(images):
    """释放宿主临时持有的页图，跳过无像素的条目。"""
    for item in images:
        if (image := item.get("img_pil")) is not None:
            image.close()


def _load_visual_crops_from_pdf_bytes_range(
    pdf_bytes,
    prepared_pages,
    *,
    start_page_id,
    end_page_id,
    dpi=None,
    auto_upscale=None,
    max_upscale_dpi=None,
    timeout=None,
    threads=None,
    session=None,
):
    """按 SDK 规划的窗口请求裁片，不将整页像素传回宿主。"""
    if session is not None:
        session.validate_input(pdf_bytes)
        return session.render(
            start_page_id,
            end_page_id,
            dpi=dpi,
            timeout=timeout,
            prepared_crops=prepared_pages,
            auto_upscale=auto_upscale,
            max_upscale_dpi=max_upscale_dpi,
        )
    opts = (dpi, DEFAULT_MAX_RENDER_EDGE, auto_upscale, max_upscale_dpi)
    return invoke(
        "load_pdf_crops", pdf_bytes, start_page_id, end_page_id, opts, _crop_specs(prepared_pages), (threads, timeout)
    )


def _crop(bbox, source, scale, padding, clip):
    """传递位图并还原数组或 Pillow 图像。"""
    import numpy as np

    from ...foundation._image_numeric import _array, _dims

    a = np.asarray(source)
    if a.dtype != np.uint8:
        raise ValueError("Expected uint8 image")
    pair, meta = invoke("pdf_crop", a.tobytes(), _dims(a), bbox, scale, padding, clip)
    return _array(pair, np.uint8), meta


def crop_img(input_res, input_img, crop_paste_x=0, crop_paste_y=0):
    """按模型给定区域裁剪，保留补白和回投记录。"""
    array, info = _crop(input_res["bbox"], input_img, 1.0, (crop_paste_x, crop_paste_y), not isinstance(input_img, Image.Image))
    return (Image.fromarray(array) if isinstance(input_img, Image.Image) else array), info


def get_crop_img(bbox, pil_img, scale=2.0):
    """按比例裁剪图像，返回独立的 Pillow 对象。"""
    return Image.fromarray(_crop(bbox, pil_img, scale, None, False)[0])


def get_crop_np_img(bbox, input_img, scale=2.0):
    """裁剪并将结果限制在输入图像内。"""
    return _crop(bbox, input_img, scale, None, True)[0]


__all__ = [
    "ImageType",
    "crop_img",
    "get_crop_img",
    "get_crop_np_img",
    "get_pdf_render_backend",
    "pdf_page_to_image",
    "load_images_from_pdf_bytes_range",
    "load_images_from_pdf_core",
    "shutdown_pdf_render_executor",
    "DEFAULT_PDF_IMAGE_DPI",
]
