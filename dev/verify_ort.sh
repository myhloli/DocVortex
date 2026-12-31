#!/bin/sh
# 先验证原生库来源与分类，再检查全批次解析、回读及进程正常退出。
set -eu
cd "$(dirname "$0")/.."
dev/runtime.sh
cargo build --release --locked -p docvortex-pdf --bin docvortex-pdf-worker
cargo build --release --locked -p xtask --bin xtask --example check_magika --example check_code --example replay
output/oracle/venv/bin/python -IB dev/check_ort.py "$@"
