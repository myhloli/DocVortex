#!/bin/sh
# 对全量固定清单严格比对每次分析和元数据，回读真实成功结果包，再独立导出全部七种格式。
set -eu
cd "$(dirname "$0")/.."
py="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
export OPENBLAS_NUM_THREADS=1
if test "$#" = 2 && test "$1" = "--resume";then
    work=$2
else
    log=$(mktemp "$PWD/output/m8-all.XXXXXX")
    dev/replay_formats.sh M8-all >"$log"
    work=$(sed -n 's/^verified //p' "$log")
fi
test -s "$work/compare.json"
echo "SDK output $work"
cargo build --release --locked --offline -p xtask --example check_chain --example replay
if ! test -s "$work/metadata/summary.json";then
    target/release/examples/replay --mode metadata --output "$work/metadata"
fi
"$py" -IB - "$work" <<'PY'
from pathlib import Path
import json, sys
root=Path(sys.argv[1])
comparison=json.loads((root/'compare.json').read_bytes())
meta=json.loads((root/'metadata/summary.json').read_bytes())
assert comparison['total']==comparison['matched']==109
assert meta['count']==104 and not meta['mismatches']
PY
target/release/examples/check_chain --root "$work"
"$py" -IB dev/check_chain.py "$work"
"$py" -IB dev/map_formats.py "$work"
echo "verified $work"
