#!/bin/sh
# 数值和编解码按类型、字节、尺寸、错误核验，构建产物脱离 Python 运行。
set -eu
cd "$(dirname "$0")/.."
if test "$#" = 1 && test "$1" = "--capture"; then
    output/oracle/venv/bin/python -IB dev/image_reference.py
    output/oracle/venv/bin/python -IB dev/image_reference.py --cmyk
fi
cargo fmt -p docvortex-image -- --check
cargo clippy --locked -p docvortex-image --all-targets -- -D warnings
cargo test --locked -p docvortex-image -p docvortex-common -p docvortex-core
cargo build --locked --release -p docvortex-image --example check_image
env -i PATH=/nonexistent target/release/examples/check_image
env -i PATH=/nonexistent target/release/examples/check_image --cmyk
