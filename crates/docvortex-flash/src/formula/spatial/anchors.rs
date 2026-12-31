//! 同一正文栏内先确定可支持公式的垂直区间，再辨认重复编号和单独右侧锚点。
use super::*;
impl<'a> Lane<'a> {
    /// 至少三条相邻的正文宽行才可为无重复编号的空间锚点提供垂直范围。
    fn interval(&self) -> Option<Size> {
        let mut body = self
            .rows
            .iter()
            .filter(|r| r.width() >= (4. * r.h).max(0.35 * self.w))
            .collect::<Vec<_>>();
        if body.len() < 3 {
            return None;
        }
        body.sort_by(|a, b| a.b[1].total_cmp(&b.b[1]).then(a.b[0].total_cmp(&b.b[0])));
        let dense = body
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                *i > 0 && r.b[1] - body[*i - 1].b[3] <= 1.5 * self.h
                    || body
                        .get(i + 1)
                        .is_some_and(|s| s.b[1] - r.b[3] <= 1.5 * self.h)
            })
            .map(|(_, r)| r.b)
            .collect::<Vec<_>>();
        if dense.len() < 3 {
            return None;
        }
        let b = union(dense)?;
        Some([b[1], b[3]])
    }
    /// 连续右端编号须有独立的左侧片段和字体证据，允许整组处于正文之外。
    fn repeated(&self, interval: Option<Size>) -> Vec<Anchor<'a>> {
        let markers = self
            .rows
            .iter()
            .copied()
            .filter(|r| {
                marker(&r.line.text).is_some()
                    && (self.right - r.b[2]).abs() <= (0.02 * self.w).max(3.)
            })
            .collect::<Vec<_>>();
        markers
            .iter()
            .copied()
            .filter_map(|r| {
                if !markers.iter().any(|s| {
                    s.line.source_index != r.line.source_index
                        && (cy(s.b) - cy(r.b)).abs() <= 6. * self.h
                }) {
                    return None;
                }
                let mut peers = self.rows.iter().filter(|s| {
                    s.line.source_index != r.line.source_index
                        && cx(s.b) < r.b[0]
                        && seed(r, **s, true)
                });
                if peers.clone().nth(1).is_none()
                    || !peers.any(|s| {
                        s.line.formula_candidate_only
                            || s.line.compact_formula_cluster
                            || s.line.font_coverage < 0.75
                    })
                {
                    return None;
                }
                Some(Anchor {
                    row: r,
                    detached: interval.is_none_or(|[a, b]| !(a..=b).contains(&cy(r.b))),
                    repeated: true,
                })
            })
            .collect()
    }
    /// 判断原始拆行是否仍连续到下一正文行，排除正好邻接数学行的英文及西里尔文句子。
    fn continuation(&self, r: Row, same: &[Row]) -> bool {
        if same.len() < 3 || r.line.visual_row_id.is_none() {
            return false;
        }
        let sources = same
            .iter()
            .map(|s| s.line.source_index)
            .collect::<Claimed>();
        let parts = self
            .rows
            .iter()
            .copied()
            .filter(|s| sources.contains(&s.line.source_index))
            .collect::<Vec<_>>();
        if parts.len() < 3 {
            return false;
        }
        let b = bounds(&parts);
        let h = self.h;
        if width(b) < 0.75 * self.w {
            return false;
        }
        let word = |l: &Item| {
            re!(r"^(?:[A-Za-z]{4,}|[\u0400-\u04ff]{4,})[.,]?$")
                .is_match(l.text.trim_matches(ucd::is_space))
                && display_prose(&l.text)
        };
        if (b[0] - self.left).abs() <= 0.75 * h
            && word(r.line)
            && !parts.iter().any(|s| operator(&s.line.text))
        {
            let centers = parts
                .iter()
                .filter(|s| word(s.line) && (0.75 * h..=1.3 * h).contains(&s.h))
                .map(|s| cy(s.b))
                .collect::<Vec<_>>();
            if centers.len() >= 3
                && centers.iter().copied().reduce(f64::max).unwrap()
                    - centers.iter().copied().reduce(f64::min).unwrap()
                    <= 0.25 * h
                && self.rows.iter().any(|s| {
                    !sources.contains(&s.line.source_index)
                        && s.line.visual_row_id != r.line.visual_row_id
                        && (cy(s.b) - cy(b)).abs() >= 0.5 * h
                        && gap(b, s.b, 1) <= 2. * h
                        && operator(&s.line.text)
                })
            {
                return true;
            }
        }
        let y = median(parts.iter().map(|s| cy(s.b)).collect());
        if parts
            .iter()
            .any(|s| (cy(s.b) - y).abs() > 0.25 * h || !(0.7 * h..=1.3 * h).contains(&s.h))
        {
            return false;
        }
        self.rows
            .iter()
            .filter(|s| !sources.contains(&s.line.source_index) && cy(s.b) > y + 0.5 * h)
            .min_by(|a, b| cy(a.b).total_cmp(&cy(b.b)).then(a.b[0].total_cmp(&b.b[0])))
            .is_some_and(|s| {
                s.width() >= 0.6 * self.w
                    && (s.b[0] - self.left).abs() <= 0.75 * h
                    && (0.75 * h..=1.3 * h).contains(&s.h)
                    && s.b[1] - b[3] <= 1.25 * h
            })
    }
    /// 单独的短词必须与左侧内容存在可见间隙，普通文字或数值加单位不作公式编号。
    fn untagged(r: Row, peers: &[Row]) -> bool {
        let l = r.line;
        let t = l.text.trim_matches(ucd::is_space);
        let numeric = |s: &Item| {
            re!(r"^\d+[.,]?$").is_match(s.text.trim_matches(ucd::is_space))
                && s.font_signature == l.font_signature
        };
        if l.font_coverage >= 0.75 {
            if re!(r"^[A-Za-z]{3,}[.,]?$").is_match(t)
                && peers.iter().all(|s| {
                    numeric(s.line) || display_prose(&s.line.text) && !operator(&s.line.text)
                })
            {
                return false;
            }
            if re!(r"^(?:[A-Za-z]{2,}|[\u0400-\u04ff]{2,})[.,;:]?$").is_match(t)
                && t.chars().any(ucd::is_lower)
                && peers.iter().all(|s| {
                    s.line.font_coverage >= 0.75
                        && !operator(&s.line.text)
                        && (numeric(s.line)
                            || re!(r"^[A-Za-z\u0400-\u04ff][A-Za-z\u0400-\u04ff\s:.,;-]*$")
                                .is_match(s.line.text.trim_matches(ucd::is_space)))
                })
                && display_prose(
                    &peers
                        .iter()
                        .map(|s| s.line.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            {
                return false;
            }
        }
        !peers
            .iter()
            .any(|s| geo::axis_overlap(r.b, s.b, 0, true) >= 0.5)
            && peers
                .iter()
                .any(|s| r.b[0] - s.b[2] >= (0.1 * r.h).max(0.5))
    }
    /// 锚点从右向左收集同带成员。正文之外最多放宽六行，并要求更可靠的分行证据。
    fn identify(&self, r: Row<'a>, [top, bottom]: Size) -> Option<Anchor<'a>> {
        let l = r.line;
        if (self.right - r.b[2]).abs() > (0.02 * self.w).max(3.) {
            return None;
        }
        let short = r.width() <= (4. * r.h).max(0.12 * self.w);
        let suffix = trailing(&l.text).is_some();
        if !short
            && !(suffix
                && r.width() <= 0.75 * self.w
                && self.font.is_some()
                && (l.font_signature.as_ref() != self.font || l.font_coverage < 0.75))
        {
            return None;
        }
        if let Some(id) = l.visual_row_id {
            let same = self
                .rows
                .iter()
                .copied()
                .filter(|s| {
                    s.line.visual_row_id == Some(id) && (l.split_from_row || s.line.split_from_row)
                })
                .collect::<Vec<_>>();
            if same.len() >= 3
                && (!same.iter().any(|s| {
                    s.line.source_index != l.source_index
                        && (s.line.font_coverage < 0.75
                            || self.font.is_some() && s.line.font_signature.as_ref() != self.font)
                }) || self.continuation(r, &same))
            {
                return None;
            }
        }
        let y = cy(r.b);
        if !(top - 6. * self.h..=bottom + 6. * self.h).contains(&y) {
            return None;
        }
        let detached = !(top..=bottom).contains(&y);
        let peers = self
            .rows
            .iter()
            .copied()
            .filter(|&s| {
                if s.line.source_index == l.source_index || cx(s.b) >= r.b[0] {
                    return false;
                }
                let tagged = wide(r, s, self.w);
                (s.width() <= 0.75 * self.w || tagged) && seed(r, s, detached || tagged)
            })
            .collect::<Vec<_>>();
        if peers.is_empty() || short && !suffix && !Self::untagged(r, &peers) {
            return None;
        }
        Some(Anchor {
            row: r,
            detached,
            repeated: false,
        })
    }
    /// 同一高度的多个短锚点只保留最靠右的一项，完全等宽时保留原序。
    pub(super) fn anchors(&self) -> Vec<Anchor<'a>> {
        let interval = self.interval();
        let mut anchors = self.repeated(interval);
        if let Some(b) = interval {
            let used = anchors
                .iter()
                .map(|a| a.row.line.source_index)
                .collect::<Claimed>();
            anchors.extend(
                self.rows
                    .iter()
                    .filter(|s| !used.contains(&s.line.source_index))
                    .filter_map(|&s| self.identify(s, b)),
            );
        }
        anchors.sort_by(|a, b| {
            cy(a.row.b)
                .total_cmp(&cy(b.row.b))
                .then(b.row.b[2].total_cmp(&a.row.b[2]))
        });
        let mut out = Vec::<Anchor>::new();
        for a in anchors {
            let b = a.row.b;
            if let Some(last) = out.last_mut()
                && (cy(b) - cy(last.row.b)).abs() <= (0.35 * self.h).max(1.5)
            {
                if (b[2], -b[0]) > (last.row.b[2], -last.row.b[0]) {
                    *last = a
                }
            } else {
                out.push(a)
            }
        }
        out
    }
}
