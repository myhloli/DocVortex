"""单独报告仓库中有原件的标注页，完整真值配对评测仍使用 score_flash_layout_gt.py。"""

import argparse
import json
from pathlib import Path

from score_flash_layout_gt import read_replay, region_anchors, score_page
from verify_flash_layout_gt import DEFAULT_GT, Gold, locate_sources, read_json

ROOT = Path(__file__).resolve().parents[1]


def score_repository(replay: Path) -> dict:
    """取标注和仓库输入的交集，缺少预期的原件、重放或页码均失败。"""
    gold = Gold.model_validate_json(read_json(DEFAULT_GT))
    files = json.loads((ROOT / "tests/fixtures/regression_manifest.json").read_bytes())
    digests = {entry["sha256"] for entry in files.values()}
    pages = [page for page in gold.pages if page.pdf_sha256 in digests]
    if not pages:
        raise ValueError("仓库语料没有对应标注")
    sources = locate_sources(pages, [], [ROOT / "tests", ROOT / "demo"])
    rows = []
    for page in pages:
        source = sources[page.pdf_sha256]
        gt = page.model_dump(mode="json")
        status = replay / "documents" / page.document_id / "status.json"
        if not status.is_file():
            raise ValueError(f"缺少重放来源记录 {status}")
        output = read_replay([replay], gt)[page.physical_page - 1]
        anchors = region_anchors(gt["regions"], source, page.physical_page)
        rows.append(
            {
                "path": source.relative_to(ROOT).as_posix(),
                "sha256": page.pdf_sha256,
                "page": page.physical_page,
                "regions": len(page.regions),
                **score_page(gt, output, anchors),
            }
        )
    return {"gt_sha256": gold.annotation_sha256, "total_annotated": len(gold.pages), "pages": rows}


def main() -> None:
    """输出可定位回具体样本和物理页的独立指标，不将缺少原件的页计入分数。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("replay", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    result = score_repository(args.replay)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, ensure_ascii=False, indent=2, allow_nan=False)
    print(f"有原件的真值页 {len(result['pages'])}/{result['total_annotated']}")
    for row in result["pages"]:
        print(f"{row['path']} p.{row['page']} {row['score']:.5f}")


if __name__ == "__main__":
    main()
