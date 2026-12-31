#!/bin/sh
# 仅在显式要求重新捕获时执行基线代码。可选测试样例只写到隔离检出目录。
set -eu
cd "$(dirname "$0")/.."
PY="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
if test "$#" = 1 && test "$1" = "--capture"; then
    "$PY" -IB dev/ofd_components.py
    "$PY" -IB dev/ofd_numbers.py
    "$PY" -IB dev/ofd_boundary.py
    "$PY" -IB dev/ofd_reference.py
    "$PY" -IB dev/ofd_reference.py --corpus
    "$PY" -IB dev/ofd_scenes.py --capture
fi
cargo fmt -p docvortex-ofd -- --check
cargo clippy -p docvortex-ofd --locked --all-targets -- -D warnings
cargo test --locked -p docvortex-ofd -- --include-ignored
"$PY" -IB dev/ofd_scenes.py
cargo build --locked --release -p xtask --example check_native --example check_chain --example replay --bin xtask
target/release/examples/check_native ofd
target/release/examples/check_native ofd-real
log=$(mktemp "$PWD/output/m6-ofd-fixed.XXXXXX")
dev/replay_formats.sh M6-ofd --suffix ofd >"$log"
work=$(sed -n 's/^verified //p' "$log")
test -s "$work/compare.json"
target/release/examples/check_chain --root "$work"
"$PY" -IB dev/check_chain.py "$work"
target/release/examples/check_chain --root output/M6-ofd-corpus --corpus ofd-real
"$PY" -IB dev/check_corpus.py output/M6-ofd-corpus ofd-real
"$PY" -IB dev/ofd_visual.py
"$PY" -IB dev/map_formats.py "$work"
printf 'verified %s\n' "$work"
