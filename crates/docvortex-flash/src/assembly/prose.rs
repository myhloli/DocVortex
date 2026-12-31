//! 识别中英文段落、首行缩进、同类条目以及插图下方的居中短行。
use super::*;
/// 正文分段同时尊重句末标点和闭合括号。
pub(super) fn terminal(text: &str) -> bool {
    re!(r#"[.!?。！？:：;；][\])}）】》”’'"]*$"#).is_match(text.trim_end())
}
/// 仅普通、无既定语义和分组的横排行可由行距产生段首。
fn ordinary(l: &Item) -> bool {
    l.angle == 0
        && l.semantic_type.is_none()
        && l.paragraph_group.is_none()
        && !l.formula_candidate_only
        && !l.compact_formula_cluster
}
impl Band<'_> {
    /// 利用稳定正文宽度和行首缩进识别段界，图题及列表内部不拆段。
    pub(super) fn prose(&self, out: &mut Sources) {
        let lane = self.lane;
        let width = lane.width();
        let body = lane
            .rows
            .iter()
            .copied()
            .filter(|&r| {
                let l = self.line(r);
                l.semantic_type.is_none() && l.paragraph_group.is_none() && r.width() >= 0.7 * width
            })
            .collect::<Vec<_>>();
        if body.len() < 3 {
            return;
        }
        let h = height(&body);
        let indents = body
            .iter()
            .map(|r| r.b[0])
            .filter(|&x| (0.65 * h..=3. * h).contains(&(x - lane.left)))
            .collect::<Vec<_>>();
        let (mut item, mut caption) = (false, None);
        for (i, (a, b)) in self.pairs().enumerate() {
            let (p, q) = (self.line(a), self.line(b));
            if p.semantic_type.is_some() || b.b[1] - a.b[3] > 3. * h {
                item = false;
                caption = None;
            }
            if p.caption_start {
                caption = Some(a.b[0]);
            }
            let next = lane.rows.get(i + 2).copied();
            let g = body_gap(self.ls, a, b);
            if caption.is_some_and(|x| {
                (b.b[0] - x).abs() > h
                    || next.is_some_and(|c| {
                        let r = self.line(c);
                        p.paragraph_terminal
                            && p.semantic_type.is_none()
                            && q.semantic_type.is_none()
                            && r.semantic_type.is_none()
                            && !q.caption_start
                            && !r.caption_start
                            && (0.7 * a.h..=3. * a.h).contains(&g)
                            && (1.05 * a.h..=1.25 * a.h).contains(&b.h)
                            && (0.95 * b.h..=1.05 * b.h).contains(&c.h)
                            && b.width() >= 0.7 * width
                            && c.width() >= 0.7 * width
                            && q.title_compatible(r)
                    })
            }) {
                caption = None;
            }
            item |= re!(r"^\s*(?:[•●▪]|\d+[.)](?:\s|$))").is_match(&p.text)
                || pattern!(REFERENCE).is_match(&p.text);
            if !ordinary(p)
                || !ordinary(q)
                || item
                || caption.is_some()
                || !(p.paragraph_terminal || complete(&p.text))
                || !re!(r"^[A-Z][A-Za-z]+\b").is_match(q.text.trim())
                || b.width() < 0.7 * width
                || q.ink_bbox.unwrap_or(b.b)[1] < p.ink_bbox.unwrap_or(a.b)[3] - 0.15 * h
            {
                continue;
            }
            let aligned = (b.b[0] - lane.left).abs() <= 0.35 * h
                && (a.b[0] - lane.left).abs() <= 0.35 * h
                && p.title_compatible(q);
            if (1.15 * h).max(self.gap + 0.85 * h + 3. * self.mad) <= g
                && g <= 3. * h
                && aligned
                && a.h.max(b.h) <= 1.2 * a.h.min(b.h)
            {
                out.insert(q.source_index);
                continue;
            }
            if !(-0.25 * h..=self.gap + (0.75 * h).max(3. * self.mad)).contains(&g) {
                continue;
            }
            let repeated = indents
                .iter()
                .filter(|&&x| (x - b.b[0]).abs() <= 0.25 * h)
                .nth(1)
                .is_some();
            let returns = next.is_some_and(|c| {
                self.line(c).semantic_type.is_none()
                    && (c.b[0] - lane.left).abs() <= 0.35 * h
                    && c.width() >= 0.65 * width
                    && q.title_compatible(self.line(c))
            });
            let indent =
                (0.65 * h..=3. * h).contains(&(b.b[0] - lane.left)) && (returns || repeated);
            let word = q
                .text
                .split_whitespace()
                .next()
                .unwrap_or("")
                .chars()
                .count() as f64
                * q.median_glyph_width.filter(|v| *v != 0.).unwrap_or(0.5 * h);
            if indent || aligned && a.width() <= 0.8 * width && lane.right - a.b[2] >= word + 2. * h
            {
                out.insert(q.source_index);
            }
        }
    }
    /// 中文齐头段落需要句末、字号和间距相互印证，带冒号标签允许略小间距。
    pub(super) fn chinese(&self, out: &mut Sources) {
        for (a, b) in self.pairs() {
            let (p, q) = (self.line(a), self.line(b));
            let h = a.h.max(b.h);
            if !ordinary(p)
                || !ordinary(q)
                || p.caption_start
                || q.caption_start
                || p.font_signature.is_none()
                || !p.title_compatible(q)
                || a.h.min(b.h) < 0.85 * h
                || (b.b[0] - a.b[0]).abs() > 0.25 * h
                || !re!(r"[。！？][”’）]*$").is_match(p.text.trim_end())
                || title::han(&p.text) < 4
                || title::han(&q.text) < 8
                || !re!(r"^[\u3400-\u9fff]").is_match(q.text.trim())
            {
                continue;
            }
            let label = re!(r"^[\u3400-\u9fff]{1,8}[：:]").is_match(q.text.trim());
            if b.width() < 0.65 * self.lane.width() && !label {
                continue;
            }
            let g = body_gap(self.ls, a, b);
            let (base, extra) = if label { (0.5, 0.2) } else { (0.65, 0.3) };
            let limit = (base * h).max(self.gap + extra * h + 3. * self.mad);
            let indented = label
                && (0.8 * h..=3. * h).contains(&(b.b[0] - self.lane.left))
                && a.b[2] <= self.lane.right - 0.6 * h;
            if (g >= limit || indented && g >= -0.2 * h) && g <= 3. * h {
                out.insert(q.source_index);
            }
        }
    }
    /// 连续中文编号与日期落款的书名号条目分别依靠递增编号和前一条结尾判定。
    pub(super) fn entries(&self, out: &mut Sources) {
        let rows = self
            .lane
            .rows
            .iter()
            .copied()
            .filter(|&r| {
                let l = self.line(r);
                l.semantic_type.is_none() && l.paragraph_group.is_none() && !l.caption_start
            })
            .collect::<Vec<_>>();
        let numbered = rows
            .iter()
            .enumerate()
            .filter_map(|(i, &r)| {
                let m = re!(r"^\s*(\d{1,2})、\s*[\u3400-\u9fff]").captures(&self.line(r).text)?;
                let n = m[1]
                    .chars()
                    .fold(0, |v, c| v * 10 + ucd::decimal_value(c).unwrap_or(0));
                Some((i, r, n))
            })
            .collect::<Vec<_>>();
        let aligned = |a: Slot, b: Slot, h: f64| {
            self.line(a).font_signature.is_some()
                && self.line(a).title_compatible(self.line(b))
                && (b.b[0] - a.b[0]).abs() <= 0.3 * h
                && b.h >= 0.85 * h
        };
        for w in numbered.windows(3) {
            let h = w.iter().map(|v| v.1.h).fold(0., f64::max);
            if w[1..].iter().all(|v| aligned(w[0].1, v.1, h))
                && w.windows(2).all(|v| {
                    let [(i, a, n), (j, b, m)] = [v[0], v[1]];
                    m == n + 1 && j - i <= 8 && b.b[1] > a.b[3] && b.b[1] - a.b[3] <= 10. * h
                })
            {
                out.extend(w.iter().map(|v| self.line(v.1).source_index));
            }
        }
        let refs = rows
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, r)| re!(r"^《[\u3400-\u9fff]").is_match(self.line(r).text.trim()))
            .collect::<Vec<_>>();
        if refs.len() < 3 {
            return;
        }
        for w in refs.windows(2) {
            let ((i, a), (j, b)) = (w[0], w[1]);
            let h = a.h.max(b.h);
            let t = rows[j - 1];
            if j - i <= 4
                && aligned(a, b, h)
                && re!(r"[—–-]+\s*\d{4}[-./]\d{1,2}[-./]\d{1,2}\s*$").is_match(&self.line(t).text)
                && (-0.1 * h..=h).contains(&(b.b[1] - t.b[3]))
            {
                out.extend([self.line(a).source_index, self.line(b).source_index]);
            }
        }
    }
    /// 仅由短句、缩进首行和回到左缘的续行三者共同支持独立段落。
    pub(super) fn isolated(&self, rows: &[Slot], out: &mut Sources) {
        let width = self.lane.width();
        for w in rows.windows(3) {
            let (a, b, c) = (w[0], w[1], w[2]);
            let h = a.h.max(b.h).max(c.h);
            if a.width() <= 0.3 * width
                && terminal(&self.line(a).text)
                && ((0.65 * h).max(5.)..=3. * h).contains(&(b.b[0] - self.lane.left))
                && b.width() >= 0.75 * width
                && (c.b[0] - self.lane.left).abs() <= 0.75 * h
                && c.width() >= 0.65 * width
                && self.line(b).title_compatible(self.line(c))
                && w.windows(2).all(|v| {
                    (-0.25 * h..=self.gap + (0.75 * h).max(3. * self.mad))
                        .contains(&body_gap(self.ls, v[0], v[1]))
                })
            {
                out.insert(self.line(b).source_index);
            }
        }
    }
    /// 图像下部同轴的短标题与较宽正文之间保留显式边界。
    pub(super) fn centered(
        &self,
        rows: &[Slot],
        visuals: &[Box4],
        page_height: f64,
        out: &mut Sources,
    ) {
        if visuals.is_empty() {
            return;
        }
        for w in rows.windows(2) {
            let (a, b) = (w[0], w[1]);
            let h = a.h.max(b.h);
            if a.width() <= 0.7 * b.width()
                && b.b[0] <= a.b[0] - 0.25 * h
                && b.b[2] >= a.b[2] + 0.25 * h
                && (cx(a.b) - cx(b.b)).abs() <= 0.1 * b.width()
                && (-0.25 * h..=0.75 * h).contains(&a.gap(b, self.ls))
                && visuals.iter().any(|&v| {
                    (-0.25 * h..=(2. * h).max(0.03 * page_height)).contains(&(a.b[1] - v[3]))
                        && geo::axis_overlap(b.b, v, 0, true) >= 0.8
                        && (cx(b.b) - cx(v)).abs() <= 0.12 * b.width().max(v[2] - v[0])
                })
            {
                out.insert(self.line(b).source_index);
            }
        }
    }
}
