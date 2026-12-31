"""复用同一 PDF 输入的有界渲染会话。"""

import atexit
import json
import os

from PIL import Image

from ..._bridge import invoke


def _finish():
    """在解释器销毁原生模块之前收回进程池。"""
    from sys import modules

    native = modules.get("docvortex._native")
    if native is not None and os.getpid() == native.OWNER_PID:
        native.shutdown_pdf(True)


atexit.register(_finish)


def _pages(values):
    """还原稳定的每页图片字典，Base64 路径无需创建 Pillow 对象。"""
    return [
        {"scale": scale, "img_base64": uri}
        if pair is None
        else {"scale": scale, "img_pil": Image.frombytes("RGB", tuple(pair[1]), pair[0])}
        for scale, pair, uri in values
    ]


def _crop_specs(prepared_crops):
    """把旧接口中带原始索引的裁图块转换为 SDK 的裁图片段。"""
    return json.dumps(
        [
            [
                dict(index=index, bbox=item.get("bbox"), angle=item.get("angle") or 0, kind=item.get("type") or "")
                for index, item in page
            ]
            for page in prepared_crops
        ]
    )


class PDFRenderSession:
    """绑定到单份 PDF 输入的 Rust 会话。"""

    def __init__(self, pdf_bytes: bytes, *, threads: int | None = None, timeout: float | None = None):
        """将不可变的源数据交给原生会话。"""
        self._native = invoke("NativeSession", pdf_bytes, threads, timeout)
        self.threads, self.timeout = self._native.settings()

    @property
    def worker_diagnostics(self):
        """读取已按需打开的文档和进程信息。"""
        return json.loads(self._native.diagnostics(False))

    @property
    def close_diagnostics(self):
        """读取底层输入释放和进程回收记录。"""
        return json.loads(self._native.diagnostics(True))

    def validate_input(self, pdf_bytes):
        """拒绝在已有会话中渲染其他文档。"""
        invoke(self._native.validate, pdf_bytes)

    def __enter__(self):
        """复用当前会话。"""
        return self

    def __exit__(self, *args):
        """异常退出时同样释放工作进程。"""
        self.close()

    def render(
        self,
        start_page_id=0,
        end_page_id=0,
        *,
        dpi=None,
        image_type="pil_img",
        timeout=None,
        prepared_crops=None,
        auto_upscale=None,
        max_upscale_dpi=None,
    ):
        """在同一文档上执行一批整页渲染或已规划的裁片。"""
        if end_page_id < start_page_id:
            return []
        if start_page_id < 0:
            raise ValueError("start_page_id must be nonnegative")
        opts = (dpi, 3500, auto_upscale, max_upscale_dpi)
        if prepared_crops is not None:
            if image_type != "pil_img":
                raise ValueError("Visual crops require PIL rendering")
            if len(prepared_crops) != end_page_id - start_page_id + 1:
                raise ValueError("Visual crop page count mismatch")
            return invoke(self._native.crops, start_page_id, end_page_id, opts, timeout, _crop_specs(prepared_crops))
        return _pages(invoke(self._native.render, start_page_id, end_page_id, opts, image_type, timeout))

    def cancel(self):
        """通知在途任务取消并等待资源回收，重复调用安全。"""
        self.close()

    def close(self):
        """取消任务并等待资源释放。"""
        self._native.close()
