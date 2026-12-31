//! 在独立进程接收上游断言的实际入参，只将 Rust 生成的原始产物或结果送回断言。
#[path = "check_semantics/assets.rs"]
mod assets;
use anyhow::{Result, ensure};
use docvortex_common::{
    content::{inline, mathml, text},
    geometry, language,
};
use docvortex_render::{RenderFormat, RenderOptions, formula, render};
use docvortex_schema::{self as schema, InlineSpan, LinkPolicy, MiddleJson};
use serde_json::{Value, json};
use std::io::{self, Write};

/// 各种导出复用公开的 Rust 入口，选项仅来自原调用。
fn export(q: &Value) -> Result<Vec<u8>> {
    let mut middle = MiddleJson::from_dict(q["middle"].clone())?;
    if let Some(extra) = q.get("insert_first") {
        // 与原测试相同，先通过正式校验再插入未重新编号的空正文，不能将乱序 JSON 当成有效输入。
        middle.pages[0]
            .blocks
            .insert(0, schema::parse_block(extra.clone())?);
    }
    ensure!(middle.to_dict(schema::JsonOptions::FULL) == q["full"]);
    let target = q["format"].as_str().unwrap().parse::<RenderFormat>()?;
    let mut opts = target.default_options();
    match &mut opts {
        RenderOptions::Markdown(t) => t.mode = serde_json::from_value(q["mode"].clone())?,
        RenderOptions::Html(t) => t.mode = serde_json::from_value(q["mode"].clone())?,
        RenderOptions::Epub(t) => {
            t.modified_at = q["modified"].as_str().map(str::parse).transpose()?
        }
        RenderOptions::Pdf(t) => t.layout = serde_json::from_value(q["layout"].clone())?,
        _ => {}
    }
    Ok(render(&middle, target, Some(&opts))?.into_bytes()?)
}

/// 用 UTF-16 码元传输测试特意构造的孤立代理项，不能在宿主端提前清洗。
fn helper(op: &str, v: Value) -> Result<Value> {
    Ok(match op {
        "lines" => {
            let lines: Vec<Vec<u16>> = serde_json::from_value(v)?;
            json!(text::merge_text_line_contents(
                lines.iter().map(|l| language::remove_invalid_surrogates(l))
            ))
        }
        "spans" => {
            let groups: Vec<Vec<InlineSpan>> = serde_json::from_value(v)?;
            json!(inline::join_inline_spans(groups))
        }
        "boundary" => json!(text::resolve_text_line_boundary(
            v[0].as_str().unwrap(),
            v[1].as_str().unwrap()
        )),
        "tag" => json!(formula::split_formula_tag(v.as_str().unwrap())),
        "omml" => json!(formula::omml(
            v[0].as_str().unwrap(),
            v[1].as_bool().unwrap()
        )),
        "rotate" => {
            let (bbox, w, h, angle) = serde_json::from_value(v)?;
            json!(geometry::rotate_bbox(bbox, w, h, angle))
        }
        "convert" => {
            let (bbox, from, to, page, scale, clip): (
                Option<schema::BBox>,
                String,
                String,
                [f64; 2],
                f64,
                bool,
            ) = serde_json::from_value(v)?;
            match (from.parse(), to.parse()) {
                (Ok(from), Ok(to)) => {
                    json!(geometry::convert_bbox(bbox, from, to, page, scale, clip))
                }
                (Err(e), _) | (_, Err(e)) => json!({"error":e.message}),
            }
        }
        "svg" => {
            let (bytes, hint): (Vec<u8>, Option<[u32; 2]>) = serde_json::from_value(v)?;
            json!(docvortex_formats::images::svg_uri(&bytes, hint))
        }
        "svg-payload" => json!(docvortex_formats::images::looks_svg(
            &serde_json::from_value::<Vec<u8>>(v)?
        )),
        "mathml" => {
            let doc = docvortex_office::opc::parse(v.as_str().unwrap())?;
            json!(mathml::mathml_to_latex(doc.root_element()))
        }
        "hyperlink" => json!(schema::sanitize_hyperlink_target(
            v.as_str().unwrap(),
            LinkPolicy::INLINE
        )),
        _ => anyhow::bail!("未登记的语义操作 {op}"),
    })
}

/// 输入不提供原版产物或预期摘要。输出中不混入日志和调试文本。
fn main() -> Result<()> {
    let q: Value = serde_json::from_reader(io::stdin().lock())?;
    let op = q["op"].as_str().unwrap();
    let raw = if op == "render" {
        export(&q)?
    } else if matches!(
        op,
        "uri"
            | "signature"
            | "payloads"
            | "own"
            | "embed"
            | "validate"
            | "materialize"
            | "reject-render"
            | "reject-bundle"
    ) {
        serde_json::to_vec(&assets::run(&q)?)?
    } else {
        serde_json::to_vec(&helper(op, q["input"].clone())?)?
    };
    ensure!(!raw.is_empty());
    io::stdout().lock().write_all(&raw)?;
    Ok(())
}
