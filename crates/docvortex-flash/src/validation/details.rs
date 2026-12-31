//! 对照原测试直接交给 PDF 分类器的局部文字、字形与几何证据。
use super::*;

/// 读取物理行与转正坐标对，不用输出框重新估计输入位置。
pub(crate) fn paired(v: &Value) -> (Vec<Item>, Vec<Box4>) {
    let pairs = v.as_array().unwrap();
    let mut items = Value::Array(pairs.iter().map(|el| el[0].clone()).collect());
    (
        rows(&mut items),
        pairs.iter().map(|el| decode(&el[1])).collect(),
    )
}

/// 将原行及其原始局部高度传给生产分栏逻辑，索引随输入顺序保持。
pub(crate) fn local(data: &(Vec<Item>, Vec<Box4>)) -> Vec<lines::Row<'_>> {
    data.0
        .iter()
        .zip(&data.1)
        .enumerate()
        .map(|(i, (line, &b))| lines::Row {
            i,
            line,
            b,
            h: line.height(b),
        })
        .collect()
}

/// 恢复完整栏和本次传入的候选集合，分别检查正文前缀及相邻编号。
fn evidence(q: &Value, anchor: bool) -> bool {
    let group = &q["lane"];
    let lines = paired(&group["lines"]);
    let lane = lines::lanes::Lane {
        left: decode(&group["left"]),
        right: decode(&group["right"]),
        span: group["is_span"] == true,
        rows: local(&lines),
    };
    let pieces = if anchor {
        paired(&json!([q["candidate"]]))
    } else {
        paired(&q["members"])
    };
    formula::spatial::local_evidence(lane, &local(&pieces), decode(&q["median_height"]), anchor)
}

/// 直接使用生产判据，保持测试数据与线上分支分离。
pub(super) fn check(op: &str, q: &Value) -> Option<Value> {
    let s = |k: &str| q[k].as_str().unwrap();
    Some(match op {
        "has_sentence_words" => json!(roles::prose(s("text"), 3)),
        "display_math_has_prose" => json!(formula::display_prose(s("text"))),
        "substantial_formula_prose" => json!(formula::substantial(s("text"))),
        "formula_prefix_has_prose" => json!(formula::prose_prefix(s("prefix"))),
        "formula_component_has_left_prose" => json!(evidence(q, false)),
        "has_nearby_punctuated_formula_number_anchor" => json!(evidence(q, true)),
        "index_row_ends_in_page_number" => json!(index::ends_in_page_number(s("content"))),
        "is_table_note_text" => json!(regions::notes::explicit(s("text"))),
        "extract_auxiliary_table_note_marker" => json!(regions::notes::auxiliary(s("text"))),
        "is_structured_measure_value" => json!(table::output::header::measured(s("value"))),
        "font_signatures_share_emphasis_family" => json!(assembly::connect::emphasis_family(
            &decode(&q["first"]),
            &decode(&q["second"])
        )),
        "marginal_text_matches" => json!(margins::similar(
            &margins::normalized(s("first_text")),
            &margins::normalized(s("second_text"))
        )),
        "cell_row_separator" => json!(table::cell::separator(
            s("accumulated_content"),
            s("previous_line"),
            s("next_line")
        )),
        "char_inline_font_styles" => {
            let mut obj = q["char"].clone();
            if obj["char"].is_null() {
                obj["char"] = json!("");
            }
            let chars = characters(&mut json!([obj]));
            json!(table::styles::font(&chars[0]))
        }
        "connector_reading_glyphs" => {
            let mut glyphs: Vec<table::text::Glyph> = decode(&q["glyphs"]);
            table::cell::connectors(&mut glyphs);
            json!(glyphs)
        }
        _ => return None,
    })
}

/// 将局部双行视图转换为标题与正文共用的物理行，保持传入次序。
fn band(v: &Value) -> (Vec<Item>, title::Lane) {
    let ls = v.as_array().unwrap();
    lane_material(
        &mut json!({"lines":ls.iter().map(|v|&v[0]).collect::<Vec<_>>(),
        "local":ls.iter().map(|v|&v[1]).collect::<Vec<_>>(),"bounds":[0,0],"span":false}),
    )
}

/// 检查局部几何、样式与物理排序。对纯重排保留输入的全部元数据供逐字段对照。
pub(super) fn context(op: &str, q: &Value) -> Result<Value> {
    Ok(match op {
        "include_repeated_leading_index_section" | "unpaged_numbered_index_bands" => {
            index::check_selection(q)
        }
        "unruled_numbered_footnote_groups" => {
            let data = paired(&q["line_geometry"]);
            let mut rs = local(&data);
            rs.sort_by(|a, b| {
                a.b[1]
                    .total_cmp(&b.b[1])
                    .then_with(|| a.b[0].total_cmp(&b.b[0]))
            });
            json!(page::notes::groups::numbered(&rs, decode(&q["page_size"])))
        }
        "exclude_proven_blank_top_under_display_title" => {
            let mut s = synthetic(&mut q["source"].clone());
            let infos = decode::<Vec<docvortex_pdf::PdfImageInfo>>(&q["image_infos"]);
            source::raster::trim_top(&s.lines, &infos.iter().collect::<Vec<_>>(), &mut s.images);
            json!(s.images)
        }
        "native_header_word_parts" => {
            let ls = rows(&mut json!([q["line"]]));
            json!(regions::mixed::year_parts(&ls[0]).unwrap_or_else(|| vec![ls[0].bbox]))
        }
        "near_native_table_note" => {
            let ls = rows(&mut q["lines"].clone());
            json!(regions::mixed::nearby(
                &ls.iter().collect::<Vec<_>>(),
                decode(&q["bounds"]),
                decode(&q["em"])
            ))
        }
        "bounded_table_caption_annotations" => {
            let s = container(&mut q["source"].clone());
            json!(regions::captioned::bounded(
                &s,
                decode(&q["bounds"]),
                decode(&q["em"]),
                decode(&q["max_below_gap"])
            ))
        }
        "numbered_rule_captions" => rule_numbers(q),
        "separate_captioned_rule_groups" => {
            assert!(q["caption_edges"].is_null());
            json!(regions::bands::separate_numbered(
                decode(&q["groups"]),
                decode(&q["numbered"]),
                &decode::<Vec<_>>(&q["verticals"]),
                decode(&q["em"]),
                &mut vec![]
            ))
        }
        "local_inflated_pitch" | "inflated_lane_pitch" => {
            let l = &q["lane"];
            let (ls, mut lane) = band(&l["lines"]);
            lane.left = decode(&l["left"]);
            lane.right = decode(&l["right"]);
            lane.span = l["is_span"] == true;
            json!(assembly::inspect_pitch(
                &ls,
                lane,
                decode(&q["local_indices"])
            )?)
        }
        "two_line_numbered_lead" | "is_full_width_sentence_body_run" => {
            let (ls, lane) = band(&q["rows"]);
            let style = body_style(&q["profile"]);
            let index = decode(&q["index"]);
            if op == "two_line_numbered_lead" {
                json!(title::lane::continuation::two(
                    &ls,
                    &lane.rows,
                    index,
                    decode(&q["width"]),
                    style.body_height
                ))
            } else {
                json!(title::lane::continuation::sentences(
                    &ls,
                    &lane.rows,
                    index,
                    decode(&q["lane_width"]),
                    &style
                ))
            }
        }
        "connected_drawing_line_components" => {
            let d = &q["drawing_lines"];
            let lines = drawings(d);
            assert_eq!(lines.len(), d.as_array().unwrap().len());
            json!(
                graphics::paths::components(&lines, decode(&q["tolerance"]))
                    .iter()
                    .map(|ids| ids.iter().map(|&i| &d[i]).collect::<Vec<_>>())
                    .collect::<Vec<_>>()
            )
        }
        "sort_marginal_blocks" => {
            let blocks = raw_blocks(&mut q["blocks"].clone());
            let ids = page::reading::order::marginal(
                &blocks,
                decode(&q["page_size"]),
                (0..blocks.len()).collect(),
            );
            json!(ids.iter().map(|&i| &q["blocks"][i]).collect::<Vec<_>>())
        }
        _ => unreachable!(),
    })
}

/// 模拟同一行同时出现在原文和图注列表的共享身份，转正时使用原图注的局部坐标。
fn rule_numbers(q: &Value) -> Value {
    use regions::rules::Fragment;
    let lines = rows(&mut q["lines"].clone());
    let captions = paired(&q["captions"]);
    let mapped: Vec<Option<usize>> = decode(&q["caption_positions"]);
    let size = decode(&q["page_size"]);
    let angle = decode(&q["angle"]);
    let fs = lines
        .iter()
        .map(|line| Fragment {
            line,
            b: geo::rotate(line.bbox, size, angle),
        })
        .collect::<Vec<_>>();
    let cs = captions
        .0
        .iter()
        .enumerate()
        .map(|(i, raw)| Fragment {
            line: mapped[i].map_or(raw, |j| &lines[j]),
            b: captions.1[i],
        })
        .collect::<Vec<_>>();
    json!(regions::bands::numbered(&fs, &cs))
}
