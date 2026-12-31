//! 仅在相同来源、位置、字形和相邻正文证据共同成立时处理局部异常。
use super::*;
/// 判断单个 BMP 汉字，用于核对大字号负缩放重印。
fn han(s: &str) -> bool {
    let mut it = s.chars();
    matches!(it.next(), Some('\u{3400}'..='\u{9fff}')) && it.next().is_none()
}
/// 收集被邻字见证的重印汉字。保留首字和所有来源，删除重复字前的无效生成空格。
pub(super) fn dedup(chars: &[Char], items: &[Item]) -> Option<Vec<Char>> {
    let mut repeated = HashSet::new();
    for p in items.windows(2) {
        let (l, r) = (&p[0], &p[1]);
        if !l.split_from_row
            || l.angle != 0
            || l.visual_row_id != r.visual_row_id
            || r.bbox[0] < l.bbox[2]
        {
            continue;
        }
        let t = r.text.trim_matches(ucd::is_space);
        if !(1..=2).contains(&t.chars().count())
            || !t.chars().all(|c| matches!(c, '\u{3400}'..='\u{9fff}'))
        {
            continue;
        }
        let mut a = l.text.chars().filter(|&c| !ucd::is_space(c));
        let Some(first @ '\u{3400}'..='\u{9fff}') = a.next() else {
            continue;
        };
        if a.next() == Some(first) && a.all(|c| c == first) {
            repeated.extend(
                l.chars
                    .iter()
                    .filter(|c| c.is_generated != Some(true))
                    .map(|c| c.char_idx),
            )
        }
    }
    if repeated.is_empty() {
        return None;
    }
    let witnesses = chars
        .iter()
        .filter(|c| {
            c.source_indices.len() >= 3
                && c.font.size < 0.
                && c.source_indices
                    .iter()
                    .any(|&i| i != 0 && repeated.contains(&(i - 1)))
        })
        .collect::<Vec<_>>();
    if witnesses.is_empty() {
        return None;
    }
    let idx = chars
        .iter()
        .map(|c| (c.char_idx, c))
        .collect::<HashMap<_, _>>();
    let prev = |i: &usize| idx.get(&i.checked_sub(1)?).copied();
    let mut removed = HashSet::new();
    let mut replacements = HashMap::new();
    for c in witnesses {
        let Some(group) = c
            .source_indices
            .iter()
            .map(prev)
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let first = group[0];
        let Some(b) = first.tight_bbox.flatten() else {
            continue;
        };
        if !han(&first.text)
            || group.iter().any(|d| {
                d.is_generated == Some(true)
                    || d.text != first.text
                    || d.font != c.font
                    || d.tight_bbox.flatten().is_none_or(|t| {
                        t.iter()
                            .zip(b)
                            .any(|(x, y)| (x - y).abs() > 0.05 * (b[2] - b[0]))
                    })
            })
        {
            continue;
        }
        let mut ch = first.clone();
        ch.source_indices = group
            .iter()
            .flat_map(|d| char_ids(d).iter().copied())
            .collect();
        replacements.insert(ch.char_idx, ch);
        for d in &group[1..] {
            removed.insert(d.char_idx);
            if let Some(s) = prev(&d.char_idx)
                && s.is_generated == Some(true)
                && s.text == " "
                && s.origin.is_some_and(|o| o[0] < b[0])
            {
                removed.insert(s.char_idx);
            }
        }
    }
    (!removed.is_empty()).then(|| {
        chars
            .iter()
            .filter(|c| !removed.contains(&c.char_idx))
            .map(|c| {
                replacements
                    .remove(&c.char_idx)
                    .unwrap_or_else(|| c.clone())
            })
            .collect()
    })
}
/// 仅把页顶部以同一私用区字形连续绘制的长细装饰带作为规则线。
pub(super) fn rule(l: &Item, [w, h]: Size) -> Option<PdfDrawingLine> {
    let [x, y, r, b] = l.local([w, h]);
    let turn = matches!(l.angle, 90 | 270);
    let (w, h) = if turn { (h, w) } else { (w, h) };
    let dy = (b - y).max(0.1);
    if r - x < 0.4 * w || (r - x) / dy < 20. || (b + y) * 0.5 > 0.2 * h {
        return None;
    }
    let mut n = 0;
    let mut private = 0;
    let mut counts = HashMap::new();
    for c in l.text.chars().filter(|&c| !ucd::is_space(c)) {
        if ucd::category(c) == "Co" {
            private += 1
        } else if !ucd::is_printable(c) {
            continue;
        }
        *counts.entry(c).or_insert(0) += 1;
        n += 1
    }
    (n >= 8 && private * 5 >= 4 * n && counts.values().any(|k| 5 * k >= 4 * n)).then(|| {
        axis(
            l.bbox,
            dy.min(1.),
            if turn {
                Orientation::Vertical
            } else {
                Orientation::Horizontal
            },
        )
    })
}
static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:\d+|[a-z])[.)]\s").unwrap());
/// 已有的局部段落编号不会因后续规则而碰撞。
fn next_group(lines: &[Item]) -> i64 {
    lines
        .iter()
        .filter_map(|l| l.paragraph_group)
        .max()
        .map_or(0, |v| v + 1)
}
/// 用同一段落编号锁定真实段首和连续正文。
fn assign(lines: &mut [Item], members: &[usize], id: i64) {
    for &i in members {
        let l = &mut lines[i];
        l.semantic_type = Some("text".into());
        l.paragraph_group = Some(id);
        l.title_suppressed = true;
    }
}
/// 检查下沉首字右侧是否确有紧密正文，以及两行以上左侧缩进和回归。
pub(crate) fn restore(lines: &mut [Item]) {
    let mut group = next_group(lines);
    for i in 0..lines.len() {
        let first = &lines[i];
        let c = &first.chars;
        if first.angle != 0 || c.len() < 4 || !matches!(c[0].text.as_bytes(), [b'A'..=b'Z']) {
            continue;
        }
        let mut k = 1;
        while k < c.len() && !c[k].text.is_empty() && c[k].text.chars().all(ucd::is_space) {
            let [x, y, r, b] = c[k].bbox.0;
            if r > x || b > y {
                break;
            }
            k += 1;
        }
        let suffix = c[k..]
            .iter()
            .take_while(|c| matches!(c.text.as_bytes(), [b'a'..=b'z']))
            .map(|c| c.bbox.0)
            .collect::<Vec<_>>();
        if !(2..=11).contains(&suffix.len()) {
            continue;
        }
        let cap = c[0].bbox.0;
        let body = geo::union(&suffix).unwrap();
        let em = median(suffix.iter().map(|b| b[3] - b[1]).collect());
        let ch = cap[3] - cap[1];
        if em <= 0.
            || ch < 3. * em
            || !(-0.1 * em..=1.5 * em).contains(&(body[0] - cap[2]))
            || !(cap[1] + 0.2 * ch..=cap[1] + 0.75 * ch).contains(&body[3])
        {
            continue;
        }
        let edge = lines
            .iter()
            .enumerate()
            .filter(|(j, l)| {
                *j != i
                    && (l.bbox[0] - body[0]).abs() <= 0.5 * em
                    && l.bbox[1] > body[1]
                    && l.bbox[1] < cap[3]
            })
            .map(|(_, l)| l.bbox[2])
            .reduce(f64::max)
            .unwrap_or(body[2]);
        let mut peers = (0..lines.len())
            .filter(|&j| {
                let l = &lines[j];
                let b = l.bbox;
                j != i
                    && l.angle == 0
                    && b[0] >= cap[0] - 0.4 * em
                    && b[2] <= edge + 0.5 * em
                    && (0.85 * em..=1.15 * em).contains(&l.height(b))
                    && b[1] >= body[1] - 0.2 * em
            })
            .collect::<Vec<_>>();
        peers.sort_by(|&a, &b| {
            lines[a].bbox[1]
                .total_cmp(&lines[b].bbox[1])
                .then_with(|| lines[a].bbox[0].total_cmp(&lines[b].bbox[0]))
        });
        let mut run = vec![i];
        let mut bottom = body[3];
        let (mut wrapped, mut returned) = (0, 0);
        for j in peers {
            let l = &lines[j];
            let b = l.bbox;
            if l.semantic_type.is_some() || MARK.is_match(&l.text) || b[1] - bottom > 0.85 * em {
                break;
            }
            if b[1] < cap[3] - em && b[0] < body[0] - 0.5 * em {
                continue;
            }
            run.push(j);
            bottom = bottom.max(b[3]);
            if (b[0] - body[0]).abs() <= 0.5 * em && b[1] > body[1] + 0.5 * em {
                wrapped += 1
            }
            if b[1] >= cap[3] - em && (b[0] - cap[0]).abs() <= 0.5 * em {
                returned += 1
            }
        }
        if wrapped < 2 || returned < 2 {
            continue;
        }
        if k > 1 {
            let prefix = c[..k].iter().map(|c| c.text.as_str()).collect::<String>();
            if first.text.starts_with(&prefix) {
                lines[i].text.replace_range(1..prefix.len(), "");
            }
        }
        assign(lines, &run, group);
        group += 1;
    }
}
/// 用字号、基线、字体和行距确定独立小写编号的唯一宿主，遇到其他列交叉就放弃分组。
pub(crate) fn hanging(lines: &mut [Item]) {
    let mut group = next_group(lines);
    for i in 0..lines.len() {
        let m = &lines[i];
        if m.angle != 0
            || m.semantic_type.is_some()
            || !matches!(
                m.text.trim_matches(ucd::is_space).as_bytes(),
                [b'a'..=b'z', b'.' | b')']
            )
        {
            continue;
        }
        let em = m.height(m.bbox);
        let mut hosts = (0..lines.len()).filter(|&j| {
            let l = &lines[j];
            let b = l.bbox;
            i != j
                && l.angle == 0
                && l.semantic_type.is_none()
                && l.paragraph_group.is_none()
                && (b[3] - m.bbox[3]).abs() <= 0.25 * em
                && (0.5 * em..=3. * em).contains(&(b[0] - m.bbox[2]))
                && l.text.split_whitespace().take(5).count() == 5
        });
        let Some(j) = hosts.next() else { continue };
        if hosts.next().is_some() {
            continue;
        }
        let first = &lines[j];
        let [x, y, _, _] = first.bbox;
        let mut run = vec![j];
        let mut candidates = (0..lines.len())
            .filter(|&k| {
                lines[k].angle == 0
                    && lines[k].bbox[1] > y + 0.5 * em
                    && (lines[k].bbox[0] - x).abs() <= 0.2 * em
            })
            .collect::<Vec<_>>();
        candidates.sort_by(|&a, &b| lines[a].bbox[1].total_cmp(&lines[b].bbox[1]));
        let fits = |l: &Item, bottom: f64| {
            (0.85 * em..=1.15 * em).contains(&l.height(l.bbox))
                && (-0.15 * em..=0.55 * em).contains(&(l.bbox[1] - bottom))
        };
        let mut bottom = first.bbox[3];
        let mut right = first.bbox[2];
        for &k in &candidates {
            let l = &lines[k];
            if l.semantic_type.is_some()
                || l.paragraph_group.is_some()
                || !fits(l, bottom)
                || l.font_signature != first.font_signature
                || MARK.is_match(&l.text)
            {
                break;
            }
            run.push(k);
            bottom = l.bbox[3];
            right = right.max(l.bbox[2]);
        }
        if run.len() < 3
            || candidates.iter().any(|&k| {
                !run.contains(&k)
                    && fits(&lines[k], bottom)
                    && lines[k].font_signature != first.font_signature
            })
        {
            continue;
        }
        if lines.iter().enumerate().any(|(k, l)| {
            k != i
                && (y..=bottom).contains(&l.bbox[1])
                && l.bbox[0] > x + 0.2 * em
                && l.bbox[0] < right
                && !run.contains(&k)
        }) {
            continue;
        }
        run.push(i);
        assign(lines, &run, group);
        group += 1;
    }
}
