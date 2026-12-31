#!/bin/sh
# 使用冻结的开发工具处理两个浏览器数学引擎的真实公式输入。
set -eu
cd "$(dirname "$0")/.."
mkdir -p output/tex-engines
if ! cmp -s dev/tex-engines/package-lock.json output/tex-engines/package-lock.json || ! test -d output/tex-engines/node_modules; then
    cp dev/tex-engines/package*.json output/tex-engines/
    npm ci --prefix "$PWD/output/tex-engines" --ignore-scripts --no-audit --no-fund
fi
pids=""
for i in 0 1 2 3 4; do
    node dev/tex_web.cjs "$i" 5 >"output/m4-engine-$i.log" 2>&1 &
    pids="$pids $!"
done
failed=0
for p in $pids; do wait "$p" || failed=1; done
test "$failed" = 0
output/oracle/venv/bin/python -IB dev/tex_engines.py
