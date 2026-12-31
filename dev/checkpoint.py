"""开发进度小工具，保留历史记录和阻塞项，禁止用进度代替验收。"""

import argparse
from datetime import datetime, timezone
from pathlib import Path
import json
import os
import tempfile


def main():
    """原子保存阶段状态、下一步和实际存在的证据路径。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase")
    parser.add_argument("next")
    parser.add_argument("--note", required=True)
    parser.add_argument("--stage", action="append", default=[])
    parser.add_argument("--evidence", action="append", default=[])
    parser.add_argument("--blocker", action="append", default=[])
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    path = root / "migration/progress.json"
    state = json.loads(path.read_text())
    for pair in args.stage:
        name, status = pair.split("=")
        if name not in state["stages"] or status not in {
            "pending",
            "in_progress",
            "implemented",
            "verified",
            "blocked",
        }:
            raise ValueError(pair)
        if status == "verified" and not args.evidence:
            raise ValueError("验收需提供证据")
        state["stages"][name] = status
    if args.phase not in state["stages"]:
        raise ValueError(args.phase)
    for item in args.evidence:
        if not (root / item).is_file():
            raise FileNotFoundError(item)
    state["phase"] = args.phase
    state["next"] = args.next
    state["evidence"].append(
        dict(
            phase=args.phase,
            time=datetime.now(timezone.utc).isoformat(),
            note=args.note,
            paths=args.evidence,
        )
    )
    state["blockers"].extend(args.blocker)
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as target:
        json.dump(state, target, ensure_ascii=False, indent=2)
        target.write("\n")
    os.replace(target.name, path)


if __name__ == "__main__":
    main()
