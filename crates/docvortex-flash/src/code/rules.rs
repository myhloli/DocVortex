//! 从横线包围区及算法标题提取代码，独立核对行距、行号栏和缩进，避免成对横线误吞正文。
use super::*;
use indexmap::IndexMap;

/// 读取十进制编号，保留全角和其他 Unicode 数字的等效数值。
fn number(s: &str) -> u32 {
    s.chars()
        .fold(0, |n, c| n * 10 + ucd::decimal_value(c).unwrap_or(0))
}
/// 编号段落需连续三次具有稳定悬挂缩进、自然句尾及递增标记。
fn prose(rows: &[Vec<&Item>], em: f64) -> bool {
    let markers = rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let m = re!(r"^\s*(\d{1,3})[.)]\s+([A-Za-z].{24,})").captures(&r[0].text)?;
            (re!(r"[A-Za-z]{2,}").find_iter(&m[2]).count() >= 6)
                .then(|| (i, number(&m[1]), r[0].bbox[0]))
        })
        .collect::<Vec<_>>();
    markers
        .windows(2)
        .filter(|pair| {
            let (i, n, x) = pair[0];
            let (j, m, y) = pair[1];
            m == n + 1
                && (y - x).abs() <= 0.35 * em
                && j >= i + 2
                && (0.45 * em..=2.5 * em).contains(&(rows[i + 1][0].bbox[0] - x))
                && re!(r"[A-Za-z][.!?]$").is_match(
                    rows[j - 1]
                        .last()
                        .unwrap()
                        .text
                        .trim_end_matches(ucd::is_space),
                )
        })
        .count()
        >= 3
}
/// 将同一行按横坐标展开，按行内最上方的片段中心稳定排序。
fn ordered<'a, K: std::hash::Hash + Eq>(
    lines: &[&'a Item],
    mut key: impl FnMut(&Item) -> K,
) -> Vec<Vec<&'a Item>> {
    let mut groups = IndexMap::new();
    for &l in lines {
        groups.entry(key(l)).or_insert_with(Vec::new).push(l)
    }
    let mut rows = groups.into_values().collect::<Vec<_>>();
    let top = |r: &Vec<&Item>| {
        r.iter()
            .map(|l| geo::center(l.bbox)[1])
            .reduce(f64::min)
            .unwrap()
    };
    rows.sort_by(|a, b| top(a).total_cmp(&top(b)));
    for r in &mut rows {
        r.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]))
    }
    rows
}
/// 确认横线之间存在代码结构；具有行号列时允许非等宽排版的伪代码。
fn structured(members: &[&Item], b: Box4, em: f64, protect: bool) -> bool {
    if members.len() < 5 {
        return false;
    }
    let mut fallback = 1_000_000..;
    let rows = ordered(members, |l| {
        l.visual_row_id.unwrap_or_else(|| fallback.next().unwrap())
    });
    if rows.len() < 5 {
        return false;
    }
    let centers = rows
        .iter()
        .map(|row| median(row.iter().map(|l| geo::center(l.bbox)[1]).collect()))
        .collect::<Vec<_>>();
    let gaps = centers
        .windows(2)
        .filter_map(|p| (p[1] > p[0]).then_some(p[1] - p[0]))
        .collect::<Vec<_>>();
    if gaps.is_empty() {
        return false;
    }
    let pitch = median(gaps.clone());
    if pitch <= 0.
        || gaps
            .iter()
            .filter(|&&v| (0.65 * pitch..=1.8 * pitch).contains(&v))
            .count()
            * 4
            < 3 * gaps.len()
        || rows.iter().filter(|r| r.len() >= 3).count() * 4 >= rows.len()
    {
        return false;
    }
    let gutter = rows
        .iter()
        .filter(|r| {
            r.len() >= 2
                && r[0].bbox[2] - r[0].bbox[0] <= 2. * em
                && r[1].bbox[0] - r[0].bbox[2] >= 0.5 * em
        })
        .count();
    if gutter * 20 >= 7 * rows.len() {
        return true;
    }
    let mut xs = members.iter().map(|l| l.bbox[0]).collect::<Vec<_>>();
    xs.sort_by(f64::total_cmp);
    let mut clusters: Vec<Vec<f64>> = vec![];
    for &x in &xs {
        if let Some(c) = clusters.last_mut()
            && x - 0.5 * (c[(c.len() - 1) / 2] + c[c.len() / 2]) <= 0.75 * em
        {
            c.push(x)
        } else {
            clusters.push(vec![x])
        }
    }
    if clusters.len() < 3 || clusters.iter().filter(|c| c.len() >= 2).count() < 2 {
        return false;
    }
    let syntax=members.iter().filter(|l|re!(r"(?i)(?:\b(?:if|else|while|for|return|def|function|begin|end)\b|:=|->|[{}]|\w+\s*\([^。]+\)\s*[;:])").is_match(&l.text)).count();
    let (ratio, widths) = panel::support(members);
    if protect && ratio < 0.8 && prose(&rows, em)
        || syntax < 2 && !(ratio >= 0.8 && panel::stable(&widths))
    {
        return false;
    }
    members.iter().map(|l| l.bbox[2]).reduce(f64::max).unwrap() - xs[0]
        <= 0.95 * (b[2] - b[0]).max(0.1)
}
/// 识别列表框内的全大写粗体引导语，不把它提升为章节标题。
fn label(s: &Source, members: &[&Item], b: Box4, em: f64) -> Option<i64> {
    if members.is_empty()
        || !s
            .snap
            .paths
            .iter()
            .flat_map(|p| &p.rectangle_bboxes)
            .any(|r| r.iter().zip(b).all(|(x, y)| (x - y).abs() <= 0.35 * em))
    {
        return None;
    }
    let rows = ordered(members, |l| {
        l.visual_row_id
            .map_or((false, l.source_index), |v| (true, v as i64))
    });
    let l = rows[0][0];
    (rows[0].len() == 1
        && l.semantic_type.is_none()
        && (2..=6).contains(&l.text.split_whitespace().count())
        && l.text.chars().any(ucd::is_upper)
        && !l
            .text
            .chars()
            .any(|c| ucd::is_lower(c) || ucd::category(c) == "Lt")
        && l.dominant_font_weight.unwrap_or(0.) >= 600.
        && (0.0..=2. * em).contains(&(l.bbox[0] - b[0]))
        && (0.0..=2.5 * em).contains(&(l.bbox[1] - b[1]))
        && prose(&rows, em))
    .then_some(l.source_index)
}
/// 使用与原生内核相同的轨道组合，仅在通过正文保护后输出代码候选。
pub(super) fn windows(s: &mut Source, excluded: &[Box4], claimed: &Ids) -> Vec<Candidate> {
    let [w, h] = s.size;
    if w <= 0. || h <= 0. {
        return vec![];
    }
    let items = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && !claimed.contains(&l.source_index))
        .collect::<Vec<_>>();
    if items.len() < 5 {
        return vec![];
    }
    let em = median(
        items
            .iter()
            .map(|l| {
                (if l.effective_height != 0. {
                    l.effective_height
                } else {
                    l.bbox[3] - l.bbox[1]
                })
                .max(0.1)
            })
            .collect(),
    );
    let mut hor = s
        .drawings
        .iter()
        .filter(|l| l.orientation == Orientation::Horizontal && l.bbox[2] - l.bbox[0] >= 0.22 * w)
        .map(|l| l.bbox)
        .collect::<Vec<_>>();
    hor.sort_by(|a, b| order(*a, *b));
    let ver = s
        .drawings
        .iter()
        .filter(|l| l.orientation == Orientation::Vertical)
        .map(|l| l.bbox)
        .collect::<Vec<_>>();
    let boxes = items.iter().map(|l| l.bbox).collect::<Vec<_>>();
    let protect = !s.raster.discarded.is_empty();
    let mut found = vec![];
    let mut labels = Ids::new();
    for (i, j, ids) in
        docvortex_core::rule_graphics::code_rule_windows(&hor, &ver, &boxes, excluded, em, h)
    {
        let b = geo::union_pair(hor[i], hor[j]);
        let members = ids.into_iter().map(|n| items[n]).collect::<Vec<_>>();
        if structured(&members, b, em, protect) {
            found.push(Candidate::new(b, 0, &members))
        } else if protect && let Some(id) = label(s, &members, b, em) {
            labels.insert(id);
        }
    }
    for l in &mut s.lines {
        if labels.contains(&l.source_index) {
            l.semantic_type = Some("text".into());
            l.title_suppressed = true
        }
    }
    accepted(found, 0.85)
}
/// 已有算法编号时要求同栏内至少三个控制行，截断于下一节或有遮挡的地方。
pub(super) fn algorithms(s: &Source, excluded: &[Box4], claimed: &Ids) -> Vec<Candidate> {
    let headings = s
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0 && re!(r"(?i)^\s*(?:algorithm|算法)\s*\d+[.:\s]").is_match(&l.text)
        })
        .collect::<Vec<_>>();
    if headings.is_empty() {
        return vec![];
    }
    let layout = layout::evidence(&s.lines, s.size, 0, excluded);
    let control = re!(
        r"(?i)^\s*(?:\d+\s*[:.]\s*)?(?:if|else|end|for|while|input|output|return|repeat|until|require|ensure)\b"
    );
    let mut result = vec![];
    for title in headings {
        let hb = title.bbox;
        let Some([left, right]) = layout.corridor(hb) else {
            continue;
        };
        let em = title.effective_height.max(1.);
        let mut available = s
            .lines
            .iter()
            .filter(|l| {
                l.angle == 0
                    && !claimed.contains(&l.source_index)
                    && (left..right).contains(&geo::center(l.bbox)[0])
                    && l.bbox[1] >= hb[1]
                    && !std::ptr::eq(*l, title)
            })
            .collect::<Vec<_>>();
        available.sort_by(|a, b| order(a.bbox, b.bbox));
        let Some(start) = available
            .iter()
            .position(|l| control.is_match(&l.text) && l.bbox[1] - hb[3] < 5. * em)
        else {
            continue;
        };
        let mut bottom = available[start].bbox[3];
        let mut members = vec![];
        for &l in &available[start..] {
            if l.bbox[1] - bottom > 1.5 * em
                || re!(r"^\s*\d+(?:\.\d+)*[.]?\s+[A-Z]").is_match(&l.text)
                    && !control.is_match(&l.text)
                || blocked(l.bbox, excluded)
            {
                break;
            }
            members.push(l);
            bottom = bottom.max(l.bbox[3])
        }
        if members.iter().filter(|l| control.is_match(&l.text)).count() < 3 {
            continue;
        }
        let b = union(members.iter().map(|l| l.bbox)).unwrap();
        if b[3] - b[1] < 5. * em {
            continue;
        }
        let bounds = s
            .drawings
            .iter()
            .filter(|r| r.orientation == Orientation::Horizontal)
            .map(|r| r.bbox)
            .filter(|r| {
                (r[0] - hb[0]).abs() < em
                    && r[2] >= b[2] - em
                    && r[2] <= right + em
                    && ((hb[3]..=b[1]).contains(&r[1]) && b[1] - r[3] <= 1.5 * em
                        || (b[3]..=b[3] + 1.5 * em).contains(&r[1]))
            })
            .fold(b, geo::union_pair);
        result.push(Candidate::new(bounds, 0, &members))
    }
    result
}
