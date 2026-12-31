#!/bin/sh
# 从固定上游版本重建不含 1DS 的 macOS ARM64 运行库。只写开发缓存，不自动替换已验收的发行文件。
set -eu
cd "$(dirname "$0")/.."
test "$(uname -sm)" = "Darwin arm64"
export MACOSX_DEPLOYMENT_TARGET=14.0
export ORT_DISABLE_TELEMETRY=1
work=$PWD/output/ort-build
mkdir -p "$work"
if [ ! -e "$work/src" ]; then
    git clone --depth 1 --branch v1.30.0 https://github.com/microsoft/onnxruntime.git "$work/src"
fi
cd "$work/src"
test "$(git rev-parse HEAD)" = f2c39fe2f838cf35ce7da92824f5a5e3ee6e88a7
git diff --exit-code HEAD
git submodule update --init --depth 1 cmake/external/onnx
test "$(git -C cmake/external/onnx rev-parse HEAD)" = 2bb50465112feca9003e1ed654d77f01ff1415ca
if [ ! -x "$work/tools/bin/python" ]; then
    uv venv --python 3.14.4 "$work/tools"
fi
uv pip install --python "$work/tools/bin/python" cmake==4.1.3 ninja==1.13.2 numpy==2.6.0 packaging==26.4
export PATH="$work/tools/bin:$PATH"
./build.sh --config Release --cmake_generator Ninja --build_shared_lib --parallel 6 \
    --skip_tests --skip_submodule_sync --compile_no_warning_as_error --no_telemetry \
    --apple_deploy_target 14.0 --cmake_extra_defines onnxruntime_BUILD_UNIT_TESTS=OFF \
    CMAKE_POLICY_VERSION_MINIMUM=3.5 "CMAKE_CXX_FLAGS=-ffile-prefix-map=$PWD=onnxruntime" \
    "CMAKE_C_FLAGS=-ffile-prefix-map=$PWD=onnxruntime"
build=build/MacOS/Release
grep -Fx 'onnxruntime_USE_TELEMETRY:BOOL=OFF' "$build/CMakeCache.txt"
mkdir -p "$work/artifacts"
lib=$work/artifacts/libonnxruntime.dylib
cp "$build/libonnxruntime.1.30.0.dylib" "$lib"
strip -x "$lib"
codesign --force --sign - --timestamp=none "$lib"
codesign --verify --strict "$lib"
otool -L "$lib"
strings -a "$lib" >"$work/strings.txt"
if grep -E 'cpp_client_telemetry|Microsoft::Applications::Events|HttpClientManager|events.data.microsoft.com|/Users/|/Volumes/' "$work/strings.txt" | head -5 | grep .; then
    echo "发现 1DS 或本地路径，拒绝使用" >&2
    exit 1
fi
gzip -n -9 -c "$lib" >"$lib.gz"
cp LICENSE ThirdPartyNotices.txt "$work/artifacts/"
shasum -a 256 "$lib" "$lib.gz"
