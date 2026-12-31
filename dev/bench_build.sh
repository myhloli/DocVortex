#!/bin/sh
# 基准副本与开发区隔离，确保复测不会被带验收特性的开发工作进程覆盖。
set -eu
cd "$(dirname "$0")/.."
out=$PWD/output/M8-benchmark/program
test -s output/M8-benchmark/expectations.json
test ! -e "$out"
export CARGO_TARGET_DIR="$PWD/output/release-target"
export RUSTFLAGS="--remap-path-prefix=$PWD=docvortex-rs --remap-path-prefix=$HOME/.cargo=cargo --remap-path-prefix=$HOME/.rustup=rustup"
cargo build --release --locked --offline -p docvortex --example benchmark -p docvortex-pdf --bin docvortex-pdf-worker
mkdir -p "$out/bin"
cp -R output/runtime/lib output/runtime/resources "$out/"
cp "$CARGO_TARGET_DIR/release/docvortex-pdf-worker" "$out/bin/"
cp "$CARGO_TARGET_DIR/release/examples/benchmark" "$out/"
