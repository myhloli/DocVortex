"""从独立浏览器排版记录生成源GT草稿，不读取分页计划或候选切点。"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw


def _box(values: list, width: int, height: int, *, extent: bool = False) -> list[int] | None:
    """将浏览器浮点几何保守映射到源整数网格，画布外和退化区域不进入保护集合。"""
    if len(values) != 4 or any(not isinstance(v, (int, float)) or not math.isfinite(v) for v in values):
        raise ValueError("Invalid browser rectangle")
    left, top, right, bottom = values
    if extent:
        right += left
        bottom += top
    if right <= left or bottom <= top:
        return None
    result = [max(0, math.floor(left)), max(0, math.floor(top)), min(width, math.ceil(right)), min(height, math.ceil(bottom))]
    return result if result[0] < result[2] and result[1] < result[3] else None


def _safe_bands(regions: list[dict], height: int) -> list[list[int]]:
    """按半开像素框计算整数切缝：框的上/下边界不切像素；草稿仍须完整源图复核。"""
    covered = sorted((item["bbox"][1], item["bbox"][3]) for item in regions)
    result = []
    lower = 1
    for top, bottom in covered:
        if lower <= top:
            result.append([lower, min(top, height - 1)])
        lower = max(lower, bottom)
    if lower < height:
        result.append([lower, height - 1])
    return result


def browser_preannotation(sample: dict, capture: dict, normalized_sha256: str) -> dict:
    """只用源DOM文字行、图片和单元格建立草稿，保留隐藏/装饰/语义关系的审阅任务。"""
    if not sample.get("capture_complete") or capture.get("schemaVersion", 0) < 2:
        raise ValueError("Complete capture with independent DOM geometry is required")
    evidence = capture["evidence"]
    width, height = sample["width_px"], sample["height_px"]
    if (evidence["width"], evidence["height"]) != (width, height) or evidence.get("textRegionsTruncated") is not False:
        raise ValueError("Capture geometry differs or text evidence is truncated")
    regions = []
    for node in evidence["textRegions"]:
        if not node["text"].strip():
            continue
        for index, rect in enumerate(node["boxes"]):
            box = _box(rect, width, height)
            if box is not None:
                regions.append({"id": f"text-{node['nodeIndex']}-{index}", "kind": "text", "bbox": box,
                                "source_node_index": node["nodeIndex"], "source_tag": node["tag"],
                                "source_position": node["position"], "source_font_size": node["fontSize"],
                                "source_font_weight": node["fontWeight"]})
    for item in evidence["images"]:
        if not item.get("visible"):
            continue
        if not item.get("complete") or item.get("width", 0) <= 0 or item.get("height", 0) <= 0:
            raise ValueError("Visible image has no decoded source evidence")
        box = _box(item["rect"], width, height, extent=True)
        if box is not None:
            regions.append({"id": f"image-{item['index']}", "kind": "image", "bbox": box,
                            "source_image_index": item["index"], "source_url": item["src"],
                            "boundary_policy": "full_DOM_image_pending_padding_review"})
    for index, cell in enumerate(evidence["tableCells"]):
        box = _box(cell["rect"], width, height, extent=True)
        if box is not None:
            regions.append({"id": f"table-cell-{index}", "kind": "table_cell", "bbox": box,
                            "source_table_index": cell["tableIndex"], "row_span": cell["rowSpan"],
                            "column_span": cell["colSpan"], "source_tag": cell["tag"]})
    for item in evidence.get("visualRegions", []):
        if not item.get("visible"):
            continue
        if item.get("kind") not in {"formula", "image", "other"}:
            raise ValueError("Unsupported source visual region")
        box = _box(item["rect"], width, height, extent=True)
        if box is not None:
            regions.append({"id": f"visual-{item['index']}", "kind": item["kind"], "bbox": box,
                            "source_tag": item["tag"], "source_display": item["display"],
                            "source_class": item.get("className")})
    return {
        "schema_version": 1, "sample_id": sample["sample_id"], "source_sha256": sample["input_sha256"],
        "normalized_sha256": normalized_sha256, "width_px": width, "height_px": height,
        "annotation_status": "machine_preannotation", "annotator": "original_browser_geometry",
        "annotation_coverage": "partial_DOM_evidence",
        "derived_from_candidate": False, "hard_protected_regions": regions,
        "safe_band_semantics": "integer_cut_between_rows_half_open_bbox",
        "safe_cut_bands": _safe_bands(regions, height), "feasibility": "pending_visual_review",
        "review_todo": [
            "Review complete source tiles, including CSS backgrounds, SVG/canvas/video and clipping not represented by DOM boxes",
            "Check image padding against original assets; preserve visible content and watermark relationships",
            "Review headings, captions, formulas and table semantics; remove layout-table containers only with source evidence",
            "Review all proposed safe bands; no unlabeled interval is automatically accepted",
        ],
    }


def _source_tiles(source: Image.Image, regions: list[dict], directory: Path) -> None:
    """逐片保存原图及独立保护框，不叠加任何候选切线，也不同时物化整组长图副本。"""
    index = []
    colors = {"text": "#2a8d35", "image": "#cc36b5", "table_cell": "#1674d1", "table": "#1674d1",
              "formula": "#c46900", "other": "#bf2323"}
    tile_height = max(1200, min(2000, source.width * 2))
    for number, top in enumerate(range(0, source.height, tile_height), 1):
        bottom = min(top + tile_height, source.height)
        name = f"{number:03d}-{top}-{bottom}"
        with source.crop((0, top, source.width, bottom)) as crop:
            crop.save(directory / f"{name}-source.png")
            draw = ImageDraw.Draw(crop)
            visible = []
            for item in regions:
                left, y0, right, y1 = item["bbox"]
                if y0 >= bottom or y1 <= top:
                    continue
                draw.rectangle((left, max(top, y0) - top, right - 1, min(bottom, y1) - top - 1),
                               outline=colors[item["kind"]], width=1)
                visible.append(item["id"])
            crop.save(directory / f"{name}-regions.png")
        index.append({"source_y_range": [top, bottom], "source": f"{name}-source.png",
                      "regions": f"{name}-regions.png", "region_ids": visible})
    (directory / "tiles.json").write_text(json.dumps(index, ensure_ascii=False, indent=2) + "\n")


def raster_source_bounds(source: Image.Image, annotation: dict) -> None:
    """按源可见像素收紧文字/公式容器空边，整条公式仍保留联合外接框，不用候选切点。"""
    result = []
    omitted = []
    uncertain = []
    for item in annotation["hard_protected_regions"]:
        if item["kind"] not in {"text", "formula"}:
            result.append(item)
            continue
        box = item["bbox"]
        with source.crop(tuple(box)) as crop:
            colors = crop.getcolors(maxcolors=4096)
            background = max(colors, key=lambda pair: (pair[0], pair[1])) if colors else None
            # 背景至少占一半且为单一精确颜色时，才用不同色像素的完整外接框。
            if background is None or background[0] * 2 < crop.width * crop.height:
                uncertain.append(item["id"])
                result.append(item)
                continue
            with Image.new("RGB", crop.size, background[1]) as blank, ImageChops.difference(crop, blank) as delta:
                ink = delta.getbbox()
        if ink is None:
            omitted.append({"id": item["id"], "source_DOM_bbox": box, "reason": "uniform_source_pixels"})
            continue
        result.append({**item, "source_DOM_bbox": box,
                       "bbox": [box[0] + ink[0], box[1] + ink[1], box[0] + ink[2], box[1] + ink[3]]})
    annotation["hard_protected_regions"] = result
    annotation["safe_cut_bands"] = _safe_bands(result, source.height)
    annotation["source_text_geometry"] = {"method": "exact_source_pixel_bounds_within_DOM_text_and_formula_rectangles",
                                           "omitted_uniform_regions": omitted, "untrimmed_uncertain_regions": uncertain,
                                           "note": "No contrast threshold or candidate cuts; CSS/SVG/math and relationships still require complete visual review."}


def trim_white_image_padding(source: Image.Image, annotation: dict) -> None:
    """仅在图片左右相邻列均纯白时去掉完全纯白外边距，保留哪怕一档色差的边框或水印。"""
    audited = []
    for item in annotation["hard_protected_regions"]:
        if item["kind"] != "image":
            continue
        left, top, right, bottom = item["bbox"]
        if left <= 0 or right >= source.width:
            continue
        with source.crop((left - 1, top, left, bottom)) as a, source.crop((right, top, right + 1, bottom)) as b:
            if a.getextrema() != ((255, 255),) * 3 or b.getextrema() != ((255, 255),) * 3:
                continue
        with source.crop((left, top, right, bottom)) as crop, Image.new("RGB", crop.size, "white") as blank:
            with ImageChops.difference(crop, blank) as delta:
                ink = delta.getbbox()
        if ink is None:
            continue
        original = item["bbox"]
        item["source_DOM_bbox"] = original
        item["bbox"] = [left + ink[0], top + ink[1], left + ink[2], top + ink[3]]
        item["boundary_policy"] = "exact_visible_union_on_verified_white_canvas"
        audited.append({"id": item["id"], "source_DOM_bbox": original, "visible_bbox": item["bbox"]})
    annotation["white_image_padding_review"] = audited
    annotation["safe_cut_bands"] = _safe_bands(annotation["hard_protected_regions"], source.height)


def annotate_web(args: argparse.Namespace) -> int:
    """为已指定来源建立独立预标注与逐片审阅图，拒绝缺失来源及覆盖已有证据。"""
    from docvortex.document.image_pagination import _normalized_image, _pixel_sha256

    rows = [json.loads(line) for line in (args.root / "corpus/manifest.jsonl").read_text().splitlines() if line]
    samples = {row["sample_id"]: row for row in rows if row.get("capture_complete") and row.get("capture_evidence_path")}
    missing = set(args.sample_id) - samples.keys()
    if missing:
        raise ValueError(f"Requested complete browser sources are missing: {sorted(missing)}")
    override = getattr(args, "capture_evidence", None)
    if override is not None and len(args.sample_id) != 1:
        raise ValueError("A supplemental capture must bind to exactly one source")
    for sample_id in args.sample_id:
        sample = samples[sample_id]
        directory = args.output / sample_id
        if directory.exists():
            raise ValueError("Source review directory exists; preserve it and select a new output directory")
        source = args.root / sample["input_path"]
        capture_path = override if override is not None else args.root / sample["capture_evidence_path"]
        data = source.read_bytes()
        if hashlib.sha256(data).hexdigest() != sample["input_sha256"]:
            raise ValueError("Source image identity changed")
        capture_data = capture_path.read_bytes()
        capture = json.loads(capture_data)
        screenshot_hash = capture.get("screenshot_sha256")
        if (override is not None or screenshot_hash is not None) and screenshot_hash != sample["input_sha256"]:
            raise ValueError("Capture screenshot identity differs from source")
        with _normalized_image(data, 80_000_000) as (image, _, _):
            if image.size != (sample["width_px"], sample["height_px"]):
                raise ValueError("Normalized source dimensions differ from capture")
            annotation = browser_preannotation(sample, capture, _pixel_sha256(image))
            raster_source_bounds(image, annotation)
            annotation["capture_evidence"] = {"path": str(capture_path.resolve().relative_to(args.root.resolve())),
                                              "sha256": hashlib.sha256(capture_data).hexdigest()}
            directory.mkdir(parents=True)
            _source_tiles(image, annotation["hard_protected_regions"], directory)
        (directory / "preannotation.json").write_text(json.dumps(annotation, ensure_ascii=False, indent=2) + "\n")
        print(json.dumps({"sample_id": sample_id, "regions": len(annotation["hard_protected_regions"]),
                          "status": "machine_preannotation", "output": str(directory)}), flush=True)
    return 0


def attach_annotation(args: argparse.Namespace) -> int:
    """核对源像素、完整审阅及证据哈希后原子关联GT；来源采集入口仍保持只追加语义。"""
    from docvortex.document.image_pagination import _normalized_image, _pixel_sha256
    if __package__:
        from .long_image_pagination import _annotation_errors, _append, _sha, _stamp
    else:
        from long_image_pagination import _annotation_errors, _append, _sha, _stamp

    if (args.root / "corpus/corpus-lock.json").exists():
        raise ValueError("Corpus is locked; create an explicit corpus revision before changing annotations")
    manifest = args.root / "corpus/manifest.jsonl"
    rows = [json.loads(line) for line in manifest.read_text().splitlines() if line]
    selected = [row for row in rows if row["sample_id"] == args.sample_id]
    if len(selected) != 1:
        raise ValueError("Annotation requires exactly one existing source")
    sample = selected[0]
    annotation_path = args.annotation.resolve()
    relative = str(annotation_path.relative_to(args.root.resolve()))
    annotation = json.loads(annotation_path.read_text())
    errors = _annotation_errors(annotation, sample)
    if errors:
        raise ValueError(f"Annotation is not ready for activation: {errors}")
    evidence = annotation.get("review_evidence")
    if not isinstance(evidence, list) or not evidence:
        raise ValueError("Explicit hashed source-review evidence is required")
    bound_evidence = [*evidence]
    if annotation.get("capture_evidence") is not None:
        bound_evidence.append(annotation["capture_evidence"])
    for item in bound_evidence:
        if not isinstance(item, dict) or not item.get("path") or not item.get("sha256"):
            raise ValueError("Review evidence must include path and SHA256")
        path = (args.root / item["path"]).resolve()
        path.relative_to(args.root.resolve())
        if not path.is_file() or _sha(path) != item["sha256"]:
            raise ValueError("Review evidence identity changed")
    source = args.root / sample["input_path"]
    if _sha(source) != sample["input_sha256"]:
        raise ValueError("Source identity changed")
    if annotation["feasibility"] != "resource_limit":
        with _normalized_image(source.read_bytes(), 80_000_000) as (image, _, _):
            if image.size != (sample["width_px"], sample["height_px"]) or _pixel_sha256(image) != annotation.get("normalized_sha256"):
                raise ValueError("Annotation normalized source identity differs")
    previous = {key: sample.get(key) for key in ("annotation_path", "annotation_sha256", "annotation_status")}
    sample.update(annotation_path=relative, annotation_sha256=_sha(annotation_path),
                  annotation_status=annotation["annotation_status"])
    temporary = manifest.with_suffix(".annotation-update.tmp")
    temporary.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows))
    temporary.replace(manifest)
    _append(args.root / "corpus/curation.jsonl", {"sample_id": args.sample_id, "action": "annotation_activated",
                                                "annotation_path": relative, "annotation_sha256": sample["annotation_sha256"],
                                                "previous": previous, "at": _stamp()})
    print(json.dumps({"sample_id": args.sample_id, "status": "reviewed_annotation_activated", "annotation": relative}))
    return 0
