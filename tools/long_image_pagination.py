"""长图分页的真实语料采集与可追溯实验入口，不属于运行时依赖。"""

from __future__ import annotations

import argparse
import hashlib
import html
import json
import math
import re
import shutil
import subprocess
import sys
import time
import tempfile
import zlib
from contextlib import closing
from datetime import datetime, timezone
from io import BytesIO
from pathlib import Path
from urllib.request import Request, urlopen

from PIL import Image


def _json(path: Path, value: object) -> None:
    """以 UTF-8 写出可人工复核的结构化记录，避免部分写入被当作完整结果。"""
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    temporary.replace(path)


def _records(path: Path) -> list[dict]:
    """读取逐行清单，空文件只表示尚未采集，不能算语料验收通过。"""
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def _sha(path: Path) -> str:
    """分块计算文件身份，避免对大型截图或 PDF 再保留一份完整字节。"""
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _stamp() -> str:
    """使用 UTC 时间记录获取与实验时刻。"""
    return datetime.now(timezone.utc).isoformat()


def _append(path: Path, record: dict) -> None:
    """追加一次不可覆盖的采集尝试，保留失败和重试记录。"""
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", encoding="utf-8") as stream:
        stream.write(json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n")


def _publish_manifest(root: Path, record: dict) -> None:
    """拒绝以相同样本编号覆盖已有来源或输入，新增变体必须使用独立编号。"""
    path = root / "corpus/manifest.jsonl"
    for existing in _records(path):
        if existing["sample_id"] == record["sample_id"]:
            if existing["input_sha256"] != record["input_sha256"]:
                raise ValueError("Existing sample has different pixels; use a new sample_id")
            return
    _append(path, record)


def _sample_record(source: dict, image_path: Path, root: Path, **extra: object) -> dict:
    """记录真实来源及解码尺寸，标注保持待审阅，不能把采集成功当作 GT 完成。"""
    with Image.open(image_path) as image:
        width, height = image.size
        mode, frames = image.mode, getattr(image, "n_frames", 1)
    return {
        **source,
        "acquired_at": _stamp(),
        "input_path": str(image_path.resolve().relative_to(root.resolve())),
        "input_sha256": _sha(image_path),
        "width_px": width,
        "height_px": height,
        "mode": mode,
        "frame_count": frames,
        "split": source.get("split", "dev"),
        "annotation_status": "pending",
        "annotation_path": None,
        "redistribution_status": source.get("redistribution_status", "local_evaluation_only"),
        **extra,
    }


def _download(source: dict, destination: Path) -> None:
    """只获取清单中的公开文件，保留原字节并验证声明的哈希。"""
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=destination.parent, suffix=".part", delete=False) as stream:
        temporary = Path(stream.name)
    try:
        if "local_path" in source:
            shutil.copyfile(source["local_path"], temporary)
        else:
            request = Request(source["source_url"], headers={"User-Agent": "DocVortex-corpus/1.0"})
            with urlopen(request, timeout=45) as response, temporary.open("wb") as stream:
                shutil.copyfileobj(response, stream, length=1024 * 1024)
        if source.get("expected_sha256") and _sha(temporary) != source["expected_sha256"]:
            raise ValueError("Downloaded source does not match expected SHA-256")
        temporary.replace(destination)
    finally:
        temporary.unlink(missing_ok=True)


def collect(args: argparse.Namespace) -> int:
    """逐项采集本地图片或公开 PDF，页面截图交给单独浏览器命令。"""
    failures = 0
    for source in _records(args.sources):
        if args.sample_id and source["sample_id"] not in args.sample_id:
            continue
        if source.get("access_method") == "browser":
            continue
        sample = source["sample_id"]
        folder = args.root / "corpus/raw" / sample
        destination = folder / source.get("filename", "source.pdf" if source["category"] == "paper" else "source.png")
        try:
            if not destination.exists():
                _download(source, destination)
            elif source.get("expected_sha256") and _sha(destination) != source["expected_sha256"]:
                raise ValueError("Cached source does not match expected SHA-256")
            if source["category"] == "paper":
                _json(folder / "source.json", {**source, "raw_sha256": _sha(destination), "acquired_at": _stamp()})
            else:
                record = _sample_record(source, destination, args.root, origin_kind="real_image", capture_complete=True)
                _publish_manifest(args.root, record)
            result = {"sample_id": sample, "status": "acquired", "path": str(destination), "sha256": _sha(destination)}
        except Exception as exc:
            failures += 1
            result = {"sample_id": sample, "status": "failed", "error": f"{type(exc).__name__}: {exc}"}
        _append(args.root / "corpus/acquisition.jsonl", {**result, "at": _stamp()})
        print(json.dumps(result, ensure_ascii=False), flush=True)
    return 1 if failures else 0


def stitch(args: argparse.Namespace) -> int:
    """逐页渲染整篇真实论文后拼接，保留源页边界和渲染参数以支持独立标注。"""
    import pypdfium2 as pdfium

    folder = args.root / "corpus/raw" / args.sample_id
    source = json.loads((folder / "source.json").read_text())
    pdf_path = folder / source.get("filename", "source.pdf")
    output = args.root / "corpus/normalized" / args.sample_id
    if args.width <= 0 or args.gap < 0:
        raise ValueError("Expected positive width and non-negative gap")
    if (output / "source.png").exists() or (output / "stitch.json").exists() or any(output.glob("page-*.png")) or any(
        row["sample_id"] == args.sample_id for row in _records(args.root / "corpus/manifest.jsonl")
    ):
        raise ValueError("Stitch output already exists")
    page_specs = []
    with closing(pdfium.PdfDocument(pdf_path)) as document:
        total_height = args.gap * max(0, len(document) - 1)
        for index in range(len(document)):
            w, h = document.get_page_size(index)
            scale = args.width / w
            # 取下一个较小的浮点数，避免整数宽乘回时因一位舍入被向上取整。
            if math.ceil(w * scale) > args.width:
                scale = math.nextafter(scale, 0)
            size = (math.ceil(w * scale), math.ceil(h * scale))
            total_height += size[1]
            if args.width * total_height > args.max_pixels:
                raise ValueError("Stitched source exceeds configured pixel budget")
            page_specs.append({"page_index": index, "size": size, "scale": scale, "path": f"page-{index:04d}.png"})
        output.mkdir(parents=True, exist_ok=True)
        for item in page_specs:
            with closing(document[item["page_index"]]) as page, closing(page.render(scale=item["scale"])) as bitmap:
                with bitmap.to_pil() as rendered, rendered.convert("RGB") as image:
                    if image.size != item["size"] or image.width != args.width:
                        raise ValueError("Unexpected render rounding changed page size")
                    image.save(output / item["path"])
    boundaries = [0]
    with Image.new("RGB", (args.width, total_height), (235, 235, 235)) as whole:
        offset = 0
        for index, item in enumerate(page_specs):
            with Image.open(output / item["path"]) as image:
                whole.paste(image, (0, offset))
            item["source_y0"] = offset
            offset += item["size"][1]
            item["source_y1"] = offset
            if index + 1 < len(page_specs):
                offset += args.gap
            boundaries.append(offset)
        image_path = output / "source.png"
        whole.save(image_path)
    record = _sample_record(
        source,
        image_path,
        args.root,
        origin_kind="real_pdf_derived",
        capture_complete=True,
        raw_pdf_path=str(pdf_path.relative_to(args.root)),
        raw_pdf_sha256=_sha(pdf_path),
        logical_page_count=len(page_specs),
        logical_page_boundaries=boundaries,
        transform={"width_px": args.width, "gap_px": args.gap, "renderer": "pypdfium2", "pages": page_specs},
    )
    _json(output / "stitch.json", record)
    _publish_manifest(args.root, record)
    print(json.dumps({"sample_id": args.sample_id, "pages": len(page_specs), "size": [args.width, total_height]}))
    return 0


def _capture_script(directory: Path, width: int, color_scheme: str = "light") -> str:
    """生成只读取公开页面和滚动截图的脚本，不删除浮层或替换正文。"""
    path = json.dumps(str((directory / "source.png").resolve()))
    return """async (page) => {
  // 固定视口并逐段滚动触发真实页面的懒加载。
  await page.emulateMedia({colorScheme: SCHEME});
  await page.setViewportSize({width: WIDTH, height: 900});
  await page.evaluate(async () => { await document.fonts.ready; });
  let heights = [], reachedBottom = false;
  for (let i = 0; i < 160; i++) {
    const state = await page.evaluate(() => {
      // 只读取当前尺寸，保留网站自身的浮动控件和样式。
      return {height: document.documentElement.scrollHeight, y: window.scrollY, viewport: innerHeight};
    });
    if (state.y + state.viewport >= state.height - 2) { reachedBottom = true; break; }
    await page.evaluate(() => window.scrollBy(0, 800));
    await page.waitForTimeout(180);
  }
  // 下载完成不代表绘制完成；等待实际解码，再回到文档顶部固定截图状态。
  const decoded = await page.evaluate(async () => await Promise.all(Array.from(document.images).map(async image => {
    try { await image.decode(); return {src: image.currentSrc, ok: true}; }
    catch (error) { return {src: image.currentSrc, ok: false, error: String(error)}; }
  })));
  // 解码后继续等待三次连续稳定，不能把懒加载中的一次增高直接当作永久失败。
  for (let i = 0; i < 12; i++) {
    await page.waitForTimeout(500);
    heights.push(await page.evaluate(() => Math.max(innerHeight, document.documentElement.scrollHeight, document.body.scrollHeight)));
    if (heights.length >= 3 && new Set(heights.slice(-3)).size === 1) break;
  }
  const finalScroll = await page.evaluate(() => {
    window.scrollTo(0, document.documentElement.scrollHeight);
    return {height: document.documentElement.scrollHeight, y: window.scrollY, viewport: innerHeight};
  });
  reachedBottom = reachedBottom && finalScroll.y + finalScroll.viewport >= finalScroll.height - 2;
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.waitForTimeout(300);
  // 固定栏可能在回到顶部后改变文档高度；在真正截图位置重新确认稳定，保留底部历史供审计。
  const scrollHeights = heights;
  heights = [];
  for (let i = 0; i < 12; i++) {
    await page.waitForTimeout(500);
    heights.push(await page.evaluate(() => Math.max(innerHeight, document.documentElement.scrollHeight, document.body.scrollHeight)));
    if (heights.length >= 3 && new Set(heights.slice(-3)).size === 1) break;
  }
  const evidence = await page.evaluate(() => {
    // 保存可校验的加载和来源证据，不把截图成功当作内容完整。
    const images = Array.from(document.images).map((image, index) => {
      const r = image.getBoundingClientRect();
      let visible = r.width > 0 && r.height > 0;
      for (let el = image; el && visible; el = el.parentElement) {
        const style = getComputedStyle(el);
        visible = style.display !== 'none' && style.visibility !== 'hidden' && Number(style.opacity) > 0;
      }
      return {index, src: image.currentSrc, complete: image.complete, visible,
        width: image.naturalWidth, height: image.naturalHeight,
        rect: [r.left + scrollX, r.top + scrollY, r.width, r.height]};
    });
    // 独立保存浏览器排版几何，供源GT预标注；它不参与图片分页算法。
    const textRegions = [];
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let node, nodesSeen = 0;
    while ((node = walker.nextNode()) && nodesSeen < 100000) {
      nodesSeen++;
      if (!node.nodeValue.trim() || !node.parentElement || node.parentElement.closest('script,style,noscript')) continue;
      const style = getComputedStyle(node.parentElement);
      if (style.display === 'none' || style.visibility === 'hidden' || Number(style.opacity) === 0) continue;
      const range = document.createRange(); range.selectNodeContents(node);
      const boxes = Array.from(range.getClientRects()).filter(r => r.width > 0 && r.height > 0)
        .map(r => [r.left + scrollX, r.top + scrollY, r.right + scrollX, r.bottom + scrollY]);
      if (boxes.length) textRegions.push({nodeIndex: nodesSeen, text: node.nodeValue, boxes,
        tag: node.parentElement.tagName, fontSize: style.fontSize, fontWeight: style.fontWeight, position: style.position});
    }
    const tables = Array.from(document.querySelectorAll('table'));
    const tableCells = Array.from(document.querySelectorAll('td,th')).map(cell => {
      const r = cell.getBoundingClientRect();
      return {tableIndex: tables.indexOf(cell.closest('table')), rowSpan: cell.rowSpan, colSpan: cell.colSpan,
        tag: cell.tagName, rect: [r.left + scrollX, r.top + scrollY, r.width, r.height]};
    }).filter(cell => cell.rect[2] > 0 && cell.rect[3] > 0);
    // MathJax等使用CSS/SVG绘制的内容不能由文本节点框代替，单独保存完整渲染容器。
    const visualRegions = Array.from(document.querySelectorAll('mjx-container,.math,math,svg,canvas,video,iframe,pre'))
      .map((element, index) => {
        const r = element.getBoundingClientRect();
        let visible = r.width > 0 && r.height > 0;
        for (let el = element; el && visible; el = el.parentElement) {
          const style = getComputedStyle(el);
          visible = style.display !== 'none' && style.visibility !== 'hidden' && Number(style.opacity) > 0;
        }
        const kind = element.matches('mjx-container,.math,math') ? 'formula' : element.matches('pre') ? 'other' : 'image';
        return {index, kind, tag: element.tagName, visible, className: element.getAttribute('class'),
          display: getComputedStyle(element).display, rect: [r.left + scrollX, r.top + scrollY, r.width, r.height]};
      }).filter(item => item.visible);
    return {title: document.title, url: location.href, text: document.body.innerText,
      width: Math.max(innerWidth, document.documentElement.scrollWidth), viewportWidth: innerWidth,
      height: Math.max(innerHeight, document.documentElement.scrollHeight, document.body.scrollHeight),
      rootHeight: document.documentElement.scrollHeight, bodyHeight: document.body.scrollHeight, dpr: devicePixelRatio,
      fonts: document.fonts.status, images, textRegions, textRegionsTruncated: nodesSeen >= 100000, tableCells, visualRegions,
      colorScheme: matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light',
      bodyBackground: getComputedStyle(document.body).backgroundColor, htmlTheme: document.documentElement.getAttribute('data-theme')};
  });
  await page.evaluate(() => window.scrollTo(0, 0));
  await page.screenshot({path: OUTPUT, fullPage: true, scale: 'css', animations: 'disabled'});
  return {schemaVersion: 3, evidence, heights, scrollHeights, reachedBottom, finalScroll, decoded, browserVersion: page.context().browser().version()};
}""".replace("WIDTH", str(width)).replace("OUTPUT", path).replace("SCHEME", json.dumps(color_scheme))


def _capture_paint_audit(image: Image.Image, evidence: dict) -> dict:
    """检查已加载大图是否真的出现在截图中；均匀占位区域需人工核验，不能自动算完整。"""
    suspicious = []
    checked = 0
    for item in evidence["images"]:
        rect = item.get("rect")
        if not item.get("visible") or not rect or item["width"] * item["height"] < 4096 or rect[2] * rect[3] < 20000:
            continue
        x, y, width, height = rect
        box = (max(0, math.ceil(x + 2)), max(0, math.ceil(y + 2)),
               min(image.width, math.floor(x + width - 2)), min(image.height, math.floor(y + height - 2)))
        if box[2] <= box[0] or box[3] <= box[1]:
            continue
        checked += 1
        with image.crop(box) as crop, crop.convert("RGB") as rgb:
            span = max(high - low for low, high in rgb.getextrema())
        if span <= 2:
            suspicious.append({"index": item["index"], "src": item["src"], "rect": rect, "channel_span": span})
    return {"checked_large_images": checked, "suspicious_flat_images": suspicious,
            "status": "requires_review" if suspicious else "no_flat_image_mismatch_detected"}


def capture(args: argparse.Namespace) -> int:
    """使用 Playwright CLI 获取已核实来源的真实网页，并拒绝加载不完整的截图入库。"""
    cli = args.browser_cli
    sources = [item for item in _records(args.sources) if item.get("access_method") == "browser"]
    failures = 0
    for source in sources:
        if args.sample_id and source["sample_id"] not in args.sample_id:
            continue
        sample = source["sample_id"]
        base = args.root / "corpus/raw" / sample
        folder = base
        folder.mkdir(parents=True, exist_ok=True)
        if any(folder.iterdir()):
            existing = [item for item in _records(args.root / "corpus/manifest.jsonl") if item["sample_id"] == sample]
            if any(item.get("capture_complete") for item in existing):
                print(json.dumps({"sample_id": sample, "status": "existing_complete_capture_preserved"}), flush=True)
                continue
            if not args.retry_incomplete:
                failures += 1
                print(json.dumps({"sample_id": sample, "status": "existing_incomplete_capture"}), flush=True)
                continue
            attempt = 2
            while (base / f"attempt-{attempt:03d}").exists():
                attempt += 1
            folder = base / f"attempt-{attempt:03d}"
            folder.mkdir()
        try:
            browser_options = ["--config", str(args.browser_config)] if getattr(args, "browser_config", None) else ["--browser", args.browser]
            opened = subprocess.run(
                [cli, "-s=long-image-corpus", "open", source["source_url"], *browser_options],
                capture_output=True,
                text=True,
                timeout=60,
            )
            (folder / "browser-open.log").write_text(opened.stdout + opened.stderr, encoding="utf-8")
            if opened.returncode:
                raise RuntimeError(opened.stderr or opened.stdout)
            script_path = folder / "capture.js"
            script_path.write_text(_capture_script(folder, source.get("viewport_width", 800), source.get("color_scheme", "light")), encoding="utf-8")
            captured = subprocess.run(
                [cli, "-s=long-image-corpus", "run-code", "--filename", str(script_path)],
                capture_output=True,
                text=True,
                timeout=60,
            )
            (folder / "browser-capture.log").write_text(captured.stdout + captured.stderr, encoding="utf-8")
            if captured.returncode:
                raise RuntimeError(captured.stderr or captured.stdout)
            # CLI 的 Result 区段保存脚本返回的 JSON，其余区段只是操作日志。
            raw = captured.stdout.split("### Result\n", 1)[1].split("\n###", 1)[0].strip()
            capture_data = json.loads(raw)
            evidence = capture_data["evidence"]
            capture_data["screenshot_sha256"] = _sha(folder / "source.png")
            _json(folder / "capture.json", capture_data)
            with Image.open(folder / "source.png") as image:
                size_ok = image.size == (evidence["width"], evidence["height"])
                paint = _capture_paint_audit(image, evidence)
                with image.crop((0, 0, image.width, min(900, image.height))) as top:
                    top.save(folder / "top.png")
                with image.crop((0, max(0, image.height - 900), image.width, image.height)) as bottom:
                    bottom.save(folder / "bottom.png")
            _json(folder / "paint-audit.json", paint)
            missing = [image for image in evidence["images"] if image["src"] and (not image["complete"] or not image["width"])]
            stable = len(capture_data["heights"]) >= 3 and len(set(capture_data["heights"][-3:])) == 1
            stable = stable and capture_data["heights"][-1] == evidence["height"]
            complete = size_ok and stable and capture_data["reachedBottom"] and evidence["fonts"] == "loaded" and not missing
            complete = complete and not paint["suspicious_flat_images"]
            restricted = bool(
                re.search(
                    r"还有\s*\d+%的精彩内容|作者设置为仅对粉丝可见|成为Ta的V\+会员可继续阅读|该内容已被发布者删除|完成安全验证",
                    evidence["text"],
                )
            )
            complete = complete and len(evidence["text"]) >= 400 and not restricted
            record = _sample_record(
                source,
                folder / "source.png",
                args.root,
                origin_kind="real_browser_screenshot",
                capture_complete=complete,
                capture_evidence_path=str((folder / "capture.json").relative_to(args.root)),
                missing_images=len(missing),
                capture_review_status="pending",
                restricted_content=restricted,
                paint_audit_path=str((folder / "paint-audit.json").relative_to(args.root)),
            )
            _json(folder / "record.json", record)
            if complete:
                _publish_manifest(args.root, record)
            else:
                failures += 1
            result = {
                "sample_id": sample,
                "status": "captured" if complete else "incomplete",
                "size": [record["width_px"], record["height_px"]],
                "missing_images": len(missing),
            }
        except Exception as exc:
            failures += 1
            result = {"sample_id": sample, "status": "failed", "error": f"{type(exc).__name__}: {exc}"}
        _append(args.root / "corpus/acquisition.jsonl", {**result, "at": _stamp()})
        print(json.dumps(result, ensure_ascii=False), flush=True)
    return 1 if failures else 0


def _baseline_target(directory: Path, source: dict) -> Path | None:
    """只跳过身份完整的已冻结基线，半成品保留并为重试选择新的尝试目录。"""
    records = [directory / "record.json", *sorted(directory.glob("attempt-*/record.json"))]
    for path in records:
        if not path.is_file():
            continue
        record = json.loads(path.read_text())
        pdf = path.parent / "pages.pdf"
        if record.get("input_sha256") != source["input_sha256"] or not pdf.is_file() or _sha(pdf) != record.get("pdf_sha256"):
            raise ValueError("Frozen baseline source or artifact identity changed")
        if "rendered_size" in record and not (path.parent / "rendered.png").is_file():
            raise ValueError("Frozen baseline rendering is missing")
        return None
    if directory.exists() and any(directory.iterdir()):
        attempt = 1
        while (directory / f"attempt-{attempt:03d}").exists():
            attempt += 1
        return directory / f"attempt-{attempt:03d}"
    return directory


def baseline(args: argparse.Namespace) -> int:
    """冻结当前安装版本的单页转换产物，不把可用产物冒充分页算法正确。"""
    if args.kind != "unsplit":
        return _split_baseline(args)
    import docvortex
    from docvortex._compute_backend import backend_info
    from docvortex.document.pdf import PDFDocument

    root = args.root / "baselines/unsplit"
    root.mkdir(parents=True, exist_ok=True)
    failures = 0
    for source in _records(args.root / "corpus/manifest.jsonl"):
        if (
            source["split"] != args.split
            or not source.get("capture_complete")
            or (getattr(args, "sample_id", None) and source["sample_id"] not in args.sample_id)
        ):
            continue
        directory = _baseline_target(root / source["sample_id"], source)
        if directory is None:
            continue
        directory.mkdir(parents=True, exist_ok=True)
        raw_path = args.root / source["input_path"]
        try:
            if _sha(raw_path) != source["input_sha256"]:
                raise ValueError("Baseline source identity changed")
            with PDFDocument.from_image(raw_path.read_bytes()) as document:
                (directory / "pages.pdf").write_bytes(document.bytes)
                with document.render_page(0).pil_image as image:
                    image.save(directory / "rendered.png")
                    size = image.size
                _json(
                    directory / "record.json",
                    {
                        "input_sha256": source["input_sha256"],
                        "source_module": docvortex.__file__,
                        "source_version": docvortex.__version__,
                        "native": backend_info(),
                        "page_count": document.page_count,
                        "rendered_size": size,
                        "pdf_sha256": _sha(directory / "pages.pdf"),
                        "recorded_at": _stamp(),
                    },
                )
            result = {"sample_id": source["sample_id"], "status": "completed", "rendered_size": size}
        except Exception as exc:
            failures += 1
            result = {
                "sample_id": source["sample_id"],
                "status": "failed",
                "error": f"{type(exc).__name__}: {exc}",
                "input_sha256": source["input_sha256"],
                "native": backend_info(),
            }
        result["directory"] = str(directory.relative_to(args.root))
        _json(directory / "result.json", result)
        _append(root / "attempts.jsonl", result)
        print(json.dumps(result), flush=True)
    return 1 if failures else 0


def _greedy_cuts(image: Image.Image, target: int) -> tuple[int, ...]:
    """建立仅找低墨迹行的比较基线，明确不具备图表保护或全局尾页优化。"""
    import numpy as np

    density = np.empty(image.height, dtype=np.int64)
    for y in range(0, image.height, 128):
        bottom = min(y + 128, image.height)
        with image.crop((0, y, image.width, bottom)) as crop, crop.convert("L") as gray:
            density[y:bottom] = (np.asarray(gray) < 245).sum(axis=1)
    cuts = [0]
    radius = max(1, round(target * 0.08))
    while cuts[-1] + target < image.height:
        desired = cuts[-1] + target
        lower, upper = max(cuts[-1] + 1, desired - radius), min(image.height, desired + radius + 1)
        candidates = np.arange(lower, upper)
        order = np.lexsort((candidates, abs(candidates - desired), density[lower:upper]))
        cuts.append(int(candidates[order[0]]))
    return (*cuts, image.height)


def _split_baseline(args: argparse.Namespace) -> int:
    """将两种明确受限的比较算法交给同一个无损编码器，避免压缩差异混入切点评价。"""
    import numpy as np
    import docvortex.document.image_pagination as codec

    for source in _records(args.root / "corpus/manifest.jsonl"):
        if (
            source["split"] != args.split
            or not source.get("capture_complete")
            or (getattr(args, "sample_id", None) and source["sample_id"] not in args.sample_id)
        ):
            continue
        directory = _baseline_target(args.root / "baselines" / args.kind / source["sample_id"], source)
        if directory is None:
            continue
        directory.mkdir(parents=True)
        source_bytes = (args.root / source["input_path"]).read_bytes()
        with codec._normalized_image(source_bytes, 80_000_000) as (image, mode, orientation):
            profile = codec._rgb_icc_profile(image.info.get("icc_profile"))
            target = max(1, round(image.width * math.sqrt(2)))
            cuts = (
                (*range(0, image.height, target), image.height) if args.kind == "fixed-height" else _greedy_cuts(image, target)
            )
            rgb = np.asarray(image)
            plan = codec.ImagePaginationPlan(
                source_sha256=hashlib.sha256(source_bytes).hexdigest(),
                normalized_sha256=codec._pixel_sha256(rgb),
                normalized_icc_sha256=hashlib.sha256(profile).hexdigest() if profile is not None else None,
                width_px=image.width,
                height_px=image.height,
                cuts=cuts,
                options=codec.ImagePaginationOptions(),
                status="partitioned" if len(cuts) > 2 else "not_needed",
                source_mode=mode,
                source_orientation=orientation,
                algorithm_version=f"comparison-baseline-{args.kind}-v1",
                diagnostics=(
                    codec.PaginationDiagnostic("comparison_only", "未经过保护区验证的比较基线，不能作为安全分页真值"),
                ),
            )
            (directory / "pages.pdf").write_bytes(codec._encode_pdf(rgb, plan, profile=profile))
        _json(directory / "plan.json", plan.to_dict())
        _json(
            directory / "record.json",
            {
                "input_sha256": source["input_sha256"],
                "algorithm": args.kind,
                "codec_source_sha256": _sha(Path(codec.__file__)),
                "tool_sha256": _sha(Path(__file__)),
                "page_count": plan.page_count,
                "pdf_sha256": _sha(directory / "pages.pdf"),
                "recorded_at": _stamp(),
            },
        )
        print(json.dumps({"sample_id": source["sample_id"], "baseline": args.kind, "pages": plan.page_count}), flush=True)
    return 0


def _cut_previews(source_path: Path, cuts: tuple[int, ...], directory: Path, max_pixels: int = 80_000_000) -> None:
    """导出原分辨率切缝上下文，叠线只出现在审阅副本，不改动源图和结果 PDF。"""
    from PIL import ImageDraw
    from docvortex.document.image_pagination import _normalized_image

    with _normalized_image(source_path.read_bytes(), max_pixels) as (source, _, _):
        pad = max(80, min(220, source.width // 5))
        (directory / "cuts").mkdir()
        for index, cut in enumerate(cuts[1:-1], 1):
            top, bottom = max(0, cut - pad), min(source.height, cut + pad)
            with source.crop((0, top, source.width, bottom)) as crop:
                draw = ImageDraw.Draw(crop)
                draw.line((0, cut - top, source.width, cut - top), fill="red", width=1)
                crop.save(directory / "cuts" / f"{index:04d}-{cut}.png")
        with source.copy() as overview:
            draw = ImageDraw.Draw(overview)
            for cut in cuts[1:-1]:
                draw.line((0, cut, source.width, cut), fill="red", width=3)
            overview.thumbnail((400, 28000))
            overview.save(directory / "overview.png")


def _verify_pdf_pixels(
    path: Path,
    width: int,
    height: int,
    expected_sha256: str,
    max_pixels: int,
    *,
    expected_icc_sha256: str | None = None,
    expected_cuts: tuple[int, ...] | None = None,
    dpi: float | None = None,
    pixel_encoding: str = "flate_rgb",
) -> str:
    """按源尺寸预算核对 Flate 或 JPEG；显式有损切片只验证解码、色彩空间与几何。"""
    from pypdf import PdfReader

    if width <= 0 or height <= 0 or width * height > max_pixels:
        raise ValueError("Pixel verification exceeds declared source budget")
    if pixel_encoding not in {"flate_rgb", "passthrough_jpeg", "slice_jpeg"}:
        raise ValueError("Unsupported pixel encoding for verification")
    expected_filter = "/FlateDecode" if pixel_encoding == "flate_rgb" else "/DCTDecode"
    reader = PdfReader(path)
    if expected_cuts is not None and len(reader.pages) != len(expected_cuts) - 1:
        raise ValueError("Generated PDF page count differs from the plan")
    digest = hashlib.sha256()
    total_height = 0
    for page_index, page in enumerate(reader.pages):
        obj = page["/Resources"]["/XObject"]["/Image0"].get_object()
        fragment_height = int(obj["/Height"])
        if expected_cuts is not None and fragment_height != expected_cuts[page_index + 1] - expected_cuts[page_index]:
            raise ValueError("Generated PDF page boundary differs from the plan")
        if dpi is not None:
            expected_box = (0, 0, width * 72 / dpi, fragment_height * 72 / dpi)
            if any(not math.isclose(float(a), b, rel_tol=1e-8, abs_tol=1e-6) for a, b in zip(page.mediabox, expected_box)):
                raise ValueError("Generated PDF page geometry differs from the plan")
        color = obj["/ColorSpace"]
        if expected_icc_sha256 is not None:
            if not isinstance(color, list) or len(color) != 2 or color[0] != "/ICCBased":
                raise ValueError("Generated PDF lost the declared color profile")
            profile = color[1].get_object()
            if profile.get("/N") != 3 or hashlib.sha256(profile.get_data()).hexdigest() != expected_icc_sha256:
                raise ValueError("Generated PDF color profile differs from the plan")
        elif color != "/DeviceRGB":
            raise ValueError("Unexpected image color space in generated PDF")
        if (
            int(obj["/Width"]) != width
            or fragment_height <= 0
            or obj["/Filter"] != expected_filter
            or int(obj["/BitsPerComponent"]) != 8
            or obj.get("/DecodeParms")
        ):
            raise ValueError("Unexpected image encoding in generated PDF")
        total_height += fragment_height
        if total_height > height:
            raise ValueError("PDF fragments exceed source height")
        if expected_filter == "/DCTDecode":
            with Image.open(BytesIO(obj._data)) as image:
                if image.format != "JPEG" or image.mode != "RGB" or image.size != (width, fragment_height):
                    raise ValueError("Unexpected JPEG stream geometry or mode")
                image.load()
                if pixel_encoding == "passthrough_jpeg":
                    for y in range(0, fragment_height, 256):
                        with image.crop((0, y, width, min(y + 256, fragment_height))) as stripe:
                            digest.update(stripe.tobytes())
            continue
        expected_bytes = width * fragment_height * 3
        decoded_bytes = 0
        decoder = zlib.decompressobj()
        # 只消费已验证为本编码器合同的压缩流；每次最多物化64KiB解码数据。
        compressed = obj._data
        for offset in range(0, len(compressed), 65536):
            pending = compressed[offset : offset + 65536]
            while pending:
                chunk = decoder.decompress(pending, 65536)
                pending = decoder.unconsumed_tail
                decoded_bytes += len(chunk)
                if decoded_bytes > expected_bytes:
                    raise ValueError("Decoded image exceeds declared dimensions")
                digest.update(chunk)
                if decoder.unused_data:
                    raise ValueError("Unexpected trailing bytes in image stream")
        while not decoder.eof:
            chunk = decoder.decompress(b"", 65536)
            if not chunk:
                raise ValueError("Truncated image stream")
            decoded_bytes += len(chunk)
            if decoded_bytes > expected_bytes:
                raise ValueError("Decoded image exceeds declared dimensions")
            digest.update(chunk)
        if decoded_bytes != expected_bytes:
            raise ValueError("Decoded image length does not match declared dimensions")
    if total_height != height or (pixel_encoding != "slice_jpeg" and digest.hexdigest() != expected_sha256):
        raise ValueError("Decoded PDF images do not reconstruct normalized source")
    return "lossy_geometry_verified" if pixel_encoding == "slice_jpeg" else "exact"


def _snapshot_checkout(run: Path, native: dict) -> None:
    """在运行候选前保存改动源码和实际扩展，保证后续改码不破坏本轮可追溯性。"""
    directory = run / "source-snapshot"
    directory.mkdir()
    paths = sorted(set(subprocess.check_output(["git", "ls-files", "-m", "-o", "--exclude-standard"], text=True).splitlines()))
    hashes = {}
    for name in paths:
        source = Path(name)
        if not source.is_file():
            continue
        target = directory / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)
        hashes[name] = _sha(source)
    shutil.copy2(native["extension"], directory / Path(native["extension"]).name)
    _json(
        run / "source-snapshot.json",
        {
            "base_sha": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
            "files": hashes,
            "native": native,
        },
    )


def evaluate(args: argparse.Namespace) -> int:
    """为冻结样本生成候选产物并检查像素覆盖，标注未完成时明确保留未审阅状态。"""
    from docvortex._compute_backend import backend_info
    from docvortex.document.image_pagination import ImagePaginationLimitError, ImagePaginationOptions, _prepare_image_pdf

    run = args.root / "rounds" / args.run_id
    if (run / "run.json").exists():
        raise ValueError("Run already exists; use a new run-id to preserve previous evidence")
    run.mkdir(parents=True, exist_ok=True)
    config = json.loads(args.config.read_text()) if args.config else {}
    options = ImagePaginationOptions(**config)
    sources = [
        row
        for row in _records(args.root / "corpus/manifest.jsonl")
        if row["split"] == args.split
        and row.get("capture_complete")
        and (not args.sample_id or row["sample_id"] in args.sample_id)
    ]
    if not sources:
        raise ValueError("No eligible samples selected")
    metadata = {
        "started_at": _stamp(),
        "split": args.split,
        "configuration": config,
        "native": backend_info(),
        "source_manifest_sha256": _sha(args.root / "corpus/manifest.jsonl"),
        "tool_sha256": _sha(Path(__file__)),
        "sample_ids": [row["sample_id"] for row in sources],
        "evaluation_scope": "candidate_generation_and_pixel_integrity; semantic_verdicts_are_separate",
    }
    _snapshot_checkout(run, metadata["native"])
    shutil.copy2(args.root / "corpus/manifest.jsonl", run / "source-manifest.jsonl")
    _json(run / "run.json", metadata)
    _json(run / "config.json", config)
    results = []
    failures = 0
    for source in sources:
        folder = run / "samples" / source["sample_id"]
        folder.mkdir(parents=True)
        started = time.perf_counter()
        try:
            path = args.root / source["input_path"]
            if _sha(path) != source["input_sha256"]:
                raise ValueError("Source hash changed after collection")
            # 此工具的安全带、裁缝预览和逐行哈希均使用纵坐标，不能将横向计划当成长图。
            result = _prepare_image_pdf(path.read_bytes(), pagination=options, allow_folds=False)
            if source.get("expected_preparation_status") == "resource_limit":
                raise ValueError("Input expected a resource-limit rejection but preparation completed")
            conversion_seconds = time.perf_counter() - started
            (folder / "pages.pdf").write_bytes(result.pdf_bytes)
            _json(folder / "plan.json", result.plan.to_dict())
            reconstruction = _verify_pdf_pixels(
                folder / "pages.pdf",
                result.plan.width_px,
                result.plan.height_px,
                result.plan.normalized_sha256,
                options.max_source_pixels,
                expected_icc_sha256=result.plan.normalized_icc_sha256,
                expected_cuts=result.plan.cuts,
                dpi=options.dpi,
                pixel_encoding=result.plan.pixel_encoding,
            )
            _cut_previews(path, result.plan.cuts, folder, options.max_source_pixels)
            target = math.floor(result.plan.width_px * options.target_aspect_ratio + 0.5)
            cap = options.max_page_height_px
            if cap is not None and target * 3 // 2 > cap:
                target = min(target, cap * 5 // 6)
            comfort_upper = min(1.4 * target, cap) if cap is not None else 1.4 * target
            heights = [b - a for a, b in zip(result.plan.cuts, result.plan.cuts[1:])]
            record = {
                "sample_id": source["sample_id"],
                "category": source["category"],
                "status": "generated_unreviewed",
                "partition_status": result.plan.status,
                "page_count": result.plan.page_count,
                "cuts": result.plan.cuts,
                "heights": heights,
                "comfort_fraction": sum(0.7 * target <= value <= comfort_upper for value in heights) / len(heights),
                "pixel_reconstruction": reconstruction,
                "conversion_seconds": conversion_seconds,
                "total_seconds": time.perf_counter() - started,
                "pdf_sha256": result.pdf_sha256,
                "source_sha256": source["input_sha256"],
                "annotation_status": source.get("annotation_status", "pending"),
            }
        except Exception as exc:
            expected_limit = (
                isinstance(exc, ImagePaginationLimitError) and source.get("expected_preparation_status") == "resource_limit"
            )
            failures += not expected_limit
            record = {
                "sample_id": source["sample_id"],
                "category": source["category"],
                "status": "expected_resource_limit" if expected_limit else "failed",
                "source_sha256": source["input_sha256"],
                "error": f"{type(exc).__name__}: {exc}",
                "total_seconds": time.perf_counter() - started,
            }
        _json(folder / "result.json", record)
        results.append(record)
        _json(run / "metrics.json", results)
        print(json.dumps(record, ensure_ascii=False), flush=True)
    _json(
        run / "result.json",
        {
            "status": "generation_failed" if failures else "generated_unreviewed",
            "failure_count": failures,
            "sample_count": len(results),
            "semantic_acceptance": "not_run",
        },
    )
    return 1 if failures else 0


def gallery(args: argparse.Namespace) -> int:
    """把每条切缝和原图汇集成静态审阅页面，未裁决产物始终显示待审阅。"""
    run = args.root / "rounds" / args.run_id
    results = json.loads((run / "metrics.json").read_text())
    sections = []
    for item in results:
        sample = item["sample_id"]
        folder = run / "samples" / sample
        if item["status"] in {"failed", "expected_resource_limit"}:
            sections.append(
                f"<section><h2>{html.escape(sample)} — {item['status']}</h2><pre>{html.escape(item['error'])}</pre></section>"
            )
            continue
        cards = []
        for path in sorted((folder / "cuts").glob("*.png")):
            relative = "../" + path.relative_to(run).as_posix()
            cards.append(
                f'<figure><a href="{html.escape(relative)}"><img loading="lazy" src="{html.escape(relative)}"></a><figcaption>{html.escape(path.stem)}</figcaption></figure>'
            )
        sections.append(
            f'<section id="{html.escape(sample)}"><h2>{html.escape(sample)} — {item["partition_status"]}</h2>'
            f"<p>{item['page_count']} pages · comfort {item['comfort_fraction']:.1%} · {item['conversion_seconds']:.2f}s · 待语义审阅</p>"
            f'<p><a href="../samples/{html.escape(sample)}/overview.png">原图切线</a> · '
            f'<a href="../samples/{html.escape(sample)}/pages.pdf">分页 PDF</a> · '
            f'<a href="../samples/{html.escape(sample)}/plan.json">计划</a></p><div class="cuts">{"".join(cards)}</div></section>'
        )
    output = run / "gallery/index.html"
    output.parent.mkdir(exist_ok=True)
    output.write_text(
        '<!doctype html><meta charset="utf-8"><title>Long image cut review</title>'
        "<style>body{font:16px system-ui;background:#eee;margin:24px}section{background:white;padding:20px;margin:24px 0}.cuts{display:grid;grid-template-columns:repeat(auto-fit,minmax(420px,1fr));gap:12px}figure{margin:0;border:1px solid #ccc;padding:6px}img{width:100%;height:auto}figcaption{padding:8px}pre{white-space:pre-wrap}</style>"
        "<h1>长图切缝审阅</h1><p>红线为候选切点。生成成功与像素完整不等于语义验收通过。</p>" + "".join(sections),
        encoding="utf-8",
    )
    print(json.dumps({"gallery": str(output.resolve()), "samples": len(results)}))
    return 0


def annotate_papers(args: argparse.Namespace) -> int:
    """从真实源 PDF 的字符和图像几何独立预标注，明确保留图形/表格视觉复核待办。"""
    import pypdfium2 as pdfium
    import pypdfium2.raw as raw

    samples = [
        row
        for row in _records(args.root / "corpus/manifest.jsonl")
        if row["category"] == "paper"
        and row["split"] == "dev"
        and row.get("capture_complete")
        and (not args.sample_id or row["sample_id"] in args.sample_id)
    ]
    for sample in samples:
        destination = args.root / "corpus/annotations" / f"{sample['sample_id']}.json"
        if destination.exists():
            raise ValueError("Annotation already exists; retain it and create an explicit reviewed revision")
        protected = []
        page_regions = []
        pdf_path = args.root / sample["raw_pdf_path"]
        if _sha(pdf_path) != sample["raw_pdf_sha256"]:
            raise ValueError("Original PDF changed before annotation")
        with closing(pdfium.PdfDocument(pdf_path)) as document:
            for spec in sample["transform"]["pages"]:
                page_index = spec["page_index"]
                scale, offset = spec["scale"], spec["source_y0"]
                with closing(document[page_index]) as page:
                    if page.get_rotation() != 0 or page.get_bbox()[:2] != (0.0, 0.0):
                        raise ValueError("Rotated or offset PDF requires explicit geometry mapping review")
                    height_pt = page.get_height()
                    source_rects = []
                    with closing(page.get_textpage()) as text:
                        for index in range(text.count_chars()):
                            content = text.get_text_range(index, 1)
                            if not content.strip():
                                continue
                            left, bottom, right, top = text.get_charbox(index)
                            if left < right and bottom < top:
                                source_rects.append(("text", [left, bottom, right, top], f"p{page_index}-char{index}"))
                    for index, obj in enumerate(page.get_objects(filter=[raw.FPDF_PAGEOBJ_IMAGE])):
                        source_rects.append(("image", obj.get_bounds(), f"p{page_index}-image{index}"))
                    for kind, (left, bottom, right, top), identity in source_rects:
                        box = [
                            max(0, math.floor(left * scale)),
                            max(offset, offset + math.floor((height_pt - top) * scale)),
                            min(sample["width_px"], math.ceil(right * scale)),
                            min(spec["source_y1"], offset + math.ceil((height_pt - bottom) * scale)),
                        ]
                        if box[2] > box[0] and box[3] > box[1]:
                            protected.append({"id": identity, "kind": kind, "bbox": box, "source_page_index": page_index})
                    page_regions.append({"page_index": page_index, "y0": spec["source_y0"], "y1": spec["source_y1"]})
        safe = []
        margin = sample["width_px"] // 10
        for boundary in sample["logical_page_boundaries"][1:-1]:
            lower, upper = boundary - margin, boundary + margin
            for region in protected:
                top, bottom = region["bbox"][1], region["bbox"][3]
                if bottom <= boundary:
                    lower = max(lower, bottom)
                elif top >= boundary:
                    upper = min(upper, top)
            safe.append([lower, upper])
        baseline_plan = json.loads((args.root / "baselines/fixed-height" / sample["sample_id"] / "plan.json").read_text())
        record = {
            "schema_version": 1,
            "sample_id": sample["sample_id"],
            "source_sha256": sample["input_sha256"],
            "normalized_sha256": baseline_plan["normalized_sha256"],
            "width_px": sample["width_px"],
            "height_px": sample["height_px"],
            "annotation_status": "machine_preannotation",
            "annotator": "original_pdf_geometry",
            "derived_from_candidate": False,
            "hard_protected_regions": protected,
            "safe_cut_bands": safe,
            "source_pages": page_regions,
            "feasibility": "pending_visual_review",
            "review_todo": [
                "Verify source glyph/image alignment against stitched pixels",
                "Annotate vector figures, formulas, tables and captions",
                "Review every accepted and forbidden cut band",
            ],
        }
        _json(destination, record)
        print(
            json.dumps(
                {
                    "sample_id": sample["sample_id"],
                    "protected_regions": len(protected),
                    "safe_page_bands": len(safe),
                    "annotation_status": "machine_preannotation",
                }
            ),
            flush=True,
        )
    return 0


def _annotation_errors(annotation: dict, sample: dict) -> list[str]:
    """独立校验源坐标 GT；机器预标注、漏标范围或候选自证均不能作为已审阅真值。"""
    errors = []
    width, height = sample["width_px"], sample["height_px"]
    if (
        type(annotation.get("schema_version")) is not int
        or annotation.get("schema_version") != 1
        or annotation.get("sample_id") != sample["sample_id"]
    ):
        errors.append("annotation_schema_or_identity")
    if annotation.get("source_sha256") != sample["input_sha256"]:
        errors.append("annotation_source_hash")
    if (annotation.get("width_px"), annotation.get("height_px")) != (width, height):
        errors.append("annotation_geometry")
    if annotation.get("annotation_status") not in {"agent_reviewed", "human_reviewed"}:
        errors.append("annotation_not_reviewed")
    if annotation.get("review_todo"):
        errors.append("annotation_review_incomplete")
    if annotation.get("annotation_coverage", "complete_source") != "complete_source":
        errors.append("annotation_coverage_incomplete")
    if not annotation.get("reviewer") or not annotation.get("reviewed_at"):
        errors.append("annotation_review_identity_missing")
    if annotation.get("derived_from_candidate") is not False:
        errors.append("annotation_not_independent_of_candidate")
    if annotation.get("feasibility") not in {"splittable", "requires_tall_page", "not_needed", "ambiguous", "resource_limit"}:
        errors.append("annotation_feasibility_missing")
    protected = annotation.get("hard_protected_regions")
    if not isinstance(protected, list):
        errors.append("protected_regions_missing")
    else:
        identities = set()
        for region in protected:
            if not isinstance(region, dict):
                errors.append("protected_region_schema")
                break
            box = region.get("bbox", [])
            identity = region.get("id")
            if not isinstance(identity, str) or not identity or identity in identities:
                errors.append("protected_region_identity")
                break
            identities.add(identity)
            if (
                not isinstance(box, list)
                or len(box) != 4
                or any(type(value) is not int for value in box)
                or not 0 <= box[0] < box[2] <= width
                or not 0 <= box[1] < box[3] <= height
                or region.get("kind") not in {"text", "formula", "image", "table_cell", "table", "other"}
            ):
                errors.append("protected_region_geometry_or_kind")
                break
    bands = annotation.get("safe_cut_bands")
    if not isinstance(bands, list):
        errors.append("safe_cut_bands_missing")
    else:
        for band in bands:
            if (
                not isinstance(band, list)
                or len(band) != 2
                or any(type(value) is not int for value in band)
                or not 0 < band[0] <= band[1] < height
            ):
                errors.append("safe_cut_band_geometry")
                break
    return sorted(set(errors))


def _load_annotation(root: Path, sample: dict) -> tuple[dict | None, list[str]]:
    """检查标注文件身份后读取，路径或哈希缺失明确形成验收缺项。"""
    relative = sample.get("annotation_path")
    if not relative or not sample.get("annotation_sha256"):
        return None, ["annotation_missing"]
    path = root / relative
    if not path.is_file() or _sha(path) != sample["annotation_sha256"]:
        return None, ["annotation_file_or_hash"]
    annotation = json.loads(path.read_text())
    return annotation, _annotation_errors(annotation, sample)


def freeze(args: argparse.Namespace) -> int:
    """按来源组检查配额、分组和已审阅 GT；存在缺项只写审计，不生成有效语料锁。"""
    policy = json.loads(args.policy.read_text())
    manifest = args.root / "corpus/manifest.jsonl"
    rows = _records(manifest)
    if not rows:
        raise ValueError("Cannot freeze an empty corpus")
    errors = []
    v2 = policy.get("schema_version") == 2
    main_categories = ("wechat", "weibo", "web", "paper") if v2 else policy["main_categories"]
    tiers = {}
    gold = set()
    groups = {}
    sample_ids = set()
    hashes = {}
    families = {}
    file_locks = {}
    for sample in rows:
        sample_id = sample["sample_id"]
        if sample_id in sample_ids:
            errors.append({"sample_id": sample_id, "reason": "duplicate_sample_id"})
        sample_ids.add(sample_id)
        if not sample.get("capture_complete"):
            continue
        problems = []
        for field in ("origin_kind", "source_url", "publisher", "acquired_at", "redistribution_status", "source_family"):
            if not sample.get(field):
                problems.append(f"manifest_missing_{field}")
        group = sample.get("source_group_id")
        split = sample.get("split")
        category = sample.get("category")
        if v2 and group:
            tier = sample.get("tier", {"hard": 2, "normal": 3}.get(category, 1 if category in main_categories else None))
            if type(tier) is not int or tier not in (1, 2, 3):
                problems.append("unknown_evaluation_tier")
            elif tiers.setdefault(group, tier) != tier:
                problems.append("source_group_tier_mismatch")
            if sample.get("fixed_gold") is True:
                gold.add(group)
        if category in main_categories and sample.get("origin_kind") not in {
            "real_image",
            "real_browser_screenshot",
            "real_pdf_derived",
        }:
            problems.append("main_category_requires_real_source")
        if not group or split not in {"dev", "validation", "holdout"}:
            problems.append("missing_source_group_or_split")
        else:
            identity = (category, split)
            if group in groups and groups[group] != identity:
                problems.append("source_group_leakage")
            groups[group] = identity
        family = sample.get("source_family")
        if family:
            if family in families and families[family] != split:
                problems.append("source_family_leakage")
            families[family] = split
        path = args.root / sample["input_path"]
        if not path.is_file() or _sha(path) != sample["input_sha256"]:
            problems.append("input_hash_or_file")
        else:
            file_locks[sample["input_path"]] = sample["input_sha256"]
        digest = sample["input_sha256"]
        if digest in hashes and hashes[digest] != group:
            problems.append("identical_input_in_different_source_groups")
        hashes[digest] = group
        if sample.get("variant_of") and sample["variant_of"] not in {row["sample_id"] for row in rows}:
            problems.append("unknown_variant_source")
        if not v2 or sample.get("fixed_gold") or sample.get("annotation_path"):
            _, annotation_errors = _load_annotation(args.root, sample)
            problems.extend(annotation_errors)
            if not annotation_errors:
                file_locks[sample["annotation_path"]] = sample["annotation_sha256"]
        errors.extend({"sample_id": sample_id, "reason": problem} for problem in problems)
    if v2:
        counts = {"tier_1_core_documents": sum(t == 1 for t in tiers.values()),
                  "tier_2_complex_stress_documents": sum(t == 2 for t in tiers.values()),
                  "tier_3_negative_documents": sum(t == 3 for t in tiers.values()),
                  "fixed_gold_documents_with_forbidden_region_gt": len(gold)}
        for key, count in counts.items():
            quota = policy["tiers"][key]
            low, high = (quota, quota) if isinstance(quota, int) else quota
            if not low <= count <= high:
                errors.append({"reason": "source_quota", "tier": key, "actual": count, "required": quota})
    else:
        categories = [*main_categories, "hard", "normal"]
        counts = {
            category: {
                split: sum(value == (category, split) for value in groups.values()) for split in ("dev", "validation", "holdout")
            }
            for category in categories
        }
        minimum = policy["minimum_sources_per_main_category"]
        if type(minimum) is not int or minimum < 4 or minimum % 4:
            raise ValueError("Source quota must be a positive multiple of four")
        expected = {"dev": minimum // 2, "validation": minimum // 4, "holdout": minimum // 4}
        for category, splits in counts.items():
            for split, count in splits.items():
                if count < expected[split]:
                    errors.append(
                        {
                            "category": category,
                            "split": split,
                            "reason": "source_quota",
                            "actual": count,
                            "required": expected[split],
                        }
                    )
        for split, required in policy["corpus_splits"].items():
            count = sum(value[1] == split for value in groups.values())
            if count < required:
                errors.append({"split": split, "reason": "total_split_quota", "actual": count, "required": required})
    manifest_hash = _sha(manifest)
    policy_hash = _sha(args.policy)
    report = {
        "schema_version": 1,
        "recorded_at": _stamp(),
        "status": "corpus_incomplete" if errors else "frozen",
        "manifest_sha256": manifest_hash,
        "policy_sha256": policy_hash,
        "counts_by_source_group": counts,
        "holdout_kind": "process_locked_regression",
        "strict_unseen_claim": False,
        "scope": "source_identity_group_quotas_and_reviewed_gt",
        "final_acceptance": False,
        "remaining_gates": ["class feature coverage review", "algorithm and downstream acceptance"],
        "excluded_incomplete_captures": [row["sample_id"] for row in rows if not row.get("capture_complete")],
        "files": file_locks,
        "errors": errors,
    }
    prefix = f"freeze-audit-{manifest_hash[:12]}-{policy_hash[:12]}"
    attempt = len(list((args.root / "corpus").glob(f"{prefix}-*.json"))) + 1
    audit = args.root / "corpus" / f"{prefix}-{attempt:03d}.json"
    _json(audit, report)
    if not errors:
        lock = args.root / "corpus/corpus-lock.json"
        if lock.exists():
            raise ValueError("Corpus lock already exists; retain it and explicitly version the corpus")
        _json(lock, report)
    print(
        json.dumps(
            {"status": report["status"], "errors": len(errors), "counts": counts, "audit": str(audit)}, ensure_ascii=False
        )
    )
    return 1 if errors else 0


def _review_errors(verdict: dict | None, plan: object, sample: dict, folder: Path) -> list[str]:
    """逐条检查实际切点与例外页的裁决身份及证据，不允许一条总评替代逐缝复核。"""
    if verdict is None:
        return ["verdict_missing"]
    errors = []
    if verdict.get("plan_sha256") != plan.sha256 or verdict.get("source_sha256") != sample["input_sha256"]:
        errors.append("verdict_identity_mismatch")
    if verdict.get("reviewer_type") not in {"agent", "human"} or not verdict.get("reviewer") or not verdict.get("reviewed_at"):
        errors.append("verdict_reviewer_missing")
    if verdict.get("verdict") not in {"improved", "unchanged", "acceptable_tradeoff"}:
        errors.append("verdict_not_accepted")
    cuts = verdict.get("cuts", [])
    if sorted(item.get("y", -1) for item in cuts) != sorted(plan.cuts[1:-1]):
        errors.append("cut_reviews_incomplete_or_duplicated")
    for item in cuts:
        if item.get("verdict") != "safe" or not item.get("evidence"):
            errors.append("cut_review_unsafe_or_missing_evidence")
        elif any(not (folder / path).is_file() for path in item["evidence"]):
            errors.append("cut_review_evidence_missing")
    exceptions = {item.source_y_range for item in plan.diagnostics if item.code in {"tall_region", "short_region"}}
    if plan.status == "no_safe_partition":
        exceptions.add((0, plan.height_px))
    reviewed = verdict.get("exceptions", [])
    if sorted(tuple(item.get("source_y_range", [])) for item in reviewed) != sorted(exceptions):
        errors.append("exception_reviews_incomplete_or_duplicated")
    for item in reviewed:
        if item.get("verdict") != "accepted" or not item.get("evidence"):
            errors.append("exception_not_accepted")
        elif any(not (folder / path).is_file() for path in item["evidence"]):
            errors.append("exception_evidence_missing")
    return sorted(set(errors))


def _verify_expected_limit(
    root: Path, sample: dict, folder: Path, config: dict, verdict: dict | None, require_review: bool
) -> list[str]:
    """重新验证超预算拒绝合同，不要求它生成 PDF，也不把意外异常算作预算保护通过。"""
    from docvortex.document.image_pagination import ImagePaginationLimitError, ImagePaginationOptions, prepare_image_pdf

    errors = []
    result = json.loads((folder / "result.json").read_text())
    source = root / sample["input_path"]
    if _sha(source) != sample["input_sha256"] or result.get("source_sha256") != sample["input_sha256"]:
        errors.append("resource_source_identity")
    if result.get("status") != "expected_resource_limit":
        errors.append("resource_rejection_not_recorded")
    if (folder / "pages.pdf").exists() or (folder / "plan.json").exists():
        errors.append("resource_rejection_left_success_artifacts")
    try:
        prepare_image_pdf(source.read_bytes(), pagination=ImagePaginationOptions(**config))
    except ImagePaginationLimitError:
        pass
    else:
        errors.append("expected_resource_limit_did_not_recur")
    if require_review:
        annotation, annotation_errors = _load_annotation(root, sample)
        errors.extend(annotation_errors)
        if annotation is not None and annotation.get("feasibility") != "resource_limit":
            errors.append("resource_annotation_feasibility")
        if (
            not verdict
            or verdict.get("source_sha256") != sample["input_sha256"]
            or verdict.get("verdict") != "resource_rejection_accepted"
        ):
            errors.append("resource_verdict_missing_or_mismatched")
        elif (
            verdict.get("reviewer_type") not in {"agent", "human"}
            or not verdict.get("reviewer")
            or not verdict.get("reviewed_at")
        ):
            errors.append("resource_verdict_reviewer_missing")
    return sorted(set(errors))


def verify(args: argparse.Namespace) -> int:
    """重读派生产物校验身份和像素；严格模式另外检查源 GT 与逐切缝裁决。"""
    from docvortex.document.image_pagination import ImagePaginationPlan, _normalized_image, _pixel_sha256

    run = args.root / "rounds" / args.run_id
    metadata = json.loads((run / "run.json").read_text())
    manifest = run / "source-manifest.jsonl"
    if _sha(manifest) != metadata["source_manifest_sha256"]:
        raise ValueError("Run source manifest changed after generation")
    sources = {row["sample_id"]: row for row in _records(manifest)}
    verdict_rows = _records(run / "verdicts.jsonl")
    verdicts = {row["sample_id"]: row for row in verdict_rows}
    if len(verdicts) != len(verdict_rows):
        raise ValueError("Duplicate sample verdicts are ambiguous")
    records = []
    for sample_id in metadata["sample_ids"]:
        folder = run / "samples" / sample_id
        sample = sources[sample_id]
        problems = []
        intersections = []
        try:
            if sample.get("expected_preparation_status") == "resource_limit":
                problems = _verify_expected_limit(
                    args.root, sample, folder, metadata["configuration"], verdicts.get(sample_id), args.require_verdicts
                )
                records.append(
                    {
                        "sample_id": sample_id,
                        "status": "failed" if problems else "passed",
                        "errors": problems,
                        "intersections": [],
                    }
                )
                continue
            plan = ImagePaginationPlan.from_dict(json.loads((folder / "plan.json").read_text()))
            result = json.loads((folder / "result.json").read_text())
            if plan.source_sha256 != sample["input_sha256"] or _sha(args.root / sample["input_path"]) != sample["input_sha256"]:
                problems.append("source_identity_mismatch")
            with _normalized_image((args.root / sample["input_path"]).read_bytes(), plan.options.max_source_pixels) as (
                normalized,
                _,
                _,
            ):
                if normalized.size != (plan.width_px, plan.height_px) or _pixel_sha256(normalized) != plan.normalized_sha256:
                    problems.append("plan_normalized_source_mismatch")
            if _sha(folder / "pages.pdf") != result["pdf_sha256"]:
                problems.append("pdf_identity_mismatch")
            if list(plan.cuts) != result["cuts"]:
                problems.append("plan_result_cuts_mismatch")
            _verify_pdf_pixels(
                folder / "pages.pdf",
                plan.width_px,
                plan.height_px,
                plan.normalized_sha256,
                plan.options.max_source_pixels,
                expected_icc_sha256=plan.normalized_icc_sha256,
                expected_cuts=plan.cuts,
                dpi=plan.options.dpi,
                pixel_encoding=plan.pixel_encoding,
            )
            if args.require_verdicts:
                annotation, annotation_errors = _load_annotation(args.root, sample)
                problems.extend(annotation_errors)
                problems.extend(_review_errors(verdicts.get(sample_id), plan, sample, folder))
                if annotation is not None and not annotation_errors:
                    if annotation.get("normalized_sha256") != plan.normalized_sha256:
                        problems.append("annotation_normalized_identity")
                    for cut in plan.cuts[1:-1]:
                        for region in annotation["hard_protected_regions"]:
                            if region["bbox"][1] < cut < region["bbox"][3]:
                                intersections.append({"cut": cut, "region_id": region["id"]})
                        if not any(low <= cut <= high for low, high in annotation["safe_cut_bands"]):
                            problems.append("cut_outside_reviewed_safe_bands")
                    if intersections:
                        problems.append("hard_protected_intersection")
        except (ValueError, OSError, KeyError, TypeError) as exc:
            problems.append(f"artifact_error: {type(exc).__name__}: {exc}")
        records.append(
            {
                "sample_id": sample_id,
                "status": "failed" if problems else "passed",
                "errors": sorted(set(problems)),
                "intersections": intersections,
            }
        )
    failures = sum(record["status"] == "failed" for record in records)
    report = {
        "schema_version": 1,
        "recorded_at": _stamp(),
        "run_id": args.run_id,
        "status": "failed" if failures else "passed",
        "scope": "artifact_integrity_and_reviewed_cuts" if args.require_verdicts else "artifact_integrity_only",
        "final_acceptance": False,
        "failure_count": failures,
        "samples": records,
        "remaining_gates": [
            "corpus coverage and lock",
            "effectiveness and baseline comparisons",
            "performance budgets",
            "downstream outputs",
            "installation and platform checks",
        ],
    }
    directory = run / "verification"
    directory.mkdir(exist_ok=True)
    output = directory / f"attempt-{len(list(directory.glob('attempt-*.json'))) + 1:03d}.json"
    _json(output, report)
    print(
        json.dumps(
            {
                "status": report["status"],
                "scope": report["scope"],
                "samples": len(records),
                "failures": failures,
                "report": str(output),
            }
        )
    )
    return 1 if failures else 0


def main() -> int:
    """解析已实现的语料命令，未实现的验收能力不提供假成功入口。"""
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest="command", required=True)
    for name, handler in [("collect", collect), ("capture", capture)]:
        command = subcommands.add_parser(name)
        command.add_argument("--root", type=Path, required=True)
        command.add_argument("--sources", type=Path, required=True)
        command.add_argument("--sample-id", action="append")
        command.set_defaults(handler=handler)
        if name == "capture":
            command.add_argument("--browser", default="webkit")
            command.add_argument("--browser-config", type=Path)
            command.add_argument(
                "--browser-cli", default=str(Path.home() / ".codex/skills/playwright/scripts/playwright_cli.sh")
            )
            command.add_argument("--retry-incomplete", action="store_true")
    command = subcommands.add_parser("stitch")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--sample-id", required=True)
    command.add_argument("--width", type=int, default=1000)
    command.add_argument("--gap", type=int, default=0)
    command.add_argument("--max-pixels", type=int, default=80_000_000)
    command.set_defaults(handler=stitch)
    command = subcommands.add_parser("baseline")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--split", choices=["dev", "validation"], default="dev")
    command.add_argument("--kind", choices=["unsplit", "fixed-height", "whitespace-greedy"], default="unsplit")
    command.add_argument("--sample-id", action="append")
    command.set_defaults(handler=baseline)
    command = subcommands.add_parser("evaluate")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--run-id", required=True)
    command.add_argument("--split", choices=["dev", "validation"], default="dev")
    command.add_argument("--config", type=Path)
    command.add_argument("--sample-id", action="append")
    command.set_defaults(handler=evaluate)
    command = subcommands.add_parser("gallery")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--run-id", required=True)
    command.set_defaults(handler=gallery)
    command = subcommands.add_parser("annotate-papers")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--sample-id", action="append")
    command.set_defaults(handler=annotate_papers)
    command = subcommands.add_parser("freeze")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--policy", type=Path, required=True)
    command.set_defaults(handler=freeze)
    if __package__:
        from ._long_image_annotations import annotate_web, attach_annotation
    else:
        from _long_image_annotations import annotate_web, attach_annotation
    command = subcommands.add_parser("annotate-web")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--sample-id", action="append", required=True)
    command.add_argument("--output", type=Path, required=True)
    command.add_argument("--capture-evidence", type=Path)
    command.set_defaults(handler=annotate_web)
    command = subcommands.add_parser("attach-annotation")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--sample-id", required=True)
    command.add_argument("--annotation", type=Path, required=True)
    command.set_defaults(handler=attach_annotation)
    command = subcommands.add_parser("verify")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--run-id", required=True)
    command.add_argument("--require-verdicts", action="store_true")
    command.set_defaults(handler=verify)
    if __package__:
        from ._long_image_benchmark import benchmark
    else:
        from _long_image_benchmark import benchmark
    command = subcommands.add_parser("benchmark")
    command.add_argument("--root", type=Path, required=True)
    command.add_argument("--run-id", required=True)
    command.add_argument("--manifest", type=Path)
    command.add_argument("--split", choices=["dev", "validation"], default="dev")
    command.add_argument("--sample-id", action="append")
    command.add_argument("--mode", choices=["compatibility", "pagination", "planning"], default="pagination")
    command.add_argument("--baseline-python", type=Path)
    command.add_argument("--config", type=Path)
    command.add_argument("--repeats", type=int, default=5)
    command.add_argument("--timeout", type=float, default=120)
    command.add_argument("--budgets", "--policy", type=Path, help="Machine budgets or v2 evaluation policy JSON")
    command.add_argument("--reverse-first", action="store_true")
    command.set_defaults(handler=benchmark)
    args = parser.parse_args()
    try:
        return args.handler(args)
    except (ValueError, OSError) as exc:
        print(json.dumps({"status": "invalid_input", "error": str(exc)}), file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
