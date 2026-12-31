"""按已核实的符号逐项更新公开映射。输入为 JSON，拒绝未知源名和不存在的证据。"""
from collections import Counter
import json
from pathlib import Path
import sys


def main():
    """合并可定位的公开接口证据，原始清单和方法签名只读。"""
    root = Path(__file__).resolve().parents[1]
    path = root / "migration/api-matrix.json"
    doc = json.loads(path.read_text())
    symbols = {item["source"]: item for item in doc["symbols"]}
    if len(symbols) != len(doc["symbols"]) or len(symbols) != 379:
        raise ValueError("原始清单条数不匹配")
    for batch in json.load(sys.stdin):
        evidence = batch["evidence"]
        status = batch.get("status", "verified")
        if status not in {"in_progress", "implemented", "verified", "blocked"}:
            raise ValueError(status)
        if not evidence or any(not (root / filename).is_file() for filename in evidence):
            raise FileNotFoundError(evidence)
        for name, target in batch["symbols"].items():
            source = batch.get("module", "docvortex") + "." + name
            if not target:
                raise ValueError(source)
            symbols[source].update(rust=target, status=status, evidence=evidence)
        for cls, methods in batch.get("methods", {}).items():
            for name, target in methods.items():
                if name not in doc["declared_methods"][cls] or not target:
                    raise ValueError((cls, name))
                checked = doc.setdefault("method_mappings", {}).setdefault(cls, {})
                checked[name] = dict(rust=target, status=status, evidence=evidence)
    temp = path.with_suffix(".json.tmp")
    temp.write_text(json.dumps(doc, ensure_ascii=False, indent=2) + "\n")
    temp.replace(path)
    print(dict(Counter(item["status"] for item in doc["symbols"])))


if __name__ == "__main__":
    main()
