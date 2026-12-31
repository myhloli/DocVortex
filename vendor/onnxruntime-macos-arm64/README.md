# ONNX Runtime 1.30.0 for macOS ARM64

官方源代码 [v1.30.0](https://github.com/microsoft/onnxruntime/tree/f2c39fe2f838cf35ce7da92824f5a5e3ee6e88a7)，ONNX 子模块固定在 `2bb50465112feca9003e1ed654d77f01ff1415ca`。许可证和第三方声明来自同一版本。

开发者可在 macOS ARM64 项目根目录执行 `dev/build_ort.sh`。本次构建使用 Xcode 27.3 (27C47)、Apple Clang 21、Python 3.14.4、CMake 4.1.3、Ninja 1.13.2。上游构建工具只在开发阶段需要 Python。发布目标 macOS 14.0，Release CPU，构建参数 `--no_telemetry`，禁止 1DS。参见 [上游隐私说明](https://github.com/microsoft/onnxruntime/blob/v1.30.0/docs/Privacy.md#disabling-telemetry)。

|文件|SHA-256|
|---|---|
|libonnxruntime.dylib.gz|9a3f7f6fec2990b915038bdc1df06a2244f0efe2fab34ab4e07e6776e94b5193|
|libonnxruntime.dylib|6c67d723c0d8dfda6c527bc51d8d31bc3dda2f8f9f516068c350f63ee95b1e29|

`dev/runtime.sh` 和 Rust SDK 都校验解压后的文件，预期摘要共用 `crates/docvortex-common/src/ort.sha256`。重建输出在 `output/ort-build/artifacts`，工具链或签名变化可改变摘要。替换时一起更新压缩包、许可证和摘要，运行 `dev/verify_native.sh` 并用 `dev/check_ort.py` 复核独立进程的多轮正常退出。
