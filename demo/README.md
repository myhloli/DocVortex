# Native document examples

Install DocVortex, then run from the repository root:

```bash
python -m pip install "docvortex>=0.12,<0.13"
python demo/demo.py --page-range 1 --output-dir output/demo
python demo/demo.py demo/ms_office_docs/docx_01.docx --output-dir output/office
python demo/demo.py demo/open_office_docs/docx_01.odt --output-dir output/open-office
python demo/demo.py demo/ebook/epub_01.epub --output-dir output/ebook
python demo/demo.py demo/web_docs/html_01.html --output-dir output/web
python demo/demo.py demo/ofd/ofd_01.ofd --output-dir output/ofd
```

The example parses once, exports Markdown and saves a portable result bundle.
PDF input is expected to contain native text; DocVortex does not perform OCR.
`small_ocr.pdf` is retained for classification and low-level PDF regression tests.
Use `PDFDocument.classify()` explicitly when a caller needs to route scanned PDFs.

The samples are grouped in `pdfs/`, `ms_office_docs/`, `open_office_docs/`,
`ebook/`, `web_docs/` and `ofd/`. The complete sample corpus, native regression
manifests and benchmark are available in this repository. Historical sample
provenance is recorded in the [archived sample history](https://github.com/myhloli/DocVortex/blob/2f5aa313dac0930162176540161f55839a592ba8/docs/COMPATIBILITY.md#source-and-sample-history).

Check the [regression guide](../tests/benchmarks/README.md) to replay the samples,
measure parse and export times, or verify the saved results. Download the repository
to get the examples and fixtures. The runtime wheel contains only the installed package.
