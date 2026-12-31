"""固定版本离线产生完整、精简、排除字段的组合预期。"""
from pathlib import Path
import hashlib
import json
import sys

from docvortex.schema import ModelJson, MiddleJson, parse_block

root = Path(__file__).resolve().parents[1]
oracle = root / "output/oracle"
sys.path.insert(0, str(oracle / "source/tests/unittest"))
from test_middle_json_block_models import _public_block_payloads


def main():
    """从旧版自己的结果包读取，不修改固定参照。"""
    target = root / "output/schema"
    target.mkdir(parents=True, exist_ok=True)
    entries = []
    for bundle in sorted((oracle / "reference").glob("*/bundle")):
        for cls, name in ((ModelJson, "model"), (MiddleJson, "middle")):
            path = bundle / (name + ".json")
            if not path.exists():
                continue
            obj = cls.from_json(path.read_bytes())
            views = []
            for i, opts in enumerate((
                {},
                {"skip_defaults": False, "indent": None},
                {"skip_defaults": False, "exclude_none": True, "exclude_block_fields": {"index", "bbox"}, "indent": 2},
            )):
                payload = obj.to_json(**opts).encode("utf-8")
                dest = target / f"{bundle.parent.name}-{name}-{i}.json"
                dest.write_bytes(payload)
                views.append([dest.name,hashlib.sha256(payload).hexdigest()])
            entries.append({"source": str(path.relative_to(root)),"views": views})
    (target / "schema.json").write_text(json.dumps(entries, indent=2))
    values = [{"input": value, "expected": parse_block(value).to_dict(skip_defaults=False)}
              for value in _public_block_payloads().values()]
    (target / "blocks.json").write_text(json.dumps(values, ensure_ascii=False, indent=2))
    print(len(entries),len(values))


if __name__=="__main__":
    main()
