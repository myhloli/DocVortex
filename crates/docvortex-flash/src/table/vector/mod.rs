//! 分别从描边和矩形路径恢复表格，完整保存分隔线证据、失败位置和单元归属。
use super::*;
use kernel::Rule;
use rules::Evidence;
use serde_json::json;
use std::collections::BTreeSet;
use tracks::{Track, Tracks};
const H: u8 = 0;
const V: u8 = 1;
const COVER: f64 = 0.8;
type Choice<T> = std::result::Result<T, &'static str>;
type Diagnostic = Option<Value>;
/// 未请求审计信息时，不构造轨道、别名和物理行的临时 JSON。
macro_rules! record {
    ($diag:expr,$field:expr,$value:expr) => {
        if let Some(m) = $diag {
            m[$field] = json!($value);
        }
    };
}
mod bands;
mod rules;
mod tracks;
#[cfg(feature = "validation")]
pub(crate) use tracks::dense_rows;
#[derive(Default)]
struct Topology {
    joins: Vec<(usize, usize)>,
    decisions: Vec<f64>,
    unclear: usize,
    alias: [usize; 2],
    affected: BTreeSet<usize>,
}
impl Topology {
    /// 缺边才连通，相交证据不确定的分界保留并计入歧义比例。
    fn boundary(&mut self, track: &Track, range: &[Track], at: usize, cols: usize, axis: u8) {
        let (a, b) = (range[0].coordinate, range[1].coordinate);
        let c = track.cover(a, b);
        if track.aliases.len() > 1 && c >= COVER && track.strict(a, b) <= 1. - COVER {
            self.alias[axis as usize] += 1;
            self.affected.insert(at / cols);
            if axis == H {
                self.affected.insert(at / cols - 1);
            }
        }
        self.decisions.push(c.max(1. - c));
        if c <= 1. - COVER {
            self.joins.push((at - if axis == V { 1 } else { cols }, at))
        } else if c < COVER {
            self.unclear += 1
        }
    }
}
impl Tracks<'_> {
    /// 遍历每段内部边界，按行优先记录竖边，再按分界顺序记录横边。
    fn topology(&self, d: &mut Diagnostic) -> Choice<(Topology, f64)> {
        let mut topo = Topology::default();
        for (i, p) in self.y.windows(2).enumerate() {
            for j in 1..self.cols {
                topo.boundary(&self.x[j], p, i * self.cols + j, self.cols, V)
            }
        }
        for i in 1..self.rows {
            for (j, p) in self.x.windows(2).enumerate() {
                topo.boundary(&self.y[i], p, i * self.cols + j, self.cols, H)
            }
        }
        let ratio = topo.unclear as f64 / topo.decisions.len().max(1) as f64;
        record!(d, "ambiguous_separator_ratio", ratio);
        record!(d, "alias_separator_recoveries", topo.alias[V as usize]);
        record!(d, "y_alias_separator_recoveries", topo.alias[H as usize]);
        record!(d, "alias_affected_rows", &topo.affected);
        if ratio > 0.05 {
            return Err("ambiguous_separator");
        }
        Ok((topo, ratio))
    }
    /// 连通分量只能是完整矩形，合并后至少有一行和一列仍能证明二维结构。
    fn specs(&self, joins: Vec<(usize, usize)>) -> Choice<Vec<Spec>> {
        let (rows, cols) = (self.rows, self.cols);
        let parents = kernel::grid_parents(rows * cols, joins);
        let parts = kernel::component_specs(parents, rows, cols)
            .1
            .ok_or("nonrectangular_topology")?;
        if cols > 1 && parts.iter().all(|p| p.3 == cols)
            || rows > 1 && parts.iter().all(|p| p.2 == rows)
        {
            return Err("degenerate_grid");
        }
        Ok(parts
            .into_iter()
            .map(|(r, c, rs, cs)| {
                Spec::new(
                    r,
                    c,
                    rs,
                    cs,
                    [
                        self.x[c].coordinate,
                        self.y[r].coordinate,
                        self.x[c + cs].coordinate,
                        self.y[r + rs].coordinate,
                    ],
                )
            })
            .collect())
    }
    /// 同时复核文字完整性、网格稳定度与物理空行，不用高置信度掩盖局部缺失。
    fn candidate(&self, t: &Text, label: &str, d: &mut Diagnostic) -> Choice<Candidate> {
        let (rows, cols) = (self.rows, self.cols);
        let (topo, ratio) = self.topology(d)?;
        let single = self.single(t, d)?;
        let mut support = support_mean(&topo.decisions);
        if let Some((_, confidence)) = single {
            support = confidence
        }
        support = support
            .min(self.e.rules.len() as f64 / (rows + cols) as f64)
            .min(1. - ratio);
        let specs = self.specs(topo.joins)?;
        let mut grid = Grid::new("vector_grid", rows, cols, specs);
        grid.use_grid_index = true;
        grid.allow_single_row = rows == 1;
        grid.allow_single_column = cols == 1;
        grid.structure_support = support;
        let (r, c, physical, blank) = self.stability(t, d);
        grid.row_stability = r;
        grid.column_stability = c;
        let collapsed = |axis: &[Track]| axis.iter().filter(|p| p.aliases.len() > 1).count();
        let max = self
            .x
            .iter()
            .chain(&self.y)
            .map(Track::span)
            .fold(0., f64::max);
        grid.issues = vec![
            format!("evidence={label}"),
            format!("ambiguous_separator_ratio={ratio:.4}"),
            format!("collapsed_x_tracks={}", collapsed(&self.x)),
            format!("collapsed_y_tracks={}", collapsed(&self.y)),
            format!("alias_max_span={max:.4}"),
            format!("alias_separator_recoveries={}", topo.alias[V as usize]),
            format!("y_alias_separator_recoveries={}", topo.alias[H as usize]),
            format!("single_row_line_grid={}", rows == 1),
            format!("single_column_line_grid={}", cols == 1),
        ];
        for (axis, n) in [("row", rows), ("column", cols)] {
            let metrics = single.filter(|_| n == 1);
            for (name, v) in [
                ("reliability", metrics.map(|x| x.0)),
                ("confidence", metrics.map(|x| x.1)),
            ] {
                let v = v.map_or_else(|| "n/a".to_owned(), |f| format!("{f:.4}"));
                grid.issues.push(format!("single_{axis}_{name}={v}"))
            }
        }
        grid.issues.push(format!("physical_blank_rows={blank}"));
        let mut diag = grid::Diagnostic::default();
        let candidate = grid.evaluate(t, &mut diag);
        if let Some(count) = diag.split {
            record!(d, "token_split_count", count);
            record!(d, "ambiguous_glyph_ratio", diag.ambiguity);
        }
        record!(d, "candidate_rejection_gate", diag.gate);
        let candidate = candidate.ok_or(diag.gate.unwrap_or("candidate_hard_gate"))?;
        if candidate.text_capture < 1. || candidate.order_consistency < 1. {
            if rows == 1 {
                return Err("single_row_text_integrity");
            }
            if cols == 1 {
                return Err("single_column_text_integrity");
            }
        }
        let mut filled = vec![false; rows];
        for c in &candidate.cells {
            if !c.content.trim_matches(ucd::is_space).is_empty() {
                filled[c.row..c.row + c.rowspan].fill(true)
            }
        }
        let empty = (0..rows).filter(|i| !filled[*i]).collect::<Vec<_>>();
        record!(d, "empty_rows", &empty);
        if t.rows.len() >= 2
            && empty
                .iter()
                .any(|i| !self.e.lines || topo.affected.contains(i) || !physical.contains(i))
        {
            return Err("empty_row");
        }
        record!(d, "score", candidate.score);
        Ok(candidate)
    }
}
/// 记录拒绝候选的第一处原因，失败的假设不影响其他来源。
fn attempt(
    r: Region,
    e: Option<&Evidence>,
    t: &Text,
    label: &str,
    supported: bool,
    trace: bool,
) -> (Option<Candidate>, Diagnostic) {
    let mut d = trace.then(|| json!({"evidence":label}));
    let result = e.ok_or("raw_fragments").and_then(|e| {
        let pruned = supported.then(|| rules::infer(&e.rules, e.snap, e.size, true));
        let inferred = pruned.as_ref().unwrap_or(&e.inferred);
        // 只给本次线框候选补线，保留其他假设共用的原始证据。
        let mut filled;
        let (e, inferred) = if e.lines
            && let Some(y) = rules::fill_boundary(r, t, inferred, e.snap)
        {
            filled = e.clone();
            filled.inferred = pruned.unwrap_or(filled.inferred);
            let grid = &mut filled.inferred;
            grid.y.insert(grid.y.partition_point(|v| *v < y), y);
            filled
                .rules
                .push((H, y, grid.x[0], grid.x[grid.x.len() - 1]));
            (&filled, &filled.inferred)
        } else {
            (e, inferred)
        };
        Tracks::build(e, t, inferred, supported, &mut d)?.candidate(t, label, &mut d)
    });
    record!(&mut d, "first_rejection_gate", result.as_ref().err());
    (result.ok(), d)
}
/// 原始线框证据不足时，仅再尝试完整覆盖列宽的横线，矩形候选独立计算。
pub(super) fn build(r: Region, t: &Text, mut trace: Option<&mut Vec<Value>>) -> Vec<Candidate> {
    let audit = trace.is_some();
    let lines = rules::prepare(r, t, true);
    let (mut first, mut selected) = attempt(r, lines.as_ref(), t, "line_grid", false, audit);
    let mut hypotheses = selected.iter().cloned().collect::<Vec<_>>();
    if first.as_ref().is_none_or(|c| {
        c.score < 0.95
            || !c
                .issues
                .iter()
                .any(|s| s == "ambiguous_separator_ratio=0.0000")
    }) {
        let (second, extra) = attempt(r, lines.as_ref(), t, "line_grid", true, audit);
        if let Some(v) = extra.as_ref().filter(|v| {
            v["removed_horizontal_tracks"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        }) {
            hypotheses.push(v.clone());
            selected = extra.clone();
        }
        if second
            .as_ref()
            .is_some_and(|c| first.is_none() || c.score >= 0.95)
        {
            first = second;
            selected = extra
        }
    }
    if let (Some(out), Some(mut v)) = (trace.as_deref_mut(), selected) {
        v["track_hypotheses"] = Value::Array(hypotheses);
        out.push(v)
    }
    let rect = rules::prepare(r, t, false);
    let (other, diag) = attempt(r, rect.as_ref(), t, "rect_grid", false, audit);
    if let (Some(out), Some(v)) = (trace, diag) {
        out.push(v)
    }
    first.into_iter().chain(other).collect()
}
