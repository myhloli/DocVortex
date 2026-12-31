#!/bin/sh
# 实际 SDK 解析和再次载入每个 Bundle，单独比较原版所有字段，保留每次验收产物。
set -eu
cd "$(dirname "$0")/.."
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
group="$1"
shift
PY="$PWD/output/oracle/venv/bin/python"
cargo build --release --locked -p xtask --bin xtask --example replay
mkdir -p output/accepted
work=$(mktemp -d "$PWD/output/accepted/$group-XXXXXX")
echo "$work"
target/release/examples/replay --mode parse --output "$work/parse" "$@"
"$PY" -IB - "$work" <<'PY'
from pathlib import Path
import json,sys,subprocess
root=Path(sys.argv[1])
keys=json.loads((root/"parse/summary.json").read_bytes())["cases"]
assert keys
version=subprocess.check_output(["cargo","metadata","--locked","--no-deps","--format-version","1"])
sdk=next(p for p in json.loads(version)["packages"] if p["name"]=="docvortex")
media=[]
if root.name.startswith(('M5-','M8-')):media.append('office-parts')
if root.name.startswith(('M6-','M8-')):media.append('ofd-real')
pairs=[p for group in media if (file:=Path('output/native')/group/'media-equivalents.json').is_file() for p in json.loads(file.read_bytes())]
opts=[]
if pairs:
    manifest=root/'media-pairs.json'
    manifest.write_text(json.dumps(pairs))
    opts=['--media-pairs',manifest]
subprocess.run(["target/release/xtask","compare","output/oracle/reference",root/"parse","--rust-version",sdk["version"],"--report",root/"compare.json",*opts,*[x for key in keys for x in ("--case",key)]],check=True)
print("verified",root)
PY
