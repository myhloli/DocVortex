"""开发验收专用。在同一台 Mac 反序运行两个 Rust CLI，逐轮重写到全新目录。"""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import statistics
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BUNDLE = ROOT / "output/post-m8/draw"


def digest(path):
    """确认被测程序及输入包来源。"""
    return sha256(path.read_bytes()).hexdigest()


def run(binary, dest):
    """计入启动、Bundle 加载、四格式转换、冲突预检与写盘时间。"""
    env = {"PATH": "/nonexistent", "HOME": str(dest.parent), "LC_ALL": "C"}
    if not (binary.parents[1] / "lib").is_dir():
        env["DOCVORTEX_RUNTIME_DIR"] = str(ROOT / "output/runtime")
    cmd = ["/usr/bin/time", "-l", binary, "export", BUNDLE, "--formats", "docx,pdf,epub,latex", "-o", dest]
    res = subprocess.run(cmd, env=env, text=True, capture_output=True)
    if res.returncode:
        raise RuntimeError(res.stderr)
    assert len(res.stdout.splitlines()) == 4
    return [float(re.search(r"([\d.]+) real", res.stderr)[1]),
            int(re.search(r"(\d+)\s+maximum resident set size", res.stderr)[1])]


def main():
    """交替切换先后顺序，保留首轮完整文件用于回读，其余只记录时间与峰值。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    bins = {"old": args.old.resolve(), "new": args.new.resolve()}
    result = {"cli": {k: digest(v) for k, v in bins.items()}, "manifest": digest(BUNDLE / "manifest.json")}
    rows = result["seconds_rss_bytes"] = {key: [] for key in bins}
    for i in range(4):
        for key in list(bins)[::1 if i % 2 == 0 else -1]:
            with tempfile.TemporaryDirectory(dir=args.out) as tmp:
                dest = (Path(tmp) if i else args.out) / key
                values = run(bins[key], dest)
                rows[key].append(values)
                print(i, key, values, flush=True)
                (args.out / "runs.json").write_text(json.dumps(result, indent=2))
    result["median"] = {k: [statistics.median(seq) for seq in zip(*v)] for k, v in rows.items()}
    (args.out / "results.json").write_text(json.dumps(result, indent=2) + "\n")
    print(result["median"])


if __name__ == "__main__":
    main()
