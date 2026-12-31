//! 正文续行须同时满足栏位、字号、字重、基线和阻隔物约束。
use super::*;
/// 仅在短句强调续行的分支允许忽略字体样式后缀。
pub(crate) fn emphasis_family(a: &Signature, b: &Signature) -> bool {
    let strip = |s: &str| {
        let name = lines::family(s).unwrap_or_default();
        re!(r"(?:semibold|demibold|regular|regu|roman|bold|light|medium|italic|ital|oblique)+$")
            .replace(&name, "")
            .into_owned()
    };
    let x = strip(&a.0);
    !x.is_empty() && x == strip(&b.0)
}
/// 行号和源序号必须同时连续，避免跨越已认领的其他内容。
fn consecutive(p: &Item, q: &Item) -> bool {
    p.visual_row_id
        .is_some_and(|i| i.checked_add(1) == q.visual_row_id)
        && p.source_index.checked_add(1) == Some(q.source_index)
}
impl Band<'_> {
    /// 在全栏节奏不稳定时，取当前行两侧行高与基线均连续的局部区间。
    pub(super) fn local_pitch(&self, a: Slot, b: Slot) -> Option<f64> {
        let (p, q) = (self.line(a), self.line(b));
        let step = q.baseline? - p.baseline?;
        if step <= 1. || p.effective_height <= 1.25 * step {
            return None;
        }
        let rows = &self.lane.rows;
        let adjacent = |i: usize| {
            let (x, y) = (self.line(rows[i]), self.line(rows[i + 1]));
            consecutive(x, y)
                && x.baseline
                    .zip(y.baseline)
                    .is_some_and(|(m, n)| (n - m - step).abs() < 0.08 * step)
                && [x, y].iter().all(|l| {
                    let r = l.effective_height / p.effective_height;
                    l.angle == 0 && r > 0.92 && r < 1.08 && l.effective_height > 1.25 * step
                })
        };
        let mut i = rows.iter().position(|r| r.i == a.i)?;
        if rows.get(i + 1)?.i != b.i || !adjacent(i) {
            return None;
        }
        let mut j = i + 1;
        while i > 0 && adjacent(i - 1) {
            i -= 1;
        }
        while j + 1 < rows.len() && adjacent(j) {
            j += 1;
        }
        pitch(self.ls, &rows[i..=j])
    }
    /// 字体框重叠严重时必须有稳定行距和真实墨迹间距共同佐证。
    fn ink_gap(&self, a: Slot, b: Slot) -> Option<f64> {
        let s = pitch(self.ls, &self.lane.rows).or_else(|| self.local_pitch(a, b))?;
        let (p, q) = (self.line(a), self.line(b));
        let gap = q.ink_bbox?[1] - p.ink_bbox?[3];
        (consecutive(p, q)
            && a.h.min(b.h) > 1.25 * s
            && (q.baseline? - p.baseline? - s).abs() <= 0.1 * s
            && gap > 0.
            && gap < 0.5 * s
            && b.b[0] - self.lane.left <= 0.4 * s)
            .then_some(gap)
    }
    /// 检查中英文混排实际汉字字形尺度是否一致。
    fn mixed(&self, a: Slot, b: Slot, g: f64, returns: bool) -> bool {
        let (p, q) = (self.line(a), self.line(b));
        let (Some(x), Some(y)) = (&p.native_cjk_style, &q.native_cjk_style) else {
            return false;
        };
        let h = a.h.max(b.h);
        let w = self.lane.width();
        x.0 == y.0
            && x.1 == y.1
            && x.2 == y.2
            && x.3 > 0.
            && (0.9..=1.1).contains(&(y.3 / x.3))
            && (1.25..=1.45).contains(&(h / a.h.min(b.h)))
            && a.width() >= 0.8 * w
            && b.width() >= 0.5 * w
            && returns
            && !p.paragraph_terminal
            && !p.weight_conflict(q)
            && (-0.25 * h..=self.gap + 0.35 * h).contains(&g)
    }
    /// 前句未完的加粗枚举和短斜体收句允许跨越常规的样式变化。
    fn short_tails(&self, a: Slot, b: Slot, g: f64) -> (bool, bool) {
        let (p, q) = (self.line(a), self.line(b));
        let h = a.h.max(b.h);
        if p.semantic_type.is_some()
            || q.semantic_type.is_some()
            || h > 1.2 * a.h.min(b.h)
            || !(-0.1 * h..=0.4 * h).contains(&g)
            || !(q.paragraph_terminal
                || q.text
                    .trim_end()
                    .ends_with(['.', '!', '?', '。', '！', '？']))
            || !p
                .font_signature
                .as_ref()
                .zip(q.font_signature.as_ref())
                .is_some_and(|(x, y)| emphasis_family(x, y))
        {
            return (false, false);
        }
        let enumeration =
            p.text.trim_end().ends_with([',', '，']) && q.text.split_whitespace().count() <= 10;
        let sentence = !p.paragraph_terminal
            && !p
                .text
                .trim_end()
                .ends_with(['.', '!', '?', '。', '！', '？', ':', '：', ';', '；'])
            && !p.formula_candidate_only
            && !q.formula_candidate_only
            && !q.compact_formula_cluster
            && re!(r"^(?:[+&]\s+|[a-z])").is_match(q.text.trim())
            && (1..=10).contains(&re!(r"[A-Za-z]{2,}").find_iter(&q.text).count())
            && italic(&q.font_signature)
            && !italic(&p.font_signature)
            && !p.weight_conflict(q);
        (enumeration, sentence)
    }
    /// 独立判定正文行连接，不放宽横线、表格和同一行拆分的硬约束。
    pub(super) fn continues(&self, a: Slot, b: Slot, e: &Environment) -> bool {
        let (p, q) = (self.line(a), self.line(b));
        let (h, small) = (a.h.max(b.h), a.h.min(b.h));
        let (lane, w) = (self.lane, self.lane.width());
        let ratio = h / small;
        let mut g = body_gap(self.ls, a, b);
        let limit = |d: f64| self.gap + d.max(3. * self.mad);
        if p.visual_row_id == q.visual_row_id && (p.split_from_row || q.split_from_row)
            || b.h < 0.88 * a.h && g > limit(0.25 * a.h)
        {
            return false;
        }
        if let (Some(x), Some(y)) = (p.ink_bbox, q.ink_bbox)
            && p.em_height > 0.
            && p.em_height < 0.85 * q.em_height
            && y[1] - x[3] > q.em_height
            && pitch(self.ls, &lane.rows).is_some_and(|s| y[1] - x[3] > s)
        {
            return false;
        }
        let full = a.width().min(b.width()) >= 0.8 * w;
        let aligned = (a.b[0] - b.b[0]).abs() <= 0.5 * h;
        let indent = a.b[0] - lane.left;
        let returns =
            (b.b[0] - lane.left).abs() <= 0.75 * h && (-0.5 * h..=2. * h).contains(&indent);
        let mixed = self.mixed(a, b, g, returns);
        let fonts = p.font_signature.as_ref().zip(q.font_signature.as_ref());
        let known = fonts.is_some() && p.font_coverage >= 0.75 && q.font_coverage >= 0.75;
        let family = p.same_family(q);
        let weight = p.weight_conflict(q);
        let reliable = !known
            || family
            || fonts.is_some_and(|(x, y)| x == y || b.width() <= 0.5 * w && x.1 == y.1);
        let repaired = [a, b].iter().all(|&r| {
            let l = self.line(r);
            l.style_scale_repaired && l.source_bbox.is_some_and(|z| z[3] - z[1] >= 4. * r.h)
        });
        let normal = (-0.25 * h..=limit(0.75 * h)).contains(&g);
        let repeated = indent >= (if repaired { 1.25 * h } else { 1.8 * h }).max(5.)
            && aligned
            && reliable
            && normal;
        let (enumeration, sentence) = self.short_tails(a, b, g);
        let tail = a.width() >= 0.75 * w
            && b.width() <= 0.7 * w
            && (aligned || returns)
            && (reliable || enumeration || sentence)
            && (!weight || enumeration)
            && normal;
        let changed = fonts.is_some_and(|(x, y)| x.1 != y.1) && !family;
        let conflict = known && (p.font_signature != q.font_signature && !family || weight);
        let fallback = known
            && fonts.is_some_and(|(x, y)| x.0 != y.0 && x.1 == y.1)
            && aligned
            && ratio <= 1.25
            && !weight
            && (-0.25 * h..=limit(0.35 * h)).contains(&g);
        if changed && weight && !fallback && !mixed && !enumeration {
            let run = p.edge_fonts.1.is_some()
                && p.edge_fonts.1 == q.edge_fonts.0
                && full
                && aligned
                && ratio <= 1.1
                && (-0.15 * h..=self.gap + 0.25 * h).contains(&g)
                && p.text
                    .trim_end()
                    .chars()
                    .next_back()
                    .is_some_and(ucd::is_alpha)
                && q.text
                    .trim_start()
                    .chars()
                    .next()
                    .is_some_and(ucd::is_lower);
            if !run {
                return false;
            }
        }
        let hyphenated = hyphen(&p.text);
        if !hyphenated && g > limit(0.75 * h) && (ratio >= 1.12 || conflict) && !fallback && !mixed
        {
            return false;
        }
        if ratio > 1.35 && !tail && (!full || !aligned || changed) && !mixed {
            return false;
        }
        if g < -0.25 * h {
            let Some(gap) = self.ink_gap(a, b) else {
                return false;
            };
            g = gap;
        }
        if geo::axis_overlap(a.b, b.b, 0, true) < 0.5 && (a.b[0] - b.b[0]).abs() > 1.5 * h && !tail
            || lines::merge::crosses(p.bbox, q.bbox, e.tables)
            || lane.separates(a.b, b.b, e.axes)
        {
            return false;
        }
        if mixed {
            return true;
        }
        let max_gap = limit(0.5 * h).max(1.1 * h);
        if hyphenated {
            return g <= max_gap.max(1.8 * h);
        }
        if g > max_gap {
            return false;
        }
        let terminal = prose::terminal(&p.text);
        if terminal
            && !repeated
            && (g > self.gap + 0.5 * h
                || g > 0.65 * h
                    && lane
                        .rows
                        .iter()
                        .filter(|&&r| self.line(r).semantic_type.is_none())
                        .nth(6)
                        .is_none())
        {
            return false;
        }
        let left = lane.left.min(a.b[0]);
        let fill = (a.b[2] - left).max(0.) / (lane.right - left).max(0.1);
        if b.b[0] - left >= (0.65 * h).max(5.) && (fill <= 0.8 || terminal) && !tail && !repeated {
            return false;
        }
        let abnormal = g > limit(0.25 * h);
        let shortest = a.width().min(b.width());
        if conflict && (abnormal || shortest <= 0.7 * w) && !full && !tail && !fallback {
            return false;
        }
        !(abnormal && shortest <= 0.65 * w && !tail)
    }
}
