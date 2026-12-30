# DocVortex usage guide

[English README](../README.md) · [中文 README](../README_zh-CN.md)

Use the complete pipeline for everyday conversion, or compose its stages when
you need access to intermediate results. All examples use the public Python SDK.
Install with `pip install docvortex` and replace `report.pdf` with a local text PDF.
Each example can be run independently in a fresh output directory.

## Global CLI log level

The root-level `--log-level` option controls loguru output for CLI commands.
It defaults to `info`, supports `trace`, `debug`, `info`, `warning`, `error` and
`critical`, and must be placed before the subcommand:

```bash
docvortex --log-level debug convert report.pdf --format markdown --output output/report.md
```

`DOCVORTEX_LOG_LEVEL` provides the same setting through an environment variable.
An explicit `--log-level` value takes precedence. SDK imports do not change the
host application's existing loguru sinks.

## Stage APIs

The pipeline has three stages:

```text
Source → analyze → AnalysisResult → postprocess → DocumentResult → render → RenderArtifact
```

```python
from docvortex.api import analyze, postprocess, render

analysis = analyze("report.pdf", page_range="1-5")
result = postprocess(analysis)
artifact = render(result.middle_json, "docx", assets=result.assets)
artifact.write("output/report.docx")
```

| Stage | Result | Purpose |
| --- | --- | --- |
| `analyze(source)` | `AnalysisResult` | Read native document content into `model_json`; report when PDF OCR requires MinerU |
| `postprocess(analysis)` | `DocumentResult` | Build `middle_json` and materialize assets |
| `render(middle_json, format, assets=...)` | `RenderArtifact` | Encode an output without writing files |
| `artifact.write(path)` | `ExportResult` | Write the main file and required sidecar assets |

`docvortex.parse()` combines analysis and postprocessing.
`docvortex.convert()` also renders and writes one output.
`DocumentResult.export()` renders and writes from an existing result.

The stage functions live in `docvortex.api`. Root-level aliases include
`docvortex.analyze`, `docvortex.postprocess_document` and `docvortex.render_artifact`.
The `docvortex.render` package provides lower-level renderers whose return values
can be strings, bytes, dictionaries or lists, rather than `RenderArtifact` objects.

## WPS Office input

Pass a modern WPS Office file directly to `docvortex.parse("budget.et")`. For
bytes, you can also give an input hint such as `file_suffix="et"`. The engine
checks the main OLE stream or OOXML part before selecting an Office reader.
Both JSON stages and `extract_metadata()` report the underlying format.

| Input | OLE main stream | `metadata.file_suffix` for binary / OOXML |
| --- | --- | --- |
| WPS Writer (`.wps`) | `WordDocument` | `doc` / `docx` |
| WPS Spreadsheets (`.et`) | `Workbook` or `Book` | `xls` / `xlsx` |
| WPS Presentation (`.dps`) | `PowerPoint Document` | `ppt` / `pptx` |

Use unencrypted files. Older proprietary formats and mismatched containers
are unsupported. The Office readers handle ordinary text, tables, saved cell
values, slides and pictures. WPS-specific objects can be missing or appear as
preview images. Pictures containing text remain images. These extensions are
input-only.

## DOCX footnotes

DOCX parsing turns ordinary footnote references into numbered superscript links
such as `[1]`. Each link points to a `page_footnote` at the end of the logical
page containing the reference. Ordinary footnotes appear before comments on
the same page. Notes retain visible text and paragraph breaks.

The footnote number links back to the paragraph or heading when it has a usable
anchor. References in list items and table cells link only to the note. Numbers
follow reading order across the document, including tables. Custom number
formats and page-level restarts are not reproduced.

## Word comments and tracked changes

DOC and DOCX parsing keeps the final text of tracked edits. By default, a
comment in the document body adds a superscript link such as `[C1]` at the
reference and a `page_footnote` at the end of that logical page. Comment numbers
run through the document independently of ordinary footnotes.

**Exports include comment text and author names, even for resolved comments.**
Replies with a known parent appear on separate lines in the same note. Review
these notes before sharing an export. Comment timestamps, status, drawings and
attachments are omitted.

The note number links back to the paragraph or heading when it has a usable
anchor. References in list items and table cells link to the note in one
direction. Table of contents entries keep their chapter links and omit
comments attached to the entries themselves. DOCX exports use linked notes and do
not recreate editable Word comments.

## PDF page selection and ownership

`parse()` and `analyze()` accept a filesystem path, document bytes or a
caller-owned `PDFDocument`. For byte input, use `file_suffix` when you need to
explicitly identify the format, such as `file_suffix="docx"`.

PDF selection uses **one-based** page numbers:

| Selection | Meaning |
| --- | --- |
| `1-5` | Pages 1 through 5, inclusive |
| `1,3,5` | Selected individual pages |
| `r1` | The last page |
| `r3-r1` | The last three pages |
| `all` or omitted | Every page |

Selections are sorted and deduplicated; out-of-bounds pages are omitted.
Reversed ranges and negative page numbers are invalid.
Page selection applies only to PDF input; other native formats are parsed whole.

```bash
docvortex convert report.pdf --pages 1-5 --format markdown --output output/pages.md
```

A caller-owned document stays open after parsing:

```python
import docvortex
from docvortex.document.pdf import PDFDocument

with PDFDocument("report.pdf") as document:
    result = docvortex.parse(document, page_range="r1")
    print(document.page_count)

result.export("output/last-page.md", output_format="markdown")
```

The result owns the data needed for later exports, so it can outlive the open
document and the original source file.

## PDF output layout

PDF output defaults to `PdfLayout.AUTO`. Newly parsed PDF sources preserve their
page dimensions, page boundaries, headers, footers, and block positions. Text is
selectable and reflows inside each source block; original fonts and line breaks
are approximate. Tables prefer parsed HTML with selectable text and vector borders;
charts retain region images, and equations prefer vector rendering. Content absent
from the parsed result cannot be restored.

Original-layout tables use content-based column widths and compact cell padding.
They first fit their source box, then may use safe space in the same column while
preserving page margins and a 2 pt gap from other blocks. Existing spanning tables
retain their span. Rotation is restored after layout in upright coordinates;
tables do not move to another page. Captions and notes remain separate when their
own coordinates are available, or share the parent box when child coordinates
are missing. If 6 pt text still cannot fit, the table is scaled further and
`pdf_layout_small_text` is reported. Small text alone never triggers an image
fallback. Missing, invalid, or unrenderable HTML falls back to the region image,
then text or a placeholder, with `pdf_table_fallback` and `pdf_table_source`
diagnostics. `pdf_table_layout` records the source, rotation, effective font size,
and original/drawing bounds. Reflow table layout is unchanged.

```python
import docvortex
from docvortex.render import PdfLayout, PdfRenderOptions

result = docvortex.parse("report.pdf")
artifact = docvortex.render_artifact(
    result.middle_json, "pdf", assets=result.assets,
    options=PdfRenderOptions(layout=PdfLayout.ORIGINAL),
)
print(artifact.diagnostics)
artifact.write("output/report.pdf")

# Keep the existing A4 semantic reflow explicitly.
result.export("output/reflow.pdf", output_format="pdf",
              options=PdfRenderOptions(layout=PdfLayout.REFLOW))
```

```bash
docvortex convert report.pdf --format pdf --pdf-layout original --output output/report.pdf
```

`AUTO` falls back to reflow for older PDF results without complete page geometry,
with a `pdf_layout_reflow_fallback` diagnostic. `ORIGINAL` rejects incomplete
geometry and non-PDF sources. OFD and Office sources continue to reflow under
`AUTO`; original layout currently supports PDF sources only. The lower-level
`render_pdf()` accepts the same `layout` enum and returns bytes; its diagnostics
are logged. The CLI reports diagnostics through the same logs.

Result bundles retain the geometry extension and assets, so rendering does not
reopen the source document. Body text and visual blocks fit independently inside
their source boxes; `continues_prev` does not move text between original boxes.
Pages and blank pages remain. Missing child coordinates use approximate layout
inside the parent box. Reflow retains its existing paragraph merging and styles.

Both PDF layouts use CJK line breaking for paragraphs containing Chinese,
Japanese or Korean text, including mixed-language annotations and table cells.
This avoids moving an entire space-delimited Chinese phrase to the next line.
Pure Latin text and literal code/algorithm blocks retain their existing wrapping;
no layout-only characters or hyphens are added to the source text.

Original-layout titles use the actual fitted body font as a reference. A chapter
title first looks for following same-page, same-column body text, then the nearest
body in that column, then the exported body's median size (10.5 pt if none exists).
The common target for each title type/level is the median reference size plus 2 pt,
rounded up to 0.1 pt; larger local body text raises only that title's target.
Document titles target 2 pt above the largest chapter target, or body plus 4 pt
without chapters, with the same local hierarchy protection. Original style sizes
are not hard caps, and a coverage percentage no longer reduces a whole group.

A title that fits its original box stays there. Otherwise it can borrow empty
space above, below and to the right within its column, keeping its left edge.
Column width comes from the matched body; without reliable evidence the original
width is retained. Original spanning titles retain their span. Other original
boxes remain occupied, with a 2 pt clearance and page boundaries enforced;
adjacent titles divide their gap at its midpoint. The original top edge is
preferred, shifting upward when needed. Only a title that cannot fit its safe
area shrinks, in 0.1 pt steps before the existing below-6-pt fallback. Script and
inline-formula ink extents are included in title measurement. Index references
and approximate parent groups do not participate; body text, captions and code
retain their original independent fitting results. Structured tables are placed
after titles and equations, respecting their final drawing bounds.

`pdf_title_layout_expanded` identifies expanded title areas.
`pdf_layout_font_exception` records local-body increases or insufficient-space
reductions, including reference/target/final sizes and original/drawing bounds.
`pdf_title_geometry_conflict` reports existing source overlaps, where the title
stays within its original occupancy. `pdf_title_clearance_unavailable` reports
source spacing too tight to provide a safe expansion. Only exported pages
contribute; the input schema and assets are not modified.
Text is fitted down to 6 pt, then proportionally scaled further if necessary;
`pdf_layout_scaled` and `pdf_layout_small_text` diagnostics identify these cases.
Individual rotated text, vertical writing, and character-level reconstruction
are outside this first version.

PDF text wrapping uses the existing ReportLab behavior. Code blocks retain their
literal text. Since 0.4.2, native PDF display equations
have empty `content` and retain their region images (including detected numbers),
so all renderers use the existing image fallback. Inline equations are unchanged.
Old results and caches are not rewritten; reparse to obtain the new output.

## Tagged PDF and PDF/UA native parsing

`analyze()`, `parse()`, `convert()` and `PdfModel.predict()` accept
`pdf_structure="auto"` (default) or `"off"`. Automatic parsing uses the PDF's
structure tree for supported semantics and reading order, with geometric Flash
analysis for uncovered or rejected content. The same path accepts ordinary
Tagged PDF files and PDFs declaring PDF/UA.

When the tree places a figure after text printed below its numbered caption,
Flash checks the page's XY-Cut++ order. It adopts that order if the caption
uniquely identifies the figure and the other body blocks retain their relative
order. Matching consecutive folios on adjacent pages can establish where a
misplaced page number belongs.
On a single-column page, an early footer can also make geometric text enter
the middle of the wrong section. Flash can restore the printed order when the
folio is confirmed across pages and the tagged paragraphs and geometric
paragraphs each keep their own internal order.

```python
import docvortex

result = docvortex.parse("accessible.pdf", pdf_structure="auto", page_range="1-3")
geometry_result = docvortex.parse("accessible.pdf", pdf_structure="off")
```

```bash
docvortex convert accessible.pdf -o output/accessible.md --pdf-structure auto
```

The native path covers paragraphs, headings, nested lists, table cells and spans,
figures, captions, links and formulas. `Title` uses `doc_title`, while `Hn` uses
`paragraph_title` at `min(n + 1, 6)`. MathML and explicit TeX annotations use the
existing formula representation. Graphical formulas can use region images.

The versioned `docvortex_pdf_structure` document extension retains source roles,
heading levels, language, alternate text, attributes and final block paths, and
records `order_repairs` entries (`page_idx`, `action`) when deterministic
reading-order repairs or non-PDF/UA single-page geometric fallbacks are applied.
Diagnostics report rejected references, table spans and reading-order conflicts.
Page selection reads structure from the original document and preserves original
page identities. Result bundles carry the semantic output, extension and assets.

`pdf_structure="off"` selects geometric parsing. An explicit `off` value on a
non-PDF input reports `pdf_structure_invalid`. Code blocks on the structure path
use declared language information or `txt`.

For numbered algorithms recovered from a table candidate, Flash uses printed
line numbers and glyph baselines to preserve statement boundaries, indentation
and attached subscripts. For supported embedded Type 1 and Type 1C symbol
fonts that lack a ToUnicode map, Flash can recover single characters from the
actual font resource, character code and glyph name.

A page-sized Form whose visible members are all confirmed discarded watermark
rasters is excluded from figure detection. Independently drawn content such as
QR codes can still be delivered as separate images, and a ruled table drawn
entirely with outlines can retain its own cropped image.

## PDF classification and OCR requirements

`analyze()`, `parse()` and `convert()` accept `parse_mode="auto"` (default),
`"txt"` or `"ocr"`. Auto mode first accepts sufficient native structure evidence.
Otherwise, it classifies the selected pages as a whole after `page_range` has
been applied. A `txt` classification uses native parsing; an
`ocr` classification raises `DocumentError` with code `pdf_ocr_unsupported`.
Forced text mode skips classification. The `ocr` value is retained for
compatibility and immediately raises the same error for PDF input, without
classification or analysis. Non-PDF input accepts only the default auto mode;
invalid modes retain the `parse_mode_invalid` error.

DocVortex does not download models or perform PDF OCR. The error asks you to
download and install [MinerU](https://github.com/opendatalab/MinerU) and includes
that project URL. DocVortex does not install or invoke MinerU automatically,
and existing model caches are left untouched.

If a mixed PDF is classified as `txt` but contains scanned pages, native parsing
continues for the whole selection. Auto mode does not classify or switch backends
per page. Use MinerU when those pages need OCR.

```bash
docvortex convert report.pdf -o output/report.md --pages 1-3
docvortex convert report.pdf -o output/native.md --parse-mode txt
```

```python
import docvortex
from docvortex.errors import DocumentError

try:
    result = docvortex.parse("scan.pdf", keep_model_json=True)
except DocumentError as error:
    if error.code != "pdf_ocr_unsupported":
        raise
    print(error)  # Includes the MinerU download link.
else:
    result.export("output/scan.md")
native = docvortex.parse("report.pdf", parse_mode="txt")
```

The CLI prints the same message and exits with a nonzero status for OCR requests.
No conversion output is written, even with `--overwrite`.

Classification remains separately available without inference or networking:

```bash
docvortex classify report.pdf
```

The command returns `txt` or `ocr`. A caller can also inspect the classification:

```python
import docvortex
from docvortex.document.pdf import PDFDocument

with PDFDocument("report.pdf") as document:
    if document.classify() == "ocr":
        print("Please download and install MinerU: https://github.com/opendatalab/MinerU")
    else:
        result = docvortex.parse(document, parse_mode="txt")
        result.export("output/result.md", output_format="markdown")
```

Classification and metadata extraction do not start inference. The low-level
`docvortex.analyzers.native.PdfModel.predict()` continues to perform only native
text analysis, preserving explicit callers such as MinerU. Shared helpers that
process supplied OCR results, such as table text projection, remain available
and do not perform inference.

To inspect native Flash PDF layout quality, call
`model.predict(document, collect_layout_diagnostics=True)`. After prediction,
`model.layout_page_confidences` contains one float per returned page in physical
page order, and `model.layout_page_assessments` exposes the corresponding
`PageLayoutAssessment` entries (`confidence`, `risk_points`, `domain_points`,
`primary_domain`, and human-readable `reasons`). The heuristic confidence ranges
from 0 to 1. A page with no scored conflicts receives 1.0. Callers choose how to
use these scores.

To score an alternative layout for one page, pass its raw model blocks to
`docvortex.analyzers.pdf.assess_layout_page(blocks)`. Use the same normalized
page coordinates as `PdfModel.predict()`. The function returns a
`PageLayoutAssessment` from the block contents and geometry. It works after the
PDF has closed. Native prediction can also use source evidence such as vector
drawings and text ownership diagnostics.

The scorer groups evidence into four orthogonal risk domains—`container_integrity`,
`fragmentation`, `spatial_collision`, and `grouping_and_order`. Within each domain,
only the strongest penalty applies; across domains, active penalties combine via
Noisy-OR (`1 - prod(1 - p_d / 100)`) rounded to integer risk points.

Grouping checks (`grouping_and_order`) inspect whether a tagged paragraph flattened
distinct printed bullet items, whether program lines have become headings with
detached closing braces, and whether rows of aligned labels and values remain
outside a table next to its caption (up to 0.30). If a distant numbered footnote
interrupts two parts of the same printed line and source paragraph, the
reading-order penalty is 0.03 per interruption, up to 0.09.

Spatial collisions (`spatial_collision`) combine nested-block intrusion and
stratified cross-role overlap between independent top-level regions (capped at
0.60):
- Nested blocks inside a multi-line body paragraph score 0.15 per nested equation
  or large inset (`>= 10%` of parent area) and 0.08 per smaller inset.
- Top-level cross-role overlaps are weighted by conflict severity and pair count:
  severe `image`/`table` overlap (`>= 45%` of the smaller box) scores 0.25,
  while `equation_text`, `image_text`, `title_text`, and `text_in_text` scale
  with overlap fraction and repeated pairs (combining across overlap kinds via
  Noisy-OR). Captions attached to their figures, near-full-page backgrounds, and
  text placed entirely on an image with no projected text are excluded.

Structural fragmentation (`fragmentation`) and container checks
(`container_integrity`) cover fragmented prose (0.03 per qualifying cut, up to
0.60), overlapping or split display equations (0.60), table/grid fragmentation,
aligned colored symbol matrices leaving uncovered rows (0.60), missing vector
charts, large images absorbing a ruled table alongside independent prose, and
high-precision layout diagnostics collected during the native pass
(`TEXT_OWNERSHIP` at 0.60, `VISUAL_ROLE_CONFLICT` at 0.40, and major uncovered
visual omissions `>= 15%` of page area up to `85%`, with native tables accepted
as covering vector groups, at 0.40). `READING_BOUNDARY` remains diagnostic-only.
Scores are heuristic and depend on the evidence available for that page.

## Page images and embedded assets

Render a whole PDF page or crop a region to an encoded image:

```python
from pathlib import Path

from docvortex.document.pdf import PDFDocument

with PDFDocument("report.pdf") as document:
    image = document.render_image(0, bbox=(0.1, 0.2, 0.8, 0.7), image_format="png")

Path("output").mkdir(parents=True, exist_ok=True)
Path("output/crop.png").write_bytes(image.data)
print(image.width, image.height, image.mime_type, image.extension)
```

- Page indices are **zero-based**, unlike `page_range` selections.
- `bbox` uses normalized coordinates `(left, top, right, bottom)`; omit it for the whole page.
- Supported encodings are `jpeg` (default), `png` and `webp`. Crops are encoded directly to the requested format.
- The returned `ImageArtifact` is immutable and remains usable after the document closes. `crop_image()` returns JPEG bytes.

`PDFDocument.from_image()` can wrap an image as a PDF document for low-level
document operations. It does not add a text layer or perform OCR. Use MinerU
to recognize text in scanned pages or images.

The adaptive page rasterizer used by `load_images_from_pdf_bytes_range()` and
visual asset crops normally increases the resolution up to 320 DPI. At the
default 200 DPI base, it can go higher to bring the long edge of a very small
page to 1600 pixels when visible vector content or a sufficiently detailed
full-page image supports it. The rasterizer inspects up to 256 objects. If it
can inspect the entire page, a single opaque image covering the page limits
the extra enlargement to its resolution, regardless of text drawing order.
On more complex pages, the result can depend on which objects appear first.
Larger output keeps its resolution.
Explicit `PDFDocument.render_page(scale=...)` calls keep their requested scale
subject to the existing size limit.

The rasterizer no longer reads `DOCVORTEX_PDF_MAX_UPSCALE_DPI`. Pass
`max_upscale_dpi=320` to the low-level page loader to retain the previous cap,
or `auto_upscale=False` to turn off automatic enlargement. The base DPI and
automatic enlargement settings still use `DOCVORTEX_PDF_RENDER_DPI` and
`DOCVORTEX_PDF_AUTO_UPSCALE`.

Use `docvortex.assets` to validate embedded images or transcode image bytes:

```python
import base64

from docvortex.assets import parse_image_data_uri_strict, transcode_image
from docvortex.document.pdf import PDFDocument

with PDFDocument("report.pdf") as document:
    image = document.render_image(0, image_format="png")

uri = "data:image/png;base64," + base64.b64encode(image.data).decode("ascii")
data, extension = parse_image_data_uri_strict(uri)
webp = transcode_image(data, image_format="webp")
print(extension, webp.mime_type, webp.width, webp.height)
```

`parse_image_data_uri_strict()` returns validated `(data, extension)`;
`transcode_image()` returns an `ImageArtifact`. Neither function fetches URLs or
resolves filesystem paths. Transcoding does not provide SVG rasterization.

For tree traversal, `docvortex.content.tree.iter_image_payloads(block)` yields
the current node if it carries an image, followed by its descendants in depth-first
order. It does not modify the document tree.

## Portable Bundles

A Bundle is a directory containing document JSON and the image assets needed for
later exports. The `.bundle` suffix in examples is a naming convention.

```python
import docvortex

result = docvortex.parse("report.pdf", keep_model_json=True)
result.save_bundle("output/report.bundle")

restored = docvortex.load_bundle("output/report.bundle")
restored.export("output/report.pdf", output_format="pdf")
```

| Bundle entry | Contents |
| --- | --- |
| `manifest.json` | Bundle metadata and asset hashes |
| `middle.json` | The processed document representation |
| `model.json` | Analysis data, included when retained with `keep_model_json=True` |
| Image assets | Materialized image bytes referenced by the document |

Loading verifies asset hashes. The restored result does not need the source
document or the process that parsed it. Missing external assets must be supplied
before saving a portable Bundle.

### Assets and file replacement

Pass `assets=result.assets` when rendering `result.middle_json` directly.
`DocumentResult.export()` supplies its assets automatically. File-based outputs
write any required sidecar assets; DOCX, EPUB and PDF package their assets inside
the main output.

PDF visual crops use lossy WebP by default (`quality=90`, `method=0`). To keep
image-heavy documents small, DOCX, PDF, EPUB and LaTeX exports convert simple
lossy RGB WebP images to JPEG (quality 92, 4:4:4). This adds a lossy encoding
step without changing pixel dimensions. Lossless, transparent and extended
WebP images use PNG. The original WebP assets remain available for other formats.

LaTeX export updates the image paths in the TeX source, including images inside
tables. Use `result.export("output/report.tex", output_format="latex")` to write
the source and images together.

Existing files with identical bytes are reused. Replacing a file with different
content requires an explicit opt-in:

- Python: set `overwrite=True` on `convert()`, `export()`, `save_bundle()` or `RenderArtifact.write()`.
- CLI: add `--overwrite` to `docvortex convert`.

These protections apply to DocVortex export operations. Direct filesystem writes,
such as `Path.write_bytes()` in the crop example, follow normal Python behavior
and replace an existing file.

## Prepare a long image as a multipage PDF

The image preparation API can split a vertical screenshot into equal-width PDF
pages or a wide foldout into equal-height panels. The default encoding retains the normalized source pixels and uses
the target height-to-width ratio as a preference. Regions that cannot be split
under the safety checks remain taller pages and are listed in the plan diagnostics.

```python
from pathlib import Path
from docvortex.document.image_pagination import ImagePaginationOptions, prepare_image_pdf

prepared = prepare_image_pdf(
    Path("article.png").read_bytes(),
    pagination=ImagePaginationOptions(),
)
Path("article.pages.pdf").write_bytes(prepared.pdf_bytes)
Path("article.pagination.json").write_text(prepared.plan.to_json(), encoding="utf-8")
print(prepared.plan.status, prepared.plan.page_count)
```

This operation prepares images for an OCR-capable downstream application; it does
not run OCR. Keep the generated PDF with its plan so that later page and block
lookups use the same page boundaries. Generated page numbers refer to the new PDF.

Vertical pagination considers an upright image only when its height-to-width
ratio exceeds `1.5 × target_aspect_ratio` (about 2.12 by default). Ordinary
portrait pages stay intact at higher resolutions. For long images,
`max_page_height_px` sets the preferred upper bound for slices (default 3400
pixels). Set it to `None` to remove the pixel cap.
A `soft_split_in_tall_block` diagnostic identifies a selected
low-texture interior band in an oversized region.

For a wide image at least 300 pixels high and at least 1.8 times as wide as it
is high, automatic mode also checks for a row of three or more portrait panels.
It looks for repeating solid or dashed separators or color boundaries with
clear margins. Whitespace alone cannot trigger a split. A single separator,
irregular spacing or artwork crossing the margins can leave the image on one page.
Check the resulting PDF for shared illustrations and reading order.

Foldouts use plan schema 2 with `axis="x"`. Cuts run left to right from zero
to the normalized image width. The `source_rects` property provides each panel's
half-open source rectangle. Vertical plans keep their schema 1 representation
with implicit `axis="y"`. Replaying the plan preserves the original decision.
The long-page PDF adapter leaves generated foldout panels intact.

The default source budget is 320 million pixels. In automatic mode, the streaming
decoder processes upright, single-frame, non-interlaced 8-bit portrait PNGs above
50 million pixels and up to 8192 pixels wide. Long images use overlapping bands.
Ordinary portraits stream into one lossless PDF page. Explicit JPEG output for
these single pages still requires full decoding within the 80-million-pixel
in-memory limit. Replay uses the saved
cuts and checks the normalized pixel digest.

With `mode="auto"` and `encoding="auto"`, a single-frame baseline JPEG above
80 million pixels must still fit the source budget. The decoder uses the highest
resolution that fits the in-memory limit, at 1/2, 1/4 or 1/8 of each dimension.
This can reduce fine detail. The `jpeg_draft` diagnostic marks these plans.
The upright original aspect ratio determines which layout checks apply.
Page sizes and slice coordinates use the decoded dimensions. Replay preserves
that resolution. Progressive JPEGs and explicit encodings keep the full-resolution limit.

For a compatible, unrotated RGB baseline JPEG that needs neither downsampling
nor pagination, `encoding="auto"` embeds the original stream. Other inputs use lossless Flate RGB.
Use `encoding="lossless"` to require Flate or `encoding="jpeg"` for lossy JPEG slices
at quality 95 with full chroma resolution. The plan records the encoding used for replay.

`ImagePaginationOptions(mode="none")` keeps one page using the selected encoding.
Omitting `pagination` preserves the legacy single-page encoding.
`PDFDocument.from_image(data, pagination=ImagePaginationOptions())` uses the same
preparation logic. The `dpi` option controls the physical size of each page.
`render_scale` and `render_max_edge` control rendering.

Check `prepared.plan.status` and its diagnostics: `no_safe_partition` is a retained
single page, not successful long-image pagination. Exceeding an explicit resource
budget raises `ImagePaginationLimitError`. The original source is not overwritten;
the direct `Path` writes in this example follow normal filesystem replacement rules.

Oversized ruled tables may split at verified complete row boundaries. A
`table_row_boundary` diagnostic records the original horizontal rule range; its
pixels belong entirely to the next page. Headers and borders are not duplicated.
Broken or ambiguous grids may still remain on a tall page, and downstream table
continuation needs separate validation.

The image planner also applies a limited preference to keep two or three aligned
lines of accent-colored heading text with the following body line. This does not
relax picture or pixel-boundary protection. It is not a general semantic layout
classifier: continuous columns, image captions and complex infographic panels
still need separate quality review.

For a PDF that wraps one full-page image, use the separate, explicit adapter:

```python
from docvortex.document.image_pagination import prepare_single_image_pdf

adapted = prepare_single_image_pdf(
    Path("scan.pdf").read_bytes(),
    pagination=ImagePaginationOptions(),
)
if adapted.status == "prepared":
    Path("scan.pages.pdf").write_bytes(adapted.pdf_bytes)
    print(adapted.source_pdf_sha256, adapted.source_image_sha256)
else:
    print(adapted.reason)  # pdf_bytes still contains the original PDF
```

The adapter accepts one image covering the entire MediaBox, including an offset
origin and page rotations of 90, 180 or 270 degrees. It applies the page rotation
to the extracted pixels before planning. RGB/gray JPEG and Flate streams are
supported, including 8-bit PNG predictors 10 through 15. A single filter name
takes a parameter dictionary. A one-element filter array takes a matching
parameter array. Graphics states must
preserve the opaque image appearance. RGB ICC profiles require matching image
and PDF color interpretation and Perceptual rendering intent. Partial crops,
masks, additional drawings and unsupported states return `not_applicable`.
The adapter also returns `not_applicable` for embedded images above 80 million
pixels that fit the configured source budget. Images exceeding the configured
source budget raise `ImagePaginationLimitError`.
Malformed streams and exhausted budgets raise errors.

Explicit lossless preparation retains valid RGB ICC profiles and records their
identity in the plan. The source PDF identity and image-to-page matrix remain
separate from the extracted image's plan and generated page numbers.

To rebuild a lossless result from an archived plan, load it with
`ImagePaginationPlan.from_dict(...)` and call
`replay_image_pdf(original_image_bytes, plan=saved_plan)`. This checks the original
bytes, normalized pixels and recorded color profile, then uses the saved cuts
without invoking the current planner. For adapted PDFs, archive
`adapted.source_image_bytes` too, or retain the generated PDF directly.

## Paginate long pages within a PDF

After document preflight, `prepare_long_page_pdf` checks the visible aspect
ratio of each source page.
A page is eligible when its height exceeds `1.5 * target_aspect_ratio * width`.
In `auto` and `vector` modes, an ordinary-aspect page can also qualify if it
contains a single letterboxed image. The upright image must be at least 400
pixels wide and exceed the same height-to-width threshold. When extraction
succeeds and the image can be split, `extract_image` paginates that image.
Other ordinary pages pass through in their original order. If no page qualifies,
the adapter returns the original bytes with `reason="not_long"`.

```python
from pathlib import Path
from docvortex.document.image_pagination import ImagePaginationOptions
from docvortex.document.pdf_pagination import prepare_long_page_pdf

prepared = prepare_long_page_pdf(
    Path("article.pdf").read_bytes(),
    pagination=ImagePaginationOptions(),
)
if prepared.status == "prepared":
    Path("article.pages.pdf").write_bytes(prepared.pdf_bytes)
    for page in prepared.page_mappings:
        print(page.output_page_index, page.source_page_index, page.source_y_range_pt, page.strategy)
else:
    print(prepared.reason)
```

| Strategy | Output |
| --- | --- |
| `extract_image` | The adapter paginates the upright pixels of a full-page or eligible letterboxed image at the configured DPI. |
| `vector_split` | Each slice retains its own native text and intersecting paths and images. Slices share the source fonts and image resources. |
| `render_page` | PDFium renders bounded strips including visible annotations, up to the configured DPI and `render_max_width` (default 1440). Text on these pages requires OCR. |
| `passthrough` | The source page is copied into the combined document. |

The default `native_strategy="auto"` tries image extraction first, then vector
slicing. It first checks for original page boundaries in stitched Forms. When
those boundaries are unavailable or fail verification, it plans vector cuts
on an RGB analysis image up to 768 pixels wide.
Native character and local graphic bounds protect cuts. Larger headings can bind
to the next line in the same column. A text-enclosing background can span a cut.

The vector path checks the size of each output page, compares character identity,
multiplicity and position against the original, and renders the final slice.
Text inside a Form XObject that crosses a cut, unsupported drawing operations,
annotation appearances or a failed vector check can trigger striped rendering.
`vector_fallback_reason` records the cause. Vector slices carry drawing content.
Archive the source PDF to retain its
links, structure tree and document-level navigation.

Use `native_strategy="raster"` to render directly after checking content stream
counts and byte limits.
Use `native_strategy="vector"` to require extraction or verified vectors.
If a long page requires raster fallback in strict mode, the whole input is
returned with `reason="vector_split_unsupported"`. The adapter also returns the
original bytes for encrypted PDFs, documents with a non-null `/AcroForm` or
`/Perms` catalog entry, and documents with a long page whose `/UserUnit` differs
from 1. For documents with `/OCProperties`, simple all-ON default layers allow
vector splitting. Complex layer configurations require `render_page` in `auto`
mode and return the original bytes in `vector` mode. Resource exhaustion raises
`ImagePaginationLimitError`.

`page_mappings` uses zero-based page and slice indices and half-open y intervals
in points measured down from the visible top of the original page. The overall
strategy is `mixed` when split pages use different strategies. For multipage
inputs use the mapping and `output_page_count`. For single-page inputs, `plan`
records the cuts in analysis pixels. Image extraction and whole-page rendering
expose `source_image_bytes` for `replay_image_pdf`. When the full-resolution
bitmap exceeds the lower of `max_source_pixels` and 80 million pixels, DocVortex
plans at up to 768 pixels wide and renders each slice at the output resolution. For these slices and for vector
output, archive `pdf_bytes` and its mapping.

`PDFDocument(pdf_bytes, pagination=ImagePaginationOptions())` prepares the PDF
before exposing its page count, bytes and text. Read `document.pagination_result`
for the source mapping. Omitting `pagination` reads the source PDF directly.

## Apple iWork and LaTeX input

```python
from docvortex import parse

slides = parse("talk.key")
slides.export("output/talk.md")
paper = parse(rb"\section{Results} The score is $s=42$.", file_suffix="tex")
paper.export("output/paper.html", output_format="html")
```

Use the **Single File** option in Pages, Numbers or Keynote. DocVortex reads
unencrypted ZIP archives with a top-level `Index/Document.iwa`. Directory
packages, nested `Index.zip` archives and older XML/APXL files are outside
this reader's scope. The extension alone cannot identify an iWork document.

- Pages preserves text flow, explicit breaks and anchored objects. Page layouts
  use the positions of text boxes and graphics. Logical page boundaries may
  differ from the printed pages.
- Numbers emits one page per visible sheet. A sheet can hold multiple tables.
  Form views do not duplicate the underlying data. Numbers and dates use the
  stored values. Formulas are never recalculated. Custom display formats can
  differ from the source app.
- Keynote follows presentation order, skips hidden slides and places presenter
  notes in page footnotes. Review notes before sharing the result. Animated
  builds, transitions and playback are outside the static output.
- Embedded images are read from the package. Charts can supply a data table.
  Check `result.diagnostics` for missing media and unreadable older embedded
  tables. An unsupported spreadsheet storage format can prevent conversion.

For LaTeX, pass a UTF-8 `.tex` or `.latex` file up to 8 MiB. For a fragment
in memory use `file_suffix="tex"`. Each source becomes one logical page.
Structural commands, lists, math, code and simple tables are read directly.
DocVortex never runs TeX or loads external packages, documents, images or
bibliographies. It keeps unresolved references in place.
Complex tables and malformed input may be preserved as source with a diagnostic.
LaTeX export creates a new document from the parsed structure. It does not
restore the original preamble, packages or macro definitions.

### Portable LaTeX formulas

DocVortex rewrites supported math shorthand during parsing. Both Model and
Middle JSON contain the portable formula, so all exports can reuse it without
the original file. For example, a vector defined in the same file can render
in a viewer that has never seen its definition.

```python
from docvortex import parse

paper = parse(rb"\newcommand{\vx}{\mathrm{x}}$\vx_i$", file_suffix="tex")
assert paper.middle_json.pages[0].blocks[0].content[0].content == r"\mathrm{x}_i"
```

The parser uses only declarations visible before the formula. It can expand
top-level `\newcommand` and `\def` aliases, fixed arguments, an unambiguous
`\renewcommand` and named operators. A single letter, digit or Greek symbol
can serve as an argument where the command accepts one token. A command
inside a conditional branch is never assumed to be active.

An explicit `\usepackage` without options enables selected forms from
`bm`, `mathtools`, `physics`, `bbm` and `dsfont`. Examples include
`\bm\alpha`, `\coloneqq`, `\dv{f}{x}` and `\mathds{P}`. Double-struck
digits are kept as written because a viewer can display them as ordinary
digits. Missing definitions and ambiguous arguments leave the formula intact.
Rendering then depends on the target viewer.

For display math, DocVortex can remove a single outer `\label`, convert
`eqnarray` to a three-column array and center the lines of `multline` inside
one equation. Multiple labels in one display and dynamic tags stay in place.

All exports, including LaTeX, use the [formula stored in JSON](JSON_PROTOCOL.md#latex-formulas).
DocVortex does not save the previous formula or restore removed labels and
environments. Keep the source file if you need its original layout or
cross-references.

Check `paper.diagnostics` for `tex_math_recursive`, `tex_math_conflict`
and `tex_math_limit`. Each is reported at most once per document. An unknown
command alone does not trigger a warning. Metadata extraction still reads
the original title independently of the body.

## CSV and TSV delimiter selection

DocVortex detects the delimiter from complete records. For a `.tsv` path or
`file_suffix="tsv"`, tabs win when other delimiters are equally consistent.
An explicit Excel-style `sep=` line takes precedence over detection.

## Read metadata without parsing the body

```python
from docvortex import extract_metadata

inspection = extract_metadata("report.pdf")
print(inspection.metadata.document.title)
print(inspection.metadata.document.authors)
```

All supported input formats support metadata inspection. Available fields
depend on the source. Normal parsing also retains source properties in
`metadata.document`, including original PDF properties across page selections.
See the [metadata guide](METADATA.md) for fields and per-format coverage.

## Output semantics and integration

PDF export does not reproduce the original page drawing instructions. With the
[default `auto` layout](#pdf-output-layout), PDF sources with complete page
geometry use the original block layout. Other sources and older results without
that geometry use semantic reflow. In reflow, short paragraphs and short tables
with annotations stay together when possible. Longer content can paginate, tables
repeat existing headers, and images scale to fit while keeping short captions on the same page.

The output targets are Markdown, HTML, LaTeX, DOCX, EPUB, PDF and
`structured_content`. Input support for PPTX or XLSX does not imply support for
exporting those formats. MinerU-specific Content List outputs belong to MinerU;
see [rendering ownership](RENDER_OWNERSHIP.md).

DocVortex document JSON uses `docvortex.model` 2.0 or `docvortex.middle` 2.1,
with required `metadata.file_suffix` and
`metadata.producer`. Application-specific metadata belongs in `extensions`.
Read `result.middle_json.extensions.get("source_file_suffix")` for the
[original filename extension](JSON_PROTOCOL.md#original-file-extension), when known.
For example, `paper.latex` records `latex` there and `tex` in `metadata.file_suffix`.
For visual blocks, use `block.bbox` to locate the group including its captions
and notes. Use `block.body.bbox` to crop the original body. PDF and OFD
documents require both boxes, even for manually constructed groups.
See the [JSON protocol](JSON_PROTOCOL.md), [schema definitions](../schemas/)
and [HTML protocol](HTML_PROTOCOL.md).

For cross-package integrations, `docvortex.public_api.PUBLIC_API` lists supported
modules and symbols. Read the [public SDK and 0.4 migration guide](sdk-0.4.md)
before upgrading a host application that uses DocVortex internals or older imports.

From 0.5.16, `docvortex.analyzers.pdf.is_generated_cjk_space` exposes the evidence
check for ignoring generated spaces at Chinese text boundaries. The optional
`Char.is_generated` field preserves character provenance; the function does not
modify source records. Hosts using this interface require DocVortex 0.5.16 or
later. Native protocol 34 requires matching Python source and extension versions.
