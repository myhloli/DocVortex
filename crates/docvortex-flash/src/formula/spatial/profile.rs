//! 公式候选在声明正文边界前后分轮处理，正文主字体保持首轮投票结果。
use super::*;
impl<'a> Lane<'a> {
    /// 统计足够宽且接近中位高度的常规字体，平票时依次比较字体名与标志位。
    pub(super) fn new(mut lane: lines::lanes::Lane<'a>, h: f64) -> Self {
        lane.rows.sort_by(|a, b| a.cmp(b));
        let w = (lane.right - lane.left).max(0.1);
        let mut counts = BTreeMap::new();
        for r in &lane.rows {
            if r.width() >= 0.35 * w
                && (0.8 * h..=1.25 * h).contains(&r.h)
                && r.line.font_coverage >= 0.75
                && let Some(f) = &r.line.font_signature
            {
                *counts.entry(f).or_insert(0usize) += 1
            }
        }
        let font = counts.into_iter().max_by_key(|&(_, v)| v).map(|v| v.0);
        let mut lane = Self {
            rows: lane.rows,
            left: lane.left,
            right: lane.right,
            w,
            h,
            font,
            scale: h,
            edge_scale: h,
        };
        lane.scales();
        lane
    }
    /// 校准样式屏障以不含运算符的宽行估计正文高度，左侧前缀另取靠左的样本。
    pub(super) fn scales(&mut self) {
        if !self.rows.iter().any(|r| r.line.style_scale_repaired) {
            return;
        }
        let mut all = vec![];
        let mut aligned = vec![];
        for r in self
            .rows
            .iter()
            .filter(|r| r.width() >= 0.35 * self.w && !operator(&r.line.text))
        {
            all.push(r.h);
            if (r.b[0] - self.left).abs() <= (0.75 * self.h).max(3.) {
                aligned.push(r.h)
            }
        }
        self.scale = if all.is_empty() { self.h } else { median(all) };
        self.edge_scale = if aligned.is_empty() {
            self.h
        } else {
            median(aligned)
        };
    }
    /// 同时排除普通正文、校准后的正文以及异字体大号标题。
    pub(super) fn barrier(&self, r: Row) -> bool {
        let l = r.line;
        let left = (r.b[0] - self.left).abs();
        let body = self.font.is_some()
            && l.font_signature.as_ref() == self.font
            && l.font_coverage >= 0.75;
        if self.font.is_some()
            && l.font_signature.is_some()
            && l.font_signature.as_ref() != self.font
            && l.font_coverage >= 0.75
            && (1.1 * self.h..=1.6 * self.h).contains(&r.h)
            && r.width() >= 0.25 * self.w
            && left <= self.h
        {
            return true;
        }
        if !l.style_scale_repaired {
            return body
                && r.width() >= 0.3 * self.w
                && (0.8 * self.h..=1.25 * self.h).contains(&r.h);
        }
        let aligned = left <= (0.75 * self.scale).max(3.);
        !operator(&l.text)
            && (r.width() >= 0.3 * self.w || aligned && r.width() >= 0.08 * self.w)
            && (0.75 * self.scale..=1.35 * self.scale).contains(&r.h)
            && (body || aligned)
    }
    /// 锚点左上方紧贴正文左缘的前导句需保留，重复编号采用较低的字体覆盖门槛。
    pub(super) fn prefix(&self, r: Row, a: Anchor) -> bool {
        let l = r.line;
        let tag = a.row;
        if l.formula_candidate_only
            || cy(r.b) > cy(tag.b) - 0.2 * r.h.max(tag.h)
            || (r.b[0] - self.left).abs() > (0.75 * self.h).max(3.)
        {
            return false;
        }
        let limit = if a.repeated { 0.5 } else { 0.75 };
        if !l.style_scale_repaired && !tag.line.style_scale_repaired {
            return self.font.is_some()
                && l.font_signature.as_ref() == self.font
                && l.font_coverage >= limit
                && (0.8 * self.h..=1.25 * self.h).contains(&r.h);
        }
        r.width() >= 0.08 * self.w
            && !operator(&l.text)
            && (0.75 * self.edge_scale..=1.35 * self.edge_scale).contains(&r.h)
            && (self.font.is_none()
                || l.font_signature.as_ref() == self.font
                || l.font_coverage <= limit)
    }
    /// 只取物理中心最近的上一行及下一行，等距时按原顺序决定。
    fn neighbors(&self, r: Row, allowed: impl Fn(Row) -> bool) -> Option<(Row<'a>, Row<'a>)> {
        let (mut before, mut after) = (None::<Row>, None::<Row>);
        for &s in &self.rows {
            if s.line.source_index == r.line.source_index || !allowed(s) {
                continue;
            }
            let y = cy(s.b);
            if y < cy(r.b) && before.is_none_or(|p| cy(p.b) < y) {
                before = Some(s)
            }
            if y > cy(r.b) && after.is_none_or(|p| cy(p.b) > y) {
                after = Some(s)
            }
        }
        Some((before?, after?))
    }
    /// 字体连续、节距稳定且下行左伸的悬挂段末短行不作为居中公式。
    fn hanging(&self, r: Row) -> bool {
        if r.line.font_signature.is_none() {
            return false;
        }
        let Some((a, b)) = self.neighbors(r, |_| true) else {
            return false;
        };
        let h = self.h;
        a.line.font_signature == r.line.font_signature
            && (a.b[0] - r.b[0]).abs() <= 0.5 * h
            && r.width() <= 0.9 * a.width()
            && (0.65 * h..=1.6 * h).contains(&(cy(r.b) - cy(a.b)))
            && (0.65 * h..=1.6 * h).contains(&(cy(b.b) - cy(r.b)))
            && b.b[0] <= r.b[0] - 1.5 * h
            && b.width() >= 0.75 * self.w
    }
    /// 已校准行内有运算符和尾编号时，先检查行居中和有效墨迹高度。
    pub(super) fn single(&self, r: Row) -> bool {
        r.line.style_scale_repaired
            && trailing(&r.line.text).is_some_and(|(s, _)| !s.is_empty() && operator(s))
            && (0.12..=0.98).contains(&(r.width() / self.w))
            && (cx(r.b) - 0.5 * (self.left + self.right)).abs() <= 0.2 * self.w
            && height(r.b) <= 4. * self.h
            && !self.hanging(r)
    }
    /// 含独立编号的行先接触附近确有变量迹象的片段，再扩至相连的窄字形。
    pub(super) fn expand(&self, r: Row<'a>, used: &Claimed, tables: &[Box4]) -> Vec<Row<'a>> {
        let mut seeds = vec![r];
        let mut candidates = vec![];
        for &s in &self.rows {
            let l = s.line;
            if l.source_index == r.line.source_index
                || used.contains(&l.source_index)
                || s.width() > 0.35 * self.w
                || self.barrier(s)
            {
                continue;
            }
            let math = operator(&l.text) || l.compact_formula_cluster || l.formula_candidate_only;
            if !math && s.width() > 1.5 * self.h {
                continue;
            }
            candidates.push(s);
            if (math || (r.b[0] - self.h..=r.b[2] + self.h).contains(&cx(s.b)))
                && !lines::merge::crosses(r.line.bbox, l.bbox, tables)
                && (geo::axis_overlap(r.b, s.b, 1, true) >= 0.2
                    || gap(r.b, s.b, 1) <= 0.6 * r.h.max(s.h))
                && (geo::axis_overlap(r.b, s.b, 0, true) > 0.
                    || gap(r.b, s.b, 0) <= 1.5 * r.h.max(s.h))
            {
                seeds.push(s)
            }
        }
        grow(&mut seeds, &candidates, tables);
        seeds
    }
    /// 独立紧凑簇允许偏左缩进，单行无编号公式必须位于异字体正文之间。
    pub(super) fn isolated(&self, r: Row) -> bool {
        let (h, w) = (self.h, self.w);
        let l = r.line;
        let center = (cx(r.b) - 0.5 * (self.left + self.right)).abs();
        if l.compact_formula_cluster {
            if r.width() > 0.6 * w
                || height(r.b) > 3. * h
                || center / w > 0.2
                    && !((0.03..=0.25).contains(&((r.b[0] - self.left) / w))
                        && (self.right - r.b[2]) / w >= 0.35)
            {
                return false;
            }
        } else if !operator(&l.text)
            || self.font.is_none()
            || l.font_signature.is_none()
            || l.font_signature.as_ref() == self.font
            || l.font_coverage >= 0.75
            || !(0.15 * w..=0.8 * w).contains(&r.width())
            || center > 0.08 * w
            || height(r.b) > 1.8 * h
            || self.hanging(r)
        {
            return false;
        }
        for s in self
            .rows
            .iter()
            .filter(|s| s.line.source_index != l.source_index)
        {
            let Some((prefix, _)) = trailing(&s.line.text) else {
                continue;
            };
            let dy = (cy(s.b) - cy(r.b)).abs();
            if l.compact_formula_cluster {
                if prefix.is_empty() && s.b[0] > cx(r.b) && dy <= 2.5 * h {
                    return false;
                }
            } else if prefix.is_empty() && dy <= 4. * h || punctuated(prefix, r.b, s.b, h) {
                return false;
            }
        }
        let limit = if l.compact_formula_cluster {
            8. * h
        } else {
            4. * h
        };
        self.neighbors(r, |s| {
            s.width() >= 0.45 * w
                && (0.8 * h..=1.25 * h).contains(&s.h)
                && (l.compact_formula_cluster
                    || s.line.font_signature.as_ref() == self.font && s.line.font_coverage >= 0.75)
        })
        .is_some_and(|(a, b)| cy(r.b) - cy(a.b) <= limit && cy(b.b) - cy(r.b) <= limit)
    }
}

/// 判断短标点引出的行尾编号是否紧贴当前候选，保留转正后的横向和纵向间隔。
pub(super) fn punctuated(prefix: &str, candidate: Box4, other: Box4, h: f64) -> bool {
    !prefix.is_empty()
        && prefix.chars().count() <= 3
        && !prefix
            .chars()
            .any(|c| ucd::is_alpha(c) || ucd::is_numeric(c))
        && other[0] >= candidate[2] - 0.5 * h
        && gap(other, candidate, 1) <= 0.75 * h
        && other[0] - candidate[2] <= 4. * h
}
