//! 独立准备能够展开为原生正文的表单。展开所得行不干扰文档级正文与标题样式学习。
use super::*;
use unicode_normalization::UnicodeNormalization;
/// 只识别带序号的图题，表题与普通小标题不参与排除。
fn label(l: &Item) -> bool {
    re!(r"(?i)^\s*(?:fig(?:ure)?\.?\s*\d|图\s*\d)").is_match(&l.text)
}
/// 紧靠表单外部的图题，或字号明显大于图内部文字的标记，均视为整图证据。
fn external(s: &Source, f: &Form) -> bool {
    let em = s
        .lines
        .iter()
        .filter(|l| owns(l, &f.text_indices))
        .map(|l| l.height(l.bbox))
        .collect::<Vec<_>>();
    if em.is_empty() {
        return false;
    }
    let em = median(em);
    let b = f.bbox;
    s.lines.iter().any(|l| {
        let r = l.bbox;
        if owns(l, &f.text_indices)
            || !label(l)
            || geo::overlap(r, b, false) >= 0.5
            || geo::axis_overlap(r, b, 0, true) < 0.5
        {
            return false;
        }
        let h = l.height(r);
        (r[1] - b[3]).max(b[1] - r[3]).max(0.) <= 4. * h || em < 0.7 * h
    })
}
/// 同栏中至少六条靠边长行及其独立基线构成可连续阅读的段落。
fn reading(s: &Source, f: &Form, masks: &[Box4]) -> bool {
    let mut groups = BTreeMap::<i32, Vec<&Item>>::new();
    for l in &s.lines {
        if l.semantic_type.is_none()
            && owns(l, &f.text_indices)
            && !label(l)
            && !masked(l.ink(), masks)
        {
            groups.entry(l.angle).or_default().push(l);
        }
    }
    for (angle, lines) in groups {
        for lane in layout::evidence(lines, s.size, angle, &[]).lanes {
            let em = median(lane.rows.iter().map(|r| r.h).collect());
            let mut centers = lane
                .rows
                .iter()
                .map(|r| r.b)
                .filter(|b| {
                    b[2] - b[0] >= (10. * em).max(0.6 * (lane.right - lane.left))
                        && (b[0] - lane.left).abs().min((b[2] - lane.right).abs()) <= em
                })
                .map(|b| 0.5 * (b[1] + b[3]))
                .collect::<Vec<_>>();
            centers.sort_by(f64::total_cmp);
            centers.dedup_by(|x, y| *x - *y <= 0.5 * em);
            if centers.len() >= 6 {
                return true;
            }
        }
    }
    false
}
/// 使用未被遮盖的原始字形比例和视觉行数，区分可编辑文本与少量内嵌图注。
fn exposed(s: &Source, f: &Form, masks: &[Box4]) -> bool {
    let mut all = HashSet::new();
    let mut visible = HashSet::new();
    let mut boxes = vec![];
    let mut rows = HashSet::new();
    for l in s
        .lines
        .iter()
        .filter(|l| l.semantic_type.is_none() && owns(l, &f.text_indices))
    {
        let ids = l
            .chars
            .iter()
            .filter(|c| !c.text.chars().all(ucd::is_space))
            .map(|c| c.char_idx);
        all.extend(ids.clone());
        if !masked(l.ink(), masks) {
            visible.extend(ids);
            boxes.push(l.ink());
            rows.insert((
                l.angle,
                l.visual_row_id.map_or(l.source_index, |id| id as i64),
            ));
        }
    }
    if all.is_empty() || (visible.len() as f64) < 0.8 * all.len() as f64 || rows.len() < 4 {
        return false;
    }
    !s.snap.paths.iter().any(|p| {
        f.path_indices.contains(&p.source_index) && (p.stroke_visible || p.segment_count > 5)
    }) || diagnostics::coverage(f.bbox, &boxes) >= 0.05 * geo::area(f.bbox)
}
/// 媒体框相近的画布以及没有任何可见图像、路径的包装器允许以暴露文本作为证据。
fn container(s: &Source, f: &Form) -> bool {
    let [w, h] = s.size;
    f.declared_bbox.is_some_and(|b| {
        [[0., 0., w, h], f.media_bbox]
            .iter()
            .any(|r| (0..4).all(|i| (r[i] - b[i]).abs() <= 0.1 * s.size[i % 2]))
    }) || f.image_bboxes.is_empty()
        && !s.snap.paths.iter().any(|p| {
            f.path_indices.contains(&p.source_index) && (p.fill_visible || p.stroke_visible)
        })
}
/// 两条横线之间重复展现相同字形样例的区域作为一幅图保留。
fn sample(s: &Source, f: &Form) -> bool {
    let [x, y, r, b] = f.bbox;
    let t = 0.05 * (r - x);
    let mut rules = s.drawings.iter().filter(|d| {
        d.orientation == Orientation::Horizontal
            && (d.bbox[0] - x).abs() <= t
            && (d.bbox[2] - r).abs() <= t
    });
    if !rules.clone().any(|d| (0.0..=t).contains(&(y - d.bbox[3])))
        || !rules.any(|d| (0.0..=t).contains(&(d.bbox[1] - b)))
    {
        return false;
    }
    let mut seen = HashMap::new();
    for l in s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && owns(l, &f.text_indices))
    {
        let symbols = l
            .text
            .split(ucd::is_space)
            .filter(|t| {
                t.chars().count() == 1
                    && t.chars()
                        .any(|c| ucd::is_alpha(c) || ucd::category(c) == "Sm")
            })
            .map(|t| t.nfkc().collect::<String>())
            .collect::<Vec<_>>();
        if symbols.iter().collect::<HashSet<_>>().len() < 4 {
            continue;
        }
        let y = (l.bbox[1] + l.bbox[3]) * 0.5;
        if (y - *seen.entry(symbols).or_insert(y)).abs() > 0.6 * l.height(l.bbox) {
            return true;
        }
    }
    false
}
/// 在受保护的临时路径视图中构造掩码，全部表单检查结束后原页的绘图材料保持不变。
pub(crate) fn expandable(s: &mut Source) -> Vec<Box4> {
    let mut boxes = vec![];
    if s.snap.objects.text_visibility_uncertain {
        return boxes;
    }
    for n in 0..s.snap.objects.form_infos.len() {
        let f = &s.snap.objects.form_infos[n];
        if !s.snap.objects.form_bboxes.contains(&f.bbox)
            || !f.structure_valid
            || geo::area(f.bbox) <= 0.
            || external(s, f)
            || panel(s, f).is_some()
            || sample(s, f)
        {
            continue;
        }
        let is_container = container(s, f);
        let f = f.clone();
        let small = |p: &PdfPathInfo| {
            f.path_indices.contains(&p.source_index)
                && p.fill_visible
                && !p.stroke_visible
                && p.segment_count <= 5
        };
        let local = s.snap.paths.iter().filter(|p| !small(p)).cloned().collect();
        let original = std::mem::replace(&mut s.snap.paths, local);
        let graphic = masks(s, &f);
        let mut blocked = graphic.clone();
        blocked.extend(
            original
                .iter()
                .filter(|p| small(p) && geo::overlap(f.bbox, p.bbox, false) < 0.8)
                .map(|p| p.bbox),
        );
        if reading(s, &f, &blocked)
            || is_container && exposed(s, &f, &blocked)
            || figures(s, &f, &graphic)
        {
            boxes.push(f.bbox)
        }
        s.snap.paths = original;
    }
    boxes
}
