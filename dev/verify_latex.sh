#!/usr/bin/env bash
# 使用真实 XeLaTeX 编译冻结测试中的代表性语义文档，并逐页对照原版导出。
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
export DOCVORTEX_RUNTIME_DIR="$root/output/runtime"
export MINERU_REQUIRE_TEXLIVE=1
if [[ -x output/tex-validation/tl/bin/universal-darwin/xelatex ]]; then
  export PATH="$root/output/tex-validation/tl/bin/universal-darwin:$PATH"
  export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
  export HOME="$root/output/tex-validation/home"
fi
output/oracle/venv/bin/python -IB dev/latex_reference.py
cargo test --locked -p docvortex-render --lib latex::tests -- --include-ignored
old="$root/output/exports/latex-tests/work/test_latex_compiles_with_defau0"
cd output/exports/latex-compile
mkdir -p images
cp "$old/images/sample image.png" images/
cmp "$old/main.tex" main.tex
latexmk -norc -g -xelatex -interaction=nonstopmode -halt-on-error main.tex > compile.log
for variant in source rust; do
  pdf=main.pdf
  if [[ "$variant" == source ]]; then pdf="$old/main.pdf"; fi
  pdftotext -layout "$pdf" "$variant.txt"
  pdftoppm -r 110 -png "$pdf" "$variant"
  pdfinfo "$pdf" | grep '^Pages:'
done
cmp source.txt rust.txt
cmp source-1.png rust-1.png
test "$(pdfinfo main.pdf | awk '/^Pages:/{print $2}')" = 1
test "$(pdfinfo "$old/main.pdf" | awk '/^Pages:/{print $2}')" = 1
shasum -a 256 main.tex source-1.png rust-1.png
