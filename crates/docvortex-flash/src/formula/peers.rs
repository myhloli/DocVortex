//! 在完整页面中复核相邻分式和分段公式，不能引入新的独立块遮挡。
use super::*;
use assembly::merge::depth;
use layout::Layout;
/// 在输出块上保留被吸收的全文字形范围。
fn retain(v: &mut Value, parts: &[&Assembled]) {
    let mut ranges = parts.iter().flat_map(|b| b.glyphs()).collect::<Vec<_>>();
    if !ranges.is_empty() {
        let merged = lines::combined(std::mem::take(&mut ranges), []);
        v["_layout_glyph_ranges"] = json!(merged);
    }
}
/// 两侧片段之间有未映射的定界符墨迹时允许稍大的间隔。
fn bridged(a: Box4, b: Box4, ink: &[Box4], h: f64, w: f64) -> bool {
    let gap = b[0] - a[2];
    let limit = (2. * h).min(0.025 * w);
    if gap <= limit {
        return true;
    }
    if gap > (4.5 * h).min(0.08 * w) {
        return false;
    }
    let mut edge = a[2];
    for &v in ink {
        if depth(v) < 1.2 * h
            || !(a[2]..=b[0]).contains(&cx(v))
            || a[3].min(b[3]).min(v[3]) <= a[1].max(b[1]).max(v[1])
        {
            continue;
        }
        if v[0] - edge > limit {
            return false;
        }
        edge = edge.max(v[2]);
    }
    b[0] - edge <= limit
}
/// 本轮内保持下标稳定，碰撞只考虑尚未被其他分量吸收的块。
fn collides(
    v: Box4,
    blocks: &[Assembled],
    removed: &BTreeSet<usize>,
    i: usize,
    j: usize,
    growth: bool,
) -> bool {
    collision_with(
        v,
        &[output(&blocks[i].value), output(&blocks[j].value)],
        blocks
            .iter()
            .enumerate()
            .filter_map(|(k, b)| (i != k && j != k && !removed.contains(&k)).then_some(&b.value)),
        0.15,
        growth,
    )
}
struct Scene<'a> {
    em: f64,
    ink: &'a [Box4],
    barriers: &'a [Box4],
    rules: &'a [PdfDrawingLine],
}
impl Scene<'_> {
    /// 同时要求分数横线、两侧高墨迹和左右独立公式，排除表格及其他正文。
    fn fraction(&self, a: Box4, b: Box4, v: Box4, displays: &[Box4]) -> bool {
        let h = self.em;
        if self.barriers.iter().any(|&box_| intersects(v, box_))
            || !self.rules.iter().any(|r| {
                r.orientation == Orientation::Horizontal
                    && (a[3] - 1.0..=b[1] + 1.).contains(&cy(r.bbox))
                    && geo::axis_overlap(v, r.bbox, 0, true) >= 0.8
            })
        {
            return false;
        }
        let delimiters = self
            .ink
            .iter()
            .filter(|&&r| depth(r) >= 1.2 * h && geo::axis_overlap(r, v, 1, true) >= 0.8);
        let sides = displays
            .iter()
            .filter(|&&r| geo::axis_overlap(r, v, 1, true) >= 0.7);
        delimiters.clone().any(|r| (r[2] - v[0]).abs() <= h)
            && delimiters.clone().any(|r| (r[0] - v[2]).abs() <= h)
            && sides.clone().any(|r| (r[2] - v[0]).abs() <= 2. * h)
            && sides.clone().any(|r| (r[0] - v[2]).abs() <= 2. * h)
    }
    /// 将短数字或变量组成的两条水平行提升为分式并记录独立公式身份。
    fn fractions(
        &self,
        blocks: &mut [Assembled],
        equations: &mut BTreeSet<usize>,
        removed: &mut BTreeSet<usize>,
    ) {
        if self.ink.is_empty() {
            return;
        }
        let fragments = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                (matches!(b.kind(), "text" | "paragraph_title")
                    && b.angle() == 0
                    && b.text().chars().count() <= 16
                    && re!(r"^(?:[A-Za-z]{1,2}\d*|\d+)(?:\s+(?:[A-Za-z]{1,2}\d*|\d+))*$")
                        .is_match(b.text().trim()))
                .then_some(i)
            })
            .collect::<Vec<_>>();
        if fragments.len() < 2 {
            return;
        }
        let displays = equations
            .iter()
            .map(|&i| output(&blocks[i].value))
            .collect::<Vec<_>>();
        for &i in &fragments {
            if removed.contains(&i) || equations.contains(&i) {
                continue;
            }
            let a = output(&blocks[i].value);
            for &j in &fragments {
                if i == j || removed.contains(&j) || equations.contains(&j) {
                    continue;
                }
                let b = output(&blocks[j].value);
                if !(0.0..=self.em).contains(&(b[1] - a[3]))
                    || geo::axis_overlap(a, b, 0, true) < 0.65
                {
                    continue;
                }
                let v = geo::union_pair(a, b);
                if !self.fraction(a, b, v, &displays) || collides(v, blocks, removed, i, j, false) {
                    continue;
                }
                let mut value = json!({"type":"equation","angle":0,"bbox":v,"_tight_output_bbox":v,"content":format!("{}\n{}",blocks[i].text(),blocks[j].text())});
                retain(&mut value, &[&blocks[i], &blocks[j]]);
                blocks[i] = Assembled::plain(value);
                removed.insert(j);
                equations.insert(i);
                break;
            }
        }
    }
    /// 必须处于同一栏且合并不会触碰栏缘、穿过正文或独立图表。
    fn fits(&self, p: &Assembled, q: &Assembled, both: bool, layout: &Layout) -> bool {
        let (a, b) = (output(&p.value), output(&q.value));
        if re!(r"(?i)^(?:\([a-zivx]+\)|\d+\.(?:\s|$))").is_match(q.text().trim_start())
            || layout.separated(a, b)
            || p.text().contains(r"\tag{") && q.text().contains(r"\tag{")
        {
            return false;
        }
        let v = geo::union_pair(a, b);
        let Some(lane) = layout
            .lanes
            .iter()
            .find(|l| (l.left..=l.right).contains(&cx(v)))
        else {
            return false;
        };
        let h = self.em;
        let w = lane.right - lane.left;
        let clear = (1.2 * h).max(0.025 * w);
        let edge = q.text().contains(r"\tag{")
            && (lane.right - b[2]).abs() <= h
            && a[2] <= lane.right - clear;
        let band = layout.lanes.len() == 1
            && both
            && self.ink.iter().any(|&r| {
                depth(r) >= 1.2 * h
                    && (a[2] - h..=b[0] + h).contains(&cx(r))
                    && geo::axis_overlap(r, v, 1, true) >= 0.7
            });
        if !bridged(a, b, self.ink, h, w)
            || !band && (v[0] - lane.left < clear || lane.right - v[2] < clear && !edge)
        {
            return false;
        }
        let (short, tall) = if depth(a) <= depth(b) { (a, b) } else { (b, a) };
        let centered = (tall[1]..=tall[3]).contains(&cy(short));
        let y = geo::axis_overlap(a, b, 1, true);
        if y < 0.4 && !centered {
            return false;
        }
        let moderate = both
            && b[2] - a[2] >= 2. * h
            && (y >= 0.45 || centered && depth(short) <= 0.75 * depth(tall));
        geo::axis_overlap(a, b, 0, true) < (if moderate { 0.45 } else { 0.25 })
            && !self.barriers.iter().any(|&r| intersects(v, r))
            && !layout.rows.iter().any(|r| {
                (lane.left..=lane.right).contains(&cx(r.b))
                    && geo::axis_overlap(v, r.b, 1, true) >= 0.4
            })
    }
}
/// 排除已移出的旧成员，保留所有合并结果的原始插入位置。
fn compact(blocks: &mut Vec<Assembled>, removed: &BTreeSet<usize>) {
    if removed.is_empty() {
        return;
    }
    let mut i = 0;
    blocks.retain(|_| {
        i += 1;
        !removed.contains(&(i - 1))
    });
}
/// 基于正文栏位定位同级展示公式，以独立成员身份而非内容相等判断认领。
pub(crate) fn reconcile(
    blocks: &mut Vec<Assembled>,
    indices: impl IntoIterator<Item = usize>,
    size: Size,
    rules: &[PdfDrawingLine],
    ink: &[Box4],
) {
    let mut equations = indices.into_iter().collect::<BTreeSet<_>>();
    if equations.is_empty() {
        return;
    }
    let barriers = blocks
        .iter()
        .filter(|b| matches!(b.kind(), "image" | "table"))
        .map(Assembled::bbox)
        .chain(
            rules
                .iter()
                .filter(|r| r.orientation == Orientation::Vertical)
                .map(|r| r.bbox),
        )
        .collect::<Vec<_>>();
    let body = blocks
        .iter()
        .filter(|b| b.kind() == "text")
        .flat_map(|b| &b.members)
        .filter(|l| substantial(&l.text))
        .cloned()
        .collect::<Vec<_>>();
    let mut layout = layout::evidence(&body, size, 0, &barriers);
    if layout.lanes.is_empty() {
        return;
    }
    let mut ink = ink.to_vec();
    ink.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let scene = Scene {
        em: layout.em,
        ink: &ink,
        barriers: &barriers,
        rules,
    };
    let mut removed = BTreeSet::new();
    scene.fractions(blocks, &mut equations, &mut removed);
    if let [lane] = layout.lanes.as_mut_slice() {
        for r in &layout.rows {
            lane.left = lane.left.min(r.b[0]);
            lane.right = lane.right.max(r.b[2]);
        }
        if lane.right < size[0] * 0.75 {
            lane.right = lane.right.max(size[0] - lane.left);
        }
    }
    let mut peers = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            if removed.contains(&i) || b.angle() != 0 {
                return None;
            }
            let text = b.text();
            (equations.contains(&i)
                || matches!(b.kind(), "text" | "paragraph_title")
                    && text.chars().count() <= 48
                    && !display_prose(text)
                    && (operator(text)
                        || !text.trim().is_empty() && text.trim().chars().all(ucd::is_decimal)))
            .then_some(i)
        })
        .collect::<Vec<_>>();
    peers.sort_by(|&i, &j| output(&blocks[i].value)[0].total_cmp(&output(&blocks[j].value)[0]));
    for (n, &i) in peers.iter().enumerate() {
        if removed.contains(&i) {
            continue;
        }
        for &j in &peers[n + 1..] {
            if removed.contains(&j) || !equations.contains(&i) && !equations.contains(&j) {
                continue;
            }
            let (p, q) = (&blocks[i], &blocks[j]);
            let (a, b) = (output(&p.value), output(&q.value));
            if b[0] - a[2] > 4.5 * layout.em {
                break;
            }
            let v = geo::union_pair(a, b);
            if !scene.fits(
                p,
                q,
                equations.contains(&i) && equations.contains(&j),
                &layout,
            ) || collides(v, blocks, &removed, i, j, true)
            {
                continue;
            }
            let mut value = json!({"type":"equation","angle":0,"content":display::join(p.text(),q.text(),false),
                "bbox":geo::union_pair(p.bbox(),q.bbox()),"_tight_output_bbox":v});
            retain(&mut value, &[p, q]);
            blocks[i] = Assembled::plain(value);
            equations.insert(i);
            removed.insert(j);
        }
    }
    compact(blocks, &removed)
}

/// 先把分段条件的连接词放回被包含的公式，再拼接外层大括号与编号。
fn conditions(blocks: &mut [Assembled], equations: &[usize], removed: &mut BTreeSet<usize>) {
    let tag = re!(r"\\tag\{[^{}]+\}");
    for &owner in equations {
        let v = &blocks[owner];
        if !tag.is_match(v.text())
            || !re!(r"[{⎨⎧]").is_match(&tag.replace_all(v.text(), ""))
            || !re!(r"\b(?:for|if|where)\b").is_match(v.text())
        {
            continue;
        }
        let crop = output(&v.value);
        let branches = equations
            .iter()
            .copied()
            .filter(|&i| {
                i != owner
                    && geo::overlap(output(&blocks[i].value), crop, false) >= 0.99
                    && !tag.is_match(blocks[i].text())
            })
            .collect::<Vec<_>>();
        for i in 0..blocks.len() {
            let word = &blocks[i];
            if removed.contains(&i)
                || word.angle() != 0
                || !matches!(word.kind(), "text" | "paragraph_title")
            {
                continue;
            }
            let token = word.text().trim();
            if !re!(r"(?i)^(?:otherwise[.,]?|and)$").is_match(token) {
                continue;
            }
            let b = output(&word.value);
            if geo::overlap(b, crop, false) < 0.99 {
                continue;
            }
            let target = branches
                .iter()
                .copied()
                .find(|&k| geo::overlap(b, output(&blocks[k].value), false) >= 0.99)
                .unwrap_or(owner);
            let following = branches
                .iter()
                .copied()
                .filter(|&k| blocks[k].bbox()[0] >= b[2])
                .min_by(|&x, &y| blocks[x].bbox()[0].total_cmp(&blocks[y].bbox()[0]));
            let (dest, text) = if token.eq_ignore_ascii_case("and")
                && let Some(k) = following
            {
                (k, format!("{} {}", token, blocks[k].text()))
            } else {
                let original = blocks[target].text();
                let mut body = tag.replace_all(original, "").trim_end().to_owned();
                if !token.eq_ignore_ascii_case("and")
                    && let Some(m) = re!(r",\s*[⎩}]*$").find(&body)
                {
                    body.insert_str(m.start() + 1, &format!(" {token}"));
                } else {
                    body.push(' ');
                    body.push_str(token);
                }
                body.extend(tag.find_iter(original).map(|m| m.as_str()));
                (target, body)
            };
            let mut value = blocks[target].value.clone();
            retain(&mut value, &[&blocks[target], word]);
            blocks[target].value = value;
            blocks[dest].value["content"] = json!(text);
            removed.insert(i);
        }
    }
}
/// 嵌套公式从小到大吸收，不同编号之间始终保留两个独立裁片。
pub(crate) fn absorb(blocks: &mut Vec<Assembled>) {
    let mut equations = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (b.kind() == "equation" && b.angle() == 0).then_some(i))
        .collect::<Vec<_>>();
    if equations.is_empty() {
        return;
    }
    let area = |i: usize| geo::area(output(&blocks[i].value));
    equations.sort_by(|&i, &j| area(i).total_cmp(&area(j)));
    let mut removed = BTreeSet::new();
    conditions(blocks, &equations, &mut removed);
    for (n, &i) in equations.iter().enumerate() {
        let b = output(&blocks[i].value);
        for &j in &equations[n + 1..] {
            let a = output(&blocks[j].value);
            if geo::area(b) >= geo::area(a) || geo::overlap(b, a, false) < 0.85 {
                continue;
            }
            let combined = format!("{}{}", blocks[j].text(), blocks[i].text());
            let mut tags = re!(r"\\tag\{[^{}]+\}").find_iter(&combined);
            if let Some(first) = tags.next()
                && tags.any(|m| m.as_str() != first.as_str())
            {
                continue;
            }
            let mut value = blocks[j].value.clone();
            value["_tight_output_bbox"] = json!(geo::union_pair(b, a));
            value["bbox"] = json!(geo::union_pair(blocks[j].bbox(), blocks[i].bbox()));
            value["content"] = json!(display::join(blocks[j].text(), blocks[i].text(), true));
            retain(&mut value, &[&blocks[j], &blocks[i]]);
            blocks[j].value = value;
            removed.insert(i);
            break;
        }
    }
    compact(blocks, &removed)
}
/// 独立的纯编号块在视觉排序后紧跟其左侧公式，已在正确方向的块不重排。
pub(crate) fn markers(blocks: &[Assembled], order: &mut Vec<usize>) {
    let original = order.clone();
    for &i in &original {
        let equation = &blocks[i];
        if equation.kind() != "equation" {
            continue;
        }
        let b = equation.bbox();
        let h = depth(b).max(1.);
        for &j in &original {
            let p = &blocks[j];
            if p.kind() != "text"
                || !trailing(p.text()).is_some_and(|(s, _)| !re!(r"[^\s.…·•—-]").is_match(s))
            {
                continue;
            }
            let v = p.bbox();
            if v[0] <= b[2] || v[0] - b[2] > 8. * h || (cy(v) - cy(b)).abs() > 0.75 * h {
                continue;
            }
            let from = order.iter().position(|&k| k == j).unwrap();
            let to = order.iter().position(|&k| k == i).unwrap();
            if from < to {
                order.remove(from);
                order.insert(to, j);
            }
        }
    }
}
