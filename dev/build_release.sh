#!/bin/sh
# 离线发行产物单独构建，不合并验收特征，也不嵌入本机路径。
set -eu
cd "$(dirname "$0")/.."
case "$(uname -sm)" in
    "Darwin arm64"|"Linux x86_64") ;;
    *) echo "离线构建仅支持 macOS ARM64 与 Linux x86-64" >&2; exit 1 ;;
esac
export CARGO_TARGET_DIR="$PWD/output/release-target"
export RUSTFLAGS="--remap-path-prefix=$PWD=docvortex-rs --remap-path-prefix=$HOME/.cargo=cargo --remap-path-prefix=$HOME/.rustup=rustup"
cargo build --offline --locked --release -p docvortex-cli --bin docvortex-rs -p docvortex-pdf --bin docvortex-pdf-worker
for name in docvortex-rs docvortex-pdf-worker; do
    bin="$CARGO_TARGET_DIR/release/$name"
    if [ "$(uname -s)" = Darwin ]; then
        codesign --verify --verbose "$bin"
        otool -L "$bin"
    else
        readelf -d "$bin"
    fi
done
