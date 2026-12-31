<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/docvortex-logo-dark.svg">
    <img src="docs/images/docvortex-logo-light.svg" alt="DocVortex" width="480">
  </picture>

**Parse once. Read, search and republish from the same document.**

[![CI](https://github.com/myhloli/DocVortex/actions/workflows/ci.yml/badge.svg)](https://github.com/myhloli/DocVortex/actions/workflows/ci.yml)
[![License MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE.md)

**English** · [简体中文](README_zh-CN.md)
</div>

DocVortex turns local documents into structured text, tables, equations and images. Save the analysis as a Bundle, then generate Markdown for indexing, HTML for checking sources, or an editable Word file without opening the original again. Multiple exports share image processing and storage.

| Use case | Get started |
| --- | --- |
| Offline conversion on Apple Silicon, macOS 14 or newer | [GitHub Releases](https://github.com/myhloli/DocVortex/releases) · 0.12 Rust CLI and SDK |
| Python applications, existing MinerU installations and other supported platforms | [Python 0.11.5](https://github.com/myhloli/DocVortex/blob/v0.11.5/README.md) · [PyPI](https://pypi.org/project/docvortex/0.11.5/) · [maintenance branch](https://github.com/myhloli/DocVortex/tree/maintenance/0.11) |

The Rust CLI is named `docvortex-rs` and can coexist with the Python `docvortex` command. Python users can keep their existing environment or install `python -m pip install "docvortex==0.11.5"`. The 0.12.0 release is distributed through GitHub only. It has no Python bindings.

## Quick start

Download the CLI archive and SHA256SUMS from the same release. Verify the archive before extracting it. The binaries are ad hoc signed and have no Apple notarization. macOS may ask you to approve them. Keep the directory together, including the PDF worker, libraries and fonts.

```sh
grep '  docvortex-rs-0.12.0-alpha.1-macos-arm64.tar.gz$' SHA256SUMS | shasum -a 256 -c -
tar -xzf docvortex-rs-0.12.0-alpha.1-macos-arm64.tar.gz
cd docvortex-rs-0.12.0-alpha.1-macos-arm64
./bin/docvortex-rs convert ../report.docx --formats markdown,html,docx -o output
./bin/docvortex-rs bundle ../report.docx -o analysis
./bin/docvortex-rs export analysis --formats pdf,latex,epub,structured_content -o exports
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

Export Markdown, HTML, structured JSON, LaTeX, DOCX, EPUB and PDF. Conversion runs offline without Python or Office. HTML enhancements such as MathJax can require network access when viewed. Use `classify` to identify scanned PDFs that require an external OCR tool. Document fidelity varies with fonts and source layout. Some WMF and EMF files can render partially.

## Rust SDK

The SDK archive includes the matching runtime, source and offline dependencies. Install Apple developer tools and Rust 1.100.0, unpack the SDK, then run this command from its top directory.

```sh
cargo run --offline --locked --release --manifest-path docvortex-rs/examples/sdk/Cargo.toml -- runtime ../report.docx result
```

[Example application](examples/sdk/src/main.rs) · [Integration guide in Chinese](docs/sdk.md) · [API mapping](migration/api-matrix.json)

## Build from source

```sh
cargo fetch --locked
dev/runtime.sh
dev/build_release.sh
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
mkdir -p "$DOCVORTEX_RUNTIME_DIR/bin"
dev/install_binary.sh output/release-target/release/docvortex-pdf-worker "$DOCVORTEX_RUNTIME_DIR/bin/docvortex-pdf-worker"
output/release-target/release/docvortex-rs --version
```

Cargo pins [metafile-render 1.0.0](https://github.com/myhloli/metafile-render/releases/tag/v1.0.0) by commit. Runtime preparation downloads and verifies PDFium. The CLI bundles a telemetry-disabled ONNX Runtime, the Magika model, fonts and rendering resources. See [validation](docs/validation.md), [MIT license](LICENSE.md), [third-party notices](licenses/) and the generated `licenses/crates.json` in each runtime.
