#!/bin/sh
# 完整重放 M2，可选 --capture 仅重采隔离原版的附加用例，不重建固定语料和转换金标。
set -eu
cd "$(dirname "$0")/.."
PY="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
test -x "$PY"
test -f "$DOCVORTEX_RUNTIME_DIR/lib/libonnxruntime.dylib"
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked -p xtask --examples
cargo build --locked -p docvortex-cli -p xtask
target/debug/xtask verify
if test "$#" = 1 && test "$1" = "--capture"; then
    for group in gb csv page detection schema content table post render; do
        "$PY" -IB "dev/${group}_reference.py"
    done
    "$PY" -IB dev/render_cases.py
    "$PY" -IB dev/detection_cases.py
    "$PY" -IB dev/schema_cases.py
    "$PY" -IB dev/post_reference.py --extra
    "$PY" -IB dev/input_cases.py
fi
cargo test --locked --workspace -- --include-ignored
for group in gb csv ranges detection schema protocol content bundle plan render; do
    "target/debug/examples/check_$group"
done
cargo build --release --locked -p xtask --example check_detection
"$PY" -IB dev/check_detection.py
"$PY" -IB dev/check_bundle.py
"$PY" -IB dev/check_cli.py
mkdir -p output/accepted
work=$(mktemp -d "$PWD/output/accepted/M2-XXXXXX")
target/debug/examples/replay --mode metadata --output "$work/metadata" --suffix csv,tsv,pdf,pages,key,numbers
target/debug/examples/replay --mode postprocess --output "$work/postprocess"
target/debug/examples/replay --mode parse --output "$work/parse" --suffix csv,tsv --errors
# 案例名直接取重放清单，不对输入执行 shell 展开。
"$PY" -IB - "$work" <<'PY'
from pathlib import Path
import json,sys,subprocess
root=Path(sys.argv[1])
keys=json.loads((root/"parse/summary.json").read_bytes())["cases"]
assert len(keys)==11
version=subprocess.check_output(["target/debug/docvortex-rs","--version"]).decode().strip().split()[-1]
subprocess.run(["target/debug/xtask","compare","output/oracle/reference",root/"parse","--rust-version",version,"--report",root/"compare.json",*[x for key in keys for x in ("--case",key)]],check=True)
print("M2 verified",root)
PY
