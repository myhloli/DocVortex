"""复测参考写入器重存的真实示例和独立测试文件。冻结文件不随发行包分发。"""

import json
import os
import re
from io import BytesIO
import olefile
from pathlib import Path
import sys
from loguru import logger

sys.path.insert(0, str(Path(__file__).resolve().parent))
import native_reference as ref


def detached(data):
    """改变旧 DOC 对象池的存储编号，逐流验证正文与公式均未改写。"""
    new_data = data.replace("_21474836".encode("utf-16le"), "_11474836".encode("utf-16le"))
    with olefile.OleFileIO(BytesIO(data)) as old, olefile.OleFileIO(BytesIO(new_data)) as new:
        count = 0
        for names in old.listdir():
            mapped = [s.replace("_21474836", "_11474836") for s in names]
            assert old.openstream(names).read() == new.openstream(mapped).read()
            if names[-1] == "Equation Native":
                assert mapped != names
                count += 1
    assert count == 43
    return new_data


def main():
    """核查输入原始字节，分别走固定版的实际属性、模型及整份后处理入口。"""
    assert ref.dv.__version__ == "0.11.2"
    logger.remove()
    src = ref.ROOT / "output/interop"
    sources = json.loads((ref.ROOT / "migration/office-cross-inputs.json").read_bytes())["files"]
    assert len(sources) == len(set(sources.values())) == 32
    out = ref.OUT / "office-cross"
    ref.SOURCES.mkdir(parents=True, exist_ok=True)
    out.mkdir(exist_ok=True)
    for op in ("extract_metadata", "analyze"):
        ref.observe(ref.api, op)
    for name, expected in sources.items():
        path = src / name
        data = path.read_bytes()
        assert ref.digest(data) == expected
        hint = path.suffix.lstrip(".")
        os.environ["NATIVE_FIXTURE"] = "interop/" + name
        for op in (ref.api.extract_metadata, ref.api.analyze):
            try:
                op(data, file_suffix=hint)
            except (ValueError, ref.DocumentError) as err:
                print(name, op.__name__, str(err)[:130], flush=True)
    data = detached((src / "writer/real-odt.doc").read_bytes())
    os.environ["NATIVE_FIXTURE"] = "interop/orphan.doc"
    ref.api.extract_metadata(data, file_suffix="doc")
    ref.api.analyze(data, file_suffix="doc")
    assert len(ref.CASES) == 2 * (len(sources) + 1)
    ref.save(out)


def verify_images():
    """只登记逐个解码过的同页同块图片对，所有向量标记必须保持一致。"""
    from office_media import inspect, thumbnail, Image

    base = ref.OUT / "office-cross"
    permitted = json.loads((ref.ROOT / "migration/office-cross-macos-arm64.json").read_bytes())
    report = json.loads((base / "report-all.json").read_bytes())
    index = json.loads((base / "index.json").read_bytes())
    assert len(index) == report["count"] == 66
    rows = []
    cards = []
    checked = set()
    pattern = re.compile(r"data:image/[A-Za-z0-9+.-]+;base64,[A-Za-z0-9+/=]+")
    for i in report["failures"]:
        key = index[i]["key"]
        expected, actual = [json.loads((d / key).read_bytes()) for d in (base, base / "rust")]
        if "error" in expected or "error" in actual:
            # 错误分支没有图像，最后一轮逐字段比较仍然严格检查错误。
            continue
        a, b = [case["result"]["model"]["pages"] for case in (expected, actual)]
        for page, (left, right) in enumerate(zip(a, b, strict=True)):
            for block, (x, y) in enumerate(zip(left, right, strict=True)):
                for field in ("image_base64", "content"):
                    left_uri, right_uri = x.get(field), y.get(field)
                    if (
                        left_uri == right_uri
                        or not isinstance(left_uri, str)
                        or not isinstance(right_uri, str)
                    ):
                        continue
                    for pos, (ref_img, new_img) in enumerate(
                        zip(pattern.findall(left_uri), pattern.findall(right_uri), strict=True)
                    ):
                        if ref_img == new_img or (ref_img, new_img) in checked:
                            continue
                        name = f"{i} {page}.{block}.{pos}"
                        row, images = inspect(ref_img, new_img, name)
                        checked.add((ref_img, new_img))
                        rows.append(row)
                        if not row["identical_pixels"]:
                            cards.append(thumbnail(name, row["mime"], images, row))
    (base / "media-report.json").write_text(json.dumps(rows, indent=1))
    for start in range(0, len(cards), 6):
        batch = cards[start : start + 6]
        sheet = Image.new("RGB", (1020, len(batch) * 183))
        for pos, card in enumerate(batch):
            sheet.paste(card, (0, pos * 183))
        sheet.save(base / f"review-{start // 6}.png")
    missing = {row["diff_sha256"] for row in rows if not row["identical_pixels"]} - set(permitted)
    assert not missing, missing
    pairs = sorted({(row["original"], row["rust"]) for row in rows})
    (base / "media-equivalents.json").write_text(json.dumps(pairs, indent=1))
    print(len(rows), "images,", len(cards), "reviewed pixel differences,", len(pairs), "encoding pairs")


if __name__ == "__main__":
    if sys.argv[1:] == ["--media"]:
        verify_images()
    else:
        main()
