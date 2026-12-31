<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@main/docs/images/docvortex-logo-dark.svg">
    <img src="https://gcore.jsdelivr.net/gh/myhloli/DocVortex@main/docs/images/docvortex-logo-light.svg" alt="DocVortex" width="480">
  </picture>

**Parse once. Read, search and republish from the same document.**

[![CI](https://github.com/myhloli/DocVortex/actions/workflows/ci.yml/badge.svg)](https://github.com/myhloli/DocVortex/actions/workflows/ci.yml)
[![License MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE.md)

**English** · [简体中文](README_zh-CN.md)
</div>

DocVortex turns local documents into structured text, tables, equations and images. Save the analysis as a Bundle, then generate Markdown for indexing, HTML for checking sources, or an editable Word file without opening the original again. Multiple exports share image processing and storage.

## Install and convert

Install [DocVortex from PyPI](https://pypi.org/project/docvortex/) to use the Python API and the `docvortex` command in the same environment. DocVortex 0.12 targets standard CPython 3.11–3.15 with the GIL enabled. The wheel includes the Rust engine, PDFium, native ONNX Runtime, model and fonts. No Python inference package is required. Wheels target macOS 14+ on Apple Silicon, Linux with glibc 2.28+ on x86-64 and ARM64, and Windows on x64 and ARM64. Existing MinerU applications should keep their declared dependency range.

```sh
python -m pip install docvortex
docvortex convert report.docx --formats markdown,html,docx -o output
docvortex bundle report.docx -o analysis
docvortex export analysis --formats pdf,latex,epub,structured_content -o exports
```

```python
from docvortex import parse, load_bundle

document = parse("report.docx")
document.save_bundle("report.bundle")
load_bundle("report.bundle").export("report.md")
```

Keep the `images` folder with your exports. Bundles use version 2.1 when several logical image names share a file. Use `bundle --legacy-bundle` for readers on 0.11.x. [Upgrade and rollback](docs/upgrade.md) · [CLI guide in Chinese](docs/offline.md)

## Supported formats

| Sources | Extensions |
| --- | --- |
| Fixed layout | pdf, ofd |
| Text documents | doc, docx, odt, rtf, pages, wps |
| Slides | ppt, pptx, odp, key, dps |
| Tables | xls, xlsx, ods, numbers, csv, tsv, et |
| Web, ebooks and typesetting | html, htm, shtml, mht, mhtml, epub, tex, latex |

Export Markdown, HTML, structured JSON, LaTeX, DOCX, EPUB and PDF. The Rust engine runs offline without Office. HTML enhancements such as MathJax can require network access when viewed. Use `classify` to identify scanned PDFs that require an external OCR tool. Document fidelity varies with fonts and source layout. Some WMF and EMF files can render partially.

## Rust SDK

The [Rust SDK](crates/docvortex) runs without Python. The example uses a local development build and its runtime directory.

[Example application](examples/sdk/src/main.rs) · [Integration guide in Chinese](docs/sdk.md) · [API mapping](migration/api-matrix.json)

## Build from source on Apple Silicon

```sh
cargo fetch --locked
dev/runtime.sh
dev/build_release.sh
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
mkdir -p "$DOCVORTEX_RUNTIME_DIR/bin"
dev/install_binary.sh output/release-target/release/docvortex-pdf-worker "$DOCVORTEX_RUNTIME_DIR/bin/docvortex-pdf-worker"
output/release-target/release/docvortex-rs --version
```

Cargo pins [metafile-render 1.0.0](https://github.com/myhloli/metafile-render/releases/tag/v1.0.0) by commit. Runtime preparation downloads and verifies PDFium. The CLI bundles ONNX Runtime, the Magika model, fonts and rendering resources. See [validation](docs/validation.md), [MIT license](LICENSE.md), [third-party notices](licenses/) and the licenses in the wheel.
