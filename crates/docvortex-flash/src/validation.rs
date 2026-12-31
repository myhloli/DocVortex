//! 将原生阶段投影到冻结验收协议，只用于差分构建，不进入发行包。
pub(crate) mod details;
mod local_cases;
use super::*;
use docvortex_pdf::PdfPageSnapshot;
use serde_json::{Value, json};
/// 只投影当前组行检查需要的字段，并用原始索引保留字形成员顺序。
fn describe(item: &Item) -> Value {
    let mut v = json!(item);
    v["chars"] = json!(item.chars.iter().map(|c| c.char_idx).collect::<Vec<_>>());
    v
}
/// 分别运行无保护和首字保护的脚标分类，并调用公开词界 API。
fn features(item: &Item, g: &PdfPageTextGeometry) -> Result<Value> {
    let c = &item.chars;
    let roles = classify_char_script_roles(c, g, &HashSet::new())?;
    let paired = scripts::paired(c, &roles, g);
    let guarded = classify_char_script_roles(c, g, &HashSet::from([0]))?;
    let before = (1..c.len())
        .filter(|&i| needs_tight_space(&c[i - 1], &c[i], Some(g)))
        .collect::<Vec<_>>();
    let ligature = (0..c.len())
        .filter(|&i| is_ligature_expansion_space(c, i, Some(g)))
        .collect::<Vec<_>>();
    let cjk = (1..c.len().saturating_sub(1))
        .filter(|&i| is_generated_cjk_space(&c[i - 1], &c[i], &c[i + 1], Some(g)))
        .collect::<Vec<_>>();
    Ok(
        json!({"roles":roles,"paired":paired,"guarded":guarded,"before":before,"ligature":ligature,"cjk":cjk,"tight":join_tight_text(c,Some(g))}),
    )
}
/// 使用当前页完整快照从头运行，不读取任何参考中间结果。
pub fn evidence(
    page: &docvortex_pdf::PdfPage<'_>,
    s: &PdfPageSnapshot,
    keys: &[&str],
    full: Option<&Value>,
) -> Result<Value> {
    let mut out = json!({});
    let g = s.text_geometry();
    if keys.contains(&"table") || keys.contains(&"spatial") {
        let t = prepare_table_page(
            page,
            TablePageOptions {
                snapshot: Some(s),
                ..Default::default()
            },
        )?;
        out["table"] = json!({"page_size":t.page_size,"drawing_lines":t.drawing_lines,"rectangles":t.rectangles});
        if keys.contains(&"spatial") {
            out["spatial"] = json!([0, 90, 180, 270].map(|a| project_native_table_text(
                &t,
                [0., 0., s.page_size[0], s.page_size[1]],
                a
            )));
        }
    }
    for key in ["snapshot", "explicit"] {
        let dest = format!("{key}-writes");
        if !keys.contains(&key) && !keys.contains(&dest.as_str()) {
            continue;
        }
        let mut opts = TextEvidenceOptions {
            include_lines: true,
            ..Default::default()
        };
        if key == "snapshot" {
            opts.snapshot = Some(s);
            opts.supported_angles = &[0., 90., 180., 270.]
        } else {
            opts.geometry = Some(&g);
            opts.vector_geometry = Some(s.vector_geometry())
        }
        let ev = prepare_text_evidence(page, opts)?;
        if keys.contains(&dest.as_str()) {
            let mut tests = vec![];
            if !ev.lines.is_empty() {
                let lines=ev.lines.iter().map(|l|json!({"type":"text","content":l.text,"bbox":l.bbox.into_iter().enumerate().map(|(i,v)|v/ev.page_size[i%2]).collect::<Vec<_>>()})).collect();
                tests.push(Value::Array(lines));
            }
            if let Some(full) = full.filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
                tests.push(full.clone());
            }
            let mut results = vec![];
            for input in tests {
                let mut blocks: Vec<docvortex_schema::RawBlock> =
                    serde_json::from_value(input.clone()).unwrap();
                let mut diag = vec![];
                apply_text_evidence(&mut blocks, &ev, Some(&mut diag))?;
                results.push(json!({"blocks":input,"result":blocks,"diagnostics":diag}));
            }
            out[dest] = Value::Array(results);
        }
        if !keys.contains(&key) {
            continue;
        }
        let lines=ev.lines.iter().map(|v|json!({"bbox":v.bbox,"angle":v.angle,"text":v.text,"row_index":v.row_index,"chars":v.chars.iter().map(|c|c.char_idx).collect::<Vec<_>>()})).collect::<Vec<_>>();
        out[key] = json!({"page_size":ev.page_size,"lines":lines,"links":ev.links,"styles":ev.styles,"scripts":ev.scripts});
    }
    if !keys
        .iter()
        .any(|v| matches!(*v, "items" | "features" | "records" | "merged"))
    {
        return Ok(out);
    }
    let chars = &g.chars;
    let runs = lines::runs(chars, s.page_size, s.rotation, &[0., 90., 180., 270.])?;
    if keys.contains(&"records") {
        out["records"] = Value::Array(
            runs.runs
                .iter()
                .map(|r| {
                    let members = r
                        .indices
                        .iter()
                        .map(|&i| chars[i].char_idx)
                        .collect::<Vec<_>>();
                    let m = r.typography.map(|(h, w, idx, c, b, e, t)| {
                        (
                            h,
                            w,
                            idx.map(|i| &runs.signatures[i]),
                            c,
                            b,
                            e,
                            t,
                            r.typographic_scale,
                        )
                    });
                    json!([
                        r.text,
                        r.bbox,
                        r.angle,
                        members,
                        r.row_id,
                        r.run_index,
                        r.split,
                        r.formula,
                        r.coarse_fallback,
                        m,
                        r.paragraph_terminal
                    ])
                })
                .collect(),
        )
    }
    let items = lines::items(&runs, chars, s.page_size)?;
    if keys.contains(&"items") {
        out["items"] = Value::Array(items.iter().map(describe).collect())
    }
    if keys.contains(&"features") {
        out["features"] = Value::Array(
            items
                .iter()
                .map(|item| features(item, &g))
                .collect::<Result<_>>()?,
        )
    }
    if keys.contains(&"merged") {
        let merged = merge_text_line_clusters(items, s.page_size, &[])?;
        out["merged"] = Value::Array(merged.iter().map(describe).collect());
    }
    Ok(out)
}
use docvortex_pdf::{PdfDrawingLine, PdfLinkAnnotation};
use serde::de::DeserializeOwned;
/// 读取独立调用记录，错误时显示确切输入类型，避免错误记录与算法差异混淆。
pub(crate) fn decode<T: DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone())
        .unwrap_or_else(|e| panic!("{} {e}", std::any::type_name::<T>()))
}
/// 在测试适配层补齐上游轻量记录省略的字体字段，不影响产品字符协议。
pub(crate) fn characters(v: &mut Value) -> Vec<Char> {
    let Some(values) = v.as_array_mut() else {
        return vec![];
    };
    for (index, c) in values.iter_mut().enumerate() {
        if c["font"]["size"].is_number()
            && c["font"]["weight"].is_i64()
            && c["rotation"].is_number()
            && c["char_idx"].is_u64()
            && c["font"]["flags"].is_number()
        {
            continue;
        }
        let f = &c["font"];
        let weight = f["weight"]
            .as_f64()
            .or_else(|| f["weight"].as_str()?.parse::<f64>().ok())
            .unwrap_or(0.);
        c["font"] = json!({"name":f["name"].as_str().unwrap_or(""),"flags":f["flags"].as_i64().unwrap_or(0),"weight":if weight.is_finite(){weight as i32}else{0},"size":f["size"].as_f64().unwrap_or(0.)});
        if !c["rotation"].is_number() {
            c["rotation"] = 0.into()
        }
        if !c["char_idx"].is_u64() {
            c["char_idx"] = (usize::MAX - index).into()
        }
        if c["bbox"].is_null() {
            c["bbox"] = json!([0, 0, 0, 0])
        }
    }
    serde_json::from_value(v.take()).unwrap()
}
/// 还原指定的墨迹和基线侧表，与原字上保留的可选属性相互独立。
fn geometry(v: &mut Value) -> PdfPageTextGeometry {
    PdfPageTextGeometry {
        chars: characters(&mut v["all_chars"]),
        tight_bboxes: decode(&v["tight_bboxes"]),
        origins: decode(&v["origins"]),
        ..Default::default()
    }
}
/// 从原版测试中的实线或模拟对象提取排版使用的几何字段。
pub(crate) fn drawings(v: &Value) -> Vec<PdfDrawingLine> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let bbox = serde_json::from_value(d.get("bbox").unwrap_or(d).clone()).ok()?;
            let orientation = if d["orientation"] == "vertical" {
                docvortex_pdf::Orientation::Vertical
            } else {
                docvortex_pdf::Orientation::Horizontal
            };
            Some(PdfDrawingLine {
                start: [0.; 2],
                end: [0.; 2],
                bbox,
                width: d["width"].as_f64().unwrap_or(0.),
                orientation,
            })
        })
        .collect()
}
/// 反序列化本次差分所需的原始行，不把测试路径和预期结果传给分析逻辑。
pub(crate) fn rows(v: &mut Value) -> Vec<Item> {
    v.as_array_mut()
        .into_iter()
        .flatten()
        .map(|l| {
            let chars = characters(&mut l["chars"]);
            l["chars"] = json!([]);
            let mut x: Item = decode(l);
            x.chars = chars;
            x.refresh_marker();
            x.caption_start = l["caption_start"] == true;
            x.paragraph_formula_context = l["paragraph_formula_context"] == true;
            x.paragraph_group = l["paragraph_group"].as_i64();
            x.footnote_marker_start = l["footnote_marker_start"] == true;
            x.numbered_run_in_lead = l["numbered_run_in_lead"] == true;
            x.two_line_run_in_candidate = l["two_line_run_in_candidate"] == true;
            x.numbered_run_in_start = l["numbered_run_in_start"] == true;
            x.starts_lowercase = l["starts_lowercase"] == true;
            x.reference_start = l["reference_start"].as_bool();
            x.native_title_label_left = l["native_title_label_left"].as_f64();
            x.native_cjk_style = l.get("native_cjk_style").and_then(decode);
            x.dominant_rgb = l.get("dominant_rgb").and_then(decode);
            if l["edge_fonts"].is_array() {
                x.edge_fonts = decode(&l["edge_fonts"])
            }
            if l["native_math_words"].is_array() {
                x.native_math_words = decode(&l["native_math_words"])
            }
            if l["attested_hyphen_tails"].is_array() {
                x.attested_hyphen_tails = decode(&l["attested_hyphen_tails"])
            }
            if l["paint_samples"].is_array() {
                x.paint_samples = decode(&l["paint_samples"])
            }
            if l["note_marker_value"].is_string() {
                x.note_marker_value = decode(&l["note_marker_value"])
            }
            if l["numbered_heading_start"].is_boolean() {
                x.numbered_heading_start = l["numbered_heading_start"] == true
            }
            if l["wrapped_title_parts"].is_array() {
                x.wrapped_title_parts = Some(Box::new(
                    rows(&mut l["wrapped_title_parts"]).try_into().unwrap(),
                ))
            }

            x.title_band_id = l["title_band_id"].as_i64();
            x.structural_title = l["structural_title"] == true;
            x.explicit_section_title = l["explicit_section_title"] == true;
            x.title_suppressed = l["title_suppressed"] == true;
            x.style_scale_repaired = l["style_scale_repaired"] == true;
            if l["layout_glyph_ranges"].is_array() {
                x.layout_glyph_ranges = decode(&l["layout_glyph_ranges"])
            }
            if !l["interior_scripts"].is_null() {
                x.interior_scripts = decode(&l["interior_scripts"])
            }
            x
        })
        .collect()
}
/// 单次回放 Hybrid TXT 直接调用；对同一证据写到两个独立目标以验证可复用性。
pub fn direct(op: &str, mut q: Value) -> Result<Value> {
    if matches!(op, "diagnose" | "major_missing_visual") && q.get("self").is_some() {
        let p = diagnostic_page(&q);
        let (issues, reason) = p.diagnose(
            &decode::<Vec<_>>(&q["blocks"]),
            q["page_index"].as_u64().unwrap_or(0) as usize,
        );
        return Ok(if op == "diagnose" {
            json!(issues)
        } else {
            json!(reason)
        });
    }
    if let Some(answer) = details::check(op, &q) {
        return Ok(answer);
    }
    match op {
        "attach_vector_formula_text_numbers"
        | "inline_vector_formula_prose_sources"
        | "join_open_vector_equation_rows" => Ok(formula::vector::vector_context(op, &q)),
        "physical_row_dense_baseline_pairs" => Ok(table::vector::dense_rows(&q)),
        "exclude_prose_spanning_rule_drafts" => Ok(regions::bands::inspect_prose(
            &container(&mut q["source"].clone()),
            &q,
        )),
        "repair_extreme_local_font_metrics" => Ok(geometry::local_metrics(&q)),
        "compact_prepared_lines" => check_early_math("compact", q),
        "include_repeated_leading_index_section"
        | "unpaged_numbered_index_bands"
        | "unruled_numbered_footnote_groups"
        | "exclude_proven_blank_top_under_display_title"
        | "native_header_word_parts"
        | "near_native_table_note"
        | "bounded_table_caption_annotations"
        | "numbered_rule_captions"
        | "separate_captioned_rule_groups"
        | "local_inflated_pitch"
        | "inflated_lane_pitch"
        | "two_line_numbered_lead"
        | "is_full_width_sentence_body_run"
        | "connected_drawing_line_components"
        | "sort_marginal_blocks" => details::context(op, &q),
        "numbered_title"
        | "repaired_title"
        | "drop_letter"
        | "hanging_letter"
        | "drop_cap_word"
        | "bar_axis"
        | "outside_prose"
        | "closed_grid"
        | "heading_panels"
        | "sentence_predecessor"
        | "short_caption"
        | "keep_formula"
        | "domain_suffix" => Ok(local_cases::check(op, q)),
        "caption_marker" => Ok(json!(annotations::strong(q["text"].as_str().unwrap()))),
        "note_marker" => Ok(json!(annotations::strong_note(q["text"].as_str().unwrap()))),
        "caption_tail" => {
            let bs = raw_blocks(&mut json!([q["seed"], q["candidate"]]));
            Ok(json!(assembly::captions::matches(
                &bs[0],
                &bs[1],
                decode(&q["median_height"])
            )))
        }
        "equation_marker" => Ok(json!(formula::marker(q["text"].as_str().unwrap()))),
        "equation_suffix" => Ok(json!(formula::trailing(q["text"].as_str().unwrap()))),
        "lane_boundary" | "cjk_prose" | "cjk_entries" => {
            let (ls, lane) = lane_material(&mut q);
            Ok(json!(assembly::observed_breaks(
                &ls,
                &lane,
                decode(&q["metrics"]),
                q["detector"].as_str().unwrap_or(op),
                q["page_height"].as_f64()
            )))
        }
        "numbered_panels" => {
            let bs = raw_blocks(&mut q["blocks"]);
            Ok(json!(page::reading::observed_panels(
                &bs,
                decode(&q["groups"])
            )))
        }
        "image_bands" | "peers" | "nested_display" | "tighten" | "bind" | "reading" => {
            check_association(op, q)
        }
        "wrap" | "titles_join" | "headers_join" | "columns" | "repeat" | "caption_join"
        | "split_notes" | "members_join" | "local_lists" => check_paragraphs(op, q),
        "assemble" => {
            let ls = rows(&mut q["lines"]);
            let data = assembly::build(
                &ls,
                decode(&q["page_size"]),
                assembly::Options {
                    tables: &decode::<Vec<_>>(&q["table_bboxes"]),
                    drawings: &drawings(&q["drawing_lines"]),
                    equations: &decode::<Vec<_>>(&q["equation_bboxes"]),
                    groups: &decode::<Option<Vec<_>>>(&q["page_footnote_groups"])
                        .unwrap_or_default(),
                    index: decode(&q["page_index"]),
                    visuals: &decode::<Option<Vec<_>>>(&q["visual_bboxes"]).unwrap_or_default(),
                    layout: None,
                },
            )?;
            Ok(assembled(&data))
        }
        "footnote_groups" => {
            let (v, used) = assembly::footnotes::grouped(
                &rows(&mut q["lines"]),
                &decode::<Vec<_>>(&q["source_groups"]),
                decode(&q["page_size"]),
            );
            Ok(json!([assembled(&v), used]))
        }
        "bullets" | "breaks" => check_edges(op, q),
        "mixed_math" | "numbered_bands" | "anchored_math" | "split_math" | "fraction_sentences"
        | "calculation_rows" | "detached_bands" | "spatial_math" | "display_math" => {
            check_display_math(op, q)
        }
        "dense_rows" | "resolved_rows" | "post_runs" => {
            let ls = rows(&mut q["lines"]);
            let size = decode(&q["page_size"]);
            let result = match op {
                "dense_rows" => {
                    lines::merge::dense::restore(ls, size, &decode::<Vec<_>>(&q["table_bboxes"]))?
                }
                "resolved_rows" => lines::merge::resolved::headings(ls, size)?,
                _ => {
                    lines::merge::resolved::prose(ls, size, &decode::<Vec<_>>(&q["table_bboxes"]))?
                }
            };
            Ok(describe_rows(&result))
        }
        "bilingual" | "appendix" | "quote" | "table_fields" | "cjk_metrics" | "display"
        | "inline_prose" => check_native_roles(op, q),
        "doc_body" | "lane_profile" | "lane_titles" | "page_titles" | "title_profile" => {
            check_profiles(op, q)
        }
        "aside" | "note_lane" | "page_notes" | "image_notes" => check_notes(op, q),
        "repeated_visual_headers"
        | "repeated_page_marginals"
        | "split_marginal_row_companions"
        | "single_page_compound_headers"
        | "rule_delimited_headers"
        | "rule_delimited_footers"
        | "page_number_outer_companions"
        | "page_footnote_trailing_footers"
        | "isolated_first_page_footer"
        | "decorations"
        | "hyphens" => check_document_notes(op, q),
        "canonical_candidates"
        | "canonical_titles"
        | "unknown_weight"
        | "caption_tails"
        | "reference_regions"
        | "reference_lines"
        | "front_matter"
        | "small_titles"
        | "explicit_sections"
        | "type_reset"
        | "body_sections"
        | "promote"
        | "item_titles"
        | "runin_titles"
        | "panel_titles"
        | "hanging_titles"
        | "wrapped_titles"
        | "displaced"
        | "short_cjk"
        | "metric_titles"
        | "sentences" => check_structural(op, q),
        "visual_tables" => {
            let s = synthetic(&mut q);
            Ok(json!(regions::visual::collect(&s)))
        }
        "caption" => {
            let mut s = container(&mut q["source"]);
            Ok(json!(graphics::caption::build(
                &mut s,
                &decode(&q["caption_line_indices"]),
                &decode::<Vec<Box4>>(&q["table_bboxes"]),
                &decode::<Vec<Box4>>(&q["code_bboxes"])
            )?))
        }
        "partitions" => {
            let s = container(&mut q["source"]);
            Ok(json!(graphics::partitions::build(
                &s,
                &decode::<Vec<Box4>>(&q["graphic_cores"]),
                &decode::<Vec<Box4>>(&q["existing"])
            )?))
        }
        "form_boxes" => {
            let mut s = container(&mut q["source"]);
            Ok(json!(graphics::form::select(&mut s)))
        }
        "form_blocks" => {
            let s = container(&mut q["source"]);
            Ok(json!(graphics::form::build(
                &s,
                &decode::<Vec<Box4>>(&q["form_bboxes"]),
                &decode(&q["claimed_line_indices"])
            )?))
        }
        "detached" => {
            let groups = q["groups"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .map(rows)
                .collect::<Vec<_>>();
            let refs = groups
                .iter()
                .map(|g| g.iter().collect())
                .collect::<Vec<_>>();
            Ok(json!(formula::detached(
                &refs,
                decode(&q["source"]["page_size"]),
                q["source"]["collect_layout_diagnostics"] == true
            )?))
        }
        "deferred" => check_deferred(q),
        "fraction" => {
            let lines = rows(&mut q["lines"]);
            Ok(json!(graphics::blocks::fraction(
                &lines.iter().collect::<Vec<_>>(),
                &drawings(&q["rules"]),
                decode(&q["core"]),
                decode(&q["em"])
            )))
        }
        "piecewise" | "crop_ink" | "seam" | "interior" | "derived" | "eq_spacing" | "leading"
        | "terminal" | "compact" => check_early_math(op, q),
        "parallel" => {
            let raw = q["retain_chars"] == true;
            let lines = rows(&mut q["lines"]);
            let output = graphics::parallel::split(
                lines,
                &drawings(&q["drawing_lines"]),
                &decode::<Vec<Box4>>(&q["image_bboxes"]),
                &decode::<Vec<Box4>>(&q["table_bboxes"]),
                decode(&q["page_size"]),
                q["source_index_start"].as_i64().unwrap_or(0),
            )?;
            let mut v = describe_rows(&output);
            if raw {
                for (r, l) in v.as_array_mut().unwrap().iter_mut().zip(output) {
                    r["chars"] = json!(
                        l.chars
                            .iter()
                            .map(|c| json!({"char":c.text,"bbox":c.bbox}))
                            .collect::<Vec<_>>()
                    )
                }
            }
            Ok(v)
        }
        "visual_runs" | "resplit" | "partition" | "realign" => check_resplit(op, q),
        "proof" => {
            use base64::Engine;
            let data = base64::engine::general_purpose::STANDARD
                .decode(q["pdf"].as_str().unwrap())
                .unwrap();
            let doc = docvortex_pdf::PdfDocument::open(data).map_err(|e| invalid(e.to_string()))?;
            let page = doc.page(0).map_err(|e| invalid(e.to_string()))?;
            Ok(json!(page.verify_raster_repaint(
                decode(&q["original"]),
                decode(&q["overlay"]),
                decode(&q["vector"])
            )?))
        }
        "outlined_grids" => {
            let s = container(&mut q["source"]);
            Ok(json!(regions::outlined(
                &s,
                &decode::<Vec<Box4>>(&q["covered"])
            )))
        }
        "tiles" => Ok(json!(graphics::raster::tiles(
            decode(&q["bboxes"]),
            decode(&q["page_size"])
        ))),
        "raster_blocks" | "repaints" | "vector_formulas" => check_rasters(op, q),
        "graphic_blocks" => check_graphic(q),
        "index" => {
            let mut lines = rows(&mut q["lines"]);
            let (blocks, claimed) = index::extract(
                &mut lines,
                decode(&q["page_size"]),
                &decode::<Vec<Box4>>(&q["container_bboxes"]),
                q["require_heading"] == true,
                q["require_explicit_heading"] == true,
                q["collect_layout_diagnostics"] == true,
            );
            Ok(
                json!({"blocks":blocks,"claimed":claimed,"roles":lines.iter().map(|l|&l.semantic_type).collect::<Vec<_>>() }),
            )
        }
        "rule_code" | "code_candidates" | "background" => {
            let mut s = container(&mut q["source"]);
            let excluded: Vec<Box4> = decode(&q["excluded_bboxes"]);
            let ids = q["claimed_line_indices"]
                .as_array()
                .map(|_| decode(&q["claimed_line_indices"]))
                .unwrap_or_default();
            Ok(match op {
                "rule_code" => json!(code::ruled(&mut s, &excluded, &ids)),
                "code_candidates" => json!(code::candidates(&s, &excluded, &ids)),
                _ => json!(code::background(
                    &s,
                    &excluded,
                    &ids,
                    &rows(&mut q["marginal_lines"])
                )),
            })
        }
        "diagram" | "axes" | "filled" | "strong_scene" | "isolated" | "stacked"
        | "descriptions" | "rings" | "bars" | "multi_grid" => {
            let mut s = synthetic(&mut q["source"]);
            Ok(graphics::check(&mut s, op, &q["args"], &q["kwargs"]))
        }
        "page_number" => Ok(json!(
            margins::number(q["text"].as_str().unwrap()).map(|n| n.to_string())
        )),
        "margin_text" => Ok(json!(margins::similar(
            &margins::normalized(q["a"].as_str().unwrap()),
            &margins::normalized(q["b"].as_str().unwrap())
        ))),
        "table_blocks" => {
            let v = &mut q["source"];
            let mut s = synthetic(v);
            s.page_index = v["page_index"].as_u64().unwrap_or_default() as usize;
            s.roles.diagnostics = v["collect_layout_diagnostics"] == true;
            s.snap.geometry.tight_bboxes = decode(&q["tight"]);
            s.snap.geometry.origins = decode(&q["origins"]);
            let mut cs: Vec<regions::Candidate> = decode(&q["candidates"]);
            for (i, c) in cs.iter_mut().enumerate() {
                if let Some(v) = q["owners"].get(i.to_string()) {
                    c.confirmed = decode(v)
                }
            }
            let out = table::output::blocks(
                &mut s,
                &mut cs,
                &decode(&q["calibrated"]),
                q["mock_html"].as_str(),
                q["mock_projection"].as_str(),
            );
            let mut independent: Option<Vec<Box4>> = decode(&q["independent"]);
            if let Some(v) = &mut independent {
                v.extend(out.independent)
            }
            Ok(
                json!({"tables":out.tables,"annotations":out.annotations,"claimed":out.claimed,"independent":independent}),
            )
        }
        "table_boundary" | "regions" => {
            let v = &mut q["source"];
            let mut s = synthetic(v);
            s.page_index = v["page_index"].as_u64().unwrap_or(0) as usize;
            s.roles.previous = decode(&v["previous_table_grid"]);
            s.snap.trusted = v.get("trusted_text_bboxes").map(decode).unwrap_or_default();
            Ok(regions::check(&s, &q))
        }
        "forms" | "marginals" | "separators" => check_forms(op, q),
        "repair" => check_repair(q),
        "geometry" => check_geometry(q),
        "fixture_pages" => fixture_pages(q),
        "offsets" => Ok(json!(geometry::offsets(
            &decode::<Vec<[f64; 4]>>(&q["samples"]),
            decode(&q["em_height"])
        ))),
        "grid" => Ok(table::check_grid(q)),
        "tag_sort" => Ok(json!(tagged::order::sort(
            q["blocks"].as_array().unwrap(),
            decode(&q["size"])
        ))),
        "tag_merge" => Ok(json!(tagged::order::merge(
            decode(&q["trusted"]),
            decode(&q["fallback"]),
            decode(&q["size"])
        ))),
        "tag_order" => {
            use base64::Engine;
            let document = q["data"].as_str().map(|s| {
                docvortex_pdf::PdfDocument::open(
                    base64::engine::general_purpose::STANDARD.decode(s).unwrap(),
                )
                .unwrap()
            });
            let mut pages: Vec<Vec<Value>> = decode(&q["pages"]);
            let marked: Vec<(usize, Size)> = decode(&q["marked"]);
            let repairs = tagged::order::prefer(
                &mut pages,
                &marked,
                &decode(&q["roles"]),
                document.as_ref(),
                !q["ua"].is_null(),
            );
            Ok(json!({"pages":pages,"repairs":repairs}))
        }
        "normalize" => {
            let mut pages: Vec<Vec<docvortex_schema::RawBlock>> = decode(&q["model"]);
            docvortex_common::content::normalize_pdf_model_text(&mut pages);
            Ok(json!(pages))
        }
        "numeric_regions" => {
            let (page, _, _) = table_input(&mut q);
            let lines: Vec<(String, Box4, i64)> = decode(&q["lines"]);
            let lines = lines
                .into_iter()
                .map(|(s, b, i)| Item::new(s, b, 0, i, vec![]))
                .collect::<Vec<_>>();
            let excluded: Vec<Box4> = decode(&q["excluded"]);
            Ok(json!(table::detect_aligned_numeric_tables(
                &page, &lines, &excluded
            )))
        }
        "numbered" => {
            let chars = characters(&mut q["chars"]);
            let content = q["content"].as_str().unwrap();
            Ok(json!(
                table::output::algorithm::project(
                    &chars,
                    decode(&q["bbox"]),
                    decode(&q["angle"]),
                    content
                )
                .as_deref()
                .unwrap_or(content)
            ))
        }
        "render_table" => {
            let (t, b, a) = table_input(&mut q);
            let tracks: Option<[Vec<f64>; 2]> = decode(&q["grid_tracks"]);
            let tracks = tracks.as_ref().map(|[x, y]| (x.as_slice(), y.as_slice()));
            let styled = q["preserve_font_styles"] == true;
            let printed = q["preserve_printed_spacing"] == true;
            let result = table::materialize(table::Region::new(&t, b, a), styled, printed, tracks)?;
            if !styled && !printed && tracks.is_none() {
                let api = recover_table_region(&t, b, a).map_err(|e| e.0)?;
                assert_eq!(
                    api,
                    result.as_ref().map(|(s, v)| PdfTableResult {
                        html: s.clone(),
                        source: v.source.clone(),
                        confidence: v.confidence,
                        diagnostics: v.diagnostics.clone()
                    })
                );
            }
            Ok(json!(result))
        }
        "evaluate" | "recover" | "diagnose" => {
            let (t, b, a) = table_input(&mut q);
            table::evaluate_direct(
                op,
                table::Region::new(&t, b, a),
                q["selection_fault"] == "corrupt_cells",
            )
        }
        "repeated" | "seams" | "single" => {
            if op == "seams" {
                q["table_input"] = q["table"].take()
            }
            let (t, b, a) = table_input(&mut q);
            Ok(table::refinement(op, q, table::Region::new(&t, b, a)))
        }
        "text_grid" | "row_group" | "column_group" | "body" | "rowspan" | "aligned"
        | "centered" | "banded_numeric" | "multi" | "rule_band" | "hybrid" | "nested"
        | "interleaved" => {
            let (t, b, a) = table_input(&mut q);
            Ok(table::variant(op, table::Region::new(&t, b, a)))
        }
        "vector" => {
            let (t, b, a) = table_input(&mut q);
            Ok(table::check_vector(
                table::Region::new(&t, b, a),
                q["diagnose"] == true,
            ))
        }
        "prepare" => {
            let (t, b, a) = table_input(&mut q);
            let prepared = table::Region::new(&t, b, a).prepare();
            Ok(json!({"text":prepared.text,"primitive_count":prepared.primitive_count}))
        }
        "ocr" => Ok(json!(project_table_text(
            &q["ocr_result"],
            decode(&q["table_size"])
        ))),
        "spatial" => Ok(json!(table::project_pdf_spatial_text(
            &characters(&mut q["chars"]),
            decode(&q["region_bbox"]),
            decode(&q["angle"]),
            q["preserve_blank_rows"] == true,
            q["infer_tight_spaces"] == true
        ))),
        "tokens" => {
            let g = geometry(&mut q);
            let c = characters(&mut q["chars"]);
            let cells = c
                .iter()
                .map(|c| inline::tokens::Cell::new(c, &g))
                .collect::<Vec<_>>();
            let raw: Vec<ScriptRole> = decode(&q["roles"]);
            Ok(json!(inline::tokens::refine(
                &c,
                &cells,
                &g,
                &raw,
                q["formula_region"] == true
            )))
        }
        "styles" => Ok(json!(inline::detection::styles(
            &rows(&mut q["lines"]),
            &drawings(&q["drawing_lines"])
        )?)),
        "links" => {
            let links: Vec<PdfLinkAnnotation> = decode(&q["annotations"]);
            Ok(json!(inline::detection::links(
                &rows(&mut q["lines"]),
                &links
            )))
        }
        "scripts" => {
            let g = geometry(&mut q);
            Ok(json!(inline::roles::detect(
                &rows(&mut q["lines"]),
                decode(&q["page_size"]),
                &g,
                &drawings(&q["drawing_lines"]),
                &[]
            )?))
        }
        "space_lines" => Ok(json!(prepare_spacing_lines(
            &rows(&mut q["lines"]),
            decode::<Option<HashSet<usize>>>(&q["space_before"]).as_ref()
        ))),
        "spaces" => {
            let mut blocks: Vec<docvortex_schema::RawBlock> = decode(&q["blocks"]);
            apply_spacing_lines(
                &mut blocks,
                &decode::<Vec<PdfTextSpacingLine>>(&q["lines"]),
                decode(&q["size"]),
            );
            Ok(json!(blocks))
        }
        "apply" => {
            let mut blocks: Vec<docvortex_schema::RawBlock> = decode(&q["blocks"]);
            let ev: PdfTextEvidence = decode(&q["evidence"]);
            let mut diagnostics = vec![];
            let mut replay = blocks.clone();
            apply_text_evidence(&mut blocks, &ev, Some(&mut diagnostics))?;
            apply_text_evidence(&mut replay, &ev, None)?;
            assert_eq!(replay, blocks);
            Ok(json!({"blocks":blocks,"diagnostics":diagnostics}))
        }
        _ => crate::risk::direct(op, q),
    }
}
/// 从轻量字符还原表格上下文，缺省书写方向沿用表格方向，已标记的非有限输入按原字恢复。
fn table_input(q: &mut Value) -> (PdfTablePage, Box4, i32) {
    let input = &mut q["table_input"];
    let angle: i32 = decode(&input["angle"]);
    for (i, c) in input["chars"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        if c["char_idx"].is_null() {
            c["char_idx"] = i.into()
        }
        if c["writing_angle"].is_null() {
            c["writing_angle"] = (angle as f64).to_radians().into()
        }
    }
    let mut g = PdfPageTextGeometry {
        chars: characters(&mut input["chars"]),
        ..Default::default()
    };
    let bbox = decode(&input["table_bbox"]);
    let page_size = decode(&input["page_size"]);
    let drawing_lines = decode(&input["drawing_lines"]);
    let rectangles = decode(&input["rectangles"]);
    if let Some(indices) = q["nonfinite_angles"].as_array() {
        for i in indices {
            g.chars[i.as_u64().unwrap() as usize].writing_angle = f64::NAN
        }
    }
    if q["tight_bboxes"].is_object() {
        g.tight_bboxes = decode(&q["tight_bboxes"])
    }
    if q["origins"].is_object() {
        g.origins = decode(&q["origins"])
    }
    (
        PdfTablePage {
            page_size,
            drawing_lines,
            rectangles,
            geometry: g,
        },
        bbox,
        angle,
    )
}

/// 保留完整行成员、字形范围和语义特征，消除哈希集合遍历顺序差异。
pub(crate) fn describe_line(item: &Item) -> Value {
    let mut v = describe(item);
    v["caption_start"] = json!(item.caption_start);
    v["interior_scripts"] = json!(item.interior_scripts);
    v["style_scale_repaired"] = json!(item.style_scale_repaired);
    v["paragraph_formula_context"] = json!(item.paragraph_formula_context);
    v["edge_fonts"] = json!(item.edge_fonts);
    v["native_title_label_left"] = json!(item.native_title_label_left);
    v["paragraph_group"] = json!(item.paragraph_group);
    v["title_band_id"] = json!(item.title_band_id);
    v["structural_title"] = json!(item.structural_title);
    v["explicit_section_title"] = json!(item.explicit_section_title);
    v["title_suppressed"] = json!(item.title_suppressed);
    v["native_cjk_style"] = json!(item.native_cjk_style);
    v["reference_start"] = json!(item.reference_start);
    v["footnote_marker_start"] = json!(item.footnote_marker_start);
    v["note_marker_value"] = json!(item.note_marker_value);
    v["numbered_heading_start"] = json!(item.numbered_heading_start);
    v["layout_glyph_ranges"] = json!(item.layout_glyph_ranges);
    v["numbered_run_in_lead"] = json!(item.numbered_run_in_lead);
    v["attested_hyphen_tails"] = json!(item.attested_hyphen_tails);
    v["two_line_run_in_candidate"] = json!(item.two_line_run_in_candidate);
    v["numbered_run_in_start"] = json!(item.numbered_run_in_start);
    v["starts_lowercase"] = json!(item.starts_lowercase);
    v["paint_samples"] = json!(item.paint_samples);
    v["dominant_rgb"] = json!(item.dominant_rgb);
    v["native_math_words"] = json!(
        item.native_math_words
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
    );
    v["wrapped_title_parts"] = json!(
        item.wrapped_title_parts
            .as_ref()
            .map(|pair| pair.iter().map(describe_line).collect::<Vec<_>>())
    );
    v
}
/// 投影页面源记录，文字成员使用原件字符索引。
pub(crate) fn raw_source(s: &source::Source) -> Value {
    let o = &s.snap.objects;
    json!({"page_size":s.size,"page_index":s.page_index,
 "chars":s.chars.iter().map(|c|c.char_idx).collect::<Vec<_>>(),
 "lines":s.lines.iter().map(describe_line).collect::<Vec<_>>(),
 "drawing_lines":s.drawings.iter().map(|d|table::NativeTableRule{bbox:d.bbox,width:d.width,orientation:d.orientation}).collect::<Vec<_>>(),
 "image_bboxes":s.images,"signature_bboxes":o.signature_bboxes,"form_bboxes":o.form_bboxes,"form_infos":o.form_infos,
 "path_infos":s.snap.paths,"text_visibility_uncertain":o.text_visibility_uncertain,"trusted_text_bboxes":s.snap.trusted,"raw_vector_summary":s.summary,"images":o.image_infos})
}
/// 从真实页面执行选定分支，既不接收预期字符也不接收预期块。
pub fn pipe(
    doc: &docvortex_pdf::PdfDocument,
    residual: bool,
    layout: bool,
    ids: Option<&[usize]>,
    kinds: &[&str],
) -> Result<Vec<Value>> {
    let tag = if residual {
        Some(
            tagged::prepare_tagged_analysis(doc, ids, layout)?
                .ok_or_else(|| invalid("Missing structure"))?,
        )
    } else {
        None
    };
    let mut audit = page::Audit {
        rows: vec![],
        keys: kinds,
    };
    page::native(
        doc,
        ids.map_or(doc.page_count(), <[usize]>::len),
        tag.as_ref(),
        layout,
        None,
        &mut audit,
    )?;
    let out = audit.rows;
    Ok(out)
}
/// 对坐标键字典采用按坐标排序的键值对数组，空字典保留协议中的对象形态。
fn keyed<T: Serialize>(list: &[(Box4, T)]) -> Value {
    if list.is_empty() {
        return json!({});
    }
    let mut items = list.iter().collect::<Vec<_>>();
    items.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    json!(items)
}
/// 文档级过滤后仍保存各次放置和页边证据，后续页面操作不会写回原件。
pub(crate) fn source_page(s: &source::Source) -> Value {
    let mut v = raw_source(s);
    v.as_object_mut().unwrap().remove("images");
    let r = &s.raster;
    v.as_object_mut().unwrap().extend(json!({
 "publication_bboxes":s.roles.publications,"discarded_raster_forms":r.discarded,"form_member_sources":keyed(&s.roles.members),"form_path_sources":keyed(&s.roles.paths),"retained_page_forms":s.roles.retained,
 "previous_table_grid":s.roles.previous,"raster_callout_bboxes":keyed(&r.callouts),"raster_caption_rows":keyed(&r.captions),
 "raster_composite_infos":r.composites,"collect_layout_diagnostics":s.roles.diagnostics,
 "layout_raster_fingerprints":r.fingerprints.as_deref().map(keyed),"inset_base_bboxes":r.insets
 }).as_object().unwrap().clone());
    v
}
/// 从上游定向测试的裸图元构建输入。轻量桩没有完整文件，省略的字段不从结果回填。
fn synthetic(v: &mut Value) -> Source {
    let mut lines = rows(&mut v["lines"]);
    for (l, r) in lines
        .iter_mut()
        .zip(v["lines"].as_array().into_iter().flatten())
    {
        l.caption_start = r["caption_start"].as_bool().unwrap_or(false);
        l.paragraph_group = r["paragraph_group"].as_i64();
        l.refresh_marker();
    }
    let chars = characters(&mut v["chars"]);
    let geometry = PdfPageTextGeometry::from_chars(chars.clone());
    let mut objects = docvortex_pdf::PdfPageObjects::default();
    if let Some(b) = v.get("form_bboxes") {
        objects.form_bboxes = decode(b)
    }
    if let Some(b) = v.get("signature_bboxes") {
        objects.signature_bboxes = decode(b)
    }
    let paths = v.get("path_infos").map(decode).unwrap_or_default();
    let drawings = drawings(&v["drawing_lines"]);
    let snap = source::Snapshot {
        geometry,
        paths,
        drawings: drawings.clone(),
        trusted: vec![],
        objects,
        owned: false,
    };
    Source {
        roles: Default::default(),
        size: v.get("page_size").map(decode).unwrap_or_default(),
        page_index: 0,
        snap,
        lines,
        chars,
        drawings,
        summary: (0, 0, 0),
        images: v.get("image_bboxes").map(decode).unwrap_or_default(),
        raster: Default::default(),
        styles: vec![],
        links: vec![],
        spaces: vec![],
        reference_header: false,
    }
}
/// 直接从原测试保存的文字、字形、线段和路径构造准备页。回放跨页分类到块归一化，保留行内物化前的真实输出。
fn fixture_pages(mut q: Value) -> Result<Value> {
    let values = q["pages"].as_array_mut().unwrap();
    let mut audit = page::Audit {
        rows: vec![json!({}); values.len()],
        keys: &["final"],
    };
    let plan = geometry::Plan::default();
    let mut pages = Vec::with_capacity(values.len());
    for (n, v) in values.iter_mut().enumerate() {
        let mut s = synthetic(v);
        s.page_index = n;
        // 行内的单字信息不会自动成为调用者显式提供的整页侧表。两条路径分别恢复。
        s.snap.geometry.tight_bboxes = decode(&v["tight"]);
        s.snap.geometry.origins = decode(&v["origins"]);
        s.roles.previous = decode(&v["previous_table_grid"]);
        s.snap.trusted = decode(&v["trusted_text_bboxes"]);
        let (prepared, _) = page::prepare(&mut s, &plan, &[], &[], None, &mut audit)?;
        pages.push(prepared);
    }
    let profiles = page::profiles(&mut pages)?;
    if q["references"] == true {
        page::references::mark(&mut pages)
    }
    for (n, p) in pages.iter_mut().enumerate() {
        page::emit::finish(p, n, &profiles, None, &mut audit)?;
    }
    Ok(Value::Array(
        audit.rows.iter_mut().map(|v| v["final"].take()).collect(),
    ))
}
/// 对模拟字形侧表比较完整计划、初次应用与允许纵向修复时的行级状态。
fn check_geometry(mut q: Value) -> Result<Value> {
    let mut sources = vec![];
    for p in q["pages"].as_array_mut().unwrap() {
        p["page_size"] = p["size"].clone();
        let mut s = synthetic(p);
        let g = &mut p["geometry"];
        s.snap.geometry = PdfPageTextGeometry {
            chars: characters(&mut g["chars"]),
            tight_bboxes: decode(&g["tight_bboxes"]),
            origins: decode(&g["origins"]),
            loose_bboxes: decode(&g["loose_bboxes"]),
        };
        sources.push(s)
    }
    let pages = sources.iter().map(geometry::Page::from).collect::<Vec<_>>();
    let plan = if q["force_layout"] == true {
        geometry::Plan::measure(&pages, true)?
    } else {
        geometry::Plan::build(&pages)?
    };
    let apply = |trim: bool| {
        sources.iter().enumerate().map(|(i,s)|{
  let mut page=s.lines.clone();plan.apply(i,&mut page,trim);
  page.iter().map(|l|json!({"bbox":l.bbox,"source_bbox":l.source_bbox,"ink_bbox":l.ink_bbox,"baseline":l.baseline,"em_height":l.em_height,"effective_height":l.effective_height,
                 "geometry_state":l.geometry_state,"geometry_confidence":l.geometry_confidence,"split_y_candidate":l.split_y_candidate,"style_scale_repaired":l.style_scale_repaired})).collect::<Vec<_>>()
 }).collect::<Vec<_>>()
    };
    Ok(json!({"plan":plan.diagnostics(),"before":apply(false),"after":apply(true)}))
}
/// 用已提供的回调应答比较候选批次、回写后的字符位置和标记更新，不向分析器提供候选答案。
fn check_repair(mut q: Value) -> Result<Value> {
    let mut lines = rows(&mut q["lines"]);
    for l in &mut lines {
        l.refresh_marker()
    }
    let mut chars = characters(&mut q["chars"]);
    let mut g = PdfPageTextGeometry {
        chars: chars.clone(),
        tight_bboxes: decode(&q["tight"]),
        ..Default::default()
    };
    let mut calls = vec![];
    let changed = repair::Context {
        next: decode(&q["start"]),
        callback: &mut |batch| {
            calls.push(json!(batch));
            Ok(decode(&q["answer"]))
        },
    }
    .apply(
        &mut lines,
        &mut chars,
        &mut g,
        decode(&q["page"]),
        decode(&q["size"]),
        &decode(&q["errors"]),
    )?;
    let project = |chars: &[Char]| {
        json!(
            chars
                .iter()
                .map(|c| (c.char_idx, &c.text))
                .collect::<Vec<_>>()
        )
    };
    let result=lines.iter().map(|l|json!({"text":l.text,"marker":l.note_marker_value,"numbered":l.numbered_heading_start,"terminal":l.paragraph_terminal,"chars":project(&l.chars)})).collect::<Vec<_>>();
    Ok(json!({"calls":calls,"lines":result,"chars":changed.then(||project(&g.chars))}))
}
/// 验证页边和 Form 更新后仍能追溯原始路径和字形成员。
fn check_forms(op: &str, mut q: Value) -> Result<Value> {
    let mut sources = q["pages"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .map(|v| {
            let mut s = synthetic(v);
            s.snap.objects.form_infos = decode(&v["form_infos"]);
            s.roles.members = if v["form_member_sources"].is_array() {
                decode(&v["form_member_sources"])
            } else {
                vec![]
            };
            s.roles.paths = if v["form_path_sources"].is_array() {
                decode(&v["form_path_sources"])
            } else {
                vec![]
            };
            s.roles.retained = decode(&v["retained_page_forms"]);
            s.raster.discarded = decode(&v["discarded_raster_forms"]);
            s
        })
        .collect::<Vec<_>>();
    match op {
        "marginals" => margins::raw(&mut sources),
        "forms" => forms::normalize(&mut sources)?,
        _ => return Ok(json!(margins::separators(&sources))),
    }
    Ok(Value::Array(
        sources
            .iter()
            .map(|s| {
                json!({
                    "boxes":s.snap.objects.form_bboxes,"retained":s.roles.retained,
                    "members":keyed(&s.roles.members),"paths":keyed(&s.roles.paths),
                    "depths":s.snap.paths.iter().map(|p|p.form_depth).collect::<Vec<_>>(),
                    "types":s.lines.iter().map(|l|l.semantic_type.as_deref()).collect::<Vec<_>>()
                })
            })
            .collect(),
    ))
}

/// 补齐容器使用的页面归属证据，保留原始编号，不从预期结果推断。
fn container(v: &mut Value) -> Source {
    let mut s = synthetic(v);
    s.page_index = v["page_index"].as_u64().unwrap_or_default() as usize;
    s.roles.diagnostics = v["collect_layout_diagnostics"] == true;
    s.snap.trusted = v.get("trusted_text_bboxes").map(decode).unwrap_or_default();
    s.raster.discarded = v
        .get("discarded_raster_forms")
        .map(decode)
        .unwrap_or_default();
    s.roles.members = v["form_member_sources"]
        .as_array()
        .map(|_| decode(&v["form_member_sources"]))
        .unwrap_or_default();
    s.roles.paths = v["form_path_sources"]
        .as_array()
        .map(|_| decode(&v["form_path_sources"]))
        .unwrap_or_default();
    s.raster.composites = v
        .get("raster_composite_infos")
        .map(decode)
        .unwrap_or_default();
    s.roles.publications = v.get("publication_bboxes").map(decode).unwrap_or_default();
    s.roles.retained = v.get("retained_page_forms").map(decode).unwrap_or_default();
    s.snap.objects.form_infos = v.get("form_infos").map(decode).unwrap_or_default();
    s.roles.previous = v.get("previous_table_grid").and_then(decode);
    s
}

/// 比对延迟填色区的全部行属性，首轮认领不得提前丢掉有竞争关系的文字。
pub(crate) fn filled_regions(regions: &[graphics::filled::Region]) -> Value {
    Value::Array(regions.iter().map(|r|json!({"bbox":r.bbox,"members":r.members.iter().map(describe_line).collect::<Vec<_>>() })).collect())
}
/// 同时验证独立图、延迟图、图体成员归属和留给分式的完整行。
fn check_graphic(mut q: Value) -> Result<Value> {
    let mut s = container(&mut q["source"]);
    let occupied = decode(&q["claimed_line_indices"]);
    let cores = decode::<Option<Vec<Box4>>>(&q["strong_core_bboxes"])
        .unwrap_or_else(|| graphics::strong(&mut s));
    let all = q["all_lines"].is_array().then(|| rows(&mut q["all_lines"]));
    let refs = all.as_ref().map(|a| a.iter().collect::<Vec<_>>());
    let scene = graphics::blocks::detect(
        &s,
        &decode::<Vec<Box4>>(&q["table_bboxes"]),
        &occupied,
        &cores,
        refs.as_deref(),
        !q["deferred"].is_null(),
    );
    let out = graphics::blocks::assign(
        &mut s,
        scene,
        &occupied,
        &decode(&q["fully_linked_line_indices"]),
    )?;
    Ok(
        json!({"blocks":out.blocks,"claimed":out.claimed,"deferred":q["deferred"].is_array().then(||filled_regions(&out.deferred)),
 "owners":q["members_by_block"].is_object().then_some(&out.owners),"detached":q["detached_groups"].is_array().then_some(&out.detached)}),
    )
}

/// 源块原样留存，只有确实合并的图件替换来源块和文字。
fn check_deferred(mut q: Value) -> Result<Value> {
    let regions = q["regions"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .map(|r| graphics::filled::Region {
            bbox: decode(&r["bbox"]),
            members: rows(&mut r["members"]),
        })
        .collect::<Vec<_>>();
    let mut blocks = q["blocks"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .map(|v| Assembled {
            members: rows(&mut v["_text_lines"].clone()),
            value: v.take(),
        })
        .collect::<Vec<_>>();
    graphics::filled::materialize(
        &mut blocks,
        &regions,
        decode(&q["size"]),
        q["layout"] == true,
    )?;
    Ok(Value::Array(blocks.into_iter().map(|v| v.value).collect()))
}

/// 分别核实几何规划、原件取证的调用次序、位图输出和文字归属。
fn check_rasters(op: &str, mut q: Value) -> Result<Value> {
    let s = container(&mut q["source"]);
    let boxes = |k: &str| {
        q[k].as_array()
            .unwrap()
            .iter()
            .filter_map(|b| geo::normalize(serde_json::from_value(b["bbox"].clone()).ok(), false))
            .collect::<Vec<_>>()
    };
    if op == "repaints" {
        let mut calls = vec![];
        let (rest, frames, used) = graphics::raster::repaint::resolve(
            &s,
            &boxes("graphics"),
            &boxes("fixed"),
            &decode(&q["links"]),
            |n, a, b, c| {
                let answer = q["answers"][calls.len()] == true;
                calls.push((n, a, b, c));
                Ok(answer)
            },
        )?;
        return Ok(json!({"boxes":rest,"confirmed":frames,"consumed":used,"calls":calls}));
    }
    let fixed = boxes("container_blocks");
    let claimed = decode(&q["claimed_line_indices"]);
    if op == "vector_formulas" {
        return Ok(json!(formula::vector::build(&s, &fixed, &claimed)));
    }
    Ok(json!(graphics::raster::build(
        &s,
        &s.images,
        &fixed,
        &claimed,
        &decode::<Option<Vec<Box4>>>(&q["confirmed_bboxes"]).unwrap_or_default()
    )?))
}

/// 按来源行和字符编号核实二次切分、样式继承及不安全映射时的降级。
fn check_resplit(op: &str, mut q: Value) -> Result<Value> {
    use page::resplit::*;
    if matches!(op, "partition" | "realign") {
        let mut styles = decode(&q["style_lines"]);
        let mut links = decode(&q["link_lines"]);
        let boxes = q.get("line_bboxes").map(decode).unwrap_or_default();
        let mut changes = Mapping::new();
        for (id, v) in q["resplits"].as_object_mut().unwrap() {
            let source = rows(&mut json!([v["source"]])).remove(0);
            let members = rows(&mut v["members"]);
            changes.insert(id.parse().unwrap(), Split { source, members });
        }
        realign(&mut styles, &mut links, &boxes, &changes);
        return Ok(json!([styles, links]));
    }
    let visual = decode::<Option<BTreeMap<usize, Box4>>>(&q["visual_bboxes"]).unwrap_or_default();
    let size = decode(&q["page_size"]);
    if op == "visual_runs" {
        let mut input = rows(&mut json!([q["line"]])).remove(0);
        let output = runs(
            &mut input,
            size,
            &visual,
            decode(&q["preserve_vertical_bbox"]),
        )?;
        return Ok(describe_rows(&output));
    }
    let lines = rows(&mut q["lines"]);
    let start = q["source_index_start"]
        .as_i64()
        .unwrap_or_else(|| following(&lines));
    let (lines, changes) = split(lines, size, &visual, start)?;
    let changes = changes
        .into_iter()
        .map(|(k, v)| {
            (
                k.to_string(),
                json!({"source":describe_line(&v.source),"members":describe_rows(&v.members)}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    Ok(json!([describe_rows(&lines), changes]))
}
/// 保留原生行顺序与完整的判定属性。
pub(crate) fn describe_rows(rows: &[Item]) -> Value {
    Value::Array(rows.iter().map(describe_line).collect())
}

/// 用完整来源行回放数学排版，结果同时核实公式文字、字形成员与剩余行的全部属性。
fn check_early_math(op: &str, mut q: Value) -> Result<Value> {
    let mut input = rows(&mut q["lines"]);
    let size = q.get("page_size").map(decode).unwrap_or_default();
    let rules = drawings(&q["rules"]);
    match op {
        "derived" => {
            let blocks = formula::derivation::extract(
                &mut input,
                &rules,
                &decode::<Vec<Box4>>(&q["barriers"]),
                size,
                q["diagnostics"] == true,
            )?;
            return Ok(json!([blocks, describe_rows(&input)]));
        }
        "terminal" => {
            return Ok(terminal_rows(&page::terminal::collect(
                &input,
                &decode::<Vec<Box4>>(&q["containers"]),
                size,
                &rules,
            )?));
        }
        "compact" => page::compact::run(&mut input, size, q["collect_layout_diagnostics"] == true)?,
        "piecewise" => {
            return Ok(json!(formula::ink::piecewise(
                &input.iter().collect::<Vec<_>>()
            )));
        }
        "crop_ink" => {
            return Ok(json!(formula::ink::crops(
                &input.iter().collect::<Vec<_>>()
            )));
        }
        "interior" => page::script::interior(&mut input, size)?,
        "seam" => return Ok(seams(&page::script::seams(&input, size)?)),
        "eq_spacing" => formula::spacing(&mut input),
        "leading" => input = formula::leading(input, &rules, size)?,
        _ => return Err(invalid(op)),
    }
    Ok(describe_rows(&input))
}

/// 保留句末宿主对应的全部原始编号；空映射维持对象形式。
pub(crate) fn terminal_rows(rows: &page::terminal::Rows) -> Value {
    if rows.is_empty() {
        json!({})
    } else {
        json!(
            rows.iter()
                .map(|(keys, line)| (keys, describe_line(line)))
                .collect::<Vec<_>>()
        )
    }
}

/// 文字接缝的来源和文本共同构成键，非空时以排序键值对保存。
pub(crate) fn seams(rows: &page::script::Seams) -> Value {
    if rows.is_empty() {
        json!({})
    } else {
        json!(
            rows.iter()
                .map(|(key, line)| (key, describe_line(line)))
                .collect::<Vec<_>>()
        )
    }
}

/// 单独追踪行角色，避免把辅助判定的正确性混入下游组段结果。
fn role_state(lines: &[Item]) -> Value {
    Value::Array(
        lines
            .iter()
            .map(|l| {
                json!([
                    l.source_index,
                    l.semantic_type,
                    l.title_suppressed,
                    l.paragraph_group,
                    l.paragraph_terminal,
                    l.title_band_id,
                    l.structural_title,
                    l.explicit_section_title,
                    l.caption_start
                ])
            })
            .collect(),
    )
}
/// 对比单个标题或正文判定器，同时核对是否真的改变了行的属性。
fn check_native_roles(op: &str, mut q: Value) -> Result<Value> {
    let mut lines = rows(&mut q["lines"]);
    let initial = role_state(&lines);
    let size = q.get("page_size").map(decode).unwrap_or_default();
    let n = q["page_index"].as_u64().unwrap_or_default() as usize;
    match op {
        "quote" => title::prose::quotes(&mut lines),
        "inline_prose" => title::prose::inline(&mut lines, &decode::<Vec<_>>(&q["regions"])),
        "table_fields" => title::native::fields(&mut lines, &decode::<Vec<_>>(&q["table_bboxes"])),
        "bilingual" => title::native::bilingual(&mut lines),
        "appendix" => title::native::appendix(&mut lines, size),
        "display" => title::display::classify(
            &mut lines,
            &rows(&mut q["reference_lines"]),
            &decode::<Vec<_>>(&q["shared"]),
            size,
            &decode::<Vec<_>>(&q["visual_bboxes"]),
            &decode::<Vec<_>>(&q["table_bboxes"]),
            n,
        ),
        "cjk_metrics" => {
            title::native::cjk(&mut lines, size, &decode::<Vec<_>>(&q["containers"]), n)
        }
        _ => return Err(invalid(op)),
    }
    let result = role_state(&lines);
    Ok(json!({"roles":result,"changed":result!=initial}))
}

/// 对照页面脚注候选与落在原始行上的语义，验证单栏、通栏及提前压缩后的重复判定。
fn check_notes(op: &str, mut q: Value) -> Result<Value> {
    use page::notes;
    let mut input = rows(&mut q["lines"]);
    if op == "note_lane" {
        let [left, right] = decode(&q["bounds"]);
        let local = decode::<Vec<Box4>>(&q["local"]);
        let rows = input
            .iter()
            .zip(local)
            .enumerate()
            .map(|(i, (line, b))| lines::Row {
                i,
                line,
                b,
                h: line.height(b),
            })
            .collect();
        let lane = lines::lanes::Lane {
            left,
            right,
            span: q["span"] == true,
            rows,
        };
        return Ok(json!(notes::lanes::members(
            &lane,
            decode(&q["rule_bbox"]),
            decode(&q["local_page_size"]),
            q["page_median_height"].as_f64().unwrap_or_default(),
            q["lane_width_reference"].as_f64().unwrap_or_default(),
            q["allow_column_width_rule"] == true,
            q["lower_barrier_y"].as_f64()
        )));
    }
    let size = decode(&q["page_size"]);
    let tables = q
        .get("table_bboxes")
        .map(decode::<Vec<Box4>>)
        .unwrap_or_default();
    let rules = drawings(&q["drawing_lines"]);
    let mut groups = Value::Null;
    match op {
        "aside" => notes::aside(&mut input, size),
        "image_notes" => notes::image(
            &mut input,
            &decode::<Vec<_>>(&q["image_bboxes"]),
            &tables,
            &rules,
            size,
            q["reference_body_height"].as_f64(),
        ),
        "page_notes" => {
            groups = json!(notes::classify(
                &mut input,
                &tables,
                &rules,
                size,
                &decode::<Option<Vec<_>>>(&q["visual_bboxes"]).unwrap_or_default(),
                &rows(&mut q["reference_lines"])
            ))
        }
        _ => return Err(invalid(op)),
    }
    Ok(json!({"groups":groups,"roles":input.iter().map(|l|&l.semantic_type).collect::<Vec<_>>()}))
}

/// 对轻量页面逐字段投影，单独的样式与链接在输入及最终物化时核对。
pub(crate) fn prepared(p: &page::Prepared) -> Value {
    json!({"page_size":p.size,"remaining_lines":describe_rows(&p.lines),"table_bboxes":p.tables,
      "drawing_lines":p.drawings.iter().map(|d|table::NativeTableRule{bbox:d.bbox,width:d.width,orientation:d.orientation}).collect::<Vec<_>>(),
      "fixed_blocks":p.fixed,"deferred_filled_regions":p.filled.iter().map(|r|json!({"bbox":r.bbox,"members":describe_rows(&r.members)})).collect::<Vec<_>>(),
      "deferred_raster_captions":keyed(&p.captions),"bullet_paths":p.bullets,"terminal_rows":terminal_rows(&p.terminal),
      "canonical_formula_geometry":p.use_canonical,"canonical_formula_source_lines":describe_rows(&p.canonical),
      "page_footnote_groups":p.groups,"reference_regions":p.references,"numbered_references":p.numbered,"bracketed_reference_numbers":p.bracketed,
      "script_lines":p.scripts,"formula_candidate_lines":describe_rows(&p.candidates),"formula_ink_bboxes":p.ink,
      "formula_crop_ink":p.crops,"piecewise_conditions":p.branches,"table_body_profile_lines":describe_rows(&p.table_body),
      "reference_running_heading":p.reference_heading,"form_expansion":p.expansion.as_ref().map(|(q,boxes)|json!({"prepared":prepared(q),"evidence":layout_page(q),"style_lines":q.styles,"link_lines":q.links,"boxes":boxes})),"preserve_non_title_roles":p.preserve,"script_seams":seams(&p.seams)})
}

/// 序列化前按类别与位置给页边图案指纹排序，空映射仍为对象。
pub(crate) fn layout_page(p: &page::Prepared) -> Value {
    let Some(page) = p.layout.as_ref() else {
        return Value::Null;
    };
    layout_evidence(page)
}
/// 按可移植表示投影页边对象键，普通正文证据不作任何变换。
fn layout_evidence(page: &diagnostics::Page) -> Value {
    let mut v = json!(page);
    let mut keys = page.marginal_visual_keys.iter().collect::<Vec<_>>();
    keys.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    keys.dedup_by(|a, b| a.0 == b.0);
    v["marginal_visual_keys"] = if keys.is_empty() {
        json!({})
    } else {
        json!(keys)
    };
    v
}
/// 按调用边界还原已压缩页面的判定材料，独立比对原函数对行角色和图形类别的所有写入。
fn document_material(v: &mut Value) -> page::Prepared {
    page::Prepared {
        size: decode(&v["page_size"]),
        lines: rows(&mut v["remaining_lines"]),
        tables: decode(&v["table_bboxes"]),
        drawings: drawings(&v["drawing_lines"]),
        fixed: decode(&v["fixed_blocks"]),
        groups: decode(&v["page_footnote_groups"]),
        use_canonical: v["canonical_formula_geometry"] == true,
        reference_heading: v["reference_running_heading"] == true,
        references: v["reference_regions"]
            .as_array()
            .map(|_| decode(&v["reference_regions"]))
            .unwrap_or_default(),
        numbered: v["numbered_references"] == true,
        bracketed: v["bracketed_reference_numbers"] == true,
        preserve: v["preserve_non_title_roles"] == true,
        ..Default::default()
    }
}
/// 每条分类规则单独回放，避免最终结果相同掩盖中间角色错误。
fn check_document_notes(op: &str, mut q: Value) -> Result<Value> {
    use page::notes::document as doc;
    let mut pages = q["pages"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .map(document_material)
        .collect::<Vec<_>>();
    match op {
        "decorations" => doc::decorations(&mut pages),
        "hyphens" => doc::hyphens(&mut pages),
        "repeated_visual_headers" => doc::visual(&mut pages),
        "repeated_page_marginals" => doc::repeated(&mut pages),
        "single_page_compound_headers" => doc::compound(&mut pages),
        "isolated_first_page_footer" => doc::trailing::first(&mut pages),
        _ => {
            for p in &mut pages {
                match op {
                    "split_marginal_row_companions" => doc::companions(p),
                    "rule_delimited_headers" => doc::ruled::header(p),
                    "rule_delimited_footers" => doc::ruled::footer(p),
                    "page_number_outer_companions" => doc::ruled::outer(p),
                    "page_footnote_trailing_footers" => doc::trailing::after(p),
                    _ => unreachable!(),
                }
            }
        }
    }
    Ok(Value::Array(pages.iter().map(|p|json!({"roles":p.lines.iter().map(|l|(&l.semantic_type,l.structural_title,l.explicit_section_title,&l.attested_hyphen_tails)).collect::<Vec<_>>(),"types":p.fixed.iter().map(|v|&v["type"]).collect::<Vec<_>>()})).collect()))
}
/// 单独重建未重排的栏内几何，避免行号相同时引用到其它栏成员。
fn lane_material(q: &mut Value) -> (Vec<Item>, title::Lane) {
    let ls = rows(&mut q["lines"]);
    let [left, right]: Size = decode(&q["bounds"]);
    let geometry = decode::<Vec<Box4>>(&q["local"])
        .into_iter()
        .enumerate()
        .map(|(i, b)| title::Slot {
            i,
            b,
            h: ls[i].height(b),
        })
        .collect();
    (
        ls,
        title::Lane {
            left,
            right,
            span: q["span"] == true,
            rows: geometry,
        },
    )
}
/// 还原整页或局部标题判据共用的正文样式。
fn body_style(v: &Value) -> title::BodyStyle {
    title::BodyStyle {
        body_height: decode(&v["body_height"]),
        body_weight: decode(&v["body_weight"]),
        body_font: decode(&v["body_font"]),
        regular_gap: decode(&v["regular_gap"]),
        body_row_count: decode(&v["body_row_count"]),
        style_support: if v["style_support"].is_array() {
            decode::<Vec<_>>(&v["style_support"]).into_iter().collect()
        } else {
            Default::default()
        },
    }
}
/// 栏内字体集按签名排序，空映射不转为数组。
fn check_profiles(op: &str, mut q: Value) -> Result<Value> {
    match op {
        "title_profile" => {
            let pages = q["pages"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .map(document_material)
                .collect::<Vec<_>>();
            Ok(json!(title::prototype::infer(
                &pages,
                decode::<Option<_>>(&q["document_body_profile"]).as_ref()
            )?))
        }
        "doc_body" => {
            let pages = q["pages"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .map(|v| {
                    let mut p = document_material(v);
                    p.table_body = rows(&mut v["table_body_profile_lines"]);
                    p
                })
                .collect::<Vec<_>>();
            Ok(json!(title::profile::body(
                &pages,
                q["use_canonical_scale"] == true
            )))
        }
        "page_titles" => {
            let mut ls = rows(&mut q["lines"]);
            title::pages::classify(
                &mut ls,
                decode(&q["page_size"]),
                title::pages::Options {
                    page: decode(&q["page_index"]),
                    containers: &decode::<Vec<_>>(&q["container_bboxes"]),
                    captions: &decode::<Option<Vec<_>>>(&q["caption_container_bboxes"])
                        .unwrap_or_default(),
                    prose: &decode(&q["prose_sources"]),
                    body: decode::<Option<_>>(&q["document_body_profile"]).as_ref(),
                    titles: decode::<Option<_>>(&q["document_title_profile"]).as_ref(),
                },
            )?;
            Ok(role_state(&ls))
        }
        "lane_titles" => {
            let (mut ls, lane) = lane_material(&mut q);
            let v = &q["profile"];
            let style = body_style(v);
            title::lane::classify(
                &mut ls,
                &lane,
                &style,
                &title::lane::Context {
                    size: [
                        decode(&q["local_page_width"]),
                        decode(&q["local_page_height"]),
                    ],
                    boxes: &decode::<Vec<_>>(&q["container_bboxes"]),
                    bottom: decode(&q["document_title_bottom"]),
                    preserve: q["preserve_front_matter_boundaries"] == true,
                    gaps: &decode(&q["physical_gaps"]),
                    suppressed: &decode(&q["grid_title_suppressions"]),
                    page: decode(&q["page_index"]),
                    body: decode::<Option<_>>(&q["document_body_profile"]).as_ref(),
                    titles: decode::<Option<_>>(&q["document_title_profile"]).as_ref(),
                },
            );
            Ok(role_state(&ls))
        }
        "lane_profile" => {
            let (ls, mut lane) = lane_material(&mut q);
            let profile = lane.profile(&ls)?;
            let styles = if profile.style_support.is_empty() {
                json!({})
            } else {
                json!(profile.style_support.iter().collect::<Vec<_>>())
            };
            Ok(
                json!({"profile":{"body_font":profile.body_font,"body_height":profile.body_height,"body_weight":profile.body_weight,"body_row_count":profile.body_row_count,"style_support":styles,"regular_gap":profile.regular_gap},"order":lane.rows.iter().map(|r|ls[r.i].source_index).collect::<Vec<_>>() }),
            )
        }
        _ => unreachable!(),
    }
}
/// 增加校准状态、文献起点及编号引导语在邻行上的副作用。
fn struct_roles(ls: &[Item]) -> Value {
    let mut state = role_state(ls);
    for (v, l) in state.as_array_mut().unwrap().iter_mut().zip(ls) {
        v.as_array_mut().unwrap().extend([
            json!(l.style_scale_repaired),
            json!(l.reference_start),
            json!(l.numbered_run_in_start),
        ]);
    }
    state
}
/// 逐条回放结构判定并严格比较所有关联来源，不由后续排序覆盖差异。
fn check_structural(op: &str, mut q: Value) -> Result<Value> {
    let d = decode::<Option<title::Body>>(&q["document_body_profile"]);
    let mut pages = q["pages"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .map(document_material)
        .collect::<Vec<_>>();
    match op {
        "reference_regions" => page::references::mark(&mut pages),
        "reference_lines" | "small_titles" => {
            let mut p = document_material(&mut q["page"]);
            if op == "reference_lines" {
                page::references::entries(&mut p)
            } else {
                title::document::small(&mut p, decode(&q["page_index"]))
            }
            return Ok(struct_roles(&p.lines));
        }
        "front_matter" => {
            let mut input = rows(&mut q["lines"]);
            page::references::front(&mut input, decode(&q["page_size"]));
            return Ok(struct_roles(&input));
        }
        "canonical_candidates" => {
            for (n, p) in pages.iter_mut().enumerate() {
                let ids = title::document::candidates(
                    &p.lines,
                    n,
                    p.size,
                    p.preserve,
                    &title::prototype::containers(p),
                    d.as_ref().unwrap(),
                )?;
                for i in ids {
                    p.lines[i].semantic_type = Some("paragraph_title".into());
                    p.lines[i].structural_title = true
                }
            }
        }
        "canonical_titles" => title::document::classify(
            &mut pages,
            d.as_ref(),
            decode::<Option<_>>(&q["legacy_body_profile"]).as_ref(),
            decode::<Option<_>>(&q["document_title_profile"]).as_ref(),
        )?,
        "unknown_weight" => title::document::unknown(&mut pages),
        "caption_tails" => {
            return Ok(json!(title::pages::continuations(
                &rows(&mut q["lines"]),
                &decode::<Vec<_>>(&q["visuals"])
            )));
        }
        _ => {
            let mut ls = rows(&mut q["lines"]);
            let size = q.get("page_size").map(decode).unwrap_or_default();
            let boxes = q
                .get("container_bboxes")
                .map(decode::<Vec<Box4>>)
                .unwrap_or_default();
            let d = d.as_ref();
            match op {
                "explicit_sections" => title::sections::explicit(&mut ls, size, &boxes, d),
                "type_reset" => title::sections::reset(&mut ls, size, &boxes, d),
                "body_sections" => title::sections::regular(&mut ls, size, &boxes, d)?,
                "runin_titles" => title::panels::runin(&mut ls, size),
                "panel_titles" => title::panels::classify(
                    &mut ls,
                    &decode::<Vec<Box4>>(&q["images"]),
                    decode(&q["page_width"]),
                ),
                "hanging_titles" => title::tails::hanging(&mut ls),
                "wrapped_titles" => {
                    title::tails::wrapped(&mut ls, size)?;
                    return Ok(describe_rows(&ls));
                }
                "metric_titles" => {
                    title::panels::metric(&mut ls, size)?;
                    return Ok(describe_rows(&ls));
                }
                "displaced" => {
                    title::tails::displaced(&mut ls, &decode::<Vec<Box4>>(&q["image_bboxes"]))
                }
                "short_cjk" => title::tails::short(&mut ls),
                "sentences" => title::tails::sentences(&mut ls),
                "item_titles" => title::sections::items(&mut ls, d),
                "promote" => title::sections::promote(
                    &mut ls,
                    size,
                    decode(&q["page_index"]),
                    &boxes,
                    d,
                    &decode(&q["title_candidate_source_indices"]),
                ),
                _ => unreachable!(),
            }
            return Ok(struct_roles(&ls));
        }
    }
    Ok(Value::Array(pages.iter().map(|p|json!({"roles":struct_roles(&p.lines),"canonical":p.use_canonical,"regions":p.references,"numbered":p.numbered,"bracketed":p.bracketed})).collect()))
}
/// 单独比较空间公式与退让给正文的行，尤其保留横线、右端编号与原字形来源。
fn check_display_math(op: &str, mut q: Value) -> Result<Value> {
    let ls = rows(&mut q["lines"]);
    let size = decode(&q["page_size"]);
    let tables = q
        .get("table_bboxes")
        .map(decode::<Vec<Box4>>)
        .unwrap_or_default();
    match op {
        "display_math" => {
            let drawings = q["drawing_lines"]
                .is_array()
                .then(|| drawings(&q["drawing_lines"]));
            let crops: Option<formula::ink::Crops> = decode(&q["crop_ink"]);
            let branches: Option<formula::ink::Branches> = decode(&q["piecewise_conditions"]);
            let visuals = decode::<Vec<_>>(&q["visual_bboxes"]);
            let mut terminal = vec![];
            for pair in q["terminal_rows"].as_array_mut().into_iter().flatten() {
                terminal.push((
                    decode(&pair[0]),
                    rows(&mut json!([pair[1].take()])).pop().unwrap(),
                ));
            }
            let options = formula::display::Options {
                tables: &tables,
                size,
                drawings: drawings.as_deref(),
                crops: crops.as_ref(),
                branches: branches.as_ref(),
                visuals: &visuals,
                terminal: &terminal,
            };
            let (blocks, ls) = if let Some(v) = q.get("component_fixtures") {
                let mut pairs = decode::<[(Vec<Value>, std::collections::BTreeSet<i64>); 2]>(v);
                for (vs, _) in &mut pairs {
                    for v in vs {
                        v["bbox"] = json!(graphics::bbox(v));
                    }
                }
                formula::display::injected(ls, options, pairs)?
            } else {
                formula::display::build(ls, options)?
            };
            Ok(json!([blocks, describe_rows(&ls)]))
        }
        "spatial_math" => {
            let mut ls = ls;
            let crops: Option<formula::ink::Crops> = decode(&q["crop_ink"]);
            let state = formula::spatial::analyze(
                &mut ls,
                &tables,
                size,
                &drawings(&q["drawing_lines"]),
                crops.as_ref(),
            )?;
            Ok(json!([
                state.result.0,
                state.result.1,
                describe_rows(&state.paragraphs),
                ls.iter()
                    .map(|l| l.paragraph_formula_context)
                    .collect::<Vec<_>>()
            ]))
        }
        "detached_bands" => {
            let rules = q["drawing_lines"]
                .is_array()
                .then(|| drawings(&q["drawing_lines"]));
            let flags = ls.iter().map(formula::detached_prose).collect::<Vec<_>>();
            if q["_prose_flags"].is_array() && json!(flags) != q["_prose_flags"] {
                return Ok(json!({"flags":flags}));
            }
            Ok(json!(formula::cluster::recover(
                &ls.iter().collect::<Vec<_>>(),
                &flags,
                &tables,
                size,
                rules.as_deref(),
                &decode::<Vec<_>>(&q["visual_bboxes"])
            )?))
        }
        "mixed_math" => Ok(json!(formula::fragments::mixed(
            &ls,
            &Default::default(),
            &tables,
            size
        )?)),
        "anchored_math" => Ok(json!(formula::fragments::anchored(
            &ls,
            &Default::default(),
            &tables,
            size
        )?)),
        "numbered_bands" => Ok(json!(formula::bands::spatial(
            &ls,
            &tables,
            size,
            &drawings(&q["rules"])
        )?)),
        "split_math" => Ok(json!(formula::fragments::split(&ls, &tables, size)?)),
        "fraction_sentences" => Ok(describe_rows(&formula::sentences::fractions(
            ls,
            &drawings(&q["rules"]),
            size,
        )?)),
        "calculation_rows" => {
            let mut blocks = decode(&q["formula_blocks"]);
            let ls = formula::sentences::calculations(
                ls,
                size,
                &decode::<Vec<_>>(&q["ink_boxes"]),
                &mut blocks,
                &decode::<Vec<_>>(&q["barriers"]),
            )?;
            Ok(json!([blocks, describe_rows(&ls)]))
        }
        _ => unreachable!(),
    }
}
/// 验收旋转后的段落分隔，模拟行使用与生产相同的有效高度。
fn check_edges(op: &str, mut q: Value) -> Result<Value> {
    if op == "bullets" {
        q["bounds"] = json!([0, 0]);
        let (ls, lane) = lane_material(&mut q);
        return Ok(json!(assembly::bullets(&ls, &lane.rows)));
    }
    let (ls, lane) = lane_material(&mut q["lane"]);
    assembly::inspect(
        &ls,
        lane,
        &assembly::Environment {
            size: decode(&q["size"]),
            angle: decode(&q["angle"]),
            tables: &decode::<Vec<_>>(&q["tables"]),
            axes: &decode::<Vec<_>>(&q["axes"]),
            visuals: &decode::<Vec<_>>(&q["visuals"]),
            page_height: decode(&q["height"]),
            page_index: decode(&q["index"]),
            bullets: &decode(&q["bullets"]),
        },
    )
}
/// 仅在验收侧将行引用还原到与固定版本相同的内部数据快照。
pub(crate) fn assembled(v: &[Assembled]) -> Value {
    Value::Array(
        v.iter()
            .map(|b| {
                let mut value = b.value.clone();
                if let Some(n) = value["_annotation_band_parent"].as_u64() {
                    let image = v
                        .iter()
                        .filter(|b| b.kind() == "image")
                        .nth(n as usize)
                        .unwrap();
                    value["_annotation_band_parent"] = image.value.clone();
                }
                if !b.members.is_empty() || value.get("_text_lines").is_some() {
                    value["_text_lines"] = describe_rows(&b.members);
                }
                value
            })
            .collect(),
    )
}
/// 按基线的对象结构恢复普通块与成员行，保持缺失字段和空行列表的区别。
fn raw_blocks(v: &mut Value) -> Vec<Assembled> {
    v.as_array_mut()
        .unwrap()
        .iter_mut()
        .map(|b| {
            let mut value = b.take();
            let mut members = vec![];
            if let Some(mut v) = value.as_object_mut().unwrap().remove("_text_lines") {
                members = rows(&mut v);
                if members.is_empty() {
                    value["_text_lines"] = json!([]);
                }
            }
            Assembled { value, members }
        })
        .collect()
}
/// 独立核对每轮重排的全部内部成员，不使用文件名或预期结果判断块类型。
fn check_paragraphs(op: &str, mut q: Value) -> Result<Value> {
    let blocks = raw_blocks(&mut q["blocks"]);
    let size = q.get("page_size").map(decode).unwrap_or_default();
    let out = match op {
        "wrap" => assembly::captions::wrap(blocks, &decode::<Vec<_>>(&q["image_bboxes"]), size)?,
        "caption_join" => assembly::captions::captions(
            blocks,
            &decode::<Vec<_>>(&q["image_bboxes"]),
            &decode::<Option<Vec<_>>>(&q["numeric_grid_bboxes"]).unwrap_or_default(),
        ),
        "split_notes" => assembly::captions::notes(blocks, &decode::<Vec<_>>(&q["image_bboxes"])),
        "titles_join" => assembly::headings::titles(blocks),
        "headers_join" => assembly::headings::headers(blocks),
        "columns" => assembly::headings::columns(blocks, size, decode(&q["page_index"])),
        "repeat" => assembly::headings::repeated(blocks, size),
        "members_join" => assembly::members::overlapping(blocks, size),
        "local_lists" => assembly::lists::split(blocks, &decode::<Vec<_>>(&q["paths"])),
        _ => unreachable!(),
    };
    Ok(assembled(&out))
}
/// 按真实身份序号绑定公式和图像，在每一步比对原地更新后的完整块序列。
fn check_association(op: &str, mut q: Value) -> Result<Value> {
    let mut blocks = raw_blocks(&mut q["blocks"]);
    let size = q.get("page_size").map(decode).unwrap_or_default();
    match op {
        "reading" => {
            let order = page::reading::sort(&mut blocks, size, decode(&q["regions"]));
            let all = assembled(&blocks);
            return Ok(Value::Array(
                order.iter().map(|&i| all[i].clone()).collect(),
            ));
        }
        "bind" => {
            let regions = annotations::bind(&mut blocks, size, q["merge"] == true);
            return Ok(json!({"blocks":assembled(&blocks),"regions":regions}));
        }
        "image_bands" => annotations::recover(&mut blocks, &drawings(&q["drawing_lines"])),
        "peers" => formula::peers::reconcile(
            &mut blocks,
            decode::<Vec<_>>(&q["equations"]),
            size,
            &drawings(&q["rules"]),
            &decode::<Vec<_>>(&q["formula_ink_bboxes"]),
        ),
        "nested_display" => formula::peers::absorb(&mut blocks),
        "tighten" => {
            for v in &mut blocks {
                v.tighten(size)
            }
        }
        _ => unreachable!(),
    }
    Ok(assembled(&blocks))
}
/// 从原件独立形成结构和版面诊断，比较时无需回放残余块或插入参考证据。
pub fn check_model(
    doc: &docvortex_pdf::PdfDocument,
    auto: bool,
    layout: bool,
    ids: Option<&[usize]>,
    keys: &[&str],
) -> Result<Value> {
    if !keys
        .iter()
        .any(|k| matches!(*k, "layout" | "input" | "diagnostics" | "major"))
    {
        let mut predictor = PdfModel::default();
        let options = PdfPredictOptions {
            pdf_structure: if auto { "auto" } else { "off" },
            collect_layout_diagnostics: layout,
            ..Default::default()
        };
        let pages = if ids.is_none() {
            predictor.predict(doc, options)?
        } else {
            predictor.predict_indexed(doc, options, ids)?
        };
        return Ok(json!({
            "model":pages,
            "errors":predictor.diagnostics,
            "extension":predictor.extensions,
            "assessments":predictor.layout_page_assessments,
            "confidence":predictor.layout_page_confidences
        }));
    }
    let mut tag = if auto {
        tagged::prepare_tagged_analysis(doc, ids, layout)?
    } else {
        None
    };
    let count = ids.map_or(doc.page_count(), <[usize]>::len);
    let mut v = model::Prediction::collect(doc, count, tag.as_mut(), layout, None)?;
    let mut out = json!({});
    if keys.contains(&"layout") {
        out["layout"] = Value::Array(v.evidence.iter().map(layout_evidence).collect())
    }
    if keys.contains(&"input") {
        out["input"] = json!(v.pages)
    }
    let first = v.diagnostics.len();
    v.diagnose();
    if keys.contains(&"diagnostics") {
        let mut diag = vec![vec![]; count];
        for d in &v.diagnostics[first..] {
            diag[d.page_index.unwrap()].push(d)
        }
        out["diagnostics"] = json!(diag);
    }
    if keys.contains(&"major") {
        out["major"] = json!(v.major)
    }
    v.normalize(doc, tag.as_ref())?;
    if keys.contains(&"assessments") || keys.contains(&"confidence") {
        let scores = risk::assessments(doc, &v)?;
        out["confidence"] = json!(scores.iter().map(|v| v.confidence).collect::<Vec<_>>());
        out["assessments"] = json!(scores);
    }
    v.discard();
    if keys.contains(&"errors") {
        out["errors"] = json!(v.diagnostics)
    }
    if keys.contains(&"model") {
        out["model"] = json!(v.pages)
    }
    if keys.contains(&"extension") {
        out["extension"] = Value::Object(v.extensions)
    }
    Ok(out)
}

/// 重放版面诊断所需的源行、段界和图表证据，不在诊断结果中引入取证缓存。
fn diagnostic_page(q: &Value) -> diagnostics::Page {
    let v = &q["self"];
    let mut p = diagnostics::Page {
        page_size: decode(&v["page_size"]),
        columns: decode(&v["columns"]),
        source_rows: decode(&v["source_rows"]),
        hard_breaks: decode(&v["hard_breaks"]),
        accepted_suppressed_glyphs: decode(&v["accepted_suppressed_glyphs"]),
        ..Default::default()
    };
    for row in v["visual_sources"].as_array().unwrap() {
        let k = match row[0].as_str().unwrap() {
            "位图" => "位图",
            "矢量图组" => "矢量图组",
            s => panic!("unknown source {s}"),
        };
        p.visual_sources.push((k, decode(&row[1])));
    }
    for table in v["visual_tables"].as_array().unwrap() {
        let support = match table["support"].as_str().unwrap() {
            "闭合横竖轨" => "闭合横竖轨",
            "重复底纹与数值列轨" => "重复底纹与数值列轨",
            "重复列轨与三条横线" => "重复列轨与三条横线",
            s => panic!("unknown evidence {s}"),
        };
        p.visual_tables.push(regions::visual::Visual {
            bbox: decode(&table["bbox"]),
            rows: decode(&table["rows"]),
            columns: decode(&table["columns"]),
            support,
        });
    }
    p
}

/// 原始人工标注使用正文清理之前的整篇分析结果，直接返回产品分析阶段本身的页面块。
pub fn native_document(doc: &docvortex_pdf::PdfDocument) -> Result<Value> {
    let v = page::native(
        doc,
        doc.page_count(),
        None,
        false,
        None,
        &mut page::Audit::default(),
    )?;
    Ok(json!(v.blocks))
}

/// 上游两类单页测试在调用前加入的证据。只接收一个矩形，不能代替计算出的模型或内容。
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Intervention {
    Reservation(Box4),
    Caption(Box4),
}

thread_local! {
    static EXTRA: std::cell::Cell<Option<Intervention>> = const { std::cell::Cell::new(None) };
}

/// 仅差分测试构建可在一次分析内附加输入，异常退出也要清理，避免污染下一次无干预对照。
pub fn with_intervention<T>(fixture: &Value, run: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        /// 分析提前返回时也清除当前线程未消费的证据。
        fn drop(&mut self) {
            EXTRA.set(None);
        }
    }
    assert!(EXTRA.get().is_none());
    let _guard = Reset;
    EXTRA.set(Some(decode(fixture)));
    let result = run();
    assert!(EXTRA.get().is_none(), "上游测试的额外输入没有被实际使用");
    result
}

/// 仅模拟上游测试在物化前给唯一候选指定确有归属的题名行。
pub(crate) fn extra_caption(page: usize, tables: &mut [regions::Candidate]) {
    if let Some(Intervention::Caption(b)) = EXTRA.get() {
        assert_eq!(page, 0);
        let [table] = tables else {
            panic!("额外题注要求单一候选")
        };
        table.confirmed = vec![(b, true)];
        EXTRA.set(None);
    }
}

/// 容器在栅格过滤入口已转为占用矩形，按上游测试的顺序把额外矩形附在末尾。
pub(crate) fn extra_reservation(page: usize, containers: &mut Vec<Box4>) {
    if let Some(Intervention::Reservation(b)) = EXTRA.get() {
        assert_eq!(page, 0);
        containers.push(b);
        EXTRA.set(None);
    }
}
