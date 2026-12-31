//! 等宽背景、横线清单、模板和算法共同使用物理字符投影与来源认领。
use super::*;
use serde_json::{Value, json};
use source::panel;
type Ids = std::collections::BTreeSet<i64>;
mod project;
mod rules;

#[derive(Serialize)]
pub(crate) struct Candidate {
    bbox: Box4,
    angle: i32,
    line_indices: Ids,
}
impl Candidate {
    /// 收集来源编号，不用视觉行号替代，避免分片重复输出。
    fn new(bbox: Box4, angle: i32, items: &[&Item]) -> Self {
        Self {
            bbox,
            angle,
            line_indices: items.iter().map(|l| l.source_index).collect(),
        }
    }
}
/// 先纵坐标后横坐标，完全相同的保留绘制顺序。
fn order(a: Box4, b: Box4) -> std::cmp::Ordering {
    a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0]))
}
/// 已确定的图表、签名等不能被背景候选覆盖。
fn blocked(b: Box4, excluded: &[Box4]) -> bool {
    excluded.iter().any(|&x| geo::overlap(b, x, true) >= 0.5)
}
/// 候选重叠时优先保留更小的具体区域。
fn accepted(mut candidates: Vec<Candidate>, threshold: f64) -> Vec<Candidate> {
    candidates.sort_by(|a, b| geo::area(a.bbox).total_cmp(&geo::area(b.bbox)));
    let mut out: Vec<Candidate> = vec![];
    for c in candidates {
        if !out
            .iter()
            .any(|r| geo::overlap(c.bbox, r.bbox, true) >= threshold)
        {
            out.push(c)
        }
    }
    out.sort_by(|a, b| order(a.bbox, b.bbox));
    out
}
/// 限定完整闭合并带表达式的模板，普通片段原样留在正文。
fn templates(s: &Source, excluded: &[Box4], claimed: &Ids) -> Vec<Candidate> {
    if !s
        .lines
        .iter()
        .any(|l| l.text.contains("{%") && l.text.contains("end"))
    {
        return vec![];
    }
    let mut out = vec![];
    'paths: for p in &s.snap.paths {
        let b = p.bbox;
        if !p.fill_visible || !panel::nonwhite(p) || blocked(b, excluded) {
            continue;
        }
        let mut items = s
            .lines
            .iter()
            .filter(|l| geo::overlap(l.bbox, b, false) > 0.)
            .collect::<Vec<_>>();
        if items.is_empty()
            || items.iter().any(|l| {
                l.angle != 0
                    || claimed.contains(&l.source_index)
                    || l.bbox[0] < b[0]
                    || l.bbox[2] > b[2]
            })
        {
            continue;
        }
        items.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
        let em = median(items.iter().map(|l| l.effective_height.max(1.)).collect());
        if (items[0].bbox[1] - b[1]).abs() > em
            || (items.last().unwrap().bbox[3] - b[3]).abs() > em
            || items.windows(2).any(|p| p[1].bbox[1] - p[0].bbox[3] > em)
        {
            continue;
        }
        let mut stack = vec![];
        let (mut closed, mut expressions) = (0, 0);
        for l in &items {
            if let Some(tag) = re!(r"^\s*\{%-?\s*(\w+)\b.*?-?%\}\s*$").captures(&l.text) {
                let word = tag.get(1).unwrap().as_str();
                if let Some(end) = word.strip_prefix("end") {
                    if stack.pop() != Some(end) {
                        continue 'paths;
                    }
                    closed += 1;
                } else {
                    stack.push(word)
                }
            } else if re!(r"\{\{[^{}]+\}\}").is_match(&l.text) {
                expressions += 1
            } else if !stack.is_empty() || closed > 0 {
                continue 'paths;
            }
        }
        if closed > 0
            && stack.is_empty()
            && expressions > 0
            && (2 * closed + expressions) * 2 > items.len()
        {
            out.push(Candidate::new(
                items.iter().fold(b, |b, l| geo::union_pair(b, l.bbox)),
                0,
                &items,
            ))
        }
    }
    out
}
/// 比例字体注释夹杂在等宽语句之间时，由实际语句重新计票。
fn comments(items: &[&Item]) -> bool {
    let body = items
        .iter()
        .copied()
        .filter(|l| {
            !["//", "/*", "* ", "*/", "# "]
                .iter()
                .any(|prefix| l.text.trim_start_matches(ucd::is_space).starts_with(prefix))
        })
        .collect::<Vec<_>>();
    if body.len() == items.len() || body.len() < 3 || body.len() * 3 < items.len() {
        return false;
    }
    if body.iter().filter(|l|re!(r"^\s*(?:(?:if|while|for)\s*\(|return\b|\w[\w\s*\[\].,]*\([^)]*\)\s*[\{;]|[\w.\[\]]+\s*=(?:[^=]|$))").is_match(&l.text)).count()<2{return false}
    let em = median(
        body.iter()
            .map(|l| (l.bbox[3] - l.bbox[1]).max(1.))
            .collect(),
    );
    let xs = body.iter().map(|l| l.bbox[0]);
    xs.clone().reduce(f64::max).unwrap() - xs.reduce(f64::min).unwrap() >= 0.5 * em
        && panel::support(&body).0 >= 0.8
}
/// 背景、主方向、等宽字形和缩进栅格都通过才接受代码区。
pub(crate) fn candidates(s: &Source, excluded: &[Box4], claimed: &Ids) -> Vec<Candidate> {
    let [w, h] = s.size;
    if w <= 0. || h <= 0. || s.snap.paths.is_empty() {
        return vec![];
    }
    let mut found = templates(s, excluded, claimed);
    for p in &s.snap.paths {
        let b = p.bbox;
        if p.form_depth != 0
            || !p.fill_visible
            || p.segment_count < 4
            || !panel::nonwhite(p)
            || b[2] - b[0] < 0.5 * w
            || b[3] - b[1] < 0.008 * h
            || geo::area(b) >= 0.8 * (w * h)
            || blocked(b, excluded)
        {
            continue;
        }
        let mut items = s
            .lines
            .iter()
            .filter(|l| !claimed.contains(&l.source_index) && geo::overlap(l.bbox, b, false) >= 0.8)
            .collect::<Vec<_>>();
        let mut votes = BTreeMap::<i32, f64>::new();
        for l in &items {
            *votes.entry(l.angle).or_default() += panel::length(l)
        }
        let Some((&angle, _)) = votes.iter().rev().max_by(|a, b| a.1.total_cmp(b.1)) else {
            continue;
        };
        let total = items.iter().map(|l| panel::length(l)).sum::<f64>();
        items.retain(|l| l.angle == angle);
        if total <= 0. || items.iter().map(|l| panel::length(l)).sum::<f64>() / total < 0.8 {
            continue;
        }
        let (ratio, widths) = panel::support(&items);
        if ratio < 0.8 && !comments(&items)
            || !panel::stable(&widths)
            || !panel::spatial(&items, b, median(widths.into_iter().flatten().collect()))
        {
            continue;
        }
        found.push(Candidate::new(b, angle, &items))
    }
    accepted(found, 0.9)
}
/// 对仅被一个代码背景包含的等宽页眉或页脚，依据相邻程序行恢复归属。
pub(crate) fn background<'a>(
    s: &'a Source,
    excluded: &[Box4],
    claimed: &Ids,
    marginals: impl IntoIterator<Item = &'a Item>,
) -> (Vec<Value>, Ids) {
    let mut found = candidates(s, excluded, claimed);
    if found.is_empty() {
        return Default::default();
    }
    let mut lines = s.lines.iter().collect::<Vec<_>>();
    let by_id = lines
        .iter()
        .map(|&l| (l.source_index, l))
        .collect::<HashMap<_, _>>();
    for l in marginals {
        if l.angle != 0
            || !matches!(l.semantic_type.as_deref(), Some("header" | "footer"))
            || claimed.contains(&l.source_index)
        {
            continue;
        }
        let mut owners = found
            .iter_mut()
            .filter(|c| c.angle == 0 && geo::overlap(l.bbox, c.bbox, false) >= 0.98);
        let Some(c) = owners.next() else { continue };
        if owners.next().is_some() || panel::support(&[l]).0 < 0.8 {
            continue;
        }
        let em = (l.bbox[3] - l.bbox[1]).max(1.);
        if c.line_indices
            .iter()
            .filter_map(|id| by_id.get(id))
            .any(|p| {
                (p.bbox[0] - l.bbox[0]).abs() <= 3. * em
                    && (0.6 * em..=2.3 * em)
                        .contains(&(geo::center(p.bbox)[1] - geo::center(l.bbox)[1]).abs())
            })
        {
            c.line_indices.insert(l.source_index);
            lines.push(l)
        }
    }
    project::materialize(&lines, found, s.roles.diagnostics)
}
/// 成对横线候选先占位，算法标题只补充尚未识别的区域。
pub(crate) fn ruled(s: &mut Source, excluded: &[Box4], claimed: &Ids) -> (Vec<Value>, Ids) {
    let mut found = rules::windows(s, excluded, claimed);
    let mut barriers = excluded.to_vec();
    barriers.extend(found.iter().map(|c| c.bbox));
    found.extend(rules::algorithms(s, &barriers, claimed));
    project::materialize(
        &s.lines.iter().collect::<Vec<_>>(),
        found,
        s.roles.diagnostics,
    )
}
