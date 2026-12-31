//! 面板标题用同式且互不重叠的邻栏作证，指标箭头依托同排独立标题作证。
use super::*;
use tails::count;
struct Run {
    seed: usize,
    group: Vec<usize>,
    b: Box4,
}
/// 末尾已经收句的文字不作为面板标题。
fn closed(l: &Item) -> bool {
    l.text
        .trim_end_matches(ucd::is_space)
        .ends_with(['.', '!', '?', '。', '！', '？', ';', '；'])
}
/// 同左缘、同字体的短标题可延伸至三行，不能合并到下一条的小字简介。
fn runs(ls: &[Item]) -> Vec<Run> {
    let order = sorted(ls, 0..ls.len());
    let mut used = HashSet::new();
    let mut runs = vec![];
    for &i in &order {
        let l = &ls[i];
        if used.contains(&i)
            || l.angle != 0
            || !matches!(l.semantic_type.as_deref(), None | Some("paragraph_title"))
            || l.title_suppressed
            || l.font_signature.is_none()
            || !(2..=12).contains(&count(&l.text))
            || closed(l)
        {
            continue;
        }
        let h = l.effective_height;
        let mut group = vec![i];
        let mut words = count(&l.text);
        for &j in &order {
            let s = &ls[j];
            let b = ls[*group.last().unwrap()].bbox;
            if i == j || s.angle != 0 || s.bbox[1] <= b[1] {
                continue;
            }
            if matches!(s.semantic_type.as_deref(), None | Some("paragraph_title"))
                && s.font_signature == l.font_signature
                && (s.bbox[0] - l.bbox[0]).abs() <= 0.3 * h
                && (0.9 * h..=1.1 * h).contains(&s.effective_height)
                && (-0.2 * h..=0.8 * h).contains(&(s.bbox[1] - b[3]))
                && words + count(&s.text) <= 22
                && !closed(s)
            {
                words += count(&s.text);
                group.push(j);
                if group.len() == 3 {
                    break;
                }
            }
        }
        used.extend(group.iter().copied());
        runs.push(Run {
            seed: i,
            b: bounds(ls, &group),
            group,
        })
    }
    runs
}
/// 正文或插图必须落在本面板的范围内，跨入下一栏的正文不作证。
fn supported(ls: &[Item], peers: &[&Run], images: &[Box4], w: f64, h: f64) -> bool {
    peers.iter().enumerate().all(|(i, r)| {
        let b = r.b;
        let right = peers.get(i + 1).map_or(w, |s| s.b[0] - h);
        ls.iter().enumerate().any(|(j, l)| {
            !r.group.contains(&j)
                && l.semantic_type.is_none()
                && (l.bbox[0] - b[0]).abs() <= 0.4 * h
                && (b[3]..=b[3] + 3. * h).contains(&l.bbox[1])
                && l.bbox[2] < right
                && l.effective_height <= 0.9 * h
                && count(&l.text) >= 4
        }) || images.iter().any(|a| {
            (a[0] - b[0]).abs() <= 1.5 * h
                && (b[3]..=b[3] + 4. * h).contains(&a[1])
                && a[2] <= right
                && a[3] - a[1] >= 3. * h
        })
    })
}
/// 面板只设置标题身份，保留既有段落和抑制状态。
fn apply(ls: &mut [Item], runs: &[&Run]) {
    for run in runs {
        let id = ls[run.seed].source_index;
        for &j in &run.group {
            let l = &mut ls[j];
            l.semantic_type = Some("paragraph_title".into());
            l.structural_title = true;
            l.explicit_section_title = true;
            l.title_band_id = Some(id);
        }
    }
}
/// 横向并列面板要求每栏都有内容支撑，纵向侧栏则要求每个粗体标题邻接图片。
pub(crate) fn classify(ls: &mut [Item], images: &[Box4], w: f64) {
    let runs = runs(ls);
    for r in &runs {
        let h = ls[r.seed].effective_height;
        if ls.iter().enumerate().any(|(j, s)| {
            j != r.seed
                && s.angle == 0
                && (s.bbox[0] - r.b[0]).abs() <= 0.3 * h
                && (1.1 * h..=1.5 * h).contains(&s.effective_height)
                && (-0.1 * h..=0.8 * h).contains(&(r.b[1] - s.bbox[3]))
        }) {
            continue;
        }
        let same = |s: &Run| {
            ls[s.seed].font_signature == ls[r.seed].font_signature
                && (0.9 * h..=1.1 * h).contains(&ls[s.seed].effective_height)
        };
        let mut peers = runs
            .iter()
            .filter(|s| same(s) && (s.b[1] - r.b[1]).abs() <= 0.5 * h)
            .collect::<Vec<_>>();
        peers.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
        let side = if ls[r.seed].dominant_font_weight.unwrap_or(0.) >= 600.
            && r.b[2] - r.b[0] <= 0.25 * w
        {
            runs.iter()
                .filter(|s| {
                    same(s)
                        && ls[s.seed].dominant_font_weight.unwrap_or(0.) >= 600.
                        && (s.b[0] - r.b[0]).abs() <= 0.3 * h
                })
                .collect::<Vec<_>>()
        } else {
            vec![]
        };
        if peers.len() >= 2
            && peers.windows(2).all(|a| a[1].b[0] - a[0].b[2] >= 2. * h)
            && supported(ls, &peers, images, w, h)
        {
            apply(ls, &peers)
        }
        if side.len() >= 2
            && side.iter().all(|s| {
                images.iter().any(|v| {
                    v[0] <= s.b[0] + h
                        && v[2] >= s.b[2] - h
                        && ((0.0..=3. * h).contains(&(s.b[1] - v[3]))
                            || (0.0..=3. * h).contains(&(v[1] - s.b[3])))
                        && v[3] - v[1] >= 3. * h
                })
            })
        {
            apply(ls, &side)
        }
    }
}
/// 具有相同字体及独立对照指标时，将唯一相邻的上升或下降箭头并入数值标题。
pub(crate) fn metric(ls: &mut Vec<Item>, size: Size) -> Result<()> {
    let mut consumed = HashSet::new();
    let mut extra = vec![];
    for (i, l) in ls.iter().enumerate() {
        if consumed.contains(&l.source_index)
            || !matches!(l.semantic_type.as_deref(), None | Some("paragraph_title"))
            || l.caption_start
            || l.paragraph_terminal
            || l.font_signature.is_none()
            || l.font_coverage < 0.75
            || l.formula_candidate_only
            || l.compact_formula_cluster
            || !re!(r"^\d+(?:[.,]\d+)?\s*(?:[A-Za-z]{1,4}|[%×])$")
                .is_match(l.text.trim_matches(ucd::is_space))
        {
            continue;
        }
        let r = lines::Row::at(i, l, size);
        let h = r.h;
        let mut arrows = ls.iter().enumerate().filter_map(|(j, s)| {
            if j == i
                || consumed.contains(&s.source_index)
                || s.angle != l.angle
                || s.semantic_type.as_deref() != Some("paragraph_title")
                || s.font_signature != l.font_signature
                || s.caption_start
                || s.formula_candidate_only
                || s.compact_formula_cluster
                || !re!(r"^[↑↓↗↘]\s*\d{0,3}$").is_match(s.text.trim_matches(ucd::is_space))
            {
                return None;
            }
            let a = lines::Row::at(j, s, size);
            ((0.45 * h..=1.05 * h).contains(&a.h)
                && (0.0..=0.75 * h).contains(&(a.b[0] - r.b[2]))
                && geo::axis_overlap(r.b, a.b, 1, true) >= 0.7)
                .then_some(a)
        });
        let (Some(a), None) = (arrows.next(), arrows.next()) else {
            continue;
        };
        if !ls.iter().enumerate().any(|(j, s)| {
            j != i
                && j != a.i
                && s.angle == l.angle
                && s.semantic_type.as_deref() == Some("paragraph_title")
                && s.font_signature == l.font_signature
                && !s.caption_start
                && (0.8 * h..=1.25 * h).contains(&s.height(s.bbox))
                && (cy(s.bbox) - cy(l.bbox)).abs() <= 0.35 * h
                && (s.bbox[0] - l.bbox[2]).max(l.bbox[0] - s.bbox[2]) >= 3. * h
        }) {
            continue;
        }
        let mut m = lines::merge::dense::collapse(&[r, a], size)?;
        m.semantic_type = Some("paragraph_title".into());
        m.structural_title = true;
        m.explicit_section_title = true;
        m.title_band_id = Some(l.source_index);
        m.effective_height = h;
        m.em_height = h;
        extra.push(m);
        consumed.extend([l.source_index, a.line.source_index]);
    }
    if !consumed.is_empty() {
        ls.retain(|s| !consumed.contains(&s.source_index));
        ls.append(&mut extra)
    }
    Ok(())
}
/// 正文同一基线上出现强调短语时记录前缀宽度；顺序遍历中已撤销的标题允许为后行作证。
pub(crate) fn runin(ls: &mut [Item], size: Size) {
    let mut layouts = HashMap::new();
    let mut clear = HashSet::new();
    let mut demote = Vec::new();
    for (i, l) in ls.iter().enumerate() {
        let title = l.semantic_type.as_deref() == Some("paragraph_title") && !clear.contains(&i);
        if !(title
            || (l.semantic_type.is_none() || clear.contains(&i))
                && l.dominant_font_weight.unwrap_or(0.) >= 550.
                && count(&l.text) <= 8)
        {
            continue;
        }
        let b = geo::rotate(l.ink(), size, l.angle);
        let h = l.height(b);
        let evidence = layouts
            .entry(l.angle)
            .or_insert_with(|| layout::evidence(ls.iter(), size, l.angle, &[]));
        for (j, s) in ls.iter().enumerate() {
            if j == i
                || s.angle != l.angle
                || s.semantic_type.is_some() && !clear.contains(&j)
                || s.formula_candidate_only
                || s.compact_formula_cluster
                || !title
                    && s.dominant_font_weight
                        .is_none_or(|w| l.dominant_font_weight.unwrap_or(0.) < w + 100.)
            {
                continue;
            }
            let a = geo::rotate(s.ink(), size, s.angle);
            let em = s.height(a);
            if h > 1.3 * em
                || s.text.trim_matches(ucd::is_space).chars().count() < 3
                || (cy(b) - cy(a)).abs() > 0.45 * h.min(em)
                || b[2].min(a[2]) - b[0].max(a[0]) > 0.5 * h
                || evidence.separated(b, a)
                || !lines::merge::aligned(b, h, a, em, Some(5. * h.max(em)))
            {
                continue;
            }
            clear.insert(i);
            demote.push((i, (b[0] < a[0]).then_some(b[2] - b[0])));
            if !re!(r"^[a-zA-Z][.)]$").is_match(l.text.trim_matches(ucd::is_space)) {
                for (k, t) in ls.iter().enumerate() {
                    if t.semantic_type.as_deref() == Some("paragraph_title")
                        && t.angle == l.angle
                        && !t.explicit_section_title
                        && (t.bbox[0] - l.bbox[0]).abs() < h
                        && (0.0..=h).contains(&(l.bbox[1] - t.bbox[3]))
                        && t.font_signature == l.font_signature
                    {
                        clear.insert(k);
                    }
                }
            }
            break;
        }
    }
    for i in clear {
        ls[i].semantic_type = None;
        ls[i].title_suppressed = true
    }
    for (i, width) in demote {
        ls[i].structural_title = false;
        ls[i].explicit_section_title = false;
        if width.is_some() {
            ls[i].leading_emphasis_width = width;
            ls[i].leading_typography_width = width
        }
    }
}
