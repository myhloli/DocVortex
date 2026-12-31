#!/bin/bash
# 验证真实来源、几何、表区检测与物化的独立对照。验收进程只提供本地原生资源。
set -euo pipefail
cd "$(dirname "$0")/.."
py="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR=$PWD/output/runtime
if [[ "${1:-}" == --capture ]]; then
    for group in repair graphics geometry forms regions blocks; do
        "$py" -IB dev/flash_calls.py "$group"
    done
    "$py" -IB dev/profile_regions.py
fi
cargo build --locked --release -p docvortex-flash --features validation --example check_flash
for group in repair graphics geometry forms regions blocks; do
    test "$(cat "output/native/pdf/calls/$group-skips.json")" = '[]'
    env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_flash "$group"
done
