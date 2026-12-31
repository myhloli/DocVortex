//! 按物理页输出结构化内容。正文用 Markdown 表示，图片和说明独立保留。
use crate::{
    MarkdownRenderOptions, StructuredContentRenderOptions,
    fragments::{normalize_image_source, resolve_image_source},
    markdown::blocks::*,
};
use docvortex_common::unicode::is_space;
use docvortex_schema::{Block, BlockType::*, JsonOptions, MiddleJson, Result, invalid};
use serde_json::{Value, json};

/// 文档字段顺序与精简协议相同，始终保留空页面，不拼接跨页内容。
pub fn render_structured_content(
    middle: &MiddleJson,
    options: &StructuredContentRenderOptions,
) -> Result<Value> {
    let opts = MarkdownRenderOptions {
        asset_base_url: options.asset_base_url.clone(),
        latex_delimiters: options.latex_delimiters.clone(),
        ..Default::default()
    };
    let mut pages = Vec::with_capacity(middle.pages.len());
    for page in &middle.pages {
        let blocks = page
            .blocks
            .iter()
            .map(|b| content_block(b, &opts))
            .collect::<Result<Vec<_>>>()?;
        pages.push(json!({"page_idx":page.page_idx,"blocks":blocks}));
    }
    let mut doc = json!({"pages":pages,"metadata":middle.metadata.to_dict(JsonOptions::default())});
    if !middle.extensions.is_empty() {
        doc["extensions"] = json!(middle.extensions)
    }
    doc["is_full_document"] = json!(middle.is_full_document);
    if middle.extensions.is_empty() {
        doc["extensions"] = json!({})
    }
    Ok(doc)
}
/// 将可见图片转换为单一的、按 URL 规则编码的来源字段。
fn source(value: &mut Value, block: &Block, base: &str) {
    if let Some(s) = resolve_image_source(block, base) {
        value["image_source"] = json!(normalize_image_source(&s))
    }
}
/// 按标号稳定排序，缺失标号的说明保留原相对顺序并排到末尾。
fn annotations(b: &Block, captions: bool, opts: &MarkdownRenderOptions<'_>) -> Value {
    let mut items: Vec<_> = b
        .children()
        .iter()
        .filter(|child| {
            !child.kind.is_body()
                && matches!(
                    child.kind,
                    ImageCaption | TableCaption | ChartCaption | CodeCaption
                ) == captions
        })
        .collect();
    items.sort_by_key(|c| (c.index.is_none(), c.index));
    Value::Array(
        items
            .into_iter()
            .map(|item| {
                let mut out = json!({});
                if let Some(bbox) = item.bbox {
                    out["bbox"] = json!(bbox)
                }
                if let Some(anchor) = &item.anchor {
                    out["anchor"] = json!(anchor)
                }
                out["content"] = json!(annotation(item, &opts.latex_delimiters));
                out
            })
            .collect(),
    )
}
/// 去除内部索引和载荷字段。视觉块的坐标来自主体，不把图注计入范围。
fn content_block(b: &Block, opts: &MarkdownRenderOptions<'_>) -> Result<Value> {
    let mut payload = b.to_dict(JsonOptions {
        exclude_block_fields: &[
            "content",
            "index",
            "guess_lang",
            "image_path",
            "image_base64",
            "image_url",
        ],
        ..Default::default()
    });
    match b.kind {
        DocTitle | ParagraphTitle | Text | PageFootnote | Header | Footer | PageNumber
        | AsideText => payload["content"] = json!(plain(b, &opts.latex_delimiters)),
        Equation => {
            payload["content"] = json!(b.text().unwrap_or_default().trim_matches(is_space));
            source(&mut payload, b, &opts.asset_base_url)
        }
        Image | Table | Chart | Code => {
            let body = b
                .body()
                .ok_or_else(|| invalid(format!("Missing visual body: {}", b.kind)))?;
            if let Some(bbox) = body.bbox {
                payload["bbox"] = json!(bbox)
            } else {
                payload.as_object_mut().unwrap().shift_remove("bbox");
            }
            payload["content"] = json!(visual_content(b, body, opts, true));
            payload["captions"] = annotations(b, true, opts);
            payload["footnotes"] = annotations(b, false, opts);
            if body.kind.has_payload() {
                source(&mut payload, body, &opts.asset_base_url)
            }
        }
        _ => payload["content"] = json!(render_single_block(b, opts)?),
    }
    Ok(payload)
}
