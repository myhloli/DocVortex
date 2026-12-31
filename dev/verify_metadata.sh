#!/bin/sh
# 固定版顶层调用差分，并单独检查大媒体路径的读取内存。
set -eu
cd "$(dirname "$0")/.."
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
py="$PWD/output/oracle/venv/bin/python"
if test "$#" = 1 && test "$1" = "--capture";then
    "$py" -IB dev/metadata_reference.py
    "$py" -IB dev/metadata_declared.py
fi
cargo test --locked -p docvortex-formats --test package
cargo build --release --locked -p docvortex --example metadata -p xtask --example check_native
for group in metadata metadata-declared; do
    env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_native "$group"
done
"$py" -IB dev/check_metadata.py
