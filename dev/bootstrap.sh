#!/bin/sh
# 从明确的 Git 对象构建独立参照环境，不接入候选产品的构建或运行。
set -eu
export ORT_DISABLE_TELEMETRY=1
cd "$(dirname "$0")/.."
src=${1:-.}
py=${2:-python3.14}
rev=f92089f75d120f42763d81d5b61a071288025e72
test "$(git -C "$src" rev-parse 'v0.11.2^{commit}')" = "$rev"
out="$PWD/output/oracle"
mkdir -p "$out"
git clone --no-tags --depth=1 --branch v0.11.2 "file://$(cd "$src" && pwd)" "$out/source"
test "$(git -C "$out/source" rev-parse HEAD)" = "$rev"
uv venv --python "$py" "$out/venv"
if test -f migration/oracle-requirements.txt; then
  uv pip install --python "$out/venv/bin/python" -c migration/oracle-requirements.txt "$out/source[test]"
else
  uv pip install --python "$out/venv/bin/python" "$out/source[test]" pypdfium2==5.13.0 onnxruntime==1.30.0 mineru-magika==1.0.3
fi
# 仅在独立参照环境禁用上游官方 ONNX Runtime 的全部遥测，子进程同样生效。
site=$("$out/venv/bin/python" -IB -c 'import sysconfig;print(sysconfig.get_paths()["purelib"])')
echo 'import os; os.environ["ORT_DISABLE_TELEMETRY"] = "1"' >"$site/docvortex_offline.pth"
"$out/venv/bin/python" -IB dev/oracle.py setup --src "$src"
