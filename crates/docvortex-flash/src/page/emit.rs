//! 将物理块转换成模型坐标，保留可回查的行框和阅读方向，然后再物化样式。
use super::*;
use docvortex_core::text_pipeline::clean_pdf_text;
use docvortex_schema::RawBlock;
/// 逐行从转正视图还原到原页；任何一行退化都会使整组行框失效。
fn lines(v: &Assembled, size: Size) -> Option<Vec<Value>> {
    v.array("_local_line_bboxes")
        .iter()
        .map(|r| {
            let b = geo::normalize(assembly::bounds(r), true)?;
            let b = geo::clip(Some(geo::inverse(b, size, v.direction())), size)?;
            Some(json!({"bbox":unit(b,size)}))
        })
        .collect()
}
/// 仅投射公开语义和后续行内处理所需的内部证据，公式正文按约定留空。
fn block(v: Assembled, size: Size, layout: bool) -> Option<RawBlock> {
    let b = geo::clip(
        geo::normalize(assembly::bounds(&v.value["bbox"]), false),
        size,
    )?;
    if size[0] <= 0. || size[1] <= 0. {
        return None;
    }
    let t = clean_pdf_text(v.value["content"].as_str()?, true, false);
    let k = match v.kind() {
        k @ ("table" | "image" | "equation" | "code" | "list" | "doc_title" | "paragraph_title"
        | "ref_text" | "header" | "footer" | "page_number" | "caption" | "footnote"
        | "page_footnote" | "aside_text" | "index") => k,
        _ => "text",
    };
    if !matches!(k, "image" | "equation" | "header" | "footer" | "list")
        && t.chars().all(ucd::is_space)
    {
        return None;
    }
    let mut out = json!({"type":k,"bbox":unit(b,size),"angle":if k=="image"{0}else{v.direction()},"content":if k=="equation"{""}else{&t}});
    if k == "code"
        && v.value["guess_lang"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    {
        out["guess_lang"] = v.value["guess_lang"].clone()
    }
    if let Some(s) = v.value["_visible_raster_payload"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        out["image_base64"] = json!(s);
        out["_native_image_ready"] = json!(true)
    }
    let math = v
        .array("_inline_math_regions")
        .iter()
        .filter_map(|r| {
            geo::clip(geo::normalize(assembly::bounds(r), false), size).map(|b| unit(b, size))
        })
        .collect::<Vec<_>>();
    if !math.is_empty() {
        out["_inline_math_regions"] = json!(math)
    }
    if matches!(
        k,
        "text" | "ref_text" | "doc_title" | "paragraph_title" | "caption" | "footnote"
    ) {
        out["lines"] = Value::Array(lines(&v, size).unwrap_or_default());
    }
    if let Some(start) = v.members.first().and_then(|l| l.reference_start) {
        out["_reference_start"] = json!(start)
    }
    if v.flag("_protected_hard_break_before") {
        out["_paragraph_boundary"] = json!(true)
    }
    if let Some(b) = geo::normalize(
        assembly::bounds(&v.value["_native_annotation_parent_bbox"]),
        false,
    ) {
        out["_native_annotation_parent_bbox"] = json!(unit(b, size));
    }
    if layout {
        let ranges = v.glyphs();
        if !ranges.is_empty() {
            out["_layout_glyph_ranges"] = json!(ranges)
        }
    }
    let Value::Object(map) = out else {
        unreachable!()
    };
    Some(map)
}
/// 先应用空格恢复再叠加链接、样式和上下标，物化证据只在差分构建中收集。
fn apply(p: &mut Prepared, blocks: &mut [RawBlock], _n: usize, _audit: &mut Audit) -> Result<()> {
    apply_spacing_lines(blocks, &p.spaces, p.size);
    let ev = PdfTextEvidence {
        page_size: p.size,
        geometry: None,
        styles: std::mem::take(&mut p.styles),
        links: std::mem::take(&mut p.links),
        scripts: std::mem::take(&mut p.scripts),
        lines: vec![],
        vector_geometry: None,
    };
    #[cfg(feature = "validation")]
    if _audit.keys.contains(&"scripts") {
        let mut ranges = vec![];
        apply_text_evidence(blocks, &ev, Some(&mut ranges))?;
        _audit.rows[_n]["scripts"]["materialized_ranges"] = Value::Array(ranges);
        return Ok(());
    }
    apply_text_evidence(blocks, &ev, None)
}
/// 在同一页内完成视觉绑定、阅读顺序、块归一化和行内样式，输出不再引用页面句柄。
pub(crate) fn finish(
    p: &mut Prepared,
    n: usize,
    profiles: &Profiles,
    doc: Option<&PdfDocument>,
    audit: &mut Audit,
) -> Result<Vec<RawBlock>> {
    let state = finalize::resolve(p, n, profiles, doc, audit)?;
    let (mut bs, regions) = finalize::bind(p, state, n, audit)?;
    let order = reading::sort(&mut bs, p.size, regions);
    let bs = reading::finish(bs, order, p);
    record!(
        audit,
        n,
        "ordered",
        json!({"sorted_blocks":crate::validation::assembled(&bs)})
    );
    let mut out = bs
        .into_iter()
        .filter_map(|b| block(b, p.size, p.layout.is_some()))
        .collect::<Vec<_>>();
    record!(audit, n, "final", json!(out));
    apply(p, &mut out, n, audit)?;
    record!(audit, n, "output", json!(out));
    Ok(out)
}
