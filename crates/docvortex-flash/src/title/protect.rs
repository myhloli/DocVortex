//! 页内水印被剔除后，仍需保护窄栏目录、悬挂列表和公式碎片已有的非标题身份。
use super::*;
const REL: &str = "=≈≃≅≠≤≥<>";
/// 短数学片段有运算符、方程归属或近邻算符作为证据时，阻止标题晋升。
pub(crate) fn equations(lines: &mut [Item], regions: &[Box4], sources: Option<&[Item]>) {
    let anchors = sources
        .unwrap_or(lines)
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == 0
                && l.text
                    .chars()
                    .any(|c| REL.contains(c) || "+−–±×÷∓√∑∫".contains(c))
        })
        .map(|(i, l)| (i, l.bbox))
        .collect::<Vec<_>>();
    for (i, l) in lines.iter_mut().enumerate() {
        let text = l.text.trim_matches(ucd::is_space);
        let h = l.effective_height;
        if l.angle != 0
            || h <= 0.
            || !matches!(l.semantic_type.as_deref(), None | Some("paragraph_title"))
            || text.is_empty()
            || text.chars().count() > 36
            || re!(r"[A-Za-z]{3,}").find_iter(text).any(|m| {
                !matches!(
                    m.as_str().to_ascii_lowercase().as_str(),
                    "sin" | "cos" | "tan" | "log" | "exp" | "lim" | "max" | "min"
                )
            })
            || re!(r"[\u3400-\u9fff]").is_match(text)
        {
            continue;
        }
        let b = l.bbox;
        if text.chars().any(|c| REL.contains(c))
            || regions.iter().any(|&r| geo::overlap(b, r, false) >= 0.6)
            || anchors.iter().any(|&(j, r)| {
                (sources.is_some() || i != j)
                    && (geo::center(b)[1] - geo::center(r)[1]).abs() <= 1.45 * h
                    && (r[0] - b[2]).max(b[0] - r[2]).max(0.) <= 1.4 * h
            })
        {
            l.suppress()
        }
    }
}
struct Stem<'a> {
    head: &'a str,
    n: num_bigint::BigUint,
    i: usize,
    body: usize,
    text: &'a str,
}
/// 同行分离的编号和正文，仍作为同一列表项处理。
fn stems<'a>(lines: &'a [Item], ids: &[usize]) -> Vec<Stem<'a>> {
    let mut found = vec![];
    for &i in ids {
        let l = &lines[i];
        let (number, text, body) = if let Some(m) =
            re!(r"^\s*(\d+(?:\.\d+)*)\.?\s+([A-Za-z].+)\s*$").captures(&l.text)
        {
            (m.get(1).unwrap().as_str(), m.get(2).unwrap().as_str(), i)
        } else {
            let Some(m) = re!(r"^\s*(\d+(?:\.\d+)*)\.?\s*$").captures(&l.text) else {
                continue;
            };
            if !l.text.trim_end_matches(ucd::is_space).ends_with('.') || l.visual_row_id.is_none() {
                continue;
            }
            let Some(j) = ids
                .iter()
                .copied()
                .filter(|&j| {
                    let r = &lines[j];
                    j != i
                        && l.visual_row_id == r.visual_row_id
                        && (0.0..=3. * l.effective_height).contains(&(r.bbox[0] - l.bbox[2]))
                        && geo::axis_overlap(l.bbox, r.bbox, 1, true) >= 0.8
                        && re!(r"[A-Za-z]{2,}").find_iter(&r.text).count() >= 4
                })
                .min_by(|&a, &b| lines[a].bbox[0].total_cmp(&lines[b].bbox[0]))
            else {
                continue;
            };
            (m.get(1).unwrap().as_str(), lines[j].text.as_str(), j)
        };
        if upper(text) {
            continue;
        }
        let (head, n) = counter(number);
        found.push(Stem {
            head,
            n,
            i,
            body,
            text,
        })
    }
    found.sort_by(|a, b| {
        let (x, y) = (lines[a.i].bbox, lines[b.i].bbox);
        x[1].total_cmp(&y[1]).then(x[0].total_cmp(&y[0]))
    });
    found
}
/// 从连续编号、悬挂缩进与面板内位置恢复列表身份，再排除短操作数。
pub(crate) fn non_titles(s: &mut Source) {
    let mut ids = s
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == 0 && l.effective_height > 0. && !l.blank())
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return;
    }
    let lines = &s.lines;
    let em = median(ids.iter().map(|&i| lines[i].effective_height).collect());
    let panels = s
        .snap
        .paths
        .iter()
        .filter(|p| p.fill_visible && p.form_depth == 0)
        .flat_map(|p| &p.rectangle_bboxes)
        .filter(|b| b[2] - b[0] <= 0.38 * s.size[0] && b[3] - b[1] >= 0.2 * s.size[1])
        .collect::<Vec<_>>();
    let mut chains: Vec<Vec<Stem>> = vec![];
    for stem in stems(lines, &ids) {
        if let Some(chain) = chains.iter_mut().rev().find(|chain| {
            let p = chain.last().unwrap();
            p.head == stem.head
                && &p.n + 1u8 == stem.n
                && (lines[p.i].bbox[0] - lines[stem.i].bbox[0]).abs() <= 0.55 * em
                && (lines[p.body].effective_height - lines[stem.body].effective_height).abs()
                    <= 0.2 * em
        }) {
            chain.push(stem)
        } else {
            chains.push(vec![stem])
        }
    }
    let mut protect = vec![];
    for chain in chains.into_iter().filter(|c| c.len() >= 3) {
        let boxes = chain.iter().map(|p| lines[p.body].bbox).collect::<Vec<_>>();
        let contents = chain.len() >= 5
            && panels
                .iter()
                .any(|&&p| boxes.iter().all(|&b| geo::overlap(b, p, false) >= 0.95))
            && boxes
                .windows(2)
                .all(|w| (0.9 * em..=3.6 * em).contains(&(w[1][1] - w[0][1])));
        if !contents {
            let words = re!(r"[A-Za-z]{2,}");
            if chain
                .iter()
                .filter(|p| words.find_iter(p.text).count() >= 6)
                .count()
                < chain.len().div_ceil(2).max(2)
            {
                continue;
            }
            let hanging = chain
                .iter()
                .filter(|p| {
                    let l = &lines[p.i];
                    let body = &lines[p.body];
                    ids.iter().any(|&i| {
                        let c = &lines[i];
                        i != p.body
                            && c.font_signature == body.font_signature
                            && (0.6 * em..=3.6 * em).contains(&(c.bbox[0] - l.bbox[0]))
                            && (-0.18 * em..=0.95 * em).contains(&(c.bbox[1] - body.bbox[3]))
                            && c.bbox[1] - body.bbox[1] >= 0.55 * em
                            && words.find_iter(&c.text).count() >= 4
                    })
                })
                .count();
            if hanging < 2 {
                continue;
            }
        }
        protect.extend(chain.into_iter().flat_map(|p| [p.i, p.body]))
    }
    for i in protect {
        s.lines[i].suppress()
    }
    let mut selected = ids
        .iter()
        .map(|&i| std::mem::take(&mut s.lines[i]))
        .collect::<Vec<_>>();
    equations(&mut selected, &[], None);
    for (i, l) in ids.drain(..).zip(selected) {
        s.lines[i] = l
    }
}
