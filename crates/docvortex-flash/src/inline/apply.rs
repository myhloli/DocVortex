//! 区分几何归属和内容消歧。脚标可以按自身位置重新分配，但不会覆盖后识别出的公式区域。
use super::intervals::Intervals;
use super::matching::{Hit, Part, Probe, Projection, Tag, resolve};
use super::*;
use docvortex_schema::RawBlock;
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::cmp::Ordering;
/// 允许样式和链接的自然语言块，算法和注音只做原文物化。
fn natural(kind: &str) -> bool {
    matches!(
        kind,
        "text"
            | "ref_text"
            | "doc_title"
            | "paragraph_title"
            | "list"
            | "index"
            | "header"
            | "footer"
            | "page_number"
            | "aside_text"
            | "page_footnote"
            | "caption"
            | "footnote"
    )
}
/// 归一化坐标和点坐标都可用，非法框不参与候选选择。
pub(crate) fn page_box(raw: &Value, size: Size) -> Option<Box4> {
    let mut b = geo::normalize(serde_json::from_value(raw.clone()).ok(), true)?;
    if b.iter().all(|x| (0.0..=1.0).contains(x)) {
        for (i, t) in b.iter_mut().enumerate() {
            *t *= size[i % 2]
        }
    }
    Some(b)
}
struct Target {
    kind: String,
    bbox: Option<Box4>,
    projection: Projection,
    intervals: Intervals,
    regions: Vec<Box4>,
}
impl Target {
    /// 先固定原内容及投影，直到所有类别完成匹配才写回。
    fn new(b: &RawBlock, size: Size) -> Option<Self> {
        let kind = b.get("type")?.as_str()?;
        if !natural(kind) && !matches!(kind, "algorithm" | "phonetic") {
            return None;
        }
        let text = b.get("content")?.as_str()?;
        let projection = Projection::new(text);
        let mut intervals = Intervals::new(
            text,
            &projection,
            b.get(PDF_NATIVE_SCRIPT_MARKUP_KEY) == Some(&Value::Bool(true)),
        );
        intervals.initial(b, projection.raw.len());
        let bbox = b
            .get("bbox")
            .filter(|_| natural(kind))
            .and_then(|v| page_box(v, size));
        let regions = b
            .get("_inline_math_regions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| page_box(v, size))
            .collect();
        Some(Self {
            kind: kind.into(),
            bbox,
            projection,
            intervals,
            regions,
        })
    }
    /// 只有后加入的公式区域阻止普通脚标；原始公式中的稳定脚标保留。
    fn eligible(&self, r: &PdfTextScriptRange) -> bool {
        r.formula_region
            || !self
                .regions
                .iter()
                .any(|&b| geo::contains(b, geo::center(r.bbox)))
    }
}
/// 先比较中心命中，再比较交叠比例和目标面积，完全相同时优先最早输入的块。
fn best(
    targets: &[Option<Target>],
    b: Box4,
    eligible: impl Fn(usize, &Target) -> bool,
) -> Option<usize> {
    let mut best = None;
    let center = geo::center(b);
    let area = geo::area(b).max(0.01);
    for (i, item) in targets.iter().enumerate() {
        let Some(t) = item else { continue };
        let Some(a) = t.bbox else { continue };
        let inside = geo::contains(a, center);
        let coverage = geo::area(geo::intersection(b, a)) / area;
        let score = (inside, coverage, -geo::area(a));
        if (inside || coverage >= 0.5) && best.is_none_or(|(s, _)| score > s) && eligible(i, t) {
            best = Some((score, i))
        }
    }
    best.map(|(_, i)| i)
}
/// 对图片转文字过程可能产生的重复行，保持源编号和物理起点的稳定顺序。
fn order(a: &Probe, b: &Probe) -> Ordering {
    (a.source, a.bbox[1], a.bbox[0])
        .partial_cmp(&(b.source, b.bbox[1], b.bbox[0]))
        .unwrap_or(Ordering::Equal)
}
/// 建立主归属后在块内依次投影，保留没有可用区间的行作为断词上下文。
fn apply_runs(targets: &mut [Option<Target>], lines: Vec<Probe>, links: bool) {
    let mut assigned = IndexMap::<usize, Vec<Probe>>::new();
    for mut l in lines {
        let Some(i) = best(targets, l.bbox, |_, _| true) else {
            continue;
        };
        let kind = targets[i].as_ref().unwrap().kind.as_str();
        for r in &mut l.ranges {
            if let Tag::Styles(styles) = &mut r.tag {
                styles.retain(|v| match v {
                    Style::Bold => matches!(kind, "text" | "index"),
                    Style::Underline => kind == "text",
                    Style::Strikethrough | Style::Superscript | Style::Subscript => true,
                    _ => false,
                });
                styles.sort_unstable();
                styles.dedup()
            }
        }
        l.ranges
            .retain(|r| !matches!(&r.tag,Tag::Styles(v)if v.is_empty()));
        assigned.entry(i).or_default().push(l)
    }
    for (i, mut list) in assigned {
        if !list.iter().any(|l| !l.ranges.is_empty()) {
            continue;
        }
        list.sort_by(order);
        let t = targets[i].as_mut().unwrap();
        let hits = t.projection.find(&list, false);
        t.intervals.add(&t.projection, &hits, &list, links);
    }
}
/// 将单一脚标转换成可以与普通样式复用的半开区间。
fn script(r: &PdfTextScriptRange) -> Part {
    Part {
        start: r.start,
        end: r.end,
        tag: Tag::Styles(vec![r.style]),
    }
}
/// 提供原始来源行与可匹配脚标的视图。
fn probe(line: &PdfTextScriptLine, ranges: Vec<Part>) -> Probe<'_> {
    Probe {
        bbox: line.bbox,
        source: line.source_index,
        text: &line.text,
        ranges,
    }
}
/// 按整个证据行分配脚标；主块无法匹配时按脚标自身范围选取另一个可匹配块。
fn script_groups<'a>(
    targets: &[Option<Target>],
    lines: &'a [PdfTextScriptLine],
) -> IndexMap<usize, Vec<Cow<'a, PdfTextScriptLine>>> {
    let mut assigned = IndexMap::<_, Vec<_>>::new();
    let mut extra = IndexMap::<_, Vec<_>>::new();
    for (i, line) in lines.iter().enumerate() {
        let primary = best(targets, line.bbox, |_, _| true);
        if let Some(t) = primary {
            assigned.entry(t).or_default().push(Cow::Borrowed(line))
        }
        for r in &line.script_ranges {
            let p = [probe(line, vec![script(r)])];
            let matches = |t: &Target| !t.projection.find(&p, true).is_empty();
            if primary.is_some_and(|j| matches(targets[j].as_ref().unwrap())) {
                continue;
            }
            if let Some(t) = best(targets, r.bbox, |j, t| Some(j) != primary && matches(t)) {
                extra.entry((t, i)).or_default().push(r.clone())
            }
        }
    }
    for ((t, i), ranges) in extra {
        let mut l = lines[i].clone();
        l.script_ranges = ranges;
        assigned.entry(t).or_default().push(Cow::Owned(l));
    }
    for v in assigned.values_mut() {
        v.sort_by(|a, b| order(&probe(a, vec![]), &probe(b, vec![])))
    }
    assigned
}
/// 根据最终物化的原字范围回溯证据区间，仅报告真实保留的脚标，避免来源重复。
fn record(
    i: usize,
    t: &Target,
    lines: &[Cow<PdfTextScriptLine>],
    probes: &[Probe],
    hits: &[Hit],
    out: &mut Vec<Value>,
) {
    let intervals = t.intervals.effective(&t.projection);
    let at = &t.projection.positions;
    for l in lines {
        for r in l.script_ranges.iter().filter(|r| t.eligible(r)) {
            let tag = Tag::Styles(vec![r.style]);
            for h in hits {
                let row = &probes[h.line];
                let part = &h.part;
                if row.source != l.source_index
                    || row.bbox != l.bbox
                    || row.text != l.text
                    || h.offset < r.start
                    || h.offset + part.end - part.start > r.end
                    || part.tag != tag
                {
                    continue;
                }
                for v in intervals.iter().filter(|v| v.tag == tag) {
                    let a = at.partition_point(|&k| k < v.start).max(part.start);
                    let b = at.partition_point(|&k| k < v.end).min(part.end);
                    if a >= b {
                        continue;
                    }
                    let start = h.offset + (a - part.start);
                    let end = start + (b - a);
                    let text = l
                        .text
                        .chars()
                        .skip(start)
                        .take(end - start)
                        .collect::<String>();
                    let item = json!({"block_index":i,"raw_start":at[a],"raw_end":at[b-1]+1,"source_index":l.source_index,
                        "range_start":start,"range_end":end,"role":r.style,"text":text,"bbox":r.bbox,"angle":l.angle,
                        "formula_region":r.formula_region,"stable_body_count":r.stable_body_count});
                    if !out.contains(&item) {
                        out.push(item)
                    }
                }
            }
        }
    }
}
/// 整段和逐行复核各跑一次，片段冲突消解后才记录诊断与样式区间。
fn apply_scripts(
    targets: &mut [Option<Target>],
    lines: &[PdfTextScriptLine],
    mut diagnostics: Option<&mut Vec<Value>>,
) {
    for (i, group) in script_groups(targets, lines) {
        let t = targets[i].as_mut().unwrap();
        let mut probes = group
            .iter()
            .map(|l| {
                probe(
                    l,
                    l.script_ranges
                        .iter()
                        .filter(|r| t.eligible(r))
                        .map(script)
                        .collect(),
                )
            })
            .collect::<Vec<_>>();
        if !probes.iter().any(|p| !p.ranges.is_empty()) {
            continue;
        }
        probes.sort_by(|a, b| {
            order(a, b).then_with(|| (a.text, &a.ranges).cmp(&(b.text, &b.ranges)))
        });
        let mut hits = t.projection.find(&probes, false);
        hits.extend(t.projection.find(&probes, true));
        let hits = resolve(hits, &probes);
        t.intervals.add(&t.projection, &hits, &probes, false);
        if let Some(output) = diagnostics.as_deref_mut() {
            record(i, t, &group, &probes, &hits, output)
        }
    }
}
/// 对内容仍为字符串的页面块依次应用链接、文字样式和上下标，最后生成协议规定的行内节点。
pub fn apply_text_evidence(
    blocks: &mut [RawBlock],
    ev: &PdfTextEvidence,
    diagnostics: Option<&mut Vec<Value>>,
) -> Result<()> {
    let mut targets = blocks
        .iter()
        .map(|b| Target::new(b, ev.page_size))
        .collect::<Vec<_>>();
    apply_runs(
        &mut targets,
        ev.links
            .iter()
            .map(|l| Probe {
                bbox: l.bbox,
                source: l.source_index,
                text: &l.text,
                ranges: l
                    .link_ranges
                    .iter()
                    .map(|r| Part {
                        start: r.start,
                        end: r.end,
                        tag: Tag::Link(r.target.clone()),
                    })
                    .collect(),
            })
            .collect(),
        true,
    );
    apply_runs(
        &mut targets,
        ev.styles
            .iter()
            .map(|l| Probe {
                bbox: l.bbox,
                source: l.source_index,
                text: &l.text,
                ranges: l
                    .style_ranges
                    .iter()
                    .map(|r| Part {
                        start: r.start,
                        end: r.end,
                        tag: Tag::Styles(r.styles.clone()),
                    })
                    .collect(),
            })
            .collect(),
        false,
    );
    apply_scripts(&mut targets, &ev.scripts, diagnostics);
    for (b, target) in blocks.iter_mut().zip(targets) {
        b.remove("_inline_math_regions");
        b.remove(PDF_NATIVE_SCRIPT_MARKUP_KEY);
        if b.get("type")
            .and_then(Value::as_str)
            .is_some_and(|s| natural(s) || matches!(s, "algorithm" | "phonetic"))
        {
            b.remove("_inline_link_intervals");
            b.remove("_inline_style_intervals");
        }
        if let Some(t) = target {
            b.insert(
                "content".into(),
                Value::Array(t.intervals.spans(&t.projection)?),
            );
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfTextSpacingLine {
    pub bbox: Box4,
    pub text: String,
    pub source_index: i64,
    pub boundaries: Vec<usize>,
    pub suppressed_boundaries: Vec<usize>,
}
/// 只保留缺失或多生成空格的文字行及其断词续行，不延长页面快照生命周期。
pub fn prepare_spacing_lines(
    lines: &[Item],
    before: Option<&HashSet<usize>>,
) -> Vec<PdfTextSpacingLine> {
    let mut out = Vec::<PdfTextSpacingLine>::new();
    for l in lines.iter().filter(|l| !l.formula_candidate_only) {
        let continuation = out.last().is_some_and(|r| {
            r.source_index.checked_add(1) == Some(l.source_index)
                && docvortex_common::content::text::is_hyphen_at_line_end(&r.text)
        });
        let c = &l.chars;
        let mut add = vec![];
        let mut skip = vec![];
        for i in 1..c.len() {
            if before.map_or_else(
                || needs_tight_space(&c[i - 1], &c[i], None),
                |b| {
                    b.contains(&c[i].char_idx)
                        && c[i - 1].char_idx.checked_add(1) == Some(c[i].char_idx)
                },
            ) {
                add.push(i)
            }
            if i + 1 < c.len()
                && (is_generated_cjk_space(&c[i - 1], &c[i], &c[i + 1], None)
                    || is_ligature_expansion_space(c, i, None))
            {
                skip.push(i)
            }
        }
        if add.is_empty() && skip.is_empty() && !continuation {
            continue;
        }
        let mut text = String::new();
        let mut pos = 0;
        let mut offsets = Vec::with_capacity(c.len());
        for ch in c {
            offsets.push(pos);
            let s = normalize(&ch.text);
            pos += s.chars().count();
            text.push_str(&s)
        }
        out.push(PdfTextSpacingLine {
            bbox: l.bbox,
            text,
            source_index: l.source_index,
            boundaries: add.into_iter().map(|i| offsets[i]).collect(),
            suppressed_boundaries: skip.into_iter().map(|i| offsets[i]).collect(),
        })
    }
    out
}
/// 将词界投影至原始内容，只有相邻原字或恰好一个原始空格才执行对应编辑。
pub fn apply_spacing_lines(blocks: &mut [RawBlock], lines: &[PdfTextSpacingLine], size: Size) {
    if lines.is_empty() {
        return;
    }
    let targets = blocks
        .iter()
        .map(|b| Target::new(b, size))
        .collect::<Vec<_>>();
    let mut assigned = IndexMap::<usize, Vec<&PdfTextSpacingLine>>::new();
    for l in lines {
        if let Some(i) = best(&targets, l.bbox, |_, _| true) {
            assigned.entry(i).or_default().push(l)
        }
    }
    for (i, mut group) in assigned {
        let p = &targets[i].as_ref().unwrap().projection;
        let view = |l: &&PdfTextSpacingLine| Probe {
            bbox: l.bbox,
            source: l.source_index,
            text: "",
            ranges: vec![],
        };
        group.sort_by(|a, b| order(&view(a), &view(b)));
        let probes = group
            .iter()
            .map(|l| Probe {
                bbox: l.bbox,
                text: &l.text,
                source: l.source_index,
                ranges: vec![],
            })
            .collect::<Vec<_>>();
        let mut cursor = 0;
        let mut edits = std::collections::BTreeSet::new();
        for (j, l) in group.iter().enumerate() {
            let source = l.text.chars().collect::<Vec<_>>();
            let start = if source.is_empty() {
                cursor
            } else if let Some(n) = p.occurrences(&source, cursor).next() {
                cursor = n + source.len();
                n
            } else if let Some((end, m)) =
                p.dehyphenate(&probes[j], probes.get(j + 1), &source, cursor)
            {
                cursor = end;
                let Some(start) = m.first().copied().flatten() else {
                    continue;
                };
                start
            } else {
                continue;
            };
            for (set, remove) in [(&l.boundaries, false), (&l.suppressed_boundaries, true)] {
                for &offset in set {
                    let n = start.saturating_add(offset);
                    if n == 0 || n >= p.positions.len() || p.gaps[n] {
                        continue;
                    }
                    let (left, right) = (p.positions[n - 1] + 1, p.positions[n]);
                    if remove && right == left + 1 && p.raw[left] == ' ' {
                        edits.insert((left, right, ""));
                    }
                    if !remove && right == left {
                        edits.insert((left, right, " "));
                    }
                }
            }
        }
        if edits.is_empty() {
            continue;
        }
        let mut result = String::new();
        let mut cursor = 0;
        for (a, b, s) in edits {
            result.extend(&p.raw[cursor..a]);
            result.push_str(s);
            cursor = b
        }
        result.extend(&p.raw[cursor..]);
        blocks[i].insert("content".into(), result.into());
    }
}
