#!/bin/sh
# 独立运行预检、分页、故障注入、逐阶段对照与实际 PDFium 回读。
set -eu
cd "$(dirname "$0")/.."
py=output/oracle/venv/bin/python
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
if test "$#" = 1 && test "$1" = "--capture";then "$py" -IB dev/long_reference.py;fi
cargo fmt --check -p docvortex-pagination -p docvortex-pdfium -p docvortex-pdf
cargo clippy --locked --all-targets --all-features -p docvortex-pagination -p docvortex-pdfium -p docvortex-pdf -- -D warnings
cargo build --release --locked --features validation -p docvortex-pdf --example check_long
env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_long
"$py" -IB dev/check_long.py
