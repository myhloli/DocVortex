#!/bin/bash
# 分开运行原版历史 SDK 输入、注入对照和原始人工标注断言，差分工具仅在验证构建开启。
set -euo pipefail
cd "$(dirname "$0")/.."
py="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
export ORT_DISABLE_TELEMETRY=1
if [[ "${1:-}" == --capture ]]; then
    "$py" -IB dev/historical_sdk.py
fi
cargo build --release --locked -p docvortex-flash --features validation --example historical_pdf
cargo build --release --locked -p xtask --example check_native --example check_semantics
env -i PATH=/nonexistent DOCVORTEX_RUNTIME_DIR="$DOCVORTEX_RUNTIME_DIR" target/release/examples/check_native pdf-history
"$py" -IB dev/historical_pdf.py
"$py" -IB dev/formula_evidence.py
"$py" -IB dev/semantic_assertions.py
"$py" -IB dev/bookmark_pages.py
"$py" -IB dev/asset_assertions.py
"$py" -IB dev/payload_cases.py
"$py" -IB dev/link_boxes.py
"$py" -IB dev/cjk_cases.py
cargo test --locked --release -p docvortex-render reference_line_layout -- --ignored --nocapture
"$py" -IB dev/bookmark_pages.py --cjk
"$py" -IB dev/history_bundles.py
