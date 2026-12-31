#!/bin/sh
# 图像分页差分。开发工具只负责采集或读取产物，实际调用在干净环境执行。
set -eu
cd "$(dirname "$0")/.."
py=output/oracle/venv/bin/python
if test "$#" = 1 && test "$1" = "--capture"; then
    "$py" -IB dev/pagination_reference.py
    "$py" -IB dev/pagination_reference.py --corpus
fi
cargo fmt -p docvortex-pagination -- --check
cargo clippy --locked -p docvortex-pagination --all-targets --features validation -- -D warnings
cargo test --locked -p docvortex-pagination -- --include-ignored --nocapture
cargo build --release --locked -p docvortex-pagination --features validation --example check_pagination --example check_contracts
for group in tests real;do
    /usr/bin/time -l env -i PATH=/nonexistent target/release/examples/check_pagination "$group"
done
"$py" -IB dev/check_pagination.py
"$py" -IB dev/pagination_contracts.py
