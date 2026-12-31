//! 页顶边注、重复项目符号、引语和图注与正文之间的保护边界。
use super::*;
/// 判断是否有两段英文词或两个汉字承载列表正文。
fn substantive(s: &str) -> bool {
    re!(r"[A-Za-z]{2,}|[\u3400-\u9fff]")
        .find_iter(s)
        .nth(1)
        .is_some()
}
/// 候选符号和其独立正文必须属于普通内容。
fn eligible(l: &Item) -> bool {
    l.semantic_type.is_none() && !l.caption_start && l.paragraph_group.is_none()
}
/// 检查纵向重复且左对齐的项目起点。
fn repeated(a: Slot, b: Slot, h: f64) -> bool {
    (a.b[0] - b.b[0]).abs() <= 0.5 * h && (0.7 * h..=8. * h).contains(&(cy(a.b) - cy(b.b)).abs())
}
/// 对独立符号要求唯一上下文，跨栏回证还必须有冒号引导。
pub(crate) fn bullets(ls: &[Item], rows: &[Slot]) -> Sources {
    let mut candidates = vec![];
    for &a in rows {
        let l = &ls[a.i];
        if !eligible(l) || !l.text.trim_start().starts_with(['•', '●', '▪']) {
            continue;
        }
        let h = a.h;
        let body = if matches!(l.text.trim(), "•" | "●" | "▪") {
            if a.width() > h {
                continue;
            }
            let mut hosts = rows.iter().filter(|b| {
                let m = &ls[b.i];
                b.i != a.i
                    && eligible(m)
                    && !m.formula_candidate_only
                    && (0.0..=3.5 * h).contains(&(b.b[0] - a.b[2]))
                    && geo::axis_overlap(a.b, b.b, 1, true) >= 0.5
                    && (0.7 * h..=1.5 * h).contains(&b.h)
                    && substantive(&m.text)
            });
            let Some(host) = hosts.next() else { continue };
            if hosts.next().is_some() {
                continue;
            }
            Some(ls[host.i].source_index)
        } else if substantive(&l.text) {
            None
        } else {
            continue;
        };
        candidates.push((a, body));
    }
    let mut breaks = Sources::new();
    for &(a, body) in &candidates {
        let l = &ls[a.i];
        let h = a.h;
        let mut matched = candidates.iter().any(|&(b, _)| {
            a.i != b.i && h.max(b.h) <= 1.35 * h.min(b.h) && repeated(a, b, h.max(b.h))
        });
        if !matched && !breaks.contains(&l.source_index) {
            let peers = candidates.iter().map(|v| v.0).filter(|b| {
                b.i != a.i
                    && ls[b.i].font_signature == l.font_signature
                    && (0.85..=1.15).contains(&(b.h / h))
                    && b.b[0] >= a.b[2] + h
            });
            matched = peers
                .clone()
                .any(|x| peers.clone().any(|y| x.i != y.i && repeated(x, y, h)))
                && rows.iter().any(|b| {
                    let m = &ls[b.i];
                    m.semantic_type.is_none()
                        && m.paragraph_group.is_none()
                        && m.text.trim_end().ends_with([':', '：'])
                        && substantive(&m.text)
                        && (0.0..=3. * h).contains(&(a.b[1] - b.b[3]))
                        && (0.0..=2. * h).contains(&(a.b[0] - b.b[0]))
                });
        }
        if matched {
            breaks.insert(l.source_index);
            breaks.extend(body);
        }
    }
    breaks
}
impl Band<'_> {
    /// 页眉带下面连续三条行高和左缘稳定的正文才触发分段。
    pub(super) fn marginal(&self, page_height: f64) -> Option<i64> {
        let rows = &self.lane.rows;
        for i in 1..rows.len().saturating_sub(2) {
            let (band, body) = (&rows[..i], &rows[i..i + 3]);
            let bottom = band
                .iter()
                .map(|r| r.b[3])
                .fold(f64::NEG_INFINITY, f64::max);
            if bottom > 0.08 * page_height {
                break;
            }
            if rows[..i + 3].iter().any(|&r| {
                let l = self.line(r);
                l.semantic_type.is_some() || l.caption_start
            }) {
                continue;
            }
            let h = height(body);
            let a = body[0];
            if a.b[1] > 0.16 * page_height
                || body
                    .iter()
                    .any(|r| !(0.85 * h..=1.15 * h).contains(&r.h) || (r.b[0] - a.b[0]).abs() > h)
                || body[..2].iter().any(|&r| {
                    re!(r"[A-Za-z]+|[\u4e00-\u9fff]")
                        .find_iter(&self.line(r).text)
                        .nth(3)
                        .is_none()
                })
                || body
                    .windows(2)
                    .any(|w| !(-0.4 * h..=h).contains(&(w[1].b[1] - w[0].b[3])))
                || a.b[1] - bottom < 0.5 * h
            {
                continue;
            }
            if band.iter().all(|&r| {
                r.h <= 0.95 * h
                    || r.width() <= 4. * h && re!(r"^\d{1,4}$").is_match(self.line(r).text.trim())
            }) {
                return Some(self.line(a).source_index);
            }
        }
        None
    }
    /// 连续两行缩排斜体引语回到齐左正体时保留段首。
    pub(super) fn quotes(&self, out: &mut Sources) {
        for w in self.lane.rows.windows(4) {
            if w.iter().enumerate().any(|(i, &r)| {
                let l = self.line(r);
                !eligible(l)
                    || l.formula_candidate_only
                    || l.font_signature.is_none()
                    || italic(&l.font_signature) != (i < 2)
            }) {
                continue;
            }
            let h = height(w);
            let (a, b, c, d) = (w[0], w[1], w[2], w[3]);
            let (p, q) = (self.line(b), self.line(c));
            if w.iter().all(|r| (0.85 * h..=1.15 * h).contains(&r.h))
                && self.line(a).title_compatible(p)
                && q.title_compatible(self.line(d))
                && (p.paragraph_terminal || complete(&p.text))
                && (a.b[0] - b.b[0]).abs() <= 0.25 * h
                && (0.65 * h..=3. * h).contains(&(b.b[0] - c.b[0]))
                && c.width() >= 0.75 * (self.lane.right - self.lane.left)
                && re!(r"\b[A-Za-z]{2,}\b").find_iter(&q.text).nth(5).is_some()
                && w.windows(2)
                    .all(|v| (-0.1 * h..=0.8 * h).contains(&v[0].gap(v[1], self.ls)))
            {
                out.insert(q.source_index);
            }
        }
    }
    /// 图注保持居中时沿用当前说明，字号突变或来源署名后的通栏文字恢复正文。
    pub(super) fn captions(&self, out: &mut Sources) {
        let lane = self.lane;
        let width = lane.right - lane.left;
        let (mut active, mut left, mut center) = (false, 0.0_f64, 0.);
        for (i, (a, b)) in self.pairs().enumerate() {
            let (p, q) = (self.line(a), self.line(b));
            let cont = a.width() >= 0.75 * width
                && !p.caption_start
                && !p
                    .text
                    .trim_end()
                    .ends_with(['.', ':', '。', '：', '!', '?', '！', '？'])
                && (0.85..=1.15).contains(&(a.h / b.h));
            if q.caption_start && !cont && a.gap(b, self.ls) >= 0.5 * a.h.max(b.h) {
                out.insert(q.source_index);
            }
            if p.caption_start {
                active = true;
                left = a.b[0];
                center = cx(a.b);
            }
            if p.semantic_type.is_some() || q.semantic_type.is_some() || q.caption_start {
                active = false;
                continue;
            }
            let (h, g) = (a.h, b.b[1] - a.b[3]);
            let similar = (0.85..=1.15).contains(&(b.h / h));
            if active && (cx(b.b) - center).abs() <= 0.5 * h && g <= 0.75 * h && similar {
                left = left.min(b.b[0]);
            }
            if active
                && p.text.trim_end().ends_with([')', '）'])
                && a.width() <= 0.6 * width
                && (cx(a.b) - (lane.left + lane.right) / 2.).abs() <= 0.08 * width
                && (0.4 * h..=2. * h).contains(&(b.b[0] - lane.left))
                && b.width() >= 0.85 * width
                && (b.b[2] - lane.right).abs() <= 0.3 * h
                && similar
                && lane.rows.get(i + 2..i + 4).is_some_and(|w| {
                    w.iter().all(|r| {
                        (r.b[0] - lane.left).abs() <= 0.3 * h
                            && (r.b[2] - lane.right).abs() <= 0.3 * h
                            && (0.85..=1.15).contains(&(r.h / h))
                    })
                })
            {
                out.insert(q.source_index);
                active = false;
            } else if b.b[0] < left - h || g > 3. * h {
                active = false;
            } else if active && b.h >= 1.15 * h && g >= 0.5 * h {
                out.insert(q.source_index);
                active = false;
            }
        }
    }
}
