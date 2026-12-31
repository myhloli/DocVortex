"""原生视觉块裁剪，保留 Python 调用方持有的页列表。"""

import json

from ..._bridge import invoke


def _update(model_list, result):
    """在裁剪成功后写回原页，未折叠页面沿用原块引用。"""
    for page, updated in zip(model_list, result, strict=True):
        if len(page) != len(updated):
            page[:] = updated
        else:
            for block, value in zip(page, updated):
                block.clear()
                block.update(value)


def attach_visual_block_images(model_list, images_list, page_start_index=0):
    """把调用者提供的页面像素交给 SDK 并原地补图。"""
    if len(model_list) != len(images_list):
        raise ValueError(f"Hybrid visual crop page count mismatch: model_list={len(model_list)}, images={len(images_list)}")

    def load(index):
        """仅取本页像素，原有页面对象和所有权不变。"""
        im = images_list[index].get("img_pil")
        if im is None:
            return None
        if im.mode == "RGB":
            return im.width, im.height, im.tobytes()
        with im.convert("RGB") as rgb:
            return rgb.width, rgb.height, rgb.tobytes()

    _update(model_list, json.loads(invoke("visuals", json.dumps(model_list), load, page_start_index)))


def attach_visual_block_images_from_pdf(document, model_list, *, window_size=64, timeout=None, threads=None, session=None):
    """让原生会话按窗口渲染所需页面，文档仍由调用者管理。"""
    if isinstance(window_size, bool) or not isinstance(window_size, int) or window_size < 1:
        raise ValueError("window_size must be a positive integer")
    from .images import _load_visual_crops_from_pdf_bytes_range, get_pdf_render_backend

    model, specs, ranges, (dpi, auto_upscale, max_upscale_dpi) = json.loads(
        invoke(document._native.visual_plan, json.dumps(model_list), window_size)
    )
    _update(model_list, model)
    if ranges and session is None and get_pdf_render_backend() == "session":
        session = document.get_render_session(threads=threads, timeout=timeout)
    for start, end in ranges:
        prepared = [
            [(spec["index"], {"bbox": spec["bbox"], "angle": spec["angle"], "type": spec["kind"]}) for spec in page]
            for page in specs[start : end + 1]
        ]
        crops = _load_visual_crops_from_pdf_bytes_range(
            document.bytes,
            prepared,
            start_page_id=start,
            end_page_id=end,
            timeout=timeout,
            threads=threads,
            dpi=dpi,
            auto_upscale=auto_upscale,
            max_upscale_dpi=max_upscale_dpi,
            session=session,
        )
        if len(crops) != len(prepared):
            raise ValueError("PDF visual crop page count mismatch")
        for offset, page_crops in enumerate(crops, start=start):
            received = dict(page_crops)
            for spec in specs[offset]:
                index = spec["index"]
                payload = received.get(index)
                if not payload:
                    raise ValueError(f"PDF visual asset missing: page={offset}, block={index}, type={spec['kind']}")
                model_list[offset][index]["image_base64"] = payload


def _attach_prepared_visual_block_images(prepared_pages, images_list, page_start_index=0):
    """让已取得页图的宿主复用原生像素裁剪路径，保留选中块的对象引用。"""
    attach_visual_block_images([[block for _, block in page] for page in prepared_pages], images_list, page_start_index)
