#!/bin/sh
# 重新解析网页、电子书与 TeX，所有发布格式和双引擎检查均从 Rust 实际结果出发。
set -eu
cd "$(dirname "$0")/.."
PY="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
export OPENBLAS_NUM_THREADS=1
if test "$#" = 1 && test "$1" = "--capture"; then
    "$PY" -IB dev/native_reference.py web
    "$PY" -IB dev/native_reference.py web-export
    "$PY" -IB dev/embedded_cases.py web-notes
    "$PY" -IB dev/embedded_cases.py web-chapters
    "$PY" -IB dev/web_extras.py
    "$PY" -IB dev/format_chain.py --capture
    "$PY" -IB dev/tex_reference.py
fi
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo build --locked --release -p xtask --example check_native --example check_chain --example replay --bin xtask
for group in web web-export web-notes web-chapters html-namespace html-edges additional-formats tex-dev tex-hard tex-blind; do
    target/release/examples/check_native "$group"
done
"$PY" -IB dev/format_chain.py
worklog=$(mktemp "$PWD/output/m4-real.XXXXXX")
dev/replay_formats.sh M4-all --suffix html,htm,shtml,mht,mhtml,epub,tex,latex,csv,tsv >"$worklog"
work=$(sed -n 's/^verified //p' "$worklog")
test -s "$work/compare.json"
printf 'checking %s\n' "$work"
target/release/examples/check_chain --root "$work"
"$PY" -IB dev/check_chain.py "$work"
for group in tex-dev tex-hard tex-blind; do
    target/release/examples/check_chain --root "output/$group" --corpus "$group" --formats markdown,html,latex,structured_content
    "$PY" -IB dev/check_chain.py "output/$group"
done
dev/tex_engines.sh
target/release/examples/check_chain --corpus tex-blind --root output/illustrated --only 2008.08511,2308.16221,1505.01631,1707.06957,2308.16461
"$PY" -IB dev/illustrated.py
"$PY" -IB dev/tex_visuals.py --measure
cargo test --locked --workspace -- --include-ignored
"$PY" -IB dev/map_formats.py "$work"
printf 'verified %s\n' "$work"
