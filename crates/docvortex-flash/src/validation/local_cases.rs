//! 原测试直接构造的局部对象。与最终页面验证分开，避免后续重排抵消早期判断差异。
use super::*;

/// 比较可变行判定产生的文字、来源、段落分组和标题属性，保留多个行共用的编号。
fn roles(op: &str, q: &mut Value) -> Value {
    let mut ls = rows(&mut q["lines"]);
    match op {
        "numbered_title" => title::numbered::classify(
            &mut ls,
            decode(&q["page_size"]),
            &decode::<Vec<_>>(&q["containers"]),
            decode(&q["appendix_only"]),
            decode(&q["respect_protected_roles"]),
        ),
        "repaired_title" => title::numbered::repaired(
            &mut ls,
            decode(&q["page_size"]),
            &decode::<Vec<_>>(&q["containers"]),
        ),
        "drop_letter" => source::local::restore(&mut ls),
        "hanging_letter" => source::local::hanging(&mut ls),
        _ => unreachable!(),
    }
    Value::Array(
        ls.iter()
            .map(|l| {
                json!([
                    l.text,
                    l.source_index,
                    l.paragraph_group,
                    l.semantic_type,
                    l.structural_title,
                    l.title_band_id,
                    l.explicit_section_title
                ])
            })
            .collect(),
    )
}

/// 按操作恢复原输入，独立调用生产检测器后核对原有分组顺序和受影响的块。
pub(super) fn check(op: &str, mut q: Value) -> Value {
    match op {
        "drop_letter" | "hanging_letter" | "numbered_title" | "repaired_title" => roles(op, &mut q),
        "short_caption" => json!(title::pages::captions::continuations(
            &rows(&mut q["lines"]),
            &decode::<Vec<_>>(&q["visuals"])
        )),
        "drop_cap_word" => {
            let mut g = PdfPageTextGeometry::from_chars(characters(&mut q["chars"]));
            g.tight_bboxes = decode(&q["tight_bboxes"]);
            g.origins = decode(&q["origins"]);
            let cells = g
                .chars
                .iter()
                .map(|c| inline::tokens::Cell::new(c, &g))
                .collect::<Vec<_>>();
            json!((0..inline::tokens::drop_cap(&cells)).collect::<Vec<_>>())
        }
        "bar_axis" => json!(graphics::bars::zero(
            &synthetic(&mut q["source"]),
            decode(&q["bounds"]),
            usize::from(q["horizontal"] == false),
            decode(&q["baseline"]),
            decode(&q["em"])
        )),
        "outside_prose" => json!(graphics::caption::prose(
            &mut synthetic(&mut q["source"]),
            &decode::<Vec<_>>(&q["raster_bboxes"]),
            &decode(&q["caption_indices"]),
            decode(&q["em"])
        )),
        "closed_grid" => json!(regions::closed(
            &synthetic(&mut q["source"]),
            &decode(&q["candidate"]),
            decode(&q["allow_two_by_two"])
        )),
        "heading_panels" => {
            let bs = raw_blocks(&mut q["blocks"].clone());
            let groups = page::reading::observed_headings(&bs, decode(&q["excluded_indices"]));
            json!(
                groups
                    .into_iter()
                    .map(|g| g
                        .into_iter()
                        .map(|i| (i, &q["blocks"][i]))
                        .collect::<Vec<_>>())
                    .collect::<Vec<_>>()
            )
        }
        "sentence_predecessor" => {
            let host = rows(&mut json!([q["host"]]));
            json!(assembly::members::predecessor(
                &raw_blocks(&mut q["blocks"]),
                &decode::<Vec<_>>(&q["touched"]),
                &decode(&q["sources"]),
                &host[0]
            ))
        }
        "keep_formula" => {
            let blocks = q["overlaps"].as_array().unwrap();
            let ids = (0..blocks.len()).collect::<Vec<_>>();
            json!(formula::display::recover::keep(
                &q["band"],
                decode(&q["bbox"]),
                &ids,
                blocks
            ))
        }
        "domain_suffix" => {
            let mut blocks = decode::<Vec<_>>(&q["blocks"]);
            let mut used = decode(&q["claimed"]);
            formula::display::attach::suffixes(
                &rows(&mut q["lines"]),
                &mut blocks,
                &mut used,
                &decode::<Vec<_>>(&q["barriers"]),
                decode(&q["page_size"]),
            );
            json!({"blocks":blocks,"claimed":used})
        }
        _ => unreachable!(),
    }
}
