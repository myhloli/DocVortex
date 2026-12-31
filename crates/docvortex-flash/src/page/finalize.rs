//! 先保留已判定的语义行及目录，再独立处理公式、标题和正文。
use super::*;
#[cfg(feature = "validation")]
use crate::validation::describe_rows;
/// 文献、图题和表格各自拥有不同的合并边界，公式判定后再拼回语义行。
pub(crate) struct Pending {
    pub semantic: Vec<Item>,
    pub input: Vec<Item>,
    pub indices: Vec<Value>,
    pub prose: BTreeSet<i64>,
    pub scales: HashMap<i64, bool>,
}
/// 目录提取同时修改未认领行的语义，保留这些变化与进入公式的原始行顺序。
fn indices(mut ls: Vec<Item>, p: &Prepared, heading: bool) -> (Vec<Value>, Vec<Item>) {
    let boxes = p.fixed.iter().map(graphics::bbox).collect::<Vec<_>>();
    let (blocks, used) =
        index::extract(&mut ls, p.size, &boxes, heading, false, p.layout.is_some());
    let mut i = 0;
    ls.retain(|_| {
        let keep = !used.contains(&i);
        i += 1;
        keep
    });
    (blocks, ls)
}
/// 正式分类前按标题条件拦截目录，保存正文原有的字号校准标志。
pub(crate) fn begin(p: &mut Prepared, _n: usize, _audit: &mut Audit) -> Result<Pending> {
    let source = if p.preserve {
        p.lines.clone()
    } else {
        std::mem::take(&mut p.lines)
    };
    let (mut semantic, unresolved): (Vec<_>, Vec<_>) =
        source.into_iter().partition(|l| l.semantic_type.is_some());
    let (indices, unresolved) = indices(unresolved, p, true);
    let boxes = p
        .fixed
        .iter()
        .filter(|v| v["type"] == "image" || v["type"] == "table")
        .map(graphics::bbox)
        .collect::<Vec<_>>();
    let prose = title::pages::continuations(&unresolved, &boxes);
    let mut input = Vec::new();
    for l in unresolved {
        if l.semantic_type.is_some() {
            semantic.push(l)
        } else {
            input.push(l)
        }
    }
    input.append(&mut p.candidates);
    record!(
        _audit,
        _n,
        "semantic",
        json!({"semantic_lines":describe_rows(&semantic),"index_blocks":indices,"formula_input":describe_rows(&input)})
    );
    let mut scales = HashMap::new();
    if p.use_canonical {
        for l in &mut input {
            scales.insert(l.source_index, l.style_scale_repaired);
            l.style_scale_repaired = true;
        }
    }
    let input = lines::merge::dense::restore(input, p.size, &p.tables)?;
    let input = lines::merge::baseline(input, p.size, &p.tables)?;
    record!(
        _audit,
        _n,
        "formula_input",
        json!({"formula_input":describe_rows(&input)})
    );
    Ok(Pending {
        semantic,
        input,
        indices,
        prose,
        scales,
    })
}
/// 最终组段之前，目录和公式已经脱离文字行，但保留在同一页面的输出顺序中。
pub(crate) struct TextPage {
    pub formulas: Vec<Value>,
    pub indices: Vec<Value>,
}
/// 公式第二轮仅在几何库存完全一致时才替换首轮内容。
fn inventory(blocks: &[Value]) -> Vec<Box4> {
    let mut v = blocks
        .iter()
        .filter(|v| v["type"] == "equation")
        .map(graphics::bbox)
        .collect::<Vec<_>>();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v
}
/// 同一页两次公式识别共享不可变证据，不重复收集或更改字形。
fn display(ls: Vec<Item>, p: &Prepared, images: &[Box4]) -> Result<(Vec<Value>, Vec<Item>)> {
    formula::display::build(
        ls,
        formula::display::Options {
            tables: &p.tables,
            size: p.size,
            drawings: Some(&p.drawings),
            crops: p.crops.as_ref(),
            branches: p.branches.as_ref(),
            terminal: &p.terminal,
            visuals: images,
        },
    )
}
/// 从未合并的行重放字号修正分支，已分配给语义段落的来源不再参与。
fn replay(p: &mut Prepared, semantic: &[Item], images: &[Box4]) -> Result<Vec<Value>> {
    let exclude = semantic
        .iter()
        .map(|l| l.source_index)
        .collect::<HashSet<_>>();
    let mut ls = std::mem::take(&mut p.canonical);
    ls.retain(|l| !exclude.contains(&l.source_index));
    for l in &mut ls {
        l.style_scale_repaired = true
    }
    let merged = merge_text_line_clusters(ls, p.size, &p.tables)?;
    let (mut body, extra): (Vec<_>, Vec<_>) =
        merged.into_iter().partition(|l| !l.formula_candidate_only);
    body.extend(extra);
    let restored = lines::merge::dense::restore(body, p.size, &p.tables)?;
    let input = lines::merge::baseline(restored, p.size, &p.tables)?;
    Ok(display(input, p, images)?.0)
}
/// 只为可能相接的标题读取三点填色，任一点透明、丢失或不一致均不推断色差。
fn colors(ls: &mut [Item], n: usize, doc: Option<&PdfDocument>) -> Result<()> {
    let Some(doc) = doc else { return Ok(()) };
    let targets = ls
        .iter_mut()
        .filter(|l| {
            matches!(
                l.semantic_type.as_deref(),
                Some("paragraph_title" | "doc_title")
            ) && !l.paint_samples.is_empty()
        })
        .collect::<Vec<_>>();
    if targets.len() >= 2 {
        let ids = targets
            .iter()
            .flat_map(|l| l.paint_samples.iter().copied())
            .collect::<Vec<_>>();
        let colors = doc.page_text_paint(n, &ids)?;
        for l in targets {
            if let Some(&v) = colors.get(&l.paint_samples[0])
                && v[3] != 0
                && l.paint_samples.iter().all(|i| colors.get(i) == Some(&v))
            {
                l.dominant_rgb = Some([v[0], v[1], v[2]])
            }
        }
    }
    Ok(())
}
/// 先完成标题的文档级提升和页面级抑制，再让标题与待分组正文一同参与连接。
fn classify(
    ls: &mut Vec<Item>,
    state: &mut Pending,
    p: &Prepared,
    n: usize,
    d: &Profiles,
    boxes: &[Box4],
    _audit: &mut Audit,
) -> Result<()> {
    let size = p.size;
    let captions = p
        .fixed
        .iter()
        .filter(|v| v["type"] == "image" || v["type"] == "code")
        .map(graphics::bbox)
        .collect::<Vec<_>>();
    let body = d.body.as_ref();
    title::sections::explicit(ls, size, boxes, body);
    title::sections::reset(ls, size, boxes, body);
    title::sections::regular(ls, size, boxes, body)?;
    state.prose.extend(
        ls.iter()
            .filter(|l| l.paragraph_terminal && l.text.ends_with('▲'))
            .map(|l| l.source_index),
    );
    record!(
        _audit,
        n,
        "explicit",
        json!({"remaining_lines":describe_rows(ls)})
    );
    title::pages::classify(
        ls,
        size,
        title::pages::Options {
            page: n,
            containers: boxes,
            captions: &captions,
            prose: &state.prose,
            body,
            titles: d.title.as_ref(),
        },
    )?;
    title::tails::sentences(ls);
    let candidates = ls
        .iter()
        .filter(|l| l.semantic_type.as_deref() == Some("paragraph_title"))
        .map(|l| l.source_index)
        .collect();
    title::sections::promote(
        ls,
        size,
        n,
        boxes,
        d.canonical_body.as_ref().or(body),
        &candidates,
    );
    record!(
        _audit,
        n,
        "titles",
        json!({"remaining_lines":describe_rows(ls),"semantic_lines":describe_rows(&state.semantic)})
    );
    if !state.semantic.is_empty() {
        state.semantic.append(ls);
        *ls = std::mem::take(&mut state.semantic)
    }
    if n == 0 {
        for l in &mut *ls {
            if matches!(
                docvortex_common::assets::folded_path(l.text.trim_matches(ucd::is_space)).as_str(),
                "abstract" | "摘要"
            ) {
                l.semantic_type = Some("paragraph_title".into())
            }
        }
    }
    title::panels::runin(ls, size);
    title::sections::items(ls, body);
    title::panels::classify(ls, &captions, size[0]);
    title::classify(ls, size, boxes, false, p.preserve);
    title::tails::hanging(ls);
    title::tails::wrapped(ls, size)?;
    title::tails::displaced(ls, &p.images());
    title::tails::short(ls);
    title::panels::metric(ls, size)?;
    Ok(())
}
/// 完成公式、二次目录识别和短标题后处理，按序写回当前页用于组段的正文行。
pub(crate) fn resolve(
    p: &mut Prepared,
    n: usize,
    d: &Profiles,
    doc: Option<&PdfDocument>,
    audit: &mut Audit,
) -> Result<TextPage> {
    let mut state = begin(p, n, audit)?;
    let images = p.images();
    let (mut formulas, mut rest) = display(std::mem::take(&mut state.input), p, &images)?;
    record!(
        audit,
        n,
        "formulas",
        json!({"formula_blocks":formulas,"remaining_lines":describe_rows(&rest)})
    );
    if p.use_canonical && !p.canonical.is_empty() {
        let corrected = replay(p, &state.semantic, &images)?;
        if inventory(&formulas) == inventory(&corrected) {
            formulas = corrected
        }
    }
    p.canonical.clear();
    p.crops = None;
    formula::ink::attach(&mut formulas, &p.ink);
    if p.use_canonical {
        for l in &mut rest {
            if let Some(&v) = state.scales.get(&l.source_index) {
                l.style_scale_repaired = v
            }
        }
    }
    record!(
        audit,
        n,
        "canonical",
        json!({"formula_blocks":formulas,"remaining_lines":describe_rows(&rest)})
    );
    let (extra, rest) = indices(rest, p, false);
    state.indices.extend(extra);
    let mut ls = Vec::with_capacity(rest.len());
    for l in rest {
        if l.semantic_type.is_some() {
            state.semantic.push(l)
        } else {
            ls.push(l)
        }
    }
    if p.preserve {
        let regions = formulas.iter().map(graphics::bbox).collect::<Vec<_>>();
        title::equations(&mut state.semantic, &regions, Some(&p.lines));
        title::equations(&mut ls, &regions, Some(&p.lines));
    }
    record!(
        audit,
        n,
        "index",
        json!({"index_blocks":state.indices,"semantic_lines":describe_rows(&state.semantic),"remaining_lines":describe_rows(&ls)})
    );
    let boxes = title::prototype::containers(p);
    if n == 0 {
        references::front(&mut ls, p.size)
    }
    let mut ls = formula::sentences::fractions(ls, &p.drawings, p.size)?;
    ls = formula::sentences::calculations(ls, p.size, &p.ink, &mut formulas, &boxes)?;
    record!(
        audit,
        n,
        "sentences",
        json!({"remaining_lines":describe_rows(&ls)})
    );
    classify(&mut ls, &mut state, p, n, d, &boxes, audit)?;
    colors(&mut ls, n, doc)?;
    record!(
        audit,
        n,
        "resolved",
        json!({"remaining_lines":describe_rows(&ls)})
    );
    let ls = lines::merge::resolved::headings(ls, p.size)?;
    p.lines = lines::merge::resolved::prose(ls, p.size, &p.tables)?;
    references::entries(p);
    if n == 0 {
        references::front(&mut p.lines, p.size)
    }
    record!(
        audit,
        n,
        "assembled_rows",
        json!({"remaining_lines":describe_rows(&p.lines),"semantic_lines":[]})
    );
    Ok(TextPage {
        formulas,
        indices: state.indices,
    })
}

/// 所有重建请求都采用相同的表格、公式和图形屏障，保留每次产生的诊断段界。
pub(crate) fn text(
    p: &mut Prepared,
    state: &TextPage,
    n: usize,
    _audit: &mut Audit,
) -> Result<Vec<Assembled>> {
    let images = p.images();
    let equations = state
        .formulas
        .iter()
        .map(|v| assembly::bounds(&v["_tight_output_bbox"]).unwrap_or_else(|| graphics::bbox(v)))
        .collect::<Vec<_>>();
    let builder = |ls: &[Item], layout: Option<&mut diagnostics::Page>| {
        assembly::build(
            ls,
            p.size,
            assembly::Options {
                tables: &p.tables,
                drawings: &p.drawings,
                equations: &equations,
                groups: &p.groups,
                index: Some(n),
                visuals: &images,
                layout,
            },
        )
    };
    let mut blocks = builder(&p.lines, p.layout.as_mut())?;
    record!(
        _audit,
        n,
        "text_blocks",
        json!({"text_blocks":crate::validation::assembled(&blocks)})
    );
    assembly::members::seams(&mut blocks, &p.seams, |ls| builder(ls, p.layout.as_mut()))?;
    let mut blocks = assembly::members::overlapping(blocks, p.size);
    assembly::members::terminals(&mut blocks, &p.terminal);
    let blocks = assembly::headings::titles(blocks);
    let blocks = assembly::headings::columns(blocks, p.size, n);
    let grids = p
        .fixed
        .iter()
        .filter(|v| v["type"] == "table" && v["_native_numeric_grid"] == true)
        .map(graphics::bbox)
        .collect::<Vec<_>>();
    let blocks = assembly::captions::captions(blocks, &images, &grids);
    let blocks = assembly::headings::headers(blocks);
    let blocks = assembly::captions::wrap(blocks, &images, p.size)?;
    let blocks = assembly::headings::repeated(blocks, p.size);
    let blocks = assembly::captions::notes(blocks, &images);
    let blocks = assembly::lists::split(blocks, &p.bullets);
    record!(
        _audit,
        n,
        "paragraphs",
        json!({"text_blocks":crate::validation::assembled(&blocks)})
    );
    Ok(blocks)
}
/// 保留独立公式在绝对块中的位置，不以公式内容识别同名或重叠成员。
pub(crate) fn absolute(
    p: &mut Prepared,
    state: TextPage,
    n: usize,
    audit: &mut Audit,
) -> Result<(Vec<Assembled>, std::ops::Range<usize>)> {
    let text = text(p, &state, n, audit)?;
    let start = p.fixed.len();
    let equations = start..start + state.formulas.len();
    let mut blocks = std::mem::take(&mut p.fixed)
        .into_iter()
        .chain(state.formulas)
        .chain(state.indices)
        .map(Assembled::plain)
        .chain(text)
        .collect::<Vec<_>>();
    graphics::filled::materialize(&mut blocks, &p.filled, p.size, p.layout.is_some())?;
    record!(
        audit,
        n,
        "absolute",
        json!({"absolute_blocks":crate::validation::assembled(&blocks)})
    );
    Ok((blocks, equations))
}
/// 图注带先取得归属，再在完整障碍列表中处理展示公式；紧框在所有聚合操作结束后统一生效。
pub(crate) fn tighten(
    p: &mut Prepared,
    state: TextPage,
    n: usize,
    audit: &mut Audit,
) -> Result<Vec<Assembled>> {
    let (mut blocks, ids) = absolute(p, state, n, audit)?;
    annotations::recover(&mut blocks, &p.drawings);
    formula::peers::reconcile(&mut blocks, ids, p.size, &p.drawings, &p.ink);
    formula::peers::absorb(&mut blocks);
    for b in &mut blocks {
        b.tighten(p.size);
    }
    annotations::materialize(&mut blocks, p.size, &p.captions);
    record!(
        audit,
        n,
        "tight",
        json!({"absolute_blocks":crate::validation::assembled(&blocks)})
    );
    Ok(blocks)
}
/// 图表连同题名和脚注整体参与页面排序，快照仍保留段内全部物理行。
pub(crate) fn bind(
    p: &mut Prepared,
    state: TextPage,
    n: usize,
    audit: &mut Audit,
) -> Result<(Vec<Assembled>, Vec<Vec<usize>>)> {
    let mut blocks = tighten(p, state, n, audit)?;
    let regions = annotations::bind(&mut blocks, p.size, true);
    record!(audit, n, "bound", {
        let all = crate::validation::assembled(&blocks);
        let projected = regions
            .iter()
            .map(|v| v.iter().map(|&i| &all[i]).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        json!({"absolute_blocks":all,"visual_annotation_regions":projected})
    });
    Ok((blocks, regions))
}
