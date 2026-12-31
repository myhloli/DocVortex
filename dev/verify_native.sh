#!/bin/sh
# 以完全分离的参照进程、Rust 进程比较码点、字框、像素、判型并验证异常路径。
set -eu
cd "$(dirname "$0")/.."
PY="$PWD/output/oracle/venv/bin/python"
cargo build -p xtask --examples --locked
mkdir -p output/runtime/bin
# 元数据和导出也会请求 PDF 裁片，先安装与本轮控制协议一致的工作进程。
cargo build --offline --release --locked -p docvortex-pdf --bin docvortex-pdf-worker
dev/install_binary.sh target/release/docvortex-pdf-worker output/runtime/bin/docvortex-pdf-worker
for tool in magika code pdfium writers; do
    dev/install_binary.sh "target/debug/examples/check_$tool" "output/runtime/bin/check_$tool"
done
# 清空推理库路径等环境变量，移动到另一个工作目录，验证相对可执行文件的运行目录。
isolated_check() {
    exec_path="$PWD/output/runtime/bin/check_$1"
    shift
    (cd / && env -i PATH=/usr/bin:/bin "$exec_path" "$@")
}
isolated_check magika "$PWD"/output/oracle/inputs/* >output/magika.tsv
isolated_check pdfium "$PWD"/output/oracle/inputs/pdf-*.pdf >output/pdfium.tsv 2>output/pdfium.log
isolated_check code >output/code.tsv
env -i PATH=/usr/bin:/bin output/runtime/bin/check_writers >output/writers.log
pdftoppm -scale-to 780 -singlefile -png output/m1.pdf output/m1
scratch=$(mktemp -d "$PWD/output/test-empty-XXXXXX")
trap 'rm -rf "$scratch"' EXIT
mkdir -p "$scratch/lib"
for scenario in absent corrupt; do
    if [ "$scenario" = corrupt ]; then
        echo damaged >"$scratch/lib/libpdfium.dylib"
        echo damaged >"$scratch/lib/libonnxruntime.dylib"
    fi
    for tool in magika pdfium; do
        if DOCVORTEX_RUNTIME_DIR="$scratch" "output/runtime/bin/check_$tool" output/m1.pdf >"output/$tool-$scenario.log" 2>&1; then
            echo "unexpected success for $tool $scenario" >&2
            exit 1
        fi
        grep -q 'Error:' "output/$tool-$scenario.log"
    done
done
for tool in magika code pdfium; do
    "$PY" -IB dev/check_native.py "$tool" >"output/$tool-ref.tsv"
    diff -u "output/$tool-ref.tsv" "output/$tool.tsv"
    wc -l "output/$tool.tsv"
done
