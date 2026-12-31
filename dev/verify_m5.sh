#!/bin/sh
# 再现 Office 与 iWork 验收。只在显式请求时从固定版重新采样。
set -eu
cd "$(dirname "$0")/.."
PY="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
export OPENBLAS_NUM_THREADS=1
if test "$#" = 1 && test "$1" = "--capture"; then
    "$PY" -IB dev/zip_cases.py
    "$PY" -IB dev/office_reference.py office
    "$PY" -IB dev/office_reference.py office-export
    "$PY" -IB dev/embedded_cases.py office-styles
    "$PY" -IB dev/office_contracts.py
    for job in office_resources rtf_resources office_components office_charts legacy_charts xls_numbers \
            office_workbooks odf_documents odf_edges office_cross rtf_documents xycut_reference iwork_components iwork_reference; do
        "$PY" -IB "dev/$job.py"
    done
fi
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace -- --include-ignored
cargo build --locked --release -p xtask --example check_native --example check_chain --example replay \
    --bin xtask --example check_zip --example office_parts --example office_charts --example legacy_charts --example xls_numbers --example check_xycut
rm -f output/native/office-parts/report-image.json
target/release/examples/office_parts image || test "$?" = 1
"$PY" -IB dev/office_media.py
for check in check_zip office_parts office_charts legacy_charts xls_numbers check_xycut; do
    target/release/examples/"$check"
done
for group in office office-styles office-rtf office-sheets office-odf office-odf-edges office-export; do
    target/release/examples/check_native "$group"
done
rm -f output/native/office-cross/media-equivalents.json output/native/office-cross/report-all.json
target/release/examples/check_native office-cross || test "$?" = 1
"$PY" -IB dev/office_cross.py --media
target/release/examples/check_native office-cross
"$PY" -IB dev/iwork_media.py --reset
rm -f output/native/office-iwork/report-all.json
target/release/examples/check_native office-iwork || test "$?" = 1
"$PY" -IB dev/iwork_media.py
target/release/examples/check_native office-iwork
worklog=$(mktemp "$PWD/output/m5-real.XXXXXX")
dev/replay_formats.sh M5-all --suffix docx,pptx,xlsx,xls,ppt,doc,rtf,odt,ods,odp,wps,et,dps,pages,numbers,key >"$worklog"
work=$(sed -n 's/^verified //p' "$worklog")
test -s "$work/compare.json"
printf 'checking %s\n' "$work"
target/release/examples/check_chain --root "$work"
"$PY" -IB dev/check_chain.py "$work"
target/release/examples/check_chain --root output/M5-iwork-corpus --corpus office-iwork
"$PY" -IB dev/check_corpus.py output/M5-iwork-corpus office-iwork
"$PY" -IB dev/corpus_pdf.py
"$PY" -IB dev/map_formats.py "$work"
printf 'verified %s\n' "$work"
