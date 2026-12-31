# DocVortex

[English](README.md) · **简体中文**

一次解析文档，保留页面、正文、表格、公式和图片。可以把结果直接写成 Markdown 用于检索，把带定位的 HTML 交给读者核对，或从保存的 Bundle 重新生成 Word、电子书和 PDF。原文件移动后仍可继续导出。

本项目提供 Rust SDK 和命令行。首版在 macOS ARM64 上验证，以 DocVortex v0.11.2 为迁移基线，已同步至 v0.11.5 的表格、图片和公式修复。运行目录自带 PDFium、关闭遥测构建的 ONNX Runtime、内嵌的 Magika 模型、字体和渲染资源。转换可在断网环境运行，无需安装 Python 或 Office。

| 选择 | 版本和安装 |
| --- | --- |
| Apple Silicon Mac，离线转换或开发 Rust 应用 | 从 [GitHub Releases](https://github.com/myhloli/DocVortex/releases) 下载 0.12 系列的 CLI 或 SDK，要求 macOS 14 或更高版本 |
| 原有 Python 应用、MinerU 和其他平台 | 使用 [Python 0.11.5](https://github.com/myhloli/DocVortex/blob/v0.11.5/README_zh-CN.md)，独立安装可执行 `python -m pip install "docvortex==0.11.5"` |

0.12.0 的 CLI 名称是 `docvortex-rs`，可以与 Python 的 `docvortex` 共存。原 Python 公开接口和文档保留在 [0.11 维护分支](https://github.com/myhloli/DocVortex/tree/maintenance/0.11)。[迁移指南](docs/upgrade.md)包含两代结果包交换及回退方法。

## 快速上手

下载离线包并对照同一版本的 SHA256SUMS 校验后，解压 `docvortex-rs-0.12.0-alpha.1-macos-arm64.tar.gz`，进入解压目录，在终端运行。示例假设当前目录中有 `report.docx`。

```sh
./bin/docvortex-rs convert report.docx -o out/md/report.md
./bin/docvortex-rs convert report.docx --formats markdown,html,docx -o out/batch
./bin/docvortex-rs bundle report.docx -o out/analysis
./bin/docvortex-rs export out/analysis --format html --source-map -o out/web/report.html
./bin/docvortex-rs export out/analysis --format epub -o out/book/report.epub
```

一次生成多种格式时，`convert` 和 `export` 都可以使用 `--formats`，输出目录中的多份正文共用图片。需要以后再次导出时，直接从 `bundle` 那一步开始。复制带旁文件的产物时一起复制同目录下的 `images`。另有 `classify` 可判断 PDF 适合原生文本解析还是需要 OCR。详见[离线工具指南](docs/offline.md)。

| 输入 | 扩展名 |
| --- | --- |
| 固定版式 | pdf、ofd |
| 文字处理 | docx、doc、odt、rtf、pages、wps |
| 演示文稿 | pptx、ppt、odp、key、dps |
| 表格 | xlsx、xls、ods、numbers、csv、tsv、et |
| 网页、电子书、排版 | html、htm、shtml、mhtml、mht、epub、tex、latex |

输出格式包括 Markdown、HTML、LaTeX、DOCX、EPUB、结构化内容 JSON 和 PDF。结果包保存 MiddleJson 2.1、素材、诊断和可选的 ModelJson 2.0，默认在有重复素材时写入 Bundle 2.1，支持读写原有 Bundle 2.0。旧版读取器请使用 `bundle --legacy-bundle`。

## 作为 Rust 依赖

[独立 SDK 示例](examples/sdk/src/main.rs)演示读取属性、获取 PDF 首页预览、保存和再次加载 Bundle。离线 SDK 包包含 Rust 源码、独立的图元库、第三方依赖和运行目录。准备 Apple 开发工具及 Rust 1.100.0 后，在解压后的 SDK 顶层运行下面的命令。

```sh
cargo run --offline --locked --release --manifest-path docvortex-rs/examples/sdk/Cargo.toml -- runtime report.docx result
```

[SDK 指南](docs/sdk.md)说明如何在已有项目中引入 `docvortex`，设置运行目录，以及使用分析、后处理、渲染、分页和图像接口。已知 PDF 中的表格框时，可用[区域示例](docs/sdk.md#从同一-pdf-页提取多张表格和预览)复用页面快照，获取每个框的 HTML、诊断与 PNG 裁片。原版调用路径可在[公开接口映射](migration/api-matrix.json)中查找。

直接传入 CSV 或 TSV 的字节时，建议同时指定 `ParseOptions.file_suffix`，例如 `Some("csv".into())` 或 `Some("tsv".into())`。没有文件名时，这两种表格可能被识别为普通文本。调用 `extract_metadata` 时可在 `MetadataOptions` 中给出相同提示。

重新解析带图的 HTML 时，请把网页和相对路径引用的图片一起保存。表格里的本地图片也会从受限的资源目录读入。若只想传递一个网页文件，可在 Rust 里把图片内嵌到正文。下面的 `result` 可来自 `parse` 或 `load_bundle`。

```rust
let html = result.render(docvortex::RenderFormat::Html, None)?;
let standalone = docvortex::embed_html_images(std::str::from_utf8(&html.content)?, &html.assets)?;
```

## 从源码构建

Cargo 从[独立仓库](https://github.com/myhloli/metafile-render/releases/tag/v1.0.0)拉取锁定提交的 metafile-render 1.0.0。WMF、EMF、EMF+ 的解析和绘制均由该库维护。它的 Python 绑定独立构建，DocVortex-RS 的运行和 Rust SDK 都不加载绑定。

```sh
cargo fetch --locked
dev/runtime.sh
dev/build_release.sh
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
mkdir -p "$DOCVORTEX_RUNTIME_DIR/bin"
dev/install_binary.sh output/release-target/release/docvortex-pdf-worker "$DOCVORTEX_RUNTIME_DIR/bin/docvortex-pdf-worker"
output/release-target/release/docvortex-rs --version
```

首次准备开发运行目录会下载并按摘要校验 PDFium 发行文件。构建后的使用者可以直接选用离线包。源代码和各项许可证分别见 [LICENSE.md](LICENSE.md) 和 [licenses](licenses/)。

## 验证范围

发布归档以 GitHub 对应版本的 SHA256SUMS 和 BUILD.json 为准。以下为迁移期间的历史资料。

[本机验收摘要](migration/acceptance-macos-arm64.md)列出离线包位置、校验值、真实文档结果及已知限制。按[交付索引](migration/acceptance-macos-arm64.json)可进一步追到运行批次、源码与性能记录。

- 自动识别为扫描件的 PDF 保留 `pdf_ocr_unsupported`。SDK 提供页面渲染和图像接口，OCR 识别由调用方安排。
- HTML 沿用原模板的 MathJax、Prism 和 Mermaid 外部脚本地址。生成 HTML 可离线完成，断网浏览时部分动态增强可能不可用。LaTeX 生成的是源文件。
- WMF、EMF 遇到不完整的绘制记录时可能只恢复部分图形，详见[独立图元库的验收记录](https://github.com/myhloli/metafile-render/blob/v1.0.0/docs/rust-migration.md)。缺少源字库的私用字符可能显示为空框。部分 EPUB 阅读器在窄屏下会裁切深层表格中的宽图，可用 PDF 或 DOCX 核实。
- 首版交付 Rust SDK 和 CLI。跨平台验证、DocVortex 的 Python 绑定和 MinerU 切换另行安排。
- 开发验收使用独立的 v0.11.2 参照环境。详见[迁移方案](MIGRATION.md)、[迁移进度](migration/progress.json)、[决策和差异](migration/decisions.md)、[差分验收](docs/validation.md)、[原测试对应清单](migration/test-matrix.json)和[验收数量说明](migration/coverage.md)。
- [性能对照](migration/performance.md)按同一批文档列出耗时、进程树内存、反序复测和优化记录。
