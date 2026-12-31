#!/bin/sh
# 对齐标记页的原字归属、结构扩展、顺序修复与图像。残余布局单独回放，整本验收再从 PDF 直接运行。
set -eu
cd "$(dirname "$0")/.."
py=output/oracle/venv/bin/python
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
if test "$#" = 1 && test "$1" = "--capture";then
    "$py" -IB dev/pdf_marked_reference.py
    "$py" -IB dev/flash_tagged.py
    "$py" -IB dev/flash_calls.py order
fi
test "$(cat output/native/pdf/calls/order-skips.json)" = "[]"
cargo fmt --check -p docvortex-flash
cargo clippy --locked --all-targets --all-features -p docvortex-flash -- -D warnings
cargo build --release --locked --features validation -p docvortex-flash --example check_flash --example check_tagged
env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_flash order
env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_tagged
