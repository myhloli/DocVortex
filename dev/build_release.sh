#!/bin/sh
# 离线发行产物单独构建，不合并验收特征，也不嵌入本机路径。
set -eu
cd "$(dirname "$0")/.."
test "$(uname -sm)" = "Darwin arm64"
export CARGO_TARGET_DIR="$PWD/output/release-target"
export RUSTFLAGS="--remap-path-prefix=$PWD=docvortex-rs --remap-path-prefix=$HOME/.cargo=cargo --remap-path-prefix=$HOME/.rustup=rustup"
cargo build --offline --locked --release -p docvortex-cli --bin docvortex-rs -p docvortex-pdf --bin docvortex-pdf-worker
for name in docvortex-rs docvortex-pdf-worker; do
    bin="$CARGO_TARGET_DIR/release/$name"
    codesign --verify --verbose "$bin"
    otool -L "$bin"
done
