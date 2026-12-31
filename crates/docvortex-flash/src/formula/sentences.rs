//! 行内分式和被零散符号拆开的计算行，在数学块归属确定后再决定去留。
use super::*;
use std::borrow::Cow;
/// 两个可见字母数字片段唯一夹住水平分数线时，以斜杠恢复阅读文本。
pub(super) fn inline(rows: &[Row], rules: &[PdfDrawingLine], size: Size) -> Result<String> {
    let mut parts = rows
        .iter()
        .map(|r| (Cow::Borrowed(r.line), r.b))
        .collect::<Vec<_>>();
    for bar in rules
        .iter()
        .filter(|d| d.orientation == Orientation::Horizontal)
        .map(|d| d.bbox)
    {
        let (mut above, mut below) = (vec![], vec![]);
        for (i, (l, b)) in parts.iter().enumerate() {
            let t = l.text.trim_matches(ucd::is_space);
            if t.is_empty()
                || !t.chars().all(|c| ucd::is_alpha(c) || ucd::is_numeric(c))
                || !(bar[0] - 1.0..=bar[2] + 1.).contains(&cx(*b))
                || geo::axis_overlap(*b, bar, 0, true) < 0.8
            {
                continue;
            }
            let h = l.height(*b);
            if (0.0..=h).contains(&(cy(bar) - b[3])) {
                above.push(i)
            } else if (0.0..=h).contains(&(b[1] - cy(bar))) {
                below.push(i)
            }
        }
        let (&[i], &[j]) = (above.as_slice(), below.as_slice()) else {
            continue;
        };
        let mut l = parts[i].0.as_ref().clone();
        l.text.push('/');
        l.text.push_str(&parts[j].0.text);
        let b = geo::union_pair(parts[i].1, parts[j].1);
        parts.remove(i.max(j));
        parts.remove(i.min(j));
        parts.push((Cow::Owned(l), b))
    }
    lines::visual_row(parts.iter().map(|(l, b)| (l.as_ref(), *b)).collect(), size)
}
/// 按输入位置替换和剔除成员。原始编号可以重复，不能替代对象身份。
fn replace(
    ls: Vec<Item>,
    used: HashSet<usize>,
    mut replacements: HashMap<usize, Item>,
) -> Vec<Item> {
    if used.is_empty() {
        return ls;
    }
    ls.into_iter()
        .enumerate()
        .filter_map(|(i, l)| {
            replacements
                .remove(&i)
                .or_else(|| (!used.contains(&i)).then_some(l))
        })
        .collect()
}
/// 编号陈述后的正文若在等号处断开，只恢复具备分子、分母及唯一正文尾的行。
pub(crate) fn fractions(ls: Vec<Item>, rules: &[PdfDrawingLine], size: Size) -> Result<Vec<Item>> {
    if rules.is_empty() {
        return Ok(ls);
    }
    let rows = ls
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == 0 && l.semantic_type.is_none())
        .map(|(i, l)| ink_row(i, l, size))
        .collect::<Vec<_>>();
    let statements = rows
        .iter()
        .filter(|r| r.line.numbered_run_in_lead && r.line.paragraph_terminal)
        .map(|r| r.b)
        .collect::<Vec<_>>();
    let mut used = HashSet::new();
    let mut replacements = HashMap::new();
    for &lead in rows.iter().filter(|r| {
        !statements.is_empty()
            && r.line.text.trim_end_matches(ucd::is_space).ends_with('=')
            && re!(r"\b[A-Za-z]{3,}\b").is_match(&r.line.text)
    }) {
        let b = lead.b;
        let h = lead.h;
        if !statements.iter().any(|s| {
            (0.0..=h).contains(&(b[1] - s[3]))
                && (s[0]..=s[0] + 3. * h).contains(&b[0])
                && b[2] <= s[2]
        }) {
            continue;
        }
        for rule in rules {
            let a = rule.bbox;
            if rule.orientation != Orientation::Horizontal
                || width(a) <= 0.
                || width(a) > 1.25 * h
                || !(0.0..=h).contains(&(a[0] - b[2]))
                || !(b[1]..=b[3]).contains(&cy(a))
            {
                continue;
            }
            let near = rows
                .iter()
                .copied()
                .filter(|s| (b[2]..=a[2] + h).contains(&s.b[0]) && (cy(s.b) - cy(a)).abs() <= h)
                .collect::<Vec<_>>();
            if near.len() != 3 {
                continue;
            }
            let mut tails = near.iter().copied().filter(|s| {
                s.b[0] >= a[2]
                    && substantial(&s.line.text)
                    && geo::axis_overlap(s.b, b, 1, true) >= 0.7
            });
            let (Some(last), None) = (tails.next(), tails.next()) else {
                continue;
            };
            let fraction = near
                .iter()
                .copied()
                .filter(|r| r.i != last.i)
                .collect::<Vec<_>>();
            if !fraction
                .iter()
                .all(|r| re!(r"^\d+$").is_match(r.line.text.trim_matches(ucd::is_space)))
            {
                continue;
            }
            let value = inline(&fraction, std::slice::from_ref(rule), size)?;
            let members = [lead, fraction[0], fraction[1], last];
            if !value.contains('/') || members.iter().any(|r| used.contains(&r.i)) {
                continue;
            }
            let mut merged = lines::merge::fuse(&members, h, false, false, size)?;
            merged.text = format!(
                "{} {} {}",
                lead.line.text.trim_end_matches(ucd::is_space),
                value,
                last.line.text.trim_start_matches(ucd::is_space)
            );
            merged.title_suppressed = true;
            merged.layout_glyph_ranges = lines::combined(vec![], members.iter().map(|r| r.line));
            replacements.insert(lead.i, merged);
            used.extend(members.iter().map(|r| r.i));
            break;
        }
    }
    Ok(replace(ls, used, replacements))
}
/// 计算行至少要有两处被未映射墨迹填充的窄空隙，且与其他公式和容器不冲突。
pub(crate) fn calculations(
    ls: Vec<Item>,
    size: Size,
    ink: &[Box4],
    blocks: &mut Vec<Value>,
    barriers: &[Box4],
) -> Result<Vec<Item>> {
    if ink.is_empty() {
        return Ok(ls);
    }
    let mut groups = indexmap::IndexMap::<_, Vec<Row>>::new();
    for (i, l) in ls.iter().enumerate() {
        if l.angle == 0
            && let Some(id) = l.visual_row_id
        {
            groups.entry(id).or_default().push(Row::at(i, l, size))
        }
    }
    let mut used = HashSet::new();
    let mut replacements = HashMap::new();
    for mut group in groups.into_values() {
        if group.len() < 3
            || group
                .iter()
                .any(|r| !r.line.split_from_row || r.line.semantic_type.is_some())
            || !group
                .iter()
                .any(|r| re!(r"^[A-Za-z]{1,3}$").is_match(r.line.text.trim_matches(ucd::is_space)))
            || !group
                .iter()
                .any(|r| re!(r"(?:\)\d|\d\s*[A-Za-z]+\d|\d\s*[/×=])").is_match(&r.line.text))
        {
            continue;
        }
        let first = group[0].i;
        let b = bounds(&group);
        let h = median(group.iter().map(|r| r.h).collect());
        if height(b) > 1.9 * h || barriers.iter().any(|&v| intersects(b, v)) {
            continue;
        }
        group.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
        let mut edge = b[0];
        let mut count = 0;
        for r in &group {
            let gap = r.b[0] - edge;
            if gap > 0.65 * h {
                if gap > 1.7 * h
                    || !ink
                        .iter()
                        .any(|&v| (edge..=r.b[0]).contains(&cx(v)) && v[1] >= b[1] && v[3] <= b[3])
                {
                    break;
                }
                count += 1
            }
            edge = edge.max(r.b[2]);
        }
        if count < 2 || edge < b[2] || collision(b, &[], blocks, 0.01, false) {
            continue;
        }
        if group.iter().any(|r| substantial(&r.line.text)) {
            group.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]).then_with(|| a.cmp(b)));
            let mut m = lines::merge::dense::collapse(&group, size)?;
            m.title_suppressed = true;
            replacements.insert(first, m);
        } else if let Some(v) = block(
            &group
                .iter()
                .map(|r| (r.line, r.line.ink()))
                .collect::<Vec<_>>(),
            size,
            0,
            -1,
            false,
        )? {
            blocks.push(v)
        } else {
            continue;
        }
        used.extend(group.iter().map(|r| r.i));
    }
    Ok(replace(ls, used, replacements))
}
