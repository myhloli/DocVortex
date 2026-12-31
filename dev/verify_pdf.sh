#!/bin/sh
# 原生 PDF 的页接口、生命周期、分类、标签、裁图、预览和隔离会话。与文档级分析分开，可独立恢复。
set -eu
cd "$(dirname "$0")/.."
root=$PWD
py="$PWD/output/oracle/venv/bin/python"
base="$PWD/output/oracle/source"
runtime="$PWD/output/runtime"
guide="$PWD/output/native/pdf/public/thunderstormpreparedness.pdf"
if test "$#" = 1 && test "$1" = "--capture"; then
    # 原始测试和选择出的文档都在冻结工作区中，原仓库不运行 Python。
    if ! test -e output/native/pagination/tests.json;then "$py" -IB dev/pagination_reference.py;fi
    if ! test -e output/native/pagination/long.json;then "$py" -IB dev/long_reference.py;fi
    mkdir -p "$(dirname "$guide")"
    if ! test -e "$guide";then
        curl -qfsSL --retry 2 --max-time 90 https://www.weather.gov/media/twc/thunderstormpreparedness.pdf > "$guide.part"
        echo "ea0c073826bb64386712d322a547bce1592a7f9e9c5edae5cf3ae8261180466a  $guide.part" | shasum -a 256 -c -
        mv "$guide.part" "$guide"
    fi
    echo "ea0c073826bb64386712d322a547bce1592a7f9e9c5edae5cf3ae8261180466a  $guide" | shasum -a 256 -c -
    (cd "$base"
        DOCVORTEX_TEST_NWS_GUIDE="$guide" "$py" -IB -m pytest -q -p no:cacheprovider tests/test_pdf_render_session.py tests/test_pdf_render_pool.py \
            tests/unittest/test_pdf_adaptive_raster.py tests/test_refactor_raster.py tests/unittest/test_pdf_callout_projection.py)
    "$py" -IB dev/pdf_fixtures.py
    for group in tagged scene classification;do "$py" -IB dev/pdf_fixtures.py "$group";done
    for group in fixed long tests scene;do "$py" -IB dev/pdf_native_reference.py "$group" --resume;done
    "$py" -IB dev/pdf_raster_reference.py --resume
    "$py" -IB dev/pdf_rewrite_reference.py
    "$py" -IB dev/pdf_classification_reference.py --resume
    "$py" -IB dev/pdf_structure_reference.py --resume
    "$py" -IB dev/pdf_marked_reference.py
    "$py" -IB dev/pdf_session_reference.py
    "$py" -IB dev/pdf_from_image.py
    "$py" -IB dev/pdf_overlay.py --capture
fi
cargo fmt -p docvortex-pdf -p docvortex-pdfium -p docvortex -p docvortex-cli -- --check
cargo clippy --locked --all-targets --all-features -p docvortex-pdf -p docvortex-pdfium -p docvortex -p docvortex-cli -- -D warnings
cargo build --release --locked -p docvortex-pdf --features validation --bin docvortex-pdf-worker --examples
mkdir -p "$runtime/bin"
dev/install_binary.sh target/release/docvortex-pdf-worker "$runtime/bin/docvortex-pdf-worker"
"$py" -IB dev/worker_parent.py "$runtime/bin/docvortex-pdf-worker"
"$py" -IB dev/raster_options.py
cargo test --locked --release -p docvortex-pdf -p docvortex-pdfium --lib -- --include-ignored
DOCVORTEX_PDF_RENDER_THREADS=1 DOCVORTEX_PDF_RENDER_BACKEND=legacy cargo test --release --locked -p docvortex-pdf --features validation --test sessions -- --include-ignored --test-threads=1
cargo build --release --locked -p docvortex-cli
"$py" -IB dev/pdf_session_reference.py --cli --release
# Rust 程序依赖固定安装目录，禁止借助 PATH 寻找工具或调用解释器。
check_pdf_case() {
    name="$1"
    shift
    env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$runtime" "$root/target/release/examples/check_$name" "$@"
}
for group in fixed tests scene long; do
    check_pdf_case pages "$group" text,lines,vector,links,images,forms,snapshots,isolation,raster
done
check_pdf_case rewrite
check_pdf_case from_image
check_pdf_case classify all
check_pdf_case structure all
check_pdf_case marked
for backend in session legacy; do
    env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$runtime" DOCVORTEX_PDF_RENDER_BACKEND="$backend" target/release/examples/check_sessions "$backend"
done
check_pdf_case overlay
"$py" -IB dev/pdf_overlay.py
printf '%s\n' "PDF page interfaces, rendering and classification verified"
