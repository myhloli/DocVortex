//! 模型到语义页面。批处理前复制一份原始块，产出的 Middle 与输入完全独立。
mod captions;
mod lists;
mod paragraphs;
pub(crate) mod raw;
mod structure;
mod visual;

use crate::{
    content::{inline::map_text_span_content, text::clean_isolated_formula},
    geometry::{calculate_overlap_area_2_minbox_area_ratio, normalize_bbox},
    language::guess_code_language,
    unicode::is_space,
};
use docvortex_schema::{
    MiddleJson, ModelJson, PageInfo, RawBlock, Result, invalid, parse_block, parse_inline_spans,
};
use raw::*;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

/// 删除边缘空行和一对可选代码围栏，保留正文缩进及行尾空白。
pub fn code_content_clean(s: &str) -> String {
    static BREAKS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\r\n|[\n\r\x0b\x0c\x1c-\x1e\u{85}\u{2028}\u{2029}]").unwrap()
    });
    let lines = BREAKS.split(s).collect::<Vec<_>>();
    let mut lines = lines.as_slice();
    lines = trim_lines(lines);
    if lines.first().is_some_and(|s| s.starts_with("```")) {
        lines = &lines[1..]
    }
    if lines
        .last()
        .is_some_and(|s| s.trim_matches(is_space) == "```")
    {
        lines = &lines[..lines.len() - 1]
    }
    trim_lines(lines).join("\n")
}
/// 去掉两端空行，不改变行内容。
fn trim_lines<'a>(mut lines: &'a [&'a str]) -> &'a [&'a str] {
    while lines
        .first()
        .is_some_and(|s| s.trim_matches(is_space).is_empty())
    {
        lines = &lines[1..]
    }
    while lines
        .last()
        .is_some_and(|s| s.trim_matches(is_space).is_empty())
    {
        lines = &lines[..lines.len() - 1]
    }
    lines
}
/// 规范原始主体类型，设置页内原始索引，只收敛标题的文本换行。
fn normalize(blocks: &mut [Value]) -> Result<()> {
    static NEWLINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n\s*").unwrap());
    for (i, b) in blocks.iter_mut().enumerate() {
        if !b.is_object() {
            return Err(invalid("Invalid model block"));
        }
        let mut content = remove(b, "content").unwrap_or_else(|| Value::String(String::new()));
        let k = kind(b);
        let dest = match k {
            "image" | "table" | "chart" => format!("{k}_body"),
            "code" | "algorithm" => {
                let code = k == "code";
                b["sub_type"] = k.into();
                content = if code {
                    code_content_clean(content.as_str().unwrap_or("")).into()
                } else if content.is_null() {
                    json!([])
                } else {
                    json!(parse_inline_spans(content)?)
                };
                "code_body".into()
            }
            "equation" => {
                content = clean_isolated_formula(content.as_str().unwrap_or("")).into();
                k.to_string()
            }
            _ => k.to_string(),
        };
        let k = dest.as_str();
        if matches!(k, "image_body" | "chart_body") && content.is_null() {
            content = "".into()
        }
        if k == "doc_title" {
            b["level"] = 1.into()
        } else if k == "paragraph_title" {
            b["level"] = lists::title_level(b).into()
        }
        if matches!(
            k,
            "text"
                | "ref_text"
                | "doc_title"
                | "paragraph_title"
                | "header"
                | "footer"
                | "page_number"
                | "aside_text"
                | "page_footnote"
        ) || visual::child_role(k).is_some()
        {
            let mut spans = if content.is_null() {
                vec![]
            } else {
                parse_inline_spans(content)?
            };
            if matches!(k, "doc_title" | "paragraph_title") {
                spans = map_text_span_content(&spans, |s| NEWLINE.replace_all(s, " ").into_owned());
            }
            content = serde_json::to_value(spans)?;
        }
        b["type"] = dest.into();
        b["content"] = content;
        b["index"] = i.into()
    }
    Ok(())
}
/// 归组后只读取主体坐标，题注框不应放大印章的相交范围。
pub(crate) fn seal_overlaps_table(seal: &Value, table: &Value) -> bool {
    let body = |b: &Value, k: &str| {
        let body = if b["content"].is_array() {
            arr(&b["content"]).iter().find(|c| kind(c) == k)?
        } else {
            b
        };
        normalize_bbox(raw_bbox(&body["bbox"]))
    };
    matches!((body(seal,"image_body"),body(table,"table_body")),(Some(s),Some(t)) if calculate_overlap_area_2_minbox_area_ratio(s,t)>0.)
}
/// 算法保留结构化行内对象，普通代码优先读取原有语言标签。
fn finalize_code(b: &mut Value) {
    let algorithm = b["sub_type"] == "algorithm";
    let known = b["guess_lang"]
        .as_str()
        .unwrap_or("")
        .trim_matches(is_space);
    if !algorithm && !known.is_empty() {
        b["guess_lang"] = known.into();
        return;
    }
    if let Some(body) = b
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .and_then(|v| v.iter_mut().find(|c| kind(c) == "code_body"))
    {
        if algorithm {
            body["type"] = "algorithm_body".into()
        } else {
            b["guess_lang"] = guess_code_language(body["content"].as_str().unwrap_or("")).into()
        }
    }
}
/// 在同一个原始页面上完成归组，保留跨页算法需要的行证据和原始索引。
fn process_page_blocks(mut blocks: Vec<Value>, use_bbox: Option<bool>) -> Result<Vec<Value>> {
    let positioned = use_bbox.unwrap_or_else(|| blocks.iter().any(|b| !arr(&b["bbox"]).is_empty()));
    if blocks.iter().any(|b| b.get("_pdf_structure").is_some()) {
        return structure::process(blocks, positioned);
    }
    normalize(&mut blocks)?;
    let mut seals = vec![];
    if positioned {
        let marked: Vec<_> = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                (kind(b) == "image_body"
                    && b["sub_type"] == "seal"
                    && blocks
                        .iter()
                        .any(|t| kind(t) == "table_body" && seal_overlaps_table(b, t)))
                .then_some(i)
            })
            .collect();
        for i in marked {
            seals.push(blocks[i].take())
        }
        blocks.retain(Value::is_object);
        captions::positioned_captions(&mut blocks);
        captions::leading_continuations(&mut blocks);
    } else {
        captions::flow_captions(&mut blocks)
    }
    let membership = positioned.then(|| lists::list_members(&blocks));
    let (mut groups, unmatched) = visual::regroup(&mut blocks, positioned, membership.as_ref());
    if let Some(owners) = membership {
        lists::attach_lists(&mut blocks, owners)
    }
    let (mut lists, mut texts, mut refs, mut indices) = (vec![], vec![], vec![], vec![]);
    for b in &mut blocks {
        match kind(b) {
            "list" => {
                if !positioned {
                    lists::office_list(b)
                }
                lists.push(b.take())
            }
            "text" => texts.push(b.take()),
            "ref_text" => refs.push(b.take()),
            "index" => {
                if positioned {
                    lists::pdf_index(b)?
                } else {
                    visit(b, |child| {
                        remove(child, "ilevel");
                    })
                }
                indices.push(b.take())
            }
            _ => {}
        }
    }
    if !seals.is_empty() {
        let (mut extra, _) = visual::regroup(&mut seals, true, None);
        groups
            .get_mut("image")
            .unwrap()
            .append(extra.get_mut("image").unwrap());
    }
    for b in groups.get_mut("code").unwrap() {
        finalize_code(b)
    }
    for mut b in unmatched {
        b["type"] = "text".into();
        texts.push(b)
    }
    blocks.retain(Value::is_object);
    for values in [lists, texts, refs, indices] {
        blocks.extend(values)
    }
    for k in ["image", "table", "chart", "code"] {
        blocks.extend(groups.remove(k).unwrap())
    }
    Ok(blocks)
}
/// 创建无副作用的原始页面副本。
fn copy_blocks(src: &[RawBlock]) -> Vec<Value> {
    src.iter().cloned().map(Value::Object).collect()
}
/// 全文只要存在坐标便按版式处理，不能用空白首页推断全部。
fn positioned(pages: &[Vec<Value>]) -> bool {
    pages.iter().flatten().any(|b| !b["bbox"].is_null())
}
/// 流式文档按跨页标题顺序和锚点关系预处理。
fn prepare(pages: &mut [Vec<Value>], positioned: bool) {
    if !positioned {
        lists::office_titles(pages);
        lists::office_index_titles(pages)
    }
}
/// 在语义对象化前统一清理计算元数据，按整组成员的并集写出视觉框。
fn finalize(page_idx: usize, blocks: Vec<Value>) -> Result<PageInfo> {
    let mut parsed = Vec::with_capacity(blocks.len());
    for mut raw in blocks {
        visit(&mut raw, |b| {
            for k in [
                "lines",
                "_lines",
                "angle",
                "score",
                "label",
                "_reference_start",
                "_paragraph_boundary",
                "_native_annotation_parent_bbox",
                "_native_image_ready",
                "_pdf_structure",
            ] {
                remove(b, k);
            }
        });
        let mut block = parse_block(raw)?;
        if block.kind.is_visual() {
            block.bbox = block.enclosing_bbox()
        }
        parsed.push(block);
    }
    PageInfo::new(page_idx, parsed)
}
/// 处理单页原始块，不尝试推断跨页关系。
pub fn blocks_to_page_info(
    blocks: &[RawBlock],
    page_idx: usize,
    use_bbox: Option<bool>,
) -> Result<PageInfo> {
    let mut pages = [copy_blocks(blocks)];
    let use_bbox = use_bbox.unwrap_or_else(|| positioned(&pages));
    prepare(&mut pages, use_bbox);
    let [blocks] = pages;
    let mut out = process_page_blocks(blocks, Some(use_bbox))?;
    out.sort_by_key(index);
    finalize(page_idx, out)
}
/// 用原始页码处理整篇模型，结构扩展在归组后回填块路径。
pub fn model_json_to_pages(
    model: &ModelJson,
    structure_extension: Option<&mut Value>,
) -> Result<Vec<PageInfo>> {
    model.validate()?;
    let mut pages = model
        .pages
        .iter()
        .map(|v| copy_blocks(v))
        .collect::<Vec<_>>();
    let positioned = positioned(&pages);
    prepare(&mut pages, positioned);
    let mut raw = Vec::with_capacity(pages.len());
    for (blocks, i) in pages.into_iter().zip(model.resolved_page_indices()) {
        let mut out = process_page_blocks(blocks, Some(positioned))?;
        out.sort_by_key(index);
        let mut page = json!({"page_idx":i});
        page["blocks"] = Value::Array(out);
        raw.push(page);
    }
    if positioned {
        paragraphs::merge_para_text_blocks(&mut raw);
        crate::content::table::merge_table(&mut raw);
    }
    if raw.iter().any(|page| {
        arr(&page["blocks"])
            .iter()
            .any(|b| b.get("_pdf_structure").is_some())
    }) {
        structure::finish(&mut raw, structure_extension)?
    }
    raw.into_iter()
        .map(|mut page| {
            finalize(
                page["page_idx"].as_u64().unwrap() as usize,
                std::mem::take(page["blocks"].as_array_mut().unwrap()),
            )
        })
        .collect()
}
/// 从严格原始模型生成独立的语义文档，保留生产者、元数据与未知扩展。
pub fn model_json_to_middle_json(model: &ModelJson) -> Result<MiddleJson> {
    let mut extensions = model.extensions.clone();
    let pages = model_json_to_pages(model, extensions.get_mut("docvortex_pdf_structure"))?;
    MiddleJson::new(
        model.metadata.clone(),
        pages,
        model.is_full_document(),
        extensions,
    )
}

#[cfg(test)]
mod tests;
