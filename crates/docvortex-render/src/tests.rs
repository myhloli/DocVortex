//! 文字排版的组合样例和原始单测重放。
use super::{fragments::*, *};
use docvortex_schema::{InlineSpan, Result, parse_block};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::PathBuf};

/// 协议选项可序列化，显式空定界符和错误的模式被拒绝。
#[test]
fn option_contract() {
    let delimiters = LatexDelimitersConfig::default();
    assert_eq!(
        json!(delimiters),
        json!({"display":{"left":"$$","right":"$$"},"inline":{"left":"$","right":"$"}})
    );
    assert!(
        serde_json::from_value::<LatexDelimitersConfig>(json!({"inline":{"left":"","right":"x"}}))
            .is_err()
    );
    assert!(serde_json::from_str::<RenderMode>("\"DEFAULT\"").is_err());
    for fmt in RenderFormat::ALL {
        assert_eq!(fmt.as_str().parse::<RenderFormat>().unwrap(), fmt)
    }
    let mut options = EpubRenderOptions::default();
    assert!(options.validate().is_ok());
    options.language = "invalid string".into();
    assert!(options.validate().is_err())
}
/// 分别检查标记推断、可见空白、文本转义和链接标签。
#[test]
fn fragments() {
    let d = LatexDelimitersConfig::default();
    assert_eq!(
        parse_list_item_marker(&[InlineSpan::text("IV. example")]).value,
        Some(4)
    );
    assert_eq!(
        parse_list_item_marker(&[InlineSpan::text("01. example")]).kind,
        ListItemKind::Explicit
    );
    assert_eq!(
        render_inline_content(&[InlineSpan::text("<i> a_b &amp;")], &d),
        r"&lt;i&gt; a\_b &amp;amp;"
    );
    assert_eq!(
        render_internal_link("A [B]", "r (2)"),
        r"[A \[B\]](#r%20%282%29)"
    );
    assert_eq!(normalize_image_source("a/文#(1)"), "a/%E6%96%87#%281%29");
}
/// 单项重放只消费已记录的输入，预期值由外层独立比较。
fn replay(op: &str, a: &Value) -> Result<Option<Value>> {
    let spans = || serde_json::from_value::<Vec<InlineSpan>>(a["content"].clone());
    let s = |key: &str| a[key].as_str().unwrap_or_default();
    let block = || parse_block(a["block"].clone());
    let delimiters = || serde_json::from_value::<LatexDelimitersConfig>(a["delimiters"].clone());
    let middle = || docvortex_schema::MiddleJson::from_dict(a["middle_json"].clone());
    let latex = || {
        serde_json::from_value::<Option<LatexDelimitersConfig>>(a["latex_delimiters"].clone())
            .map(Option::unwrap_or_default)
    };
    let base = s("asset_base_url");
    Ok(Some(match op {
        "format_embedded_html" => json!(markdown::table::format_embedded_html(
            s("markup"),
            base,
            &delimiters()?
        )),
        "render_html_table" => json!(markdown::table::render_html_table(
            s("content"),
            base,
            &delimiters()?
        )),
        "render_markdown" => json!(render_markdown(
            &middle()?,
            &MarkdownRenderOptions {
                asset_base_url: base.into(),
                mode: serde_json::from_value(a["mode"].clone())?,
                latex_delimiters: latex()?,
                image_renderer: None
            }
        )?),
        "render_structured_content" => render_structured_content(
            &middle()?,
            &StructuredContentRenderOptions {
                asset_base_url: base.into(),
                latex_delimiters: latex()?,
            },
        )?,
        "sanitize_image_source" => json!(if a["invalid_utf16"] == true {
            None
        } else {
            html::urls::sanitize_image_source_limited(
                s("source"),
                base,
                a["svg_limit"].as_u64().unwrap() as usize,
                a["raster_limit"].as_u64().unwrap() as usize,
            )
        }),
        "sanitize_link_url" => json!(if a["invalid_utf16"] == true {
            None
        } else {
            html::sanitize_link_url(s("url"))
        }),
        "is_supported_html_markup" => json!(html::is_supported_html_markup(s("content"))),
        "sanitize_html_fragment" => json!(html::sanitize_html_fragment(s("markup"), base)),
        "render_html" => json!(render_html(
            &middle()?,
            &HtmlRenderOptions {
                asset_base_url: base.into(),
                mode: serde_json::from_value(a["mode"].clone())?,
                standalone: a["standalone"].as_bool().unwrap(),
                include_source_map: a["include_source_map"].as_bool().unwrap(),
                document_title: a["document_title"].as_str().map(str::to_owned)
            }
        )?),
        "render_single_block" => {
            let b = block()?;
            let responses = a["image_renderer"].as_array();
            let count = std::cell::Cell::new(0usize);
            let capture = |parent: &docvortex_schema::Block| {
                assert!(
                    std::ptr::eq(parent, &b),
                    "callback must receive the original parent"
                );
                let i = count.get();
                count.set(i + 1);
                Ok(responses.unwrap()[i].as_str().unwrap().to_owned())
            };
            let options = MarkdownRenderOptions {
                latex_delimiters: delimiters()?,
                asset_base_url: base.into(),
                image_renderer: responses.map(|_| &capture as &ImageRenderer),
                ..Default::default()
            };
            let before = b.clone();
            let actual = markdown::render_single_block(&b, &options)?;
            assert_eq!(before, b);
            assert_eq!(count.get(), responses.map_or(0, Vec::len));
            json!(actual)
        }
        "render_inline_content" => json!(render_inline_content(&spans()?, &delimiters()?)),
        "render_internal_link" => json!(render_internal_link(s("label"), s("anchor"))),
        "normalize_image_source" => json!(normalize_image_source(s("source"))),
        "build_markdown_image" => json!(markdown::build_markdown_image(s("source"), s("alt"))),
        "resolve_image_source" => json!(resolve_image_source(&block()?, base)),
        "strip_index_page_tail" => json!(strip_index_page_tail(&spans()?)),
        "looks_like_index_page_token" => json!(looks_like_index_page_token(s("content"))),
        "has_markdown_unordered_marker" => json!(has_markdown_unordered_marker(&spans()?)),
        "reference_list_needs_bullets" => json!(reference_list_needs_bullets(&block()?)),
        "parse_list_item_marker" => json!(parse_list_item_marker(&spans()?)),
        _ => return Ok(None),
    }))
}
/// 将跨物理段落合并的普通文字按原版的 UTF-16 边界解码，代码和公式仍然使用可见替换。
fn restore_paragraph_text(value: &mut Value, clean: &Value) {
    if value["type"] == "text" && value["content"].is_string() {
        value["content"] = clean["content"].clone();
    } else if let Some(parts) = value["content"].as_array_mut() {
        for (i, part) in parts.iter_mut().enumerate() {
            restore_paragraph_text(part, &clean["content"][i])
        }
    }
}
/// Rust 字符串不表示孤立代理项。输入适配分别保留 HTML 替换、正文清除和链接拒绝三种策略。
fn restore(row: &Value) -> Value {
    let Some(encoded) = row["utf16"].as_str() else {
        return row["args"].clone();
    };
    let bytes = hex::decode(encoded).unwrap();
    let units: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u16::from_le_bytes(*p))
        .collect();
    let mut restored: Value = serde_json::from_str(&String::from_utf16_lossy(&units)).unwrap();
    let mut args = restored["args"].take();
    if let Some(pages) = args["middle_json"]["pages"].as_array_mut() {
        let clean: Value = serde_json::from_str(
            &docvortex_common::language::remove_invalid_surrogates(&units),
        )
        .unwrap();
        for (i, page) in pages.iter_mut().enumerate() {
            for (j, block) in page["blocks"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .enumerate()
            {
                if matches!(block["type"].as_str(), Some("text" | "ref_text")) {
                    restore_paragraph_text(
                        block,
                        &clean["args"]["middle_json"]["pages"][i]["blocks"][j],
                    )
                }
            }
        }
    }
    args["invalid_utf16"] = Value::Bool(String::from_utf16(&units).is_err());
    args
}
/// 核验每条已记录的输出，失败时保留首处分歧上下文和原套件路径。
#[test]
#[ignore = "需先运行 dev/render_cases.py"]
fn reference() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../output/render");
    let cases: Vec<Value> =
        serde_json::from_slice(&fs::read(root.join("cases.json")).unwrap()).unwrap();
    let mut counts = BTreeMap::new();
    let mut pending = BTreeMap::new();
    let mut mismatches = vec![];
    for (i, row) in cases.iter().enumerate() {
        let op = row["op"].as_str().unwrap();
        let Some(actual) =
            replay(op, &restore(row)).unwrap_or_else(|e| Some(json!({"error":e.to_string()})))
        else {
            *pending.entry(op).or_insert(0usize) += 1;
            continue;
        };
        *counts.entry(op).or_insert(0usize) += 1;
        let expected = &row["expected"];
        if actual != *expected {
            let (a, b) = (expected.to_string(), actual.to_string());
            let pos = a
                .chars()
                .zip(b.chars())
                .position(|(x, y)| x != y)
                .unwrap_or(a.chars().count().min(b.chars().count()));
            let sample = |s: &str| {
                s.chars()
                    .skip(pos.saturating_sub(56))
                    .take(200)
                    .collect::<String>()
            };
            mismatches.push(json!([
                i,
                op,
                &row["suites"][0],
                pos,
                sample(&a),
                sample(&b)
            ]));
            fs::create_dir_all(root.join("observed")).unwrap();
            fs::write(root.join("observed").join(format!("{i}.json")), b).unwrap()
        }
    }
    let report =
        json!({"total":cases.len(),"checks":counts,"pending":pending,"differences":mismatches});
    fs::write(
        root.join("case-report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    assert!(
        cases.len() >= 2810 && mismatches.is_empty() && pending.is_empty(),
        "{} differences, pending {pending:?}",
        mismatches.len()
    );
}
