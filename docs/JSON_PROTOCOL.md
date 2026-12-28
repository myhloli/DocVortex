# Model JSON 2.0 and Middle JSON 2.1

DocVortex 0.10.0 and MinerU 4.5.6 use Middle JSON 2.1. Upgrade readers and
writers together. MinerU 4.5.5 requires `docvortex>=0.9.5,<0.10` for Middle JSON 2.0.
To regenerate a 2.0 result as 2.1, run postprocessing on Model JSON 2.0
with its assets, or parse the source again.
Loading never rewrites files, drops unknown application extensions, or invents a producer.

```json
{
  "schema": "docvortex.middle",
  "schema_version": "2.1",
  "metadata": {
    "file_suffix": "pdf",
    "producer": {"name": "mineru", "version": "4.5.6"}
  },
  "extensions": {"mineru": {"tier": "standard", "parse_mode": "txt"}},
  "is_full_document": true,
  "pages": []
}
```

Model JSON uses `schema: "docvortex.model"`, version `2.0`, `page_index_map`, and
its existing array of raw page blocks. Readers check both identity and version.
The declared Pydantic fields generate `schemas/model-2.0.json` and
`schemas/middle-2.1.json`. Default serialization retains protocol fields,
complete metadata and even empty `extensions`.

## Visual block coordinates

Each `image`, `table`, `chart`, or `code` group has one body. Its top-level
`bbox` is the smallest rectangle enclosing that body and all its attached
captions and footnotes with coordinates on the same page. The parent and
body share the same index. A caption may come first in the child array.

For PDF and OFD documents the parent and body must both have valid, positive-area
normalized boxes. The document validator rejects missing body boxes and
incorrect parent bounds. Annotations without coordinates keep their content
and anchors. Office documents can still omit geometry.

For precise crops use `block.body.bbox` in Python. In JSON, select the child
by type (`image_body`, `table_body`, `chart_body`, `code_body`, or `algorithm_body`).
Structured Content, both MinerU Content List formats and Doclib screenshots
continue to use body coordinates. Table width and seal overlap checks use
the physical bodies. Rendering a continued table keeps each page's sources
separate even when a footnote comes from the last page.

## Python access and reading

```python
from docvortex.schema import DocumentMetadata, ModelJson, Producer

model = ModelJson(
    pages=[],
    page_index_map=[],
    metadata=DocumentMetadata(
        file_suffix="pdf",
        producer=Producer(name="my-application", version="1.0"),
    ),
)
restored = ModelJson.from_dict(model.to_dict())
assert restored == ModelJson.from_json(model.to_json())
print(restored.metadata.file_suffix, restored.metadata.producer.name)
```

`MiddleJson` has the same `from_dict`/`from_json` methods. The JSON codec loaders
delegate to them. Constructors require metadata; removed top-level `file_suffix`
and `producer` attributes have no aliases. Parsing entrypoint arguments such as
`file_suffix=` are unchanged. Native analyzers explicitly record DocVortex as
producer; applications provide their own genuine identity when creating documents.

## Product information and exports

DocVortex preserves `extensions` as JSON and does not depend on MinerU enums.
MinerU validates `extensions.mineru` only when present. It records actual
`tier` (`flash/basic/standard/advanced`) and resolved `parse_mode` (`txt/ocr`).
Internal efforts `flash/medium/high/xhigh` map to those tiers respectively.
Requested settings, `auto`, `effort`, and a duplicate `mineru_version` are not stored.

Loading native results in MinerU does not require a MinerU extension. Reading,
rendering and serialization retain the producer; deterministic postprocessing
deep-copies metadata and extensions from Model to Middle.

`DocumentResult` and MinerU `ParseResult` remain separate convenience wrappers.
MinerU's PDF `ParseResult.to_dict()` still omits nested `image_base64`; non-PDF
output retains its existing image behavior. This deliberate image policy means
wrapper JSON need not equal the underlying Middle JSON byte for byte.
DocVortex retains its AssetStore and explicit sidecar export behavior.

Structured Content keeps its own content projection, shares metadata/extensions,
and carries no Model/Middle schema identity. Content List V1/V2 remain MinerU outputs.
Bundle manifests now use `docvortex.bundle` version `2.0`, with current document
JSON and the existing asset paths, sizes and hashes. Old bundles are rejected.

MinerU HTTP output filenames and request parameters are unchanged. Only Doclib's
persisted Middle JSON reader additionally accepts recognizable MinerU 3.4.5/1.0
pages, the former MinerU 2.0 envelope and `docvortex.middle` 2.0, converting them in memory to the
current document. Generic ParseResult, HTTP/ZIP, Gradio and DocVortex codecs remain
strict. Successfully converted batches can be cached and compacted when their
metadata/extensions/full-document flags agree; ordinary reads never rewrite files.
Unknown or damaged formats still require source reparse.

## Original LaTeX formulas

For [LaTeX input](USAGE.md#portable-latex-formulas), Model and Middle JSON
store the portable formula directly in the content. If any formulas were
rewritten, `extensions.docvortex_tex.originals` contains one entry per changed
occurrence. For example, given `$\vx_i$` followed by `$\mathrm{x}_i$` in the
first paragraph and a matching definition for `\vx`, both spans can contain
`\mathrm{x}_i`. Only the first has an entry.

```json
{
  "docvortex_tex": {
    "originals": [
      {"page_idx": 0, "block_index": 0, "formula_index": 0, "latex": "\\vx_i"}
    ]
  }
}
```

The indices refer to the original parsed document and start at zero.

- `page_idx` is the logical page index, currently `0` for single-file TeX.
- `block_index` is the source block's position in the Model page. In Middle
  JSON, match the block's `index`. For a grouped table, look up the caption
  and table body separately by their own indices.
- `formula_index` counts **all** formulas within that source block in reading
  order, including unchanged ones. Descend into links and nested lists.
  Count table `<eq>` elements in cell order. A display equation has index `0`.
- `latex` is the parsed formula before rewriting, with paired math delimiters
  stripped. Named equation environments retain their wrappers.
- `display_latex` is optional. When a display needs both macro expansion and
  a layout change, it contains the expanded math in the source environment
  with its label still in place. A layout-only change uses `latex` directly.
  For example, a labeled equation that uses a local vector macro can have
  `\mathbf{x}` in its portable content and `\label{eq:v}\mathbf{x}` inside
  the recorded display environment. The LaTeX exporter uses this record only
  when projecting it produces the current formula. Read the formula content
  itself for an independent math viewer.

The record survives Bundle reload with or without Model JSON. Structured
Content copies the extension, but the indices still refer to the source
blocks. If you reorder blocks or edit formulas, update or remove the affected
records before reusing them.

## Table continuation relationships

For a top-level table, `continues_prev=True` refers to the nearest preceding
top-level table in reading order, which must be on the immediately preceding
physical page (`previous.page_idx + 1 == current.page_idx`). Other block types
do not change this predecessor. Same-page tables, missing pages and interleaved
relationships that cannot be expressed by this boolean remain separate fragments.
PDF structure identities establish a continuation only when they select this same
predecessor; source associations are retained even when no continuation is marked.

The marker confirms a relationship, not guaranteed content merging. Reading
renderers consume it without repeating caption, footnote-count or physical-width
heuristics, but retain HTML, grid, span and annotation-anchor safety checks. An
unsafe merge preserves the fragments. Full/page-oriented output and Structured
Content retain their existing physical representation.

The public `merge_table_content()` function accepts arbitrary pairs and still
checks their relationship, even if the second table carries `continues_prev=True`.
Previously stored incorrect markers cannot
reliably recover their intended target; regenerate them from Model JSON or the source.

## Optional source properties (DocVortex 0.2.5)

`metadata.document` optionally carries a typed `DocumentProperties` object. Its descriptive,
publication, date, authoring-software, and qualified count fields are shared by the lightweight
`extract_metadata()` API and native analysis. It is distinct from the parser identity in
`metadata.producer` and application data in `extensions`.

Readers accept absent source properties. No legacy data is rewritten or
silently enriched. See [source metadata](METADATA.md) for field and format semantics.

## Optional visual annotation anchors

Image, table, chart and code captions and footnotes accept an optional nullable
`anchor` string, using the same source bookmark identity as body text and titles.
Documents can omit this field.

Markdown, HTML, DOCX, PDF, EPUB and LaTeX render visible annotations as internal
link targets. Empty annotations do not claim a target, and links to duplicate
anchors resolve to the first visible target in document order. An anchored table
annotation prevents the default continuation merge from dropping its caption or
replacing its footnote. Tables without a nonempty annotation anchor retain the
existing merge behavior.

Structured Content preserves the optional `anchor` in its `captions` and
`footnotes` entries; their `content` remains plain rendered annotation content
without an injected target tag.

## Optional PDF layout geometry

Native PDF analysis adds `extensions.docvortex_layout` and deterministic
postprocessing preserves it in Middle JSON and result bundles:

```json
{"docvortex_layout":{"version":1,"pages":[{"page_idx":0,"width_pt":595,"height_pt":842}]}}
```

`page_idx` is the original zero-based source index, including for page selections.
Dimensions are positive integers in PDF points (72 points per inch), in the same
visible-page orientation as normalized block bboxes. Round each dimension to the
nearest point, with ties rounded up (342.5 pt becomes 343). Model and Middle JSON
apply the same rule when loading older v1 layout records with fractional dimensions.
A page whose width or height rounds to zero has no layout entry. Page rotation is already
accounted for; consumers must not rotate these coordinates again. Blank pages
also have geometry. Producers should provide an entry for each result page.
Duplicate indices, unsupported extension versions, and missing/invalid dimensions
cannot be used for original PDF layout. Extra source-page entries may be retained
when selecting a subset of an existing result.

Pages may also contain `image_rotations`, such as `{"3":270}`: keys are source
block indices encoded as strings, and values are the 0/90/180/270-degree angles
used to turn region crops upright. The original-layout renderer reverses this
crop transform when placing the image. Structured HTML tables use the same angle
to restore the source orientation after layout in upright coordinates. No extra
image data or schema fields are required.

This uses the existing JSON extension mechanism. The extension is optional.
OFD geometry is not collected in this version. Other producers can supply the
same extension for PDF results without depending on a live PDFDocument.

Host analyzers can reuse `docvortex.document.pdf.layout.extract_layout_geometry`
before closing their existing PDFDocument, then `attach_layout_image_rotations`
after block filtering. Preserve crop angles before removing inference-only
metadata. `remap_layout_geometry` maps local indices to source indices;
`merge_layout_extensions` merges cached page batches while requiring other
extensions to match and retaining the winning page's crop orientation.
MinerU uses these helpers for all PDF tiers alongside `extensions.mineru`.

Since 0.4.2, native PDF display equations have `content: ""` at the final output
boundary and keep their image payload, bbox and detected equation-number region.
Detection still uses internal text evidence. Inline formulas and model-assisted
non-Flash formulas are unchanged; existing results are not rewritten.
