#!/bin/bash
# 在强制哈希校验的本机原件上执行锁定版本的端到端公开回归。
set -euo pipefail
cd "$(dirname "$0")/.."
py="$PWD/output/oracle/venv/bin/python"
while IFS= read -r var;do export "$var";done < <("$py" -IB dev/flash_public.py env)
cd output/oracle/source
"$py" -IB -m pytest -q -rs -p no:cacheprovider tests/unittest/test_flash_{r19_public_source_regressions,r20_public_raster_ownership,r21_public_raster_repaints,perfect_tables,numbered_algorithm_projection}.py tests/unittest/test_pdf_callout_projection.py tests/unittest/test_captioned_repeated_rasters.py tests/unittest/test_pdf_linked_raster.py
