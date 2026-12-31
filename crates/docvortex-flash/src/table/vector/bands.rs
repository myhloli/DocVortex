//! 结合字形与物理边界检查行列计数。单行单列和没有文字的空行需要额外物理证据。
use super::*;
use tracks::{Track, Tracks};
/// 正好落在分界上的中心优先归入前一格。
fn locate(tracks: &[Track], v: f64) -> Option<usize> {
    tracks
        .windows(2)
        .position(|p| p[0].coordinate <= v && v <= p[1].coordinate)
}
impl Tracks<'_> {
    /// 按词元中心找出每条视觉行所占的列。
    fn columns(&self, r: &text::Row) -> Vec<usize> {
        let mut cols = r
            .tokens
            .iter()
            .filter_map(|t| locate(&self.x, geo::center(t.bbox)[0]))
            .collect::<Vec<_>>();
        cols.sort_unstable();
        cols.dedup();
        cols
    }
    /// 识别同一物理行内的重复密集基线，保留问卷的双行选项表头。
    pub(super) fn dense(&self, t: &Text) -> Vec<Value> {
        let mut bands = vec![vec![]; self.rows];
        for row in &t.rows {
            if let Some(n) = locate(&self.y, geo::center(row.bbox)[1]) {
                bands[n].push((row, self.columns(row)))
            }
        }
        let blank_header = self.cols == 3
            && self.rows >= 4
            && bands[0].len() == 2
            && bands[0].iter().all(|(r, c)| {
                c == &[1, 2] && !r.tokens.iter().any(|t| t.text.chars().any(ucd::is_digit))
            })
            && bands[1..].iter().filter(|rows| !rows.is_empty()).count() >= 3
            && bands[1..].iter().flatten().all(|(_, c)| c == &[0]);
        let required = 2.max((self.cols * 3).div_ceil(5));
        let mut pairs = Vec::new();
        for (i, rows) in bands.iter().enumerate() {
            if i == 0 && blank_header {
                continue;
            }
            let n = rows.iter().map(|v| v.1.len()).max().unwrap_or(0);
            if n < required {
                continue;
            }
            let dense = rows.iter().filter(|v| v.1.len() == n).collect::<Vec<_>>();
            if dense.len() < 2 || dense.iter().any(|v| v.1 != dense[0].1) {
                continue;
            }
            if rows.iter().any(|v| !v.1.is_empty() && v.1 != dense[0].1)
                && self.x[1..self.cols]
                    .iter()
                    .any(|x| x.cover(self.y[i].coordinate, self.y[i + 1].coordinate) >= COVER)
            {
                continue;
            }
            for p in dense.windows(2) {
                pairs.push(json!({"physical_row":i,"visual_rows":[p[0].0.row_index,p[1].0.row_index],"occupied_cols":p[0].1}))
            }
        }
        pairs
    }
    /// 位于上下框之外的多列正文提示表格漏行。
    pub fn verify_bands(&self, t: &Text, d: &mut Diagnostic) -> Choice<()> {
        let dense = if self.e.lines { self.dense(t) } else { vec![] };
        record!(d, "physical_row_dense_baseline_pairs", &dense);
        if !dense.is_empty() {
            return Err("physical_row_undercount");
        }
        if self.e.lines {
            let tol = (0.08 * t.median_glyph_height).max(0.5);
            let uncovered = t
                .rows
                .iter()
                .filter(|r| {
                    let y = geo::center(r.bbox)[1];
                    (y < self.y[0].coordinate - tol || y > self.y[self.rows].coordinate + tol)
                        && self
                            .x
                            .windows(2)
                            .filter(|p| {
                                r.tokens.iter().any(|v| {
                                    let x = geo::center(v.bbox)[0];
                                    p[0].coordinate <= x && x <= p[1].coordinate
                                })
                            })
                            .take(2)
                            .count()
                            >= 2
                })
                .map(|r| r.row_index)
                .collect::<Vec<_>>();
            if !uncovered.is_empty() {
                record!(d, "uncovered_dense_outer_rows", uncovered);
                return Err("physical_outer_row_undercount");
            }
        }
        Ok(())
    }
    /// 单行或单列要求每一条横竖边都充分覆盖，且没有切开字形。
    pub fn single(&self, t: &Text, d: &mut Diagnostic) -> Choice<Option<(f64, f64)>> {
        if self.cols > 1 && self.rows > 1 {
            return Ok(None);
        }
        let row = self.rows == 1;
        let (x, y) = (&self.x, &self.y);
        let horizontal = y
            .iter()
            .map(|p| p.cover(x[0].coordinate, x[self.cols].coordinate))
            .collect::<Vec<_>>();
        let vertical = x
            .iter()
            .map(|p| p.cover(y[0].coordinate, y[self.rows].coordinate))
            .collect::<Vec<_>>();
        let ratio = y
            .windows(2)
            .map(|p| (p[1].coordinate - p[0].coordinate) / self.e.narrow.max(0.1))
            .fold(1., f64::min);
        let (tracks, i) = if row {
            (&x[1..self.cols], 0)
        } else {
            (&y[1..self.rows], 1)
        };
        let crossing = t.glyphs.iter().any(|g| {
            tracks
                .iter()
                .any(|p| g.bbox[i] < p.coordinate && p.coordinate < g.bbox[i + 2])
        });
        let reliability = if crossing {
            0.
        } else {
            horizontal
                .iter()
                .chain(&vertical)
                .copied()
                .fold(ratio, f64::min)
        };
        let verified = reliability >= COVER;
        let confidence = if verified {
            (0.95 + 0.05 * (reliability - COVER) / (1. - COVER)).min(1.)
        } else {
            0.
        };
        if let Some(m) = d {
            let mut v = json!({"reliability":reliability,"confidence":confidence,"verified":verified,"glyph_crossing":crossing});
            if row {
                v["top"] = json!(horizontal[0]);
                v["bottom"] = json!(horizontal[1]);
                v["vertical"] = json!(vertical);
                v["height_ratio"] = json!(ratio);
                m["single_row_evidence"] = v;
            } else {
                v["left"] = json!(vertical[0]);
                v["right"] = json!(vertical[1]);
                v["horizontal"] = json!(horizontal);
                v["minimum_height_ratio"] = json!(ratio);
                m["single_column_evidence"] = v;
            }
        }
        if !verified {
            return Err(if row {
                "single_row_physical_evidence"
            } else {
                "single_column_physical_evidence"
            });
        }
        Ok(Some((reliability, confidence)))
    }
    /// 行边界缺失时，贴近表格两端的两条完整横线可以共同证明端点。
    fn physical(&self, t: &Text, d: &mut Diagnostic) -> HashSet<usize> {
        let mut verified = HashSet::new();
        if !self.e.lines {
            return verified;
        }
        let mut rows = Vec::new();
        let (l, r) = (&self.x[0], &self.x[self.cols]);
        for (i, p) in self.y.windows(2).enumerate() {
            let (a, b) = (p[0].coordinate, p[1].coordinate);
            let top = p[0].cover(l.coordinate, r.coordinate);
            let bottom = p[1].cover(l.coordinate, r.coordinate);
            let ends = top.min(bottom);
            let mut left = l.cover(a, b);
            let mut right = r.cover(a, b);
            if l.coordinate <= 2. * self.e.snap {
                left = left.max(ends)
            }
            if self.e.size[0] - r.coordinate <= 2. * self.e.snap {
                right = right.max(ends)
            }
            let crossing = t.glyphs.iter().any(|g| {
                g.bbox[1] < b && g.bbox[3] > a && !(a..=b).contains(&geo::center(g.bbox)[1])
            });
            let ratio = ((b - a) / self.e.narrow.max(0.1)).min(1.);
            let reliability = if crossing {
                0.
            } else {
                ends.min(left).min(right).min(ratio)
            };
            if reliability >= COVER {
                verified.insert(i);
            }
            if d.is_some() {
                rows.push(json!({"row":i,"reliability":reliability,"verified":reliability>=COVER,"top":top,"bottom":bottom,"left":left,"right":right,"height_ratio":ratio,"glyph_crossing":crossing}))
            }
        }
        record!(d, "physical_rows", rows);
        verified
    }
    /// 用已验证的空行补足文字证据，计算行列稳定度和实际空白行。
    pub fn stability(&self, t: &Text, d: &mut Diagnostic) -> (f64, f64, HashSet<usize>, String) {
        let physical = self.physical(t, d);
        let rows = t
            .rows
            .iter()
            .filter_map(|r| locate(&self.y, geo::center(r.bbox)[1]))
            .collect::<HashSet<_>>();
        let cols = t
            .rows
            .iter()
            .flat_map(|r| self.columns(r))
            .collect::<HashSet<_>>();
        let blank = (0..self.rows)
            .filter(|i| physical.contains(i) && !rows.contains(i))
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let r = rows.union(&physical).count() as f64 / self.rows.min(t.rows.len().max(1)) as f64;
        let c = cols.len() as f64
            / self
                .cols
                .min(t.rows.iter().map(|r| r.tokens.len()).max().unwrap_or(1)) as f64;
        (r.min(1.), c.min(1.), physical, blank)
    }
}
