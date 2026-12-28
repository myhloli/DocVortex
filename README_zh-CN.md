<div align="center">

<h1 id="docvortex">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@b54c31c4da4984e775284e5474ed8e44b4748d77/docs/images/docvortex-logo-dark.svg">
    <img src="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@b54c31c4da4984e775284e5474ed8e44b4748d77/docs/images/docvortex-logo-light.svg" alt="DocVortex" width="480">
  </picture>
</h1>

**原生解析文档，一份结构，多种输出。**

[![PyPI](https://img.shields.io/pypi/v/docvortex?color=008cff)](https://pypi.org/project/docvortex/)
[![Python](https://img.shields.io/pypi/pyversions/docvortex)](https://pypi.org/project/docvortex/)
[![Downloads](https://static.pepy.tech/badge/docvortex)](https://pepy.tech/project/docvortex)
[![CI](https://github.com/myhloli/DocVortex/actions/workflows/ci.yml/badge.svg)](https://github.com/myhloli/DocVortex/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://github.com/myhloli/DocVortex/blob/main/LICENSE.md)

[English](https://github.com/myhloli/DocVortex/blob/main/README.md) · **简体中文**

[快速开始](#快速开始) · [格式支持](#格式支持) · [主要功能](#主要功能) · [文档导航](#文档导航)

</div>

## 让文档流向更多可能

DocVortex 是一个独立的 Python 文档解析与转换引擎。它读取文档中的原生文字和结构，生成统一的解析结果，可通过命令行或 Python SDK 导出。

<details open>
<summary>DocVortex 如何解析和复用文档</summary>
<br>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@7531d229e5001643266cd3b27da13a890d05fe9c/docs/images/docvortex-overview-zh-still.svg">
  <img src="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@7531d229e5001643266cd3b27da13a890d05fe9c/docs/images/docvortex-overview-zh.svg" width="100%" alt="DocVortex 支持 21 种输入格式、28 个扩展名，包括 WPS Office 和 Apple iWork 文档。解析结果以 Middle JSON 按页和内容块组织。将结构和图片存为 Bundle 后，无需原文件即可导出七种格式。">
</picture>
</details>

- **多格式输入** — 支持 PDF、Word、RTF、演示文稿、电子表格、OpenDocument、WPS Office、Apple iWork、LaTeX 源文档、EPUB、HTML/MHTML、OFD 及 CSV/TSV。
- **一次解析，多种导出** — 同一份结果可生成 Markdown、HTML、LaTeX、DOCX、EPUB、PDF 和结构化 JSON。
- **解析结果可携带** — 将文档结构和图像素材保存为 Bundle，离开源文件也能继续导出。
- **按需调用 API** — 可以运行完整流程，也可以单独调用分析、后处理或渲染接口。

> [!NOTE]
> DocVortex 无需下载模型，也不执行 OCR。解析需要 OCR 的 PDF 时会返回 `pdf_ocr_unsupported`，可交给 [MinerU](https://github.com/opendatalab/MinerU) 识别文字。

## 版本更新

- **0.11** — 直接解析现代 WPS 文字、表格和演示文件（`.wps`、`.et`、`.dps`），无需安装 WPS 或提前转格式。解析 LaTeX 时会展开支持的数学宏，方便在多种导出格式中复用公式，并在 JSON 中保留原式。
- **0.10** — 直接解析 Apple Pages、Numbers、Keynote 和 LaTeX 文档。[Middle JSON 2.1](https://github.com/myhloli/DocVortex/blob/main/docs/JSON_PROTOCOL.md#visual-block-coordinates) 支持将图片、表格、图表和代码连同题注、脚注一起定位，也可单独裁取主体。
- **0.9** — 宽幅折页可从左到右拆成多页，超大基线 JPEG 可降采样处理。印章压住表头或末行时，仍能识别并合并跨页续表。
- **0.8** — 支持将长截图和含超长页面的 PDF 拆为常规分页的 PDF，便于后续 OCR 处理。
- **0.7** — 支持逐页评估原生 PDF 的布局置信度，改进了带横线且列间文字错行的表格解析，并保留单元格内的文字样式。
- **0.6** — 各平台均依赖 Rust 原生内核，并新增 Tagged PDF 和 PDF/UA 原生解析支持。

[查看发布记录](https://github.com/myhloli/DocVortex/releases)

## 快速开始

支持 Linux、Windows 和 macOS（Apple Silicon），适用 CPython 3.11–3.14。

### 安装

```bash
pip install docvortex
```

**Windows x64 升级到 0.9** 时建议新建虚拟环境。若沿用旧环境，先卸载 `onnxruntime-directml`，再升级 DocVortex。新版使用 `onnxruntime-windowsml`。若与 MinerU 4.4.x 共用环境，请先保持 DocVortex 低于 0.9，等两个包可以一起升级时再迁移。

### 命令行

```bash
docvortex convert report.pdf --format markdown --output output/report.md
```

用 `--format` 选择输出格式，覆盖已有文件时加上 `--overwrite`。运行 `docvortex convert --help` 可查看全部选项。

### Python

```python
import docvortex

result = docvortex.parse("report.pdf")
result.export("output/report.md", output_format="markdown")
result.export("output/report.docx", output_format="docx")
```

后续导出直接复用解析结果，无需重新打开源文件，覆盖已有输出时可传入 `overwrite=True`。

## 格式支持

### 输入 · 21 种格式，28 个扩展名

| 文档类别 | 文件后缀 |
| --- | --- |
| 含原生文字的 PDF | `.pdf` |
| Word 与富文本 | `.doc`, `.docx`, `.rtf` |
| 演示文稿 | `.ppt`, `.pptx` |
| 电子表格 | `.xls`, `.xlsx`, `.csv`, `.tsv` |
| WPS 文字、表格与演示 | `.wps`, `.et`, `.dps` |
| OpenDocument | `.odt`, `.ods`, `.odp` |
| Apple iWork | `.pages`, `.numbers`, `.key` |
| LaTeX 源文档 | `.tex`, `.latex` |
| 电子书 | `.epub` |
| 网页文档 | `.html`, `.htm`, `.shtml` |
| 网页归档 | `.mhtml`, `.mht` |
| 开放版式文档 | `.ofd` |

现代 WPS Office 文件可直接解析，无需安装 WPS 或另存为其他格式。支持采用对应 Office 二进制或 OOXML 结构的未加密文档。早期私有格式不在支持范围内，部分专有对象可能省略。[查看格式映射](docs/USAGE.md#wps-office-input)

iWork 支持未加密的现代单文件文档。LaTeX 直接读取 UTF-8 源码，将支持的数学宏转换为通用公式，并在 JSON 中保留原式。解析时不编译 TeX，也不打开引用的文件。[查看支持范围](docs/USAGE.md#apple-iwork-and-latex-input)

需要 OCR 的 PDF 在解析时会返回 `pdf_ocr_unsupported`，可将这类文件交给 [MinerU](https://github.com/opendatalab/MinerU) 处理。`docvortex classify` 可用于快速离线预检。

### 输出 · 7 种格式

| 输出 | `--format` / `output_format` |
| --- | --- |
| Markdown | `markdown` |
| HTML | `html` |
| LaTeX | `latex` |
| Word 文档 | `docx` |
| EPUB 电子书 | `epub` |
| PDF | `pdf` |
| 结构化 JSON | `structured_content` |

PPT/PPTX 和 XLS/XLSX 仅支持输入。结构化 JSON 是一种导出格式，分析结果与中间表示遵循[文档 JSON 协议](https://github.com/myhloli/DocVortex/blob/main/docs/JSON_PROTOCOL.md)。

## 主要功能

### 保存结果，随时导出

Bundle 将解析结果与图像素材保存在一起。在其他进程或机器上加载 Bundle，就能直接导出新的格式，无需原文件。

```python
import docvortex

result = docvortex.parse("report.pdf")
result.save_bundle("output/report.bundle")

restored = docvortex.load_bundle("output/report.bundle")
restored.export("output/report.epub", output_format="epub")
```

→ [Bundle 的保存与加载](https://github.com/myhloli/DocVortex/blob/main/docs/USAGE.md#portable-bundles)

### PDF 分类与 OCR 分流

| `parse_mode` / `--parse-mode` | PDF 处理方式 |
| --- | --- |
| `auto`（默认） | Tagged PDF 提供充分的结构信息时直接原生解析，否则对所选页面整体分类。判为 `txt` 时使用原生解析，判为 `ocr` 时抛出 `DocumentError`，附带错误码 `pdf_ocr_unsupported` 和 [MinerU 链接](https://github.com/opendatalab/MinerU)。 |
| `txt` | 强制使用原生解析。 |
| `ocr` | 为兼容已有调用而保留，始终返回 `pdf_ocr_unsupported`。 |

对同时含文字页和扫描页的 PDF，所选页面共用一种解析方式。如需快速离线预检，可运行 `docvortex classify report.pdf`，结果为 `txt` 或 `ocr`；它基于启发式判断，结论可能与结合结构信息的 `auto` 路由不同。→ [PDF 分类与 OCR](https://github.com/myhloli/DocVortex/blob/main/docs/USAGE.md#pdf-classification-and-ocr-requirements)

### Tagged PDF 与 PDF/UA

默认的 `pdf_structure="auto"` 从结构树读取元素角色和阅读顺序，未覆盖的内容按几何布局解析。原始角色及其对应的内容块记录在 `docvortex_pdf_structure` 扩展中。设置 `pdf_structure="off"` 可使用几何解析，命令行对应 `--pdf-structure auto|off`。→ [Tagged PDF 原生解析](https://github.com/myhloli/DocVortex/blob/main/docs/USAGE.md#tagged-pdf-and-pdfua-native-parsing)

### PDF 导出版式

通过 `--pdf-layout auto|original|reflow` 选择版式，Python 中可传入 `PdfLayout` 枚举，例如 `PdfRenderOptions(layout=PdfLayout.AUTO)`。默认模式下，带有完整页面几何信息的 PDF 按原有块位置排版，其余情况按内容语义重排。字体、换行和绘图细节仅作近似还原。→ [PDF 导出版式](https://github.com/myhloli/DocVortex/blob/main/docs/USAGE.md#pdf-output-layout)

### 布局质量评估

原生 PDF 解析可逐页给出基于规则的布局置信度，并说明风险原因。要评估同一页的另一种布局，可将相同坐标系下的内容块传给 `assess_layout_page()`。→ [原生解析的布局诊断](https://github.com/myhloli/DocVortex/blob/main/docs/USAGE.md#pdf-classification-and-ocr-requirements)

### 长图与超长 PDF 页面

长截图和超长 PDF 页面都可以拆成常规分页的 PDF，再交给下游 OCR 工具。切分 PDF 时可在安全范围内保留矢量内容，必要时回退到栅格渲染。两种流程都提供输出页到原图或原页面的映射。→ [长图转多页 PDF](https://github.com/myhloli/DocVortex/blob/main/docs/USAGE.md#prepare-a-long-image-as-a-multipage-pdf) · [PDF 长页分页](https://github.com/myhloli/DocVortex/blob/main/docs/USAGE.md#paginate-long-pages-within-a-pdf)

### 仅读取元数据

用 `docvortex.extract_metadata()` 可以直接读取标题、作者等源文档属性，无需解析正文。→ [元数据字段与格式支持](https://github.com/myhloli/DocVortex/blob/main/docs/METADATA.md)

## 文档导航

| 指南 | 内容 |
| --- | --- |
| [进阶使用](https://github.com/myhloli/DocVortex/blob/main/docs/USAGE.md) | 分阶段 API、PDF 选页、分类、图像与 Bundle |
| [Agent skill](https://github.com/myhloli/DocVortex/blob/main/skills/docvortex/SKILL.md) | 面向智能体的 CLI 与 Python SDK 工作流，复制整个 `skills/docvortex` 目录即可复用 |
| [示例](https://github.com/myhloli/DocVortex/blob/main/demo/README.md) | PDF、Office、EPUB、网页和 OFD 样本及可运行的示例 |
| [元数据](https://github.com/myhloli/DocVortex/blob/main/docs/METADATA.md) | 源文档属性与各格式支持范围 |
| [JSON 协议](https://github.com/myhloli/DocVortex/blob/main/docs/JSON_PROTOCOL.md) | 文档结构、扩展字段与协议迁移 |
| [HTML 协议](https://github.com/myhloli/DocVortex/blob/main/docs/HTML_PROTOCOL.md) | 语义标记与往返转换 |
| [公共 SDK 与迁移](https://github.com/myhloli/DocVortex/blob/main/docs/sdk-0.4.md) | 公开集成边界与 0.4 升级说明 |
| [渲染职责](https://github.com/myhloli/DocVortex/blob/main/docs/RENDER_OWNERSHIP.md) | DocVortex 导出与 MinerU 专属渲染器 |
| [仓库架构](https://github.com/myhloli/DocVortex/blob/main/docs/ARCHITECTURE.md) | 目录结构与 Python、Rust 的职责分工 |
| [PDF 字体](https://github.com/myhloli/DocVortex/blob/main/docs/PDF_FONTS.md) | PDFium 的中日韩字体替代策略 |

## 开发

请先阅读[仓库架构](https://github.com/myhloli/DocVortex/blob/main/docs/ARCHITECTURE.md)，了解目录职责、Python/Rust 边界及原生扩展的开发与验证命令。
源码构建需要 `rust-toolchain.toml` 指定的 Rust 工具链和平台 C/C++ 链接器。

在本地仓库目录中运行：

```bash
uv venv
uv pip install -e ".[test,dev]"
uv run --no-project python -m pytest -q
uv run --no-project ruff check src
uv run --no-project ruff format --check src
uv build --wheel
```

欢迎反馈问题和贡献代码。报告解析问题时，请在
[GitHub Issues](https://github.com/myhloli/DocVortex/issues)
中附上可复现的命令及可以公开分享的样本文档。

## 许可证

DocVortex 项目代码采用
[MIT 许可证](https://github.com/myhloli/DocVortex/blob/main/LICENSE.md)。
随包分发的第三方组件各自保留原有许可证。
