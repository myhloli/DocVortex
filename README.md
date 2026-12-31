<div align="center">

<h1 id="docvortex">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@b54c31c4da4984e775284e5474ed8e44b4748d77/docs/images/docvortex-logo-dark.svg">
    <img src="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@b54c31c4da4984e775284e5474ed8e44b4748d77/docs/images/docvortex-logo-light.svg" alt="DocVortex" width="480">
  </picture>
</h1>

**Native document parsing. One structure, many outputs.**

[![PyPI](https://img.shields.io/pypi/v/docvortex?color=008cff)](https://pypi.org/project/docvortex/)
[![Python](https://img.shields.io/pypi/pyversions/docvortex)](https://pypi.org/project/docvortex/)
[![Downloads](https://static.pepy.tech/badge/docvortex)](https://pepy.tech/project/docvortex)
[![CI](https://github.com/myhloli/DocVortex/actions/workflows/ci.yml/badge.svg)](https://github.com/myhloli/DocVortex/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://github.com/myhloli/DocVortex/blob/main/LICENSE.md)

**English** · [简体中文](https://github.com/myhloli/DocVortex/blob/main/README_zh-CN.md)

[Quick start](#quick-start) · [Formats](#supported-formats) · [Capabilities](#capabilities) · [Documentation](#documentation)

</div>

## Documents in. Possibilities out.

DocVortex is a standalone Rust engine for parsing and converting documents. It reads native text and document structure into a single representation that you can export through the CLI, Python API or Rust SDK.

<details open>
<summary>How DocVortex parses and reuses documents</summary>
<br>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@7531d229e5001643266cd3b27da13a890d05fe9c/docs/images/docvortex-overview-en-still.svg">
  <img src="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@7531d229e5001643266cd3b27da13a890d05fe9c/docs/images/docvortex-overview-en.svg" width="100%" alt="DocVortex reads 21 formats across 28 file extensions, including WPS Office and Apple iWork files. Middle JSON organizes pages and blocks. A Bundle stores the structure and images for export to seven formats without the source file.">
</picture>
</details>

- **Multi-format input** — read PDFs, Word and RTF files, presentations, spreadsheets, OpenDocument files, WPS Office, Apple iWork, LaTeX sources, EPUB, HTML/MHTML, OFD and delimited text.
- **Parse once, export many times** — use one result for Markdown, HTML, LaTeX, DOCX, EPUB, PDF and structured JSON.
- **Portable results** — package the document structure and image assets in a Bundle for reuse without the source file.
- **Composable APIs** — run the full pipeline or use analysis, postprocessing and rendering separately.

> [!NOTE]
> DocVortex runs without model downloads and does not perform OCR. When a PDF needs OCR, parsing reports `pdf_ocr_unsupported`. Use [MinerU](https://github.com/opendatalab/MinerU) to recognize the text.

## What's new

- **0.12** — Use the Rust engine through the existing Python API and CLI or directly from Rust. Export several formats at once and store duplicate images just once in a Bundle. Version 0.12.1 shares the Rust engine between the CLI and Python to reduce download size.
- **0.11** — Parse modern WPS Office files (`.wps`, `.et`, `.dps`) without installing WPS or converting them first. For LaTeX, DocVortex expands supported math macros so you can reuse the same formulas across exports.
- **0.10** — Parse Apple Pages, Numbers, Keynote and LaTeX files directly. [Middle JSON 2.1](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/JSON_PROTOCOL.md#visual-block-coordinates) lets you highlight a figure, table, chart or code block with its captions and footnotes, or crop just the body.
- **0.9** — Split wide foldouts into pages from left to right and process oversized baseline JPEGs by downsampling. Tables can continue across pages even when a stamp overlaps the header or the last row.
- **0.8** — Prepare long screenshots and PDFs with very tall pages as multipage PDFs for downstream OCR.
- **0.7** — Assess native PDF layout confidence page by page, recover ruled tables with staggered text across columns, and preserve styles within table cells.
- **0.6** — The Rust native core became required on all platforms, and native parsing gained support for Tagged PDF and PDF/UA.

[Release notes](https://github.com/myhloli/DocVortex/releases)

## Quick start

Wheels support standard CPython 3.11–3.15 with the GIL enabled on macOS 14+ (Apple Silicon), Linux with glibc 2.28+ (x86-64 and ARM64), and Windows (x64 and ARM64).

### Install

```bash
pip install docvortex
```

The wheel includes PDFium, native ONNX Runtime, the file identification model and fonts. Conversion works offline without Office or a separate Python inference package. In a MinerU environment, keep its declared dependency range.

### Command line

```bash
docvortex convert report.pdf --format markdown --output output/report.md
docvortex convert report.docx --formats markdown,html,docx -o out/batch
```

Choose the output with `--format` and add `--overwrite` to replace an existing file. Run `docvortex convert --help` for all options.

### Python

```python
import docvortex

result = docvortex.parse("report.pdf")
result.export("output/report.md", output_format="markdown")
result.export("output/report.docx", output_format="docx")
```

Subsequent exports reuse the parsed result without reopening the source, and accept `overwrite=True` to replace an existing output file.

## Supported formats

### Inputs · 21 formats, 28 extensions

| Document family | File extensions |
| --- | --- |
| PDF with native text | `.pdf` |
| Word & rich text | `.doc`, `.docx`, `.rtf` |
| Presentations | `.ppt`, `.pptx` |
| Spreadsheets | `.xls`, `.xlsx`, `.csv`, `.tsv` |
| WPS Office | `.wps`, `.et`, `.dps` |
| OpenDocument | `.odt`, `.ods`, `.odp` |
| Apple iWork | `.pages`, `.numbers`, `.key` |
| LaTeX source | `.tex`, `.latex` |
| E-books | `.epub` |
| Web documents | `.html`, `.htm`, `.shtml` |
| Web archives | `.mhtml`, `.mht` |
| Open Fixed-layout Document | `.ofd` |

Open modern WPS Office files directly without installing WPS or converting them first. DocVortex reads unencrypted files with matching Office binary or OOXML structures. Early proprietary formats are unsupported, and some WPS-specific objects may be omitted. [See format mapping](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md#wps-office-input).

Use modern, unencrypted single-file iWork documents and UTF-8 LaTeX sources. DocVortex converts supported math macros to portable formulas. It never compiles TeX or opens referenced files. [See input limits](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md#apple-iwork-and-latex-input).

PDFs that need OCR raise `pdf_ocr_unsupported` during parsing; send those files to [MinerU](https://github.com/opendatalab/MinerU). `docvortex classify` offers a quick offline preflight.

### Outputs · 7 formats

| Output | `--format` / `output_format` |
| --- | --- |
| Markdown | `markdown` |
| HTML | `html` |
| LaTeX | `latex` |
| Word document | `docx` |
| EPUB e-book | `epub` |
| PDF | `pdf` |
| Structured JSON | `structured_content` |

PPT/PPTX and XLS/XLSX are input formats only. Structured JSON is an export format. Analysis results and intermediate representations follow the [document JSON protocol](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/JSON_PROTOCOL.md).

## Capabilities

### Save now, export later

A Bundle stores the parsed document and its image assets. Load it in another process or on another machine to export again without the original file.

```python
import docvortex

result = docvortex.parse("report.pdf")
result.save_bundle("output/report.bundle")

restored = docvortex.load_bundle("output/report.bundle")
restored.export("output/report.epub", output_format="epub")
```

Keep the `images` folder with your exports. A Bundle with duplicate images uses version 2.1. To read it with 0.11.x, save it in version 2.0 with `docvortex bundle --legacy-bundle`.

→ [Portable Bundles](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md#portable-bundles)

### PDF routing and OCR handoff

| `parse_mode` / `--parse-mode` | Behavior for PDF input |
| --- | --- |
| `auto` (default) | Accepts sufficient Tagged PDF structure evidence. Otherwise it classifies the selected pages together. A `txt` result uses native parsing. An `ocr` result raises `DocumentError` with code `pdf_ocr_unsupported` and a [MinerU link](https://github.com/opendatalab/MinerU). |
| `txt` | Forces native parsing. |
| `ocr` | Retained for compatibility. Always reports `pdf_ocr_unsupported`. |

Mixed PDFs use one route for the whole selection. For a quick offline preflight, `docvortex classify report.pdf` returns `txt` or `ocr`; it is a heuristic and can differ from the structure-aware `auto` route. → [PDF classification](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md#pdf-classification-and-ocr-requirements)

### Tagged PDF and PDF/UA

The default `pdf_structure="auto"` uses the structure tree for roles and reading order, with geometric analysis for uncovered content. The `docvortex_pdf_structure` extension records source roles and block associations. Use `pdf_structure="off"` for geometric parsing, or select either mode with `--pdf-structure auto|off`. → [Tagged PDF parsing](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md#tagged-pdf-and-pdfua-native-parsing)

### PDF export layout

Choose a layout with `--pdf-layout auto|original|reflow` or pass a `PdfLayout` value in Python, for example `PdfRenderOptions(layout=PdfLayout.AUTO)`. The default restores block positions for PDF sources with complete page geometry and uses semantic reflow otherwise. Fonts, line breaks and drawings are approximate. → [PDF output layout](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md#pdf-output-layout)

### Layout quality assessment

Native PDF prediction can report a heuristic confidence score and the reasons for layout risks on each page. Use `assess_layout_page()` to score an alternative layout in the same page coordinates. → [Layout diagnostics in native prediction](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md#pdf-classification-and-ocr-requirements)

### Long images and long pages

Prepare long screenshots and very tall PDF pages as multipage PDFs before sending them to an OCR tool. The PDF path can preserve vector content where cuts are safe and fall back to raster rendering. Both workflows map output pages back to the source. → [Prepare a long image](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md#prepare-a-long-image-as-a-multipage-pdf) · [Paginate long PDF pages](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md#paginate-long-pages-within-a-pdf)

### Metadata without parsing

Use `docvortex.extract_metadata()` to read source properties such as the title and authors without parsing the document body. → [Metadata fields and format coverage](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/METADATA.md)

## Documentation

| Guide | What you will find |
| --- | --- |
| [CLI guide](https://github.com/myhloli/DocVortex/blob/main/docs/offline.md) | Batch exports, images and offline workflows |
| [Upgrade guide](https://github.com/myhloli/DocVortex/blob/main/docs/upgrade.md) | Python and CLI compatibility, Bundle versions and limitations |
| [Rust SDK](https://github.com/myhloli/DocVortex/blob/main/docs/sdk.md) | Integration, runtime setup and examples |
| [Validation](https://github.com/myhloli/DocVortex/blob/main/docs/validation.md) | Test coverage and migration evidence |

### Reference for 0.11.5

These archived guides cover the previous release. Use the 0.12 guides above for installation, dependencies and development.

| Guide | What you will find |
| --- | --- |
| [Usage](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/USAGE.md) | Stage APIs, PDF pages, classification, images and Bundles |
| [Agent skill](https://github.com/myhloli/DocVortex/blob/v0.11.5/skills/docvortex/SKILL.md) | CLI and Python SDK workflows for agents. Copy the entire `skills/docvortex` folder to reuse |
| [Examples](https://github.com/myhloli/DocVortex/blob/v0.11.5/demo/README.md) | Local samples for PDF, Office, EPUB, web documents and OFD with a runnable demo |
| [Metadata](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/METADATA.md) | Source properties and per-format coverage |
| [JSON protocol](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/JSON_PROTOCOL.md) | Document schemas, extensions and protocol migration |
| [HTML protocol](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/HTML_PROTOCOL.md) | Semantic markers and round trips |
| [Public SDK & migration](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/sdk-0.4.md) | Supported integration boundaries and the 0.4 upgrade |
| [Rendering ownership](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/RENDER_OWNERSHIP.md) | DocVortex exports and MinerU-specific renderers |
| [Architecture](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/ARCHITECTURE.md) | Repository layout and Python/Rust responsibilities |
| [PDF fonts](https://github.com/myhloli/DocVortex/blob/v0.11.5/docs/PDF_FONTS.md) | CJK font fallback in PDFium |

## Development

Source builds require the Rust toolchain pinned in `rust-toolchain.toml` and the platform's C/C++ linker.

### Rust SDK

The [Rust SDK](https://github.com/myhloli/DocVortex/tree/main/crates/docvortex) runs without Python. The example uses a local development build and its runtime directory.

[Example application](https://github.com/myhloli/DocVortex/blob/main/examples/sdk/src/main.rs) · [Integration guide in Chinese](https://github.com/myhloli/DocVortex/blob/main/docs/sdk.md) · [API mapping](https://github.com/myhloli/DocVortex/blob/main/migration/api-matrix.json)

### Build from source on Apple Silicon

```sh
cargo fetch --locked
dev/runtime.sh
dev/build_release.sh
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
mkdir -p "$DOCVORTEX_RUNTIME_DIR/bin"
dev/install_binary.sh output/release-target/release/docvortex-pdf-worker "$DOCVORTEX_RUNTIME_DIR/bin/docvortex-pdf-worker"
output/release-target/release/docvortex-rs --version
```

Cargo pins [metafile-render 1.0.0](https://github.com/myhloli/metafile-render/releases/tag/v1.0.0) by commit. Runtime preparation downloads and verifies PDFium. The CLI bundles ONNX Runtime, the Magika model, fonts and rendering resources. See [validation](https://github.com/myhloli/DocVortex/blob/main/docs/validation.md), [third-party notices](https://github.com/myhloli/DocVortex/tree/main/licenses) and the licenses in the wheel.

Bug reports and contributions are welcome. When reporting a parsing issue,
include a reproducible command and a sample document you can share in
[GitHub Issues](https://github.com/myhloli/DocVortex/issues).

## License

DocVortex project code is released under the
[MIT License](https://github.com/myhloli/DocVortex/blob/main/LICENSE.md).
Bundled third-party components retain their own licenses.
