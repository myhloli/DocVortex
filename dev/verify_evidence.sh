#!/bin/sh
# 同一组不可变页面输入分别检查行、脚标、表格几何和真实块写回，运行时移除所有可执行文件搜索路径。
set -eu
cd "$(dirname "$0")/.."
py=output/oracle/venv/bin/python
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
if test "$#" = 1 && test "$1" = "--capture";then
    "$py" -IB dev/flash_evidence.py
    for group in inline ocr table;do "$py" -IB dev/flash_calls.py "$group";done
fi
cargo fmt --check -p docvortex-flash
cargo clippy --locked --all-targets --all-features -p docvortex-flash -- -D warnings
cargo test --locked -p docvortex-flash
cargo build --release --locked --features validation -p docvortex-flash --example check_evidence --example check_flash
# 所有直接测试按明确操作类型回放，出现未收录的请求时报错。
for group in inline ocr table;do test "$(cat output/native/pdf/calls/$group-skips.json)" = "[]";done
for group in inline ocr 'table spatial';do
    env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_flash $group
done
env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_evidence records,items,features,merged,table,spatial,snapshot,explicit,snapshot-writes,explicit-writes
