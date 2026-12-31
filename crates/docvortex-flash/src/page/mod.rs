//! 在全文几何和跨页边缘证据就绪后，按页消费源对象。每一步只使用当前输入与前序页面的状态。
use super::*;
mod backdrop;
mod prepared;
#[cfg(feature = "validation")]
use crate::validation::{describe_line, raw_source, source_page};
use docvortex_pdf::PdfDocument;
pub(crate) use prepared::Prepared;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// 校验构建可选择保留中间快照，常规构建完全移除序列化及其开销。
#[derive(Default)]
pub(crate) struct Audit<'a> {
    #[cfg(feature = "validation")]
    pub rows: Vec<Value>,
    #[cfg(feature = "validation")]
    pub keys: &'a [&'a str],
    #[cfg(not(feature = "validation"))]
    marker: std::marker::PhantomData<&'a ()>,
}
/// 将观察点留在实际执行处，禁止读取参考值参与决策。
macro_rules! record {
    ($a:expr,$n:expr,$key:literal,$v:expr) => {{
        #[cfg(feature = "validation")]
        if $a.keys.contains(&$key) {
            $a.rows[$n][$key] = $v;
        }
    }};
}
/// 在文档级合并之前读取每页的字形、矢量及可见性，不让标签页残余重用被屏蔽的对象。
pub(crate) fn sources(
    doc: &PdfDocument,
    count: usize,
    tag: Option<&tagged::TaggedAnalysis>,
    layout: bool,
    mut repair: Option<&mut repair::Context<'_>>,
    audit: &mut Audit,
) -> Result<(Vec<Source>, geometry::Plan, Vec<Vec<Box4>>)> {
    let mut sources = Vec::with_capacity(count);
    #[cfg(feature = "validation")]
    {
        audit.rows = vec![json!({}); count]
    }
    for n in 0..count {
        let s = source::read(doc, n, tag, repair.as_deref_mut())?;
        record!(audit, n, "raw", raw_source(&s));
        record!(audit, n, "styles", json!(s.styles));
        record!(audit, n, "spaces", json!(s.spaces));
        record!(audit, n, "links", json!(s.links));
        sources.push(s);
    }
    if count > 0 {
        record!(
            audit,
            0,
            "reference_headers",
            json!(
                sources
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.reference_header.then_some(i))
                    .collect::<Vec<_>>()
            )
        );
    }
    source::raster::collect(&mut sources, layout);
    for s in &mut sources {
        #[cfg(feature = "validation")]
        let mut graph = json!({});
        let _strong = source::finish(doc, s, tag.is_some(), |_name, _values| {
            #[cfg(feature = "validation")]
            if audit.keys.contains(&"strong") {
                graph[_name] = json!(_values)
            }
        })?;
        record!(audit, s.page_index, "strong", {
            graph["result"] = json!(_strong);
            graph
        });
        record!(audit, s.page_index, "source", source_page(s));
    }
    let plan =
        geometry::Plan::build(&sources.iter().map(geometry::Page::from).collect::<Vec<_>>())?;
    if count > 0 {
        record!(audit, 0, "geometry", plan.diagnostics());
    }
    for s in &mut sources {
        plan.apply(s.page_index, &mut s.lines, false);
        record!(
            audit,
            s.page_index,
            "xrepair",
            Value::Array(s.lines.iter().map(describe_line).collect())
        );
    }
    margins::raw(&mut sources);
    #[cfg(feature = "validation")]
    for s in &sources {
        record!(audit, s.page_index, "marginals", source_page(s));
    }
    forms::normalize(&mut sources)?;
    let separators = margins::separators(&sources);
    for s in &mut sources {
        record!(audit, s.page_index, "forms", source_page(s));
        record!(
            audit,
            s.page_index,
            "separators",
            json!(separators[s.page_index])
        );
        s.roles.diagnostics = layout;
    }
    let _ = audit;
    Ok((sources, plan, separators))
}
/// 首页面积较大的正文决定脚注字号，通讯地址还需要同一栏内的另一类元信息佐证。
fn correspondence(s: &mut Source) {
    let [w, h] = s.size;
    let mut lower = s
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == 0 && l.bbox[1] >= 0.65 * h && l.semantic_type.is_none())
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let contacts = lower
        .iter()
        .copied()
        .filter(|&i| roles::metadata(&s.lines[i].text) == Some("contact"))
        .collect::<Vec<_>>();
    if contacts.is_empty() {
        return;
    }
    let body = s
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && l.bbox[1] > 0.2 * h
                && l.bbox[1] < 0.75 * h
                && l.bbox[2] - l.bbox[0] > 0.3 * w
        })
        .map(|l| l.height(l.bbox))
        .collect::<Vec<_>>();
    if body.is_empty() {
        return;
    }
    let em = median(body);
    let layout = layout::evidence(&s.lines, s.size, 0, &[]);
    lower.sort_by(|&i, &j| {
        let (a, b) = (s.lines[i].bbox, s.lines[j].bbox);
        a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0]))
    });
    let mut used = BTreeSet::new();
    for anchor in contacts {
        let b = s.lines[anchor].bbox;
        let Some(lane) = layout.corridor(b) else {
            continue;
        };
        let Some(top) = lower
            .iter()
            .map(|&i| &s.lines[i])
            .filter(|l| {
                roles::metadata(&l.text).is_some()
                    && layout
                        .corridor(l.bbox)
                        .is_some_and(|c| c == lane || c == [0., w])
                    && (l.bbox[1] - b[1]).abs() <= 5. * em
            })
            .map(|l| l.bbox[1])
            .reduce(f64::min)
        else {
            continue;
        };
        let mut members = vec![];
        let mut prev = None;
        for &i in &lower {
            let l = &s.lines[i];
            let r = l.bbox;
            if r[1] < top || !(lane[0]..=lane[1]).contains(&geo::center(r)[0]) {
                continue;
            }
            if l.height(r) > 0.85 * em
                || prev.is_some_and(|y: f64| {
                    r[1] - y > 1.5 * em
                        || geo::axis_overlap(b, r, 0, true) < 0.5
                        || re!(r"^\s*\d+[.)]\s+").is_match(&l.text)
                })
            {
                break;
            }
            members.push(i);
            prev = Some(r[3])
        }
        if members.contains(&anchor)
            && members
                .iter()
                .filter_map(|&i| roles::metadata(&s.lines[i].text))
                .collect::<HashSet<_>>()
                .len()
                >= 2
        {
            used.extend(members)
        }
    }
    for i in used {
        s.lines[i].semantic_type = Some("page_footnote".into())
    }
}
/// 观察受保护文本归属时只暴露稳定的来源编号。
#[cfg(feature = "validation")]
fn roles_of(s: &Source) -> Value {
    Value::Array(
        s.lines
            .iter()
            .map(|l| json!([l.source_index, l.semantic_type, l.explicit_section_title]))
            .collect(),
    )
}
/// 将有明确标题的目录从表格竞争者中分离，之后按来源编号追踪已认领行。
pub(crate) fn prepare(
    s: &mut Source,
    plan: &geometry::Plan,
    separators: &[Box4],
    expanded: &[Box4],
    doc: Option<&PdfDocument>,
    _audit: &mut Audit,
) -> Result<(Prepared, Option<source::Continuation>)> {
    if s.page_index == 0 {
        correspondence(s)
    }
    let mut evidence = s
        .roles
        .diagnostics
        .then(|| diagnostics::Page::capture(s, !expanded.is_empty()));
    let barriers = s
        .images
        .iter()
        .chain(&s.snap.objects.signature_bboxes)
        .copied()
        .collect::<Vec<_>>();
    let (_early, _) = index::extract(
        &mut s.lines,
        s.size,
        &barriers,
        true,
        true,
        s.roles.diagnostics,
    );
    let _indices = s
        .lines
        .iter()
        .filter(|l| l.semantic_type.as_deref() == Some("index"))
        .map(|l| l.source_index)
        .collect::<BTreeSet<_>>();
    record!(
        _audit,
        s.page_index,
        "early_index",
        json!({"early_index_blocks":_early,"early_index_indices":_indices,"roles":roles_of(s)})
    );
    let (_captions, _claims) = graphics::caption::supported(s)?;
    record!(
        _audit,
        s.page_index,
        "caption_graphics",
        json!({"caption_graphics":_captions,"caption_graphic_claims":_claims})
    );
    let cores = graphics::strong(s);
    let existing = _captions
        .iter()
        .chain(&_early)
        .map(graphics::bbox)
        .collect::<Vec<_>>();
    let (_partitions, _partition_claims) = graphics::partitions::build(s, &cores, &existing)?;
    record!(
        _audit,
        s.page_index,
        "partitions",
        json!({"original_graphic_cores":cores,"partition_graphics":_partitions,"partition_claims":_partition_claims})
    );
    let mut captions = _captions;
    captions.extend(_partitions);
    let mut claims = _claims;
    claims.extend(_partition_claims);
    let caption_boxes = captions.iter().map(graphics::bbox).collect::<Vec<_>>();
    let preserve = !s.raster.discarded.is_empty()
        && s.drawings.len() >= 4
        && s.snap.objects.form_infos.iter().any(|f| {
            s.raster.discarded.contains(&f.instance_id)
                && !caption_boxes
                    .iter()
                    .any(|&b| geo::overlap(f.bbox, b, true) >= 0.8)
        });
    if preserve {
        title::non_titles(s)
    }
    let protected = s
        .images
        .iter()
        .chain(&caption_boxes)
        .chain(&cores)
        .copied()
        .collect::<Vec<_>>();
    title::classify(&mut s.lines, s.size, &protected, true, preserve);
    let _protected = s
        .lines
        .iter()
        .filter(|l| l.semantic_type.is_some())
        .map(|l| l.source_index)
        .collect::<BTreeSet<_>>();
    record!(
        _audit,
        s.page_index,
        "protected",
        json!({"preserve_non_title_roles":preserve,"protected_line_indices":_protected,"roles":roles_of(s)})
    );
    let mut skip = _protected;
    skip.extend(&claims);
    let mut form_boxes = graphics::form::select(s);
    form_boxes.retain(|&b| {
        !expanded
            .iter()
            .any(|&r| geo::overlap(b, r, false) >= 0.8 && geo::overlap(r, b, false) >= 0.8)
            && !caption_boxes
                .iter()
                .any(|&r| geo::overlap(b, r, true) >= 0.8)
    });
    let view = Filtered::split(s, &skip);
    let mut strong = graphics::strong(s);
    strong.extend(&caption_boxes);
    strong.retain(|&b| {
        !s.raster
            .callouts
            .iter()
            .any(|&(_, r)| geo::overlap(b, r, false) >= 0.85)
    });
    if !strong.is_empty() {
        let numeric = regions::numeric_boxes(s);
        strong.retain(|&b| {
            !numeric
                .iter()
                .any(|&r| geo::overlap(b, r, true) >= 0.5 && geo::area(b) >= 0.25 * geo::area(r))
        });
    }
    record!(
        _audit,
        s.page_index,
        "strong_filtered",
        json!({"form_bboxes":form_boxes,"strong_graphic_bboxes":strong})
    );
    let excluded = form_boxes
        .iter()
        .chain(&strong)
        .chain(&s.images)
        .chain(&s.snap.objects.signature_bboxes)
        .copied()
        .collect::<Vec<_>>();
    let (mut ruled, rule_claims) = code::ruled(s, &excluded, &BTreeSet::new());
    record!(
        _audit,
        s.page_index,
        "rule_code",
        json!({"rule_code_blocks":ruled,"claimed_rule_code_line_indices":rule_claims})
    );
    let mut rule_boxes = ruled.iter().map(graphics::bbox).collect::<Vec<_>>();
    let avoid = strong
        .iter()
        .chain(&rule_boxes)
        .copied()
        .collect::<Vec<_>>();
    let overridable = strong
        .iter()
        .copied()
        .filter(|b| !caption_boxes.contains(b))
        .collect::<Vec<_>>();
    let saved = (!separators.is_empty()).then(|| {
        let filtered = s
            .drawings
            .iter()
            .filter(|d| !separators.contains(&d.bbox))
            .cloned()
            .collect();
        std::mem::replace(&mut s.drawings, filtered)
    });
    let mut candidates = regions::propose(s, &avoid, &overridable);
    if let Some(drawings) = saved {
        s.drawings = drawings
    }
    candidates.retain(|c| {
        !form_boxes
            .iter()
            .any(|&b| graphics::form::supersedes(b, c.bbox))
    });
    record!(_audit, s.page_index, "proposals", proposals(&candidates));
    view.restore(s);
    #[cfg(feature = "validation")]
    crate::validation::extra_caption(s.page_index, &mut candidates);
    let out = table::output::blocks(
        s,
        &mut candidates,
        &plan.table_calibration(s.page_index),
        #[cfg(feature = "validation")]
        None,
        #[cfg(feature = "validation")]
        None,
    );
    record!(
        _audit,
        s.page_index,
        "tables",
        json!({"materialized_tables":out.tables,"table_annotation_blocks":out.annotations,"claimed_line_indices":out.claimed,"independent_grid_bboxes":out.independent,"roles":roles_of(s)})
    );
    let strong = regions::independent::split(strong, &out.independent);
    if let Some(page) = &mut evidence {
        page.vectors(strong.iter().copied());
        if s.raster.fingerprints.is_some() {
            page.marginal_vectors(&s.snap.paths, &caption_boxes)
        }
    }
    let mut tables = vec![];
    for mut block in out.tables {
        let b = graphics::bbox(&block);
        if block["_confirmed_table_caption_rows"]
            .as_array()
            .is_none_or(|a| a.is_empty())
            && !table::output::algorithm::labels(block["content"].as_str().unwrap_or("")).is_empty()
        {
            block["type"] = "code".into();
            block["guess_lang"] = "txt".into();
            ruled.push(block);
            rule_boxes.push(b);
            continue;
        }
        let members = s
            .lines
            .iter()
            .filter(|l| geo::overlap(l.bbox, b, false) >= 0.95)
            .collect::<Vec<_>>();
        block["_native_numeric_grid"] = graphics::caption::grid(&members).into();
        tables.push(block)
    }
    let mut taken = out.claimed;
    taken.extend(claims);
    taken.extend(_indices);
    taken.extend(rule_claims);
    let table_boxes = tables.iter().map(graphics::bbox).collect::<Vec<_>>();
    form_boxes.retain(|&b| !table_boxes.iter().any(|&t| geo::overlap(b, t, true) >= 0.5));
    record!(
        _audit,
        s.page_index,
        "classified_tables",
        json!({"table_blocks":tables,"strong_graphic_bboxes":strong,"rule_code_blocks":ruled,"claimed_line_indices":taken,"active_form_bboxes":form_boxes})
    );
    let view = Filtered::split(s, &skip);
    let avoid = table_boxes
        .iter()
        .chain(&form_boxes)
        .chain(&strong)
        .chain(&s.images)
        .chain(&s.snap.objects.signature_bboxes)
        .copied()
        .collect::<Vec<_>>();
    let (_code, code_claims) = code::background(
        s,
        &avoid,
        &taken,
        view.all(s)
            .filter(|l| matches!(l.semantic_type.as_deref(), Some("header" | "footer"))),
    );
    record!(
        _audit,
        s.page_index,
        "background_code",
        json!({"code_blocks":_code,"claimed_code_line_indices":code_claims})
    );
    let mut occupied = taken.clone();
    occupied.extend(&code_claims);
    let (mut _form_blocks, _form_claims) = graphics::form::build(s, &form_boxes, &occupied)?;
    record!(
        _audit,
        s.page_index,
        "form_images",
        json!({"form_image_blocks":_form_blocks,"claimed_form_line_indices":_form_claims})
    );
    occupied.extend(&_form_claims);
    let links = s
        .links
        .iter()
        .filter(|r| {
            r.link_ranges.len() == 1
                && r.link_ranges[0].start == 0
                && r.link_ranges[0].end == r.text.chars().count()
        })
        .map(|r| r.source_index)
        .collect();
    let avoid = table_boxes
        .iter()
        .chain(&form_boxes)
        .chain(&rule_boxes)
        .copied()
        .chain(_code.iter().map(graphics::bbox))
        .chain(caption_boxes.iter().copied())
        .chain(s.raster.callouts.iter().map(|p| p.1))
        .collect::<Vec<_>>();
    let scene = graphics::blocks::detect(
        s,
        &avoid,
        &occupied,
        &strong,
        Some(&view.all(s).collect::<Vec<_>>()),
        true,
    );
    let mut graph = graphics::blocks::assign(s, scene, &occupied, &links)?;
    record!(
        _audit,
        s.page_index,
        "graphics",
        json!({"graphic_blocks":graph.blocks,"claimed_graphic_line_indices":graph.claimed,"deferred_filled_regions":crate::validation::filled_regions(&graph.deferred),"detached_groups":graph.detached.iter().map(|ids|ids.iter().map(|i|describe_line(s.lines.iter().find(|l|l.source_index==*i).unwrap())).collect::<Vec<_>>()).collect::<Vec<_>>()})
    );
    let groups = graph
        .detached
        .iter()
        .map(|ids| {
            ids.iter()
                .map(|i| s.lines.iter().rev().find(|l| l.source_index == *i).unwrap())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let (detached, equation_claims) = formula::detached(&groups, s.size, s.roles.diagnostics)?;
    record!(
        _audit,
        s.page_index,
        "detached",
        json!({"detached_equations":detached,"equation_claims":equation_claims})
    );
    occupied.extend(&equation_claims);
    taken.extend(equation_claims);
    view.restore(s);
    let fixed_rasters = tables
        .iter()
        .chain(&ruled)
        .chain(&_code)
        .chain(&captions)
        .map(graphics::bbox)
        .collect::<Vec<_>>();
    let (images, confirmed) = graphics::raster::repaint::plan(
        s,
        doc,
        &mut graph,
        &mut _form_blocks,
        &fixed_rasters,
        &links,
    )?;
    record!(
        _audit,
        s.page_index,
        "raster_plan",
        json!({"graphic_blocks":graph.blocks,"form_image_blocks":_form_blocks,"confirmed_raster_bboxes":confirmed})
    );
    let view = Filtered::split(s, &skip);
    occupied.extend(&graph.claimed);
    let mut containers = fixed_rasters.clone();
    containers.extend(_form_blocks.iter().chain(&graph.blocks).map(graphics::bbox));
    #[cfg(feature = "validation")]
    crate::validation::extra_reservation(s.page_index, &mut containers);
    let (mut rasters, raster_claims) =
        graphics::raster::build(s, &images, &containers, &occupied, &confirmed)?;
    record!(
        _audit,
        s.page_index,
        "raster_blocks",
        json!({"raster_image_blocks":rasters,"claimed_raster_line_indices":raster_claims})
    );
    occupied.extend(raster_claims);
    if let Some(page) = &mut evidence {
        view.restore(s);
        page.rasters(s, &images, &caption_boxes);
    } else {
        view.restore(s)
    }
    let view = Filtered::split(s, &skip);
    if let Some(doc) = doc
        && !images.is_empty()
        && !_form_blocks.is_empty()
    {
        let mut others = fixed_rasters;
        others.extend(graph.blocks.iter().chain(&rasters).map(graphics::bbox));
        graphics::raster::repaint::underlays(s, doc, &images, &mut _form_blocks, &others)?;
    }
    view.restore(s);
    let backdrops = backdrop::prepare(s, &mut rasters)?;
    if !s.raster.discarded.is_empty() {
        let covered = tables
            .iter()
            .chain(&_form_blocks)
            .chain(&graph.blocks)
            .chain(&rasters)
            .chain(&captions)
            .map(graphics::bbox)
            .collect::<Vec<_>>();
        let grids = regions::outlined(s, &covered);
        if let Some(page) = &mut evidence {
            page.vectors(grids.iter().map(graphics::bbox))
        }
        graph.blocks.extend(grids)
    }
    let view = Filtered::split(s, &skip);
    let containers = tables
        .iter()
        .chain(&ruled)
        .chain(&_code)
        .chain(&_form_blocks)
        .chain(&graph.blocks)
        .chain(&rasters)
        .chain(&captions)
        .map(graphics::bbox)
        .collect::<Vec<_>>();
    let (vectors, numbers) = formula::vector::build(s, &containers, &occupied);
    occupied.extend(numbers);
    view.restore(s);
    record!(
        _audit,
        s.page_index,
        "claims",
        json!({"vector_formula_blocks":vectors,"claimed_line_indices":occupied,"graphic_blocks":graph.blocks,"form_image_blocks":_form_blocks})
    );
    let (remaining, next) = resplit::unclaimed(s, plan, &occupied)?;
    record!(
        _audit,
        s.page_index,
        "unclaimed",
        json!({"unclaimed_lines":crate::validation::describe_rows(&remaining),"next_source_index":next})
    );
    let image_boxes = _form_blocks
        .iter()
        .chain(&graph.blocks)
        .chain(&rasters)
        .map(graphics::bbox)
        .collect::<Vec<_>>();
    let mut remaining = graphics::parallel::split(
        remaining,
        &s.drawings,
        &image_boxes,
        &table_boxes,
        s.size,
        next,
    )?;
    let mut owner_blocks = captions
        .iter_mut()
        .chain(&mut _form_blocks)
        .chain(&mut graph.blocks)
        .chain(&mut rasters)
        .collect::<Vec<_>>();
    graphics::parallel::reclaim(s, &mut remaining, &mut owner_blocks, &strong)?;
    record!(
        _audit,
        s.page_index,
        "reclaimed",
        json!({"remaining_lines":crate::validation::describe_rows(&remaining),"image_containers":owner_blocks})
    );
    let mut barriers = table_boxes.clone();
    barriers.extend(owner_blocks.iter().map(|b| graphics::bbox(b)));
    formula::spacing(&mut remaining);
    let derived = formula::derivation::extract(
        &mut remaining,
        &s.drawings,
        &barriers,
        s.size,
        s.roles.diagnostics,
    )?;
    let terminal = terminal::collect(&remaining, &barriers, s.size, &s.drawings)?;
    let (inline, mut terminal): (terminal::Rows, terminal::Rows) = terminal
        .into_iter()
        .partition(|(ids, r)| ids.len() > 2 || r.text.starts_with([')', ']', '!']));
    terminal::replace(&mut remaining, inline);
    compact::run(
        terminal.iter_mut().map(|(_, l)| l),
        s.size,
        s.roles.diagnostics,
    )?;
    let mut remaining = formula::leading(remaining, &s.drawings, s.size)?;
    record!(
        _audit,
        s.page_index,
        "derivations",
        json!({"remaining_lines":crate::validation::describe_rows(&remaining),"derivation_blocks":derived,"terminal_rows":crate::validation::terminal_rows(&terminal)})
    );
    let layout = s.roles.diagnostics;
    let canonical = if plan.anomaly() {
        let mut original = remaining.clone();
        for l in &mut original {
            l.refresh_marker();
            l.layout_glyph_ranges = if layout {
                tagged::ranges(l.chars.iter().filter_map(tagged::glyph))
            } else {
                vec![]
            };
        }
        original
    } else {
        vec![]
    };
    let visual = &barriers[table_boxes.len()..];
    let shared = shared_indices(&s.lines, &remaining);
    for l in &mut remaining {
        if l.angle == 0 && annotations::strong(&l.text) {
            l.caption_start = true
        }
    }
    title::native::bilingual(&mut remaining);
    title::native::appendix(&mut remaining, s.size);
    title::prose::quotes(&mut remaining);
    let inline = vectors
        .iter()
        .filter_map(|v| {
            v.get("_inline_formula_prose_sources").map(|ids| {
                (
                    graphics::bbox(v),
                    serde_json::from_value(ids.clone()).unwrap(),
                )
            })
        })
        .collect::<Vec<_>>();
    title::prose::inline(&mut remaining, &inline);
    title::display::classify(
        &mut remaining,
        &s.lines,
        &shared,
        s.size,
        visual,
        &table_boxes,
        s.page_index,
    );
    title::native::cjk(&mut remaining, s.size, &barriers, s.page_index);
    record!(
        _audit,
        s.page_index,
        "native_prose",
        json!({"remaining_lines":crate::validation::describe_rows(&remaining)})
    );
    notes::image(
        &mut remaining,
        visual,
        &table_boxes,
        &s.drawings,
        s.size,
        None,
    );
    title::native::fields(&mut remaining, &table_boxes);
    let early_notes = notes::classify(
        &mut remaining,
        &table_boxes,
        &s.drawings,
        s.size,
        visual,
        &s.lines,
    );
    record!(
        _audit,
        s.page_index,
        "footnotes",
        json!({"remaining_lines":crate::validation::describe_rows(&remaining),"early_footnote_groups":early_notes})
    );
    let mut remaining = merge_text_line_clusters(remaining, s.size, &table_boxes)?;
    script::interior(&mut remaining, s.size)?;
    let mut seams = script::seams(&remaining, s.size)?;
    compact::run(seams.values_mut(), s.size, layout)?;
    let (mut candidates, mut remaining): (Vec<_>, Vec<_>) = remaining
        .into_iter()
        .partition(|l| l.formula_candidate_only);
    // 分式屏蔽使用去重后的字符，侧表继续以原 PDF 字形编号索引。
    std::mem::swap(&mut s.snap.geometry.chars, &mut s.chars);
    let scripts = inline::roles::detect(&remaining, s.size, &s.snap.geometry, &s.drawings, &[]);
    std::mem::swap(&mut s.snap.geometry.chars, &mut s.chars);
    let scripts = scripts?;
    record!(
        _audit,
        s.page_index,
        "seams",
        json!({"remaining_lines":crate::validation::describe_rows(&remaining),"formula_candidate_lines":crate::validation::describe_rows(&candidates),"script_lines":scripts})
    );
    let rows = remaining.iter().chain(&candidates).collect::<Vec<_>>();
    let branches = formula::ink::piecewise(&rows);
    let crops = formula::ink::crops(&rows);
    compact::run(&mut remaining, s.size, layout)?;
    compact::run(&mut candidates, s.size, layout)?;
    let mut fixed = ruled;
    for group in [
        out.annotations,
        tables,
        _code,
        _form_blocks,
        graph.blocks,
        rasters,
        vectors,
        derived,
        detached,
        captions,
        _early,
    ] {
        fixed.extend(group);
    }
    let table_body = if remaining.len() <= 6 && !table_boxes.is_empty() {
        s.lines
            .iter()
            .filter(|l| {
                table_boxes
                    .iter()
                    .any(|&b| geo::overlap(l.bbox, b, false) >= 0.9)
            })
            .map(|l| {
                let mut l = l.clone();
                l.refresh_marker();
                l.chars = vec![];
                l.inline_math_regions.clear();
                l
            })
            .collect()
    } else {
        vec![]
    };
    let mut prepared = Prepared {
        layout: evidence,
        size: s.size,
        lines: remaining,
        tables: table_boxes,
        drawings: std::mem::take(&mut s.drawings),
        fixed,
        filled: graph.deferred,
        backdrops,
        captions: std::mem::take(&mut s.raster.captions),
        bullets: s
            .snap
            .paths
            .iter()
            .filter(|p| {
                p.fill_visible
                    && !p.stroke_visible
                    && p.rectangle_bboxes.is_empty()
                    && (8..=100).contains(&p.segment_count)
            })
            .cloned()
            .collect(),
        terminal,
        canonical,
        groups: early_notes,
        scripts,
        candidates,
        ink: formula::ink::unmapped(&s.chars),
        crops,
        branches,
        table_body,
        preserve,
        seams,
        styles: std::mem::take(&mut s.styles),
        links: std::mem::take(&mut s.links),
        spaces: std::mem::take(&mut s.spaces),
        ..Default::default()
    };
    record!(
        _audit,
        s.page_index,
        "compact",
        json!({"prepared":crate::validation::prepared(&prepared)})
    );
    prepared.auxiliary();
    let continuation = regions::trailing(
        s,
        &prepared.drawings,
        &prepared.fixed.iter().collect::<Vec<_>>(),
        prepared.lines.iter(),
    );
    Ok((prepared, continuation))
}

/// 原版过滤视图与原页共享行记录。临时移走未受保护行，避免复制整页原始字符或丢失行的原地修复。
struct Filtered {
    original: Vec<Item>,
    selected: Vec<usize>,
    publications: Vec<Box4>,
}
impl Filtered {
    /// 暂时排除已认领行，并对分析视图附上刊物元信息的原始边界。
    fn split(s: &mut Source, skip: &BTreeSet<i64>) -> Self {
        let mut original = std::mem::take(&mut s.lines);
        let publications = std::mem::replace(
            &mut s.roles.publications,
            original
                .iter()
                .filter(|l| roles::publication(&l.text))
                .map(|l| l.bbox)
                .collect(),
        );
        let mut selected = vec![];
        for (i, l) in original.iter_mut().enumerate() {
            if !skip.contains(&l.source_index) {
                s.lines.push(std::mem::take(l));
                selected.push(i)
            }
        }
        Self {
            original,
            selected,
            publications,
        }
    }
    /// 按原始输入顺序遍历所有行，同时暴露分析视图内的最新内容。
    fn all<'a>(&'a self, s: &'a Source) -> impl Iterator<Item = &'a Item> {
        let mut selected = self.selected.iter().zip(&s.lines).peekable();
        self.original
            .iter()
            .enumerate()
            .map(move |(i, l)| selected.next_if(|(n, _)| **n == i).map_or(l, |(_, r)| r))
    }
    /// 重新合并视图时保持物化前可见的来源编号顺序。
    fn restore(mut self, s: &mut Source) {
        assert_eq!(self.selected.len(), s.lines.len());
        for (i, l) in self.selected.into_iter().zip(std::mem::take(&mut s.lines)) {
            self.original[i] = l
        }
        s.lines = self.original;
        s.roles.publications = self.publications;
    }
}
/// 用一维候选序号携带与候选身份相关的表题，避免对象地址出现在校验数据中。
#[cfg(feature = "validation")]
fn proposals(cs: &[regions::Candidate]) -> Value {
    let owners = cs
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.confirmed.is_empty())
        .map(|(i, c)| (i.to_string(), &c.confirmed))
        .collect::<BTreeMap<_, _>>();
    json!({"candidates":cs.iter().map(|c|json!({"candidate":c,"score":c.score})).collect::<Vec<_>>(),"owners":owners})
}
pub(crate) mod compact;
pub(crate) mod resplit;
pub(crate) mod script;
pub(crate) mod terminal;

/// 保留重切前后仍属于同一原始行的索引；两栏新行不得覆盖原行的粗粒度角色。
fn shared_indices(source: &[Item], current: &[Item]) -> Vec<Option<usize>> {
    let map = current
        .iter()
        .enumerate()
        .map(|(i, l)| (l.source_index, i))
        .collect::<HashMap<_, _>>();
    source
        .iter()
        .map(|l| {
            map.get(&l.source_index)
                .copied()
                .filter(|&i| current[i].source_bbox == l.source_bbox && current[i].text == l.text)
        })
        .collect()
}
pub(crate) mod notes;

/// 将原始页和展开页作为两个候选分别压缩。续表仅继承原始页，直到整件样式学习结束才切换。
pub(crate) fn compress(
    sources: Vec<Source>,
    plan: &geometry::Plan,
    separators: Vec<Vec<Box4>>,
    doc: Option<&PdfDocument>,
    audit: &mut Audit,
) -> Result<Vec<Prepared>> {
    let mut pages = Vec::with_capacity(sources.len());
    let mut previous = None;
    for (mut s, sep) in sources.into_iter().zip(separators) {
        s.roles.previous = previous;
        let boxes = forms::expandable(&mut s);
        let expansion = if boxes.is_empty() {
            None
        } else {
            let (alt, _) = prepare(
                &mut s.clone(),
                plan,
                &sep,
                &boxes,
                doc,
                &mut Audit::default(),
            )?;
            Some((Box::new(alt), boxes))
        };
        let (mut p, next) = prepare(&mut s, plan, &sep, &[], doc, audit)?;
        p.expansion = expansion;
        p.running_reference = s.reference_header;
        previous = next;
        record!(
            audit,
            s.page_index,
            "prepared",
            crate::validation::prepared(&p)
        );
        pages.push(p);
    }
    Ok(pages)
}
/// 标题原型判定前分别拟合旧版行高及校准后的字形尺度，并按文档正文高度重试尚未认领的图片脚注。
pub(crate) fn profiles(pages: &mut [Prepared]) -> Result<Profiles> {
    notes::document::decorations(pages);
    notes::document::hyphens(pages);
    notes::document::classify(pages);
    let body = title::profile::body(pages, false);
    let canonical = title::profile::body(pages, true);
    if let Some(profile) = body.as_ref().filter(|b| b.body_height > 0.) {
        for p in &mut *pages {
            let images = p.images();
            notes::image(
                &mut p.lines,
                &images,
                &p.tables,
                &p.drawings,
                p.size,
                Some(profile.body_height),
            )
        }
    }
    let title = title::prototype::infer(pages, body.as_ref())?;
    title::document::classify(pages, canonical.as_ref(), body.as_ref(), title.as_ref())?;
    title::document::unknown(pages);
    Ok(Profiles {
        body,
        canonical_body: canonical,
        title,
    })
}
#[derive(Serialize)]
pub(crate) struct Profiles {
    pub body: Option<title::Body>,
    pub canonical_body: Option<title::Body>,
    pub title: Option<title::Titles>,
}
pub(crate) mod references;
/// 文档类别确定后再开启跨页参考文献。展开的独立表单沿用原页间距，不再参与文档级投票。
pub(crate) fn resolve(pages: &mut [Prepared], _audit: &mut Audit) -> Result<Profiles> {
    let d = profiles(pages)?;
    #[cfg(feature = "validation")]
    for (n, p) in pages.iter().enumerate() {
        record!(_audit, n, "classified", crate::validation::prepared(p));
    }
    for p in pages.iter_mut() {
        p.reference_heading = p.running_reference;
    }
    references::mark(pages);
    for (n, p) in pages.iter_mut().enumerate() {
        if p.numbered {
            references::entries(p)
        }
        title::document::small(p, n)
    }
    for p in pages {
        if let Some((mut alt, _)) = p.expansion.take() {
            alt.spaces = std::mem::take(&mut p.spaces);
            *p = *alt;
        }
    }
    Ok(d)
}
pub(crate) mod emit;
pub(crate) mod finalize;
pub(crate) mod reading;

#[derive(Default)]
pub(crate) struct Native {
    pub blocks: Vec<Vec<docvortex_schema::RawBlock>>,
    pub evidence: Vec<diagnostics::Page>,
}
/// 按文档取证和分类，再逐页消费已压缩的成员。标签残余分析不重复启用整页取色。
pub(crate) fn native(
    doc: &PdfDocument,
    count: usize,
    tag: Option<&tagged::TaggedAnalysis>,
    layout: bool,
    repair: Option<&mut repair::Context<'_>>,
    audit: &mut Audit,
) -> Result<Native> {
    let (sources, plan, separators) = sources(doc, count, tag, layout, repair, audit)?;
    let painting = tag.is_none().then_some(doc);
    let mut pages = compress(sources, &plan, separators, painting, audit)?;
    #[cfg(feature = "validation")]
    if audit.keys.contains(&"scripts") {
        for (n, p) in pages.iter().enumerate() {
            let p = p.expansion.as_ref().map_or(p, |v| v.0.as_ref());
            let lines=p.lines.iter().map(|l|json!({"source_index":l.source_index,"text":l.text,"bbox":l.bbox,"angle":l.angle})).collect::<Vec<_>>();
            audit.rows[n]["scripts"] =
                json!({"page_index":n,"page_size":p.size,"lines":lines,"script_lines":p.scripts});
        }
    }
    let profiles = resolve(&mut pages, audit)?;
    if !pages.is_empty() {
        record!(audit, 0, "profiles", json!(profiles));
        record!(audit, 0, "profiles.body", json!(profiles.body));
        record!(
            audit,
            0,
            "profiles.canonical_body",
            json!(profiles.canonical_body)
        );
    }
    let mut result = Native::default();
    for (n, mut p) in pages.into_iter().enumerate() {
        result
            .blocks
            .push(emit::finish(&mut p, n, &profiles, painting, audit)?);
        #[cfg(feature = "validation")]
        if audit.keys.iter().any(|k| k.starts_with("layout")) {
            let v = crate::validation::layout_page(&p);
            for &key in audit.keys {
                if let Some(field) = key.strip_prefix("layout.") {
                    audit.rows[n][key] = v[field].clone()
                } else if key == "layout" {
                    audit.rows[n][key] = v.clone()
                }
            }
        }
        if let Some(layout) = p.layout {
            result.evidence.push(layout)
        }
    }
    Ok(result)
}
