#!/bin/bash
# PDF 的公开调用、句柄借用、选页、资源回收和整条转换链。按固定顺序回放，保留 PDFium 的线程错误状态。
set -euo pipefail
cd "$(dirname "$0")/.."
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
PY="$PWD/output/oracle/venv/bin/python"
if [[ "${1:-}" == --capture ]];then
    "$PY" -IB dev/flash_predict.py
    "$PY" -IB dev/flash_sdk.py
    "$PY" -IB dev/flash_public.py sandag
    "$PY" -IB dev/flash_public_reference.py
fi
cargo build --release --locked -p docvortex-pdf --bin docvortex-pdf-worker -p xtask \
    --example check_native --example check_predict --example check_chain --example replay --bin xtask
mkdir -p "$DOCVORTEX_RUNTIME_DIR/bin"
dev/install_binary.sh target/release/docvortex-pdf-worker "$DOCVORTEX_RUNTIME_DIR/bin/docvortex-pdf-worker"
env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_predict
for group in pdf-sdk pdf-public;do
    env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_native "$group"
done
log=$(mktemp "$PWD/output/m7-fixed.XXXXXX")
dev/replay_formats.sh M7-pdf --suffix pdf >"$log"
work=$(sed -n 's/^verified //p' "$log")
test -s "$work/compare.json"
echo "checking $work"
env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_chain --root "$work"
"$PY" -IB dev/check_chain.py "$work"
"$PY" -IB dev/map_formats.py "$work"
echo "verified $work"
