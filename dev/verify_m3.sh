#!/bin/sh
# 全部导出复验。以固化的原版 Bundle 为输入，不重写人工视觉裁决。
set -eu
cd "$(dirname "$0")/.."
PY="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
export OPENBLAS_NUM_THREADS=1
if test "$#" = 1 && test "$1" = "--capture"; then
    for group in export layout grid formula binary; do
        "$PY" -IB "dev/$group"_reference.py
    done
    "$PY" -IB dev/grid_observed.py
    cargo build --release --locked -p xtask --example check_semantics
    "$PY" -IB dev/cjk_cases.py
    "$PY" -IB dev/layout_cases.py
    "$PY" -IB dev/layout_math.py
    "$PY" -IB dev/pdf_trace.py
    "$PY" -IB dev/pdf_math.py
fi
test -s output/exports/reference/summary.json
"$PY" -IB dev/docx_assets.py
"$PY" -IB dev/display_options.py
"$PY" -IB dev/display_pages.py
"$PY" -IB dev/flow_pages.py
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
dev/verify_latex.sh
cargo test --locked --workspace -- --include-ignored
"$PY" -IB dev/display_options.py --check
"$PY" -IB dev/display_pages.py --check
"$PY" -IB dev/flow_pages.py --check
cargo build --release --locked -p xtask --example check_render --example check_exports --example check_layout --example check_direct
target/release/examples/check_layout
target/release/examples/check_render
target/release/examples/check_direct
target/release/examples/check_direct layout-cases
"$PY" -IB dev/layout_pages.py
target/release/examples/check_exports embedded.html tex
target/release/examples/check_exports epub
target/release/examples/check_exports docx
target/release/examples/check_exports pdf
"$PY" -IB dev/check_epub.py
"$PY" -IB dev/check_docx.py
"$PY" -IB dev/word_visual.py
"$PY" -IB dev/pdf_readback.py
"$PY" -IB dev/pdf_pressure.py
"$PY" -IB dev/check_pdf.py
