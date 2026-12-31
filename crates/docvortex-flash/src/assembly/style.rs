//! 行首字体、居中公式、枚举和显式字段提供比净空更强的分段依据。
use super::*;
/// 判断首行是否含强调前缀，或显著重于后续正文。
pub(super) fn emphasized(ls: &[Item]) -> bool {
    let Some(l) = ls.first() else { return false };
    if l.leading_emphasis_width.is_some() {
        return true;
    }
    let Some(w) = l.dominant_font_weight else {
        return false;
    };
    let weights = ls[1..]
        .iter()
        .filter_map(|l| l.dominant_font_weight)
        .collect::<Vec<_>>();
    if weights.is_empty() {
        return false;
    }
    let body = median(weights);
    w - body >= 100. && w >= 1.15 * body.max(1.)
}
/// 仅比较长度足够且含中文的字段名，忽略大小写。
fn label(s: &str) -> Option<String> {
    let m = re!(r"^\s*([A-Za-z\u3400-\u9fff]{1,12})\s*[:：]").captures(s)?;
    (m[1].chars().count() >= 4 && title::han(&m[1]) > 0).then(|| m[1].to_ascii_lowercase())
}
/// 已认领的段落、图题和紧凑公式不按行首重置切分。
fn free(l: &Item) -> bool {
    l.paragraph_group.is_none()
        && !l.caption_start
        && !l.formula_candidate_only
        && !l.compact_formula_cluster
}
impl Band<'_> {
    /// 印刷体行内小标题的前缀宽度、字体转换和两侧行距必须一致。
    fn runin(&self, a: Slot, b: Slot, c: Slot) -> bool {
        let width = self.lane.right - self.lane.left;
        let (p, q, r) = (self.line(a), self.line(b), self.line(c));
        let Some(emphasis) = q.leading_emphasis_width else {
            return false;
        };
        if width <= 0.
            || !(0.2 * width..=0.65 * width).contains(&emphasis)
            || q.edge_fonts.0.is_none()
            || q.edge_fonts.1.is_none()
            || q.edge_fonts.0 == q.edge_fonts.1
            || q.edge_fonts.1 != p.edge_fonts.1
            || q.edge_fonts.1 != r.edge_fonts.0
            || r.leading_emphasis_width.is_some()
            || [p, q, r].iter().any(|l| {
                l.angle != 0
                    || !free(l)
                    || l.paragraph_formula_context
                    || !l.inline_math_regions.is_empty()
            })
            || !p.paragraph_terminal
            || !re!(r#"[.!?][\])’"']*$"#).is_match(p.text.trim_end())
        {
            return false;
        }
        let text = q.text.trim();
        let Some(m) =
            re!(r"^([A-Z][A-Za-z-]+(?: [A-Z][A-Za-z-]+){1,6}\.) [A-Z][a-z]").captures(text)
        else {
            return false;
        };
        let (Some(x), Some(y), Some(z)) = (
            p.dominant_font_weight,
            q.dominant_font_weight,
            r.dominant_font_weight,
        ) else {
            return false;
        };
        let h = a.h;
        y >= x.min(z) + 100.
            && (m[1].chars().count() as f64 / text.chars().count() as f64 * b.width() - emphasis)
                .abs()
                <= 0.1 * width
            && (0.55 * width..=0.88 * width).contains(&a.width())
            && b.width().min(c.width()) >= 0.82 * width
            && [a, b, c].iter().all(|s| {
                (s.b[0] - self.lane.left).abs() <= 0.4 * h && (0.85 * h..=1.15 * h).contains(&s.h)
            })
            && (self.gap + (0.08 * h).max(3. * self.mad)..=self.gap + 0.6 * h)
                .contains(&body_gap(self.ls, a, b))
            && (-0.25 * h..=self.gap + 0.1 * h + 3. * self.mad).contains(&body_gap(self.ls, b, c))
    }
    /// 区分强调段首、居中句和普通字重波动，先评估整栏重复模式。
    pub(super) fn typography(&self, rows: &[Slot], out: &mut Sources) {
        let lane = self.lane;
        let w = lane.width();
        let emphasis = rows
            .iter()
            .filter(|&&r| {
                self.line(r)
                    .leading_emphasis_width
                    .is_some_and(|x| (0.03 * w..=0.65 * w).contains(&x))
            })
            .nth(2)
            .is_some();
        let typo = |l: &Item| {
            l.leading_typography_width
                .is_some_and(|x| (0.02 * w..=0.2 * w).contains(&x))
        };
        let repeated = rows
            .iter()
            .filter(|&&r| typo(self.line(r)))
            .nth(2)
            .is_some();
        for (i, pair) in rows.windows(2).enumerate() {
            let (a, b) = (pair[0], pair[1]);
            let (p, q) = (self.line(a), self.line(b));
            let h = a.h.max(b.h);
            let g = body_gap(self.ls, a, b);
            let (left, start) = ((a.b[0] - lane.left).abs(), (b.b[0] - lane.left).abs());
            if left <= 0.35 * h
                && a.h.min(b.h) >= 0.85 * h
                && free(p)
                && free(q)
                && q.inline_math_regions.is_empty()
            {
                let centered = a.width() <= 0.65 * w
                    && (0.4 * w..=0.85 * w).contains(&b.width())
                    && (b.b[0] - lane.left).min(lane.right - b.b[2]) >= 2. * h
                    && (cx(b.b) - 0.5 * (lane.left + lane.right)).abs() <= 0.5 * h
                    && [p, q]
                        .iter()
                        .all(|l| re!(r#"[.!?。！？][\])’"'*]*$"#).is_match(l.text.trim_end()))
                    && g >= (0.75 * h).max(self.gap + 0.5 * h + 3. * self.mad)
                    && g <= 2. * h;
                if centered
                    || repeated
                        && typo(q)
                        && b.width() >= 0.75 * w
                        && start <= 0.35 * h
                        && p.title_compatible(q)
                        && g >= (0.9 * h).max(self.gap + 0.55 * h + 3. * self.mad)
                        && g <= 3. * h
                {
                    out.insert(q.source_index);
                    continue;
                }
            }
            let next = rows.get(i + 2).copied();
            if next.is_some_and(|c| self.runin(a, b, c)) {
                out.insert(q.source_index);
                continue;
            }
            let local = a.width() <= 0.45 * w
                && next.is_some_and(|c| {
                    let r = self.line(c);
                    q.dominant_font_weight
                        .zip(r.dominant_font_weight)
                        .is_some_and(|(x, y)| x >= 550. && x >= y + 100.)
                        && r.leading_emphasis_width.is_none()
                        && c.width() >= 0.75 * w
                        && (c.b[0] - lane.left).abs() <= 0.5 * h
                        && (0.85 * h..=1.15 * h).contains(&c.h)
                });
            let explicit = (emphasis || local)
                && q.leading_emphasis_width.is_some_and(|x| x <= 0.65 * w)
                && complete(&p.text);
            if (explicit
                || q.leading_typography_width.is_some_and(|x| x <= 0.2 * w)
                    && a.width() <= 0.45 * w)
                && b.width() >= 0.75 * w
                && left <= 0.75 * h
                && start <= 0.75 * h
                && !q.formula_candidate_only
                && !q.compact_formula_cluster
                && q.inline_math_regions.is_empty()
                && (-0.25 * h..=self.gap + (0.75 * h).max(3. * self.mad)).contains(&g)
            {
                out.insert(q.source_index);
            }
        }
    }
    /// 连续居中公式行既隔离相互边界也隔离随后的第一行。
    pub(super) fn math_edges(&self, rows: &[Slot], out: &mut Sources) {
        let w = self.lane.width();
        let center = (self.lane.left + self.lane.right) * 0.5;
        for (i, v) in rows.windows(2).enumerate() {
            let (a, b) = (v[0], v[1]);
            if a.h.min(b.h) < 0.75 * a.h.max(b.h)
                || v.iter().any(|&r| {
                    !self.line(r).paragraph_formula_context
                        || !(0.45 * w..=0.95 * w).contains(&r.width())
                        || (cx(r.b) - center).abs() > 0.15 * w
                })
            {
                continue;
            }
            let h = (a.h + b.h) * 0.5;
            if geo::axis_overlap(a.b, b.b, 1, false) <= 0.2 * a.h.min(b.h)
                && (0.9 * h..=2. * h).contains(&(b.b[1] - a.b[1]))
            {
                out.extend(rows[i..].iter().take(3).map(|&r| self.line(r).source_index));
            }
        }
    }
    /// 摘要、递增编号、邮件和具有独立缩进的项目符号提供显式段首。
    pub(super) fn explicit(&self, rows: &[Slot], out: &mut Sources) {
        let width = self.lane.width();
        let mut last = None::<(Slot, u32)>;
        for &r in rows {
            let l = self.line(r);
            if l.numbered_run_in_start
                || re!(r"(?i)^\s*(?:abstract|摘\s*要)\s*[:：]").is_match(&l.text)
                || l.text.trim_start().starts_with(['•', '●', '▪']) && r.width() >= 0.8 * width
            {
                out.insert(l.source_index);
            }
            if let Some(m) = re!(r"^(\d{1,2})[.]\s+\D").captures(&l.text) {
                let n = m[1]
                    .chars()
                    .fold(0, |v, c| v * 10 + ucd::decimal_value(c).unwrap_or(0));
                if let Some((a, k)) = last
                    && n == k + 1
                    && (a.b[0] - r.b[0]).abs() <= a.h.max(r.h)
                {
                    out.extend([self.line(a).source_index, l.source_index]);
                }
                last = Some((r, n));
            }
        }
        for (i, v) in rows.windows(2).enumerate() {
            let (a, b) = (v[0], v[1]);
            let (p, q) = (self.line(a), self.line(b));
            let h = a.h.max(b.h);
            let email = re!(r"(?i)^\s*e[\s-]*mail\s*[:：]").is_match(&q.text)
                && (b.b[0] - a.b[0]).abs() <= 0.75 * h;
            let labelled = b.b[1] - a.b[1] <= 2. * h
                && a.width().max(b.width()) <= 0.75 * width
                && !re!(r"(?i)^\s*(?:https?://|www\.)").is_match(&q.text)
                && label(&p.text)
                    .zip(label(&q.text))
                    .is_some_and(|(x, y)| x != y);
            let list = b.b[0] - self.lane.left >= (0.65 * h).max(5.)
                && a.width() <= 0.8 * width
                && p.text.trim_end().ends_with([':', '：'])
                && pattern!(LIST).is_match(&q.text)
                && rows.get(i + 2).is_some_and(|c| {
                    c.b[0] - self.lane.left <= 0.5 * h
                        && (0.5 * h..=2.25 * h).contains(&(c.b[1] - b.b[1]))
                });
            if email || labelled || list {
                out.insert(q.source_index);
            }
        }
    }
}
