#!/bin/sh
# 读取对应平台已锁定的 PDFium 与 ONNX Runtime，先校验再安装。
set -eu
cd "$(dirname "$0")/.."
if [ "$(uname -sm)" = "Linux x86_64" ]; then
    # 与 Linux wheel 复用同一份原生库清单及逐文件校验，不安装 Python 运行依赖。
    python3 -IB - <<'PY'
import json
from pathlib import Path
import shutil
import sys

sys.path.insert(0, "tools")
from python_runtime import SOURCES, extract

out = Path("output/runtime")
(out / "lib").mkdir(parents=True, exist_ok=True)
for name, spec in json.loads(SOURCES.read_bytes())["linux-x86_64"].items():
    extract(spec, out / "lib" / f"lib{name}.so", out / "licenses" / name)
shutil.copytree("resources", out / "resources", dirs_exist_ok=True)
PY
    exit 0
fi
test "$(uname -sm)" = "Darwin arm64" || { echo "离线运行目录仅支持 macOS ARM64 与 Linux x86-64" >&2; exit 1; }
out=$PWD/output/runtime
mkdir -p "$out/lib" "$out/licenses" "$PWD/output/downloads"
# 优先复用已校验缓存，下载中间文件在验证通过后才进入缓存。
fetch_archive() {
    file="$PWD/output/downloads/$1"
    if ! test -f "$file"; then
        curl -qfsSL --retry 3 "$3" -o "$file.part"
        echo "$2  $file.part" | shasum -a 256 -c -
        mv "$file.part" "$file"
    fi
    echo "$2  $file" | shasum -a 256 -c -
}
fetch_archive pdfium.zip da5c7b74eebf40b5c1fbe1de01aa1edc8827a79fb1efd999616bc20dcaf77ba4 https://files.pythonhosted.org/packages/08/99/1fe58428b69d2722dcbcfaa08ce71834a332c5b518fd58874bcef936b823/pypdfium2-5.13.0-py3-none-macosx_13_0_arm64.whl
ort=vendor/onnxruntime-macos-arm64
digest=$(cat crates/docvortex-common/src/ort.sha256)
tmp=$(mktemp -d "$out/lib/.runtime-XXXXXX")
trap 'rm -rf "$tmp"' EXIT
unzip -p output/downloads/pdfium.zip pypdfium2_raw/libpdfium.dylib > "$tmp/libpdfium.dylib"
gzip -dc "$ort/libonnxruntime.dylib.gz" > "$tmp/libonnxruntime.dylib"
echo "33c98063af28c0b7cbf8227f4422bf5c15942df2455cf7f0a5dce3dc601d52b0  $tmp/libpdfium.dylib" | shasum -a 256 -c -
echo "$digest  $tmp/libonnxruntime.dylib" | shasum -a 256 -c -
chmod 755 "$tmp"/*.dylib
mv -f "$tmp"/*.dylib "$out/lib/"
unzip -qo output/downloads/pdfium.zip '*/licenses/*' -d "$out/licenses"
mkdir -p "$out/licenses/onnxruntime"
cp "$ort/LICENSE" "$ort/ThirdPartyNotices.txt" "$out/licenses/onnxruntime/"
cp -R resources "$out/"
cp -R licenses/ "$out/licenses/"
cp LICENSE.md "$out/"
