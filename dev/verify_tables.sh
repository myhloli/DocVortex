#!/bin/sh
# 先重放真实调用，再绕过默认优先级复核每一种候选。采集与回放使用不同的进程。
set -eu
cd "$(dirname "$0")/.."
py=output/oracle/venv/bin/python
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
groups="normalize grids numeric table bands refine"
if test "$#" = 1 && test "$1" = "--capture";then
    for group in $groups;do "$py" -IB dev/flash_calls.py "$group";done
    "$py" -IB dev/flash_variants.py
    "$py" -IB dev/flash_variants.py bands
fi
cargo fmt --check -p docvortex-flash
cargo clippy --locked --all-targets --all-features -p docvortex-flash -- -D warnings
cargo test --locked -p docvortex-flash
cargo build --release --locked --features validation -p docvortex-flash --example check_flash
for group in $groups;do test "$(cat output/native/pdf/calls/$group-skips.json)" = "[]";done
for group in $groups variants variants-bands;do
    printf '\n%s\n' "$group"
    env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_flash "$group"
done
