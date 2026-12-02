"""生成独立于分页算法的几何反例及资源输入；构造样本不能补充真实主类配额。"""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import struct
import zlib

from PIL import Image, ImageChops, ImageDraw, ImageFont


def _sha(path: Path) -> str:
    """分块计算样本身份，避免读取大型资源输入的额外副本。"""
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def _save(path: Path, value: dict) -> None:
    """持久保存生成合同；已有不同内容不覆盖，版本变化需要新的样本编号。"""
    encoded = json.dumps(value, ensure_ascii=False, indent=2) + "\n"
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists() and path.read_text() != encoded:
        raise ValueError(f"Existing generated contract differs: {path}")
    path.write_text(encoded)


def _png_chunk(stream, kind: bytes, data: bytes) -> None:
    """写入带校验的 PNG 区块，资源图生成本身不创建完整大图。"""
    stream.write(struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data)))


def _resource_png(path: Path, width: int, height: int) -> tuple[str, list[dict], list[list[int]]]:
    """逐行生成周期文字笔画与已知空隙，同时计算独立规范 RGB 摘要。"""
    rows = []
    for y in range(32):
        row = bytearray(b"\xff" * width * 3)
        if 8 <= y < 18:
            for x in range(40, width - 40):
                if x % 14 < 7:
                    row[x * 3 : x * 3 + 3] = b"\x14" * 3
        rows.append(b"\0" + row)
    digest = hashlib.sha256()
    compressor = zlib.compressobj(6)
    with path.open("wb") as stream:
        stream.write(b"\x89PNG\r\n\x1a\n")
        _png_chunk(stream, b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        pending = bytearray()
        for y in range(height):
            row = rows[y % 32]
            digest.update(row[1:])
            pending.extend(compressor.compress(row))
            if len(pending) >= 65536:
                _png_chunk(stream, b"IDAT", bytes(pending))
                pending.clear()
        pending.extend(compressor.flush())
        _png_chunk(stream, b"IDAT", bytes(pending))
        _png_chunk(stream, b"IEND", b"")
    protected = [
        {"id": f"line-{y}", "kind": "text", "bbox": [40, y + 8, width - 40, min(height, y + 18)]}
        for y in range(0, height, 32)
        if y + 8 < height
    ]
    safe = [[y + 19, min(height - 1, y + 31)] for y in range(0, height, 32) if y + 19 < height]
    return digest.hexdigest(), protected, safe


def _register(
    root: Path,
    sample_id: str,
    category: str,
    image_path: Path,
    size: tuple[int, int],
    normalized_sha: str,
    regions: list[dict],
    safe: list[list[int]],
    *,
    group: str | None = None,
    variant_of: str | None = None,
    feasibility: str = "splittable",
    expected_status: str = "completed",
    note: str = "",
) -> None:
    """登记构造来源及独立几何预标注；生成成功不自动冒充人工或代理视觉复核。"""
    annotation_path = root / "corpus/annotations" / f"{sample_id}.json"
    annotation = {
        "schema_version": 1,
        "sample_id": sample_id,
        "source_sha256": _sha(image_path),
        "normalized_sha256": normalized_sha,
        "width_px": size[0],
        "height_px": size[1],
        "annotation_status": "machine_preannotation",
        "annotator": "independent_fixture_geometry",
        "derived_from_candidate": False,
        "hard_protected_regions": regions,
        "safe_cut_bands": safe,
        "feasibility": feasibility,
        "review_todo": ["Visually verify rendered source against construction geometry; do not use candidate cuts as GT"],
        "provenance_note": note,
    }
    _save(annotation_path, annotation)
    generator_hash = _sha(Path(__file__))
    generator_path = root / "corpus/generators" / f"{generator_hash}.py"
    generator_path.parent.mkdir(exist_ok=True)
    if not generator_path.exists():
        generator_path.write_bytes(Path(__file__).read_bytes())
    record = {
        "sample_id": sample_id,
        "source_group_id": group or sample_id,
        "category": category,
        "origin_kind": "synthetic_stress" if category == "hard" else "synthetic_regression",
        "source_url": f"generated://tools/_long_image_cases.py#{sample_id}",
        "publisher": "DocVortex regression generator",
        "provenance_note": note,
        "generator_sha256": generator_hash,
        "generator_path": str(generator_path.relative_to(root)),
        "redistribution_status": "repository_generated_fixture",
        "source_family": group or sample_id,
        "split": "dev",
        "variant_of": variant_of,
        "capture_complete": True,
        "input_path": str(image_path.relative_to(root)),
        "input_sha256": annotation["source_sha256"],
        "width_px": size[0],
        "height_px": size[1],
        "pixel_count": size[0] * size[1],
        "annotation_status": "machine_preannotation",
        "annotation_path": str(annotation_path.relative_to(root)),
        "annotation_sha256": _sha(annotation_path),
        "expected_preparation_status": expected_status,
        "normalization_version": "rgb-white-exif-v1",
        "normalized_sha256": normalized_sha,
    }
    manifest = root / "corpus/manifest.jsonl"
    rows = [json.loads(line) for line in manifest.read_text().splitlines() if line.strip()] if manifest.exists() else []
    existing = next((row for row in rows if row["sample_id"] == sample_id), None)
    if existing is not None:
        if existing["input_sha256"] != record["input_sha256"]:
            raise ValueError("Existing sample changed; generate a new version")
        return
    record["acquired_at"] = datetime.now(timezone.utc).isoformat()
    manifest.parent.mkdir(parents=True, exist_ok=True)
    with manifest.open("a") as stream:
        stream.write(json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n")
    print(
        json.dumps(
            {
                "sample_id": sample_id,
                "size": size,
                "source_group": record["source_group_id"],
                "annotation": "machine_preannotation",
            }
        ),
        flush=True,
    )


def resources(root: Path) -> None:
    """10/40/100 MP同一生成家族共用一个来源组，100 MP预期明确拒绝而非调高上限。"""
    for megapixels in (10, 40, 100):
        sample_id = f"hard-resource-lines-{megapixels}mp"
        folder = root / "corpus/raw" / sample_id
        folder.mkdir(parents=True, exist_ok=True)
        path = folder / "source.png"
        if path.exists():
            raise ValueError("Resource image already exists; do not overwrite evidence")
        size = (1000, megapixels * 1000)
        digest, regions, safe = _resource_png(path, *size)
        _register(
            root,
            sample_id,
            "hard",
            path,
            size,
            digest,
            regions,
            safe,
            group="hard-resource-lines",
            variant_of="hard-resource-lines-10mp" if megapixels != 10 else None,
            expected_status="resource_limit" if megapixels == 100 else "completed",
            feasibility="resource_limit" if megapixels == 100 else "splittable",
            note="Independent synthetic repeated strokes; size variants are one source, not real screenshot quota.",
        )


def _text(draw, x: int, y: int, text: str, regions: list[dict], *, fill="black", size: int = 22) -> None:
    """按实际字体边界登记文字保护区，保护真值在图像生成时确定。"""
    font = ImageFont.load_default(size=size)
    box = draw.textbbox((x, y), text, font=font)
    draw.text((x, y), text, fill=fill, font=font)
    regions.append({"id": f"text-{len(regions)}", "kind": "text", "bbox": list(box)})


def _safe_bands(height: int, regions: list[dict]) -> list[list[int]]:
    """仅从构造几何求补集空隙，不读取任何候选切点或分析掩码。"""
    blocked = sorted((region["bbox"][1], region["bbox"][3]) for region in regions)
    bands = []
    end = 0
    for top, bottom in blocked:
        if top > end + 2:
            bands.append([max(1, end + 1), min(height - 1, top - 1)])
        end = max(end, bottom)
    if end < height - 2:
        bands.append([max(1, end + 1), height - 1])
    return bands


def ordinary(root: Path) -> None:
    """生成六种普通短图，纯色极性变体共用来源组，均不冒称真实照片。"""
    cases = [
        ("white", (1000, 1400), "RGB", "white"),
        ("black", (1024, 768), "RGB", "black"),
        ("page-text", (1200, 1697), "RGB", "white"),
        ("landscape", (1600, 900), "RGB", "#ddeeff"),
        ("tiny-text", (96, 128), "RGB", "white"),
        ("transparent", (512, 640), "RGBA", (0, 0, 0, 0)),
    ]
    for kind, size, mode, color in cases:
        sample_id = f"normal-{kind}"
        folder = root / "corpus/raw" / sample_id
        folder.mkdir(parents=True, exist_ok=True)
        path = folder / "source.png"
        if path.exists():
            raise ValueError("Ordinary image already exists")
        regions = []
        with Image.new(mode, size, color) as image:
            draw = ImageDraw.Draw(image)
            if kind == "page-text":
                for y in range(60, 1640, 36):
                    _text(draw, 80, y, "Ordinary portrait document with a complete text line.", regions)
            elif kind == "tiny-text":
                for y in range(8, 110, 18):
                    _text(draw, 4, y, "Tiny text", regions, size=12)
            elif kind == "landscape":
                draw.rectangle((100, 100, 700, 700), outline="black", width=4)
                draw.ellipse((900, 200, 1400, 700), outline="navy", width=5)
            elif kind == "transparent":
                draw.ellipse((60, 100, 450, 500), fill=(220, 40, 20, 128))
                _text(draw, 80, 270, "Alpha logo", regions, fill=(0, 0, 0, 255), size=36)
            image.save(path)
        from docvortex.document.image_pagination import _normalized_image, _pixel_sha256

        with _normalized_image(path.read_bytes(), 80_000_000) as (normalized, _, _):
            digest = _pixel_sha256(normalized)
        _register(
            root,
            sample_id,
            "normal",
            path,
            size,
            digest,
            regions,
            [],
            group="normal-solid-canvas" if kind in {"white", "black"} else None,
            variant_of="normal-white" if kind == "black" else None,
            feasibility="not_needed",
            note=f"Synthetic ordinary-image regression: {kind}; not a real photo or webpage.",
        )


def hard(root: Path) -> None:
    """生成六种难例，表格合并及正文主题/短尾变体共用来源，不能充当独立配额。"""
    for kind in ("flat-photo-band", "table-rows", "table-merged", "diagonal", "pale-on-dark", "short-tail"):
        sample_id = f"hard-{kind}"
        folder = root / "corpus/raw" / sample_id
        folder.mkdir(parents=True, exist_ok=True)
        path = folder / "source.png"
        if path.exists():
            raise ValueError("Hard image already exists")
        size = (800, 4200)
        regions = []
        with Image.new("RGB", size, "#303030" if kind == "pale-on-dark" else "white") as image:
            draw = ImageDraw.Draw(image)
            if kind == "flat-photo-band":
                for y in range(500, 3300):
                    color = (65, 150, 220) if 1400 <= y < 2200 else (45 + y % 110, 100 + y % 80, 60 + y % 100)
                    draw.line((0, y, 799, y), fill=color)
                regions.append({"id": "illustration-subject", "kind": "image", "bbox": [0, 500, 800, 3300]})
                _text(draw, 60, 100, "One illustration with a flat internal sky band", regions)
                _text(draw, 60, 3400, "The entire illustration above should remain together.", regions)
            elif kind in {"table-rows", "table-merged"}:
                for x in (40, 220, 500, 760):
                    draw.line((x, 200, x, 4000), fill="black", width=2)
                for index, y in enumerate(range(200, 4001, 100)):
                    start_x = 220 if kind == "table-merged" and index % 3 and y != 4000 else 40
                    draw.line((start_x, y, 760, y), fill="black", width=2)
                    if y < 4000:
                        regions.append({"id": f"row-band-{index}", "kind": "table_cell", "bbox": [220, y + 2, 760, y + 100]})
                        _text(draw, 250, y + 30, f"Row {index + 1:02d} complete cell", regions, size=20)
                        if kind == "table-merged":
                            if index % 3 == 0:
                                _text(draw, 65, y + 135, "Merged", regions, size=20)
                                regions.append(
                                    {"id": f"merged-{index}", "kind": "table_cell", "bbox": [40, y, 220, min(y + 300, 4000)]}
                                )
                        else:
                            _text(draw, 65, y + 30, f"ID {index + 1:02d}", regions, size=20)
            elif kind == "diagonal":
                draw.rectangle((40, 400, 760, 3500), outline="black", width=3)
                draw.line((40, 400, 760, 3500), fill="black", width=8)
                # 标题/说明尚未绘制，当前非白像素恰为图形主体；真值不再人为外扩边界。
                with Image.new("RGB", size, "white") as background, ImageChops.difference(image, background) as mask:
                    box = mask.getbbox()
                    assert box is not None
                    regions.append({"id": "tall-diagonal-figure", "kind": "image", "bbox": list(box)})
                _text(draw, 50, 150, "Tall indivisible diagram", regions)
                _text(draw, 50, 3650, "Keep the diagonal stroke intact", regions)
            else:
                limit = 3900 if kind == "pale-on-dark" else 3400
                for y in range(50, limit, 48):
                    _text(
                        draw,
                        50,
                        y,
                        "Complete line with low contrast or a long blank tail.",
                        regions,
                        fill="#404040" if kind == "pale-on-dark" else "black",
                        size=24,
                    )
            image.save(path)
            digest = hashlib.sha256(image.tobytes()).hexdigest()
        safe = _safe_bands(size[1], regions)
        if kind in {"table-rows", "table-merged"}:
            safe = [
                [y, y]
                for y in range(200, 4001, 100)
                if not any(region["bbox"][1] < y < region["bbox"][3] for region in regions)
            ]
            safe = [[1, 199], *safe, [4001, 4199]]
        _register(
            root,
            sample_id,
            "hard",
            path,
            size,
            digest,
            regions,
            safe,
            group="hard-table-grid"
            if kind.startswith("table-")
            else "hard-repeated-text"
            if kind in {"pale-on-dark", "short-tail"}
            else None,
            variant_of="hard-table-rows" if kind == "table-merged" else "hard-pale-on-dark" if kind == "short-tail" else None,
            feasibility="requires_tall_page" if kind in {"flat-photo-band", "diagonal"} else "splittable",
            note=f"Synthetic stress construction: {kind}; all hard regions derive from drawing geometry, not pagination output.",
        )


def main() -> int:
    """按单个构造家族写入语料，禁止覆盖已有文件或将生成样本归入真实主类。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--kind", choices=["resource", "ordinary", "hard"], required=True)
    args = parser.parse_args()
    {"resource": resources, "ordinary": ordinary, "hard": hard}[args.kind](args.root)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
