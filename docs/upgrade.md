# Upgrading to DocVortex 0.12

Use the CLI to convert files locally or the Rust SDK to integrate parsing into your own process. The 0.12 line starts on Apple Silicon with macOS 14 or later. The release contains a complete offline CLI and an SDK that also includes the CLI. Choose one archive and use the matching checksum file. BUILD.json identifies the source, runtime and dependency versions. The binaries are ad hoc signed, without Apple notarization. Follow your Mac’s software approval policy.

## Existing Python deployments

The [Python SDK and CLI](https://github.com/myhloli/DocVortex/tree/v0.11.5) remain available. Use `python -m pip install "docvortex==0.11.5"` in an isolated environment to reproduce that version. Keep MinerU’s supported dependency range. There is no new wheel, Python compatibility layer or crates.io package in this release. The [interface map](../migration/api-matrix.json) helps port applications to Rust.

## Exchange and rollback

1. Save the original inputs and Bundles. Use a fresh destination for each new export.
2. Run `docvortex-rs export old.bundle --format markdown -o out/report.md` to read a Python Bundle 2.0.
3. Run `docvortex-rs bundle report.docx --legacy-bundle -o for-python.bundle` to send a new result to Python. The default uses 2.1 for duplicate images. It stores the image once and records aliases. Python 0.11.x expects 2.0.
4. If only a 2.1 Bundle remains, use the Rust SDK to load it and save a separate 2.0 copy. Check the copy with your older application before removing any newer tooling.

```rust
let restored = docvortex::load_bundle("analysis")?;
docvortex::bundle::save_bundle_v2_0(&restored, "for-python.bundle", false)?;
```

Keep both versions in separate directories. Remove any stale `DOCVORTEX_RUNTIME_DIR` setting when switching. The Python CLI is `docvortex`. The Rust CLI is `docvortex-rs`. Reverting the application does not convert saved 2.1 data.

## Export differences

The Rust implementation uses v0.11.2 as its differential baseline and incorporates the table boundary, WebP export and MTEF v3 corrections through v0.11.5. A generated EPUB identifier may change with the producer version. Compare rendered pages and content for binary exports. Ordinary lossy RGB WebP images are encoded as JPEG at quality 92 with 4:4:4 sampling in PDF, EPUB, DOCX and LaTeX. This is a lossy step. Original Bundle assets remain available. Transparent, lossless and extended WebP use PNG for those exports.

[中文使用说明](../README_zh-CN.md) · [0.11.5 Python 文档](https://github.com/myhloli/DocVortex/blob/v0.11.5/README_zh-CN.md)
