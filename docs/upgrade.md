# Upgrading to DocVortex 0.12

Install the Python package and CLI together with `python -m pip install docvortex`. DocVortex 0.12 targets GIL-enabled CPython 3.11 through 3.15. The Rust extension and CLI use the native runtime and model packaged in the wheel. The standalone SDK has no Python dependency.

## Smaller wheels in 0.12.1

The `docvortex` command and `python -m docvortex.cli` now use the same Rust extension as the Python API. The wheel still contains its PDF worker, PDFium, native ONNX Runtime, model and fonts. Scripts that used the private `_runtime/bin/docvortex-rs` path should call `docvortex`. For a standalone executable without Python, follow the [Rust build instructions](../README.md#build-from-source-on-apple-silicon).

## Existing Python deployments

Use a separate environment for the upgrade. Keep MinerU’s supported dependency range. To reproduce the previous version use `python -m pip install "docvortex==0.11.5"` in a compatible environment. The [interface map](../migration/api-matrix.json) lists equivalent Rust APIs.

## Exchange and rollback

1. Save the original inputs and Bundles. Use a fresh destination for each new export.
2. Run `docvortex export old.bundle --format markdown -o out/report.md` to read a Python Bundle 2.0.
3. Run `docvortex bundle report.docx --legacy-bundle -o for-python.bundle` to send a new result to an older reader. The default uses 2.1 for duplicate images. It stores the image once and records aliases. Python 0.11.x expects 2.0.
4. If only a 2.1 Bundle remains, use the Rust SDK to load it and save a separate 2.0 copy. Check the copy with your older application before removing any newer tooling.

```rust
let restored = docvortex::load_bundle("analysis")?;
docvortex::bundle::save_bundle_v2_0(&restored, "for-python.bundle", false)?;
```

Keep both versions in separate directories. Remove any stale `DOCVORTEX_RUNTIME_DIR` setting when switching. Reverting the application does not convert saved 2.1 data.

## Export differences

The Rust implementation uses v0.11.2 as its differential baseline and incorporates the table boundary, WebP export and MTEF v3 corrections through v0.11.5. A generated EPUB identifier may change with the producer version. Compare rendered pages and content for binary exports. Ordinary lossy RGB WebP images are encoded as JPEG at quality 92 with 4:4:4 sampling in PDF, EPUB, DOCX and LaTeX. This is a lossy step. Original Bundle assets remain available. Transparent, lossless and extended WebP use PNG for those exports.

[中文使用说明](../README_zh-CN.md) · [0.11.5 Python 文档](https://github.com/myhloli/DocVortex/blob/v0.11.5/README_zh-CN.md)
