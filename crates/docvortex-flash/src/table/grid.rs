//! 以矩形分区为候选建立原子格归属，统一处理网格合法性、文字完整性和阅读顺序。
use super::*;
use std::fmt::Write;
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Spec {
    pub row: usize,
    pub col: usize,
    pub rowspan: usize,
    pub colspan: usize,
    pub bbox: Box4,
}
impl Spec {
    /// 建立指定网格位置和跨度的物理矩形。
    pub fn new(row: usize, col: usize, rowspan: usize, colspan: usize, bbox: Box4) -> Self {
        Self {
            row,
            col,
            rowspan,
            colspan,
            bbox,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Cell {
    pub row: usize,
    pub col: usize,
    pub rowspan: usize,
    pub colspan: usize,
    pub bbox: Box4,
    pub content: String,
    pub source_char_indices: Vec<usize>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Candidate {
    pub source: String,
    pub rows: usize,
    pub cols: usize,
    pub cells: Vec<Cell>,
    pub score: f64,
    pub text_capture: f64,
    pub structure_support: f64,
    pub row_stability: f64,
    pub column_stability: f64,
    pub order_consistency: f64,
    pub issues: Vec<String>,
}
#[derive(Default, Debug, Clone, Deserialize)]
pub(crate) struct Grid {
    pub source: String,
    pub rows: usize,
    pub cols: usize,
    pub specs: Vec<Spec>,
    pub structure_support: f64,
    pub row_stability: f64,
    pub column_stability: f64,
    pub issues: Vec<String>,
    pub allow_single_row: bool,
    pub allow_single_column: bool,
    pub require_atomic_tokens: bool,
    pub align_rowspans: bool,
    pub use_grid_index: bool,
}
#[derive(Default, Clone, Debug)]
pub(super) struct Diagnostic {
    pub gate: Option<&'static str>,
    pub split: Option<usize>,
    pub ambiguity: Option<f64>,
}
/// 以补偿求和计算相同轨道上多个边界的平均数，减少深表累计误差。
pub(crate) fn sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let (mut total, mut error) = (0_f64, 0.);
    for v in values {
        let next = total + v;
        error += if total.abs() >= v.abs() {
            (total - next) + v
        } else {
            (v - next) + total
        };
        total = next
    }
    total + error
}
/// 只有每个交界都实际出现且严格递增的表格才能使用快速落格。
fn tracks(values: Vec<Vec<f64>>) -> Option<Vec<f64>> {
    if values.iter().any(Vec::is_empty) {
        return None;
    }
    let v = values
        .into_iter()
        .map(|x| sum(x.iter().copied()) / x.len() as f64)
        .collect::<Vec<_>>();
    v.windows(2).all(|p| p[0] < p[1]).then_some(v)
}
/// 完整分区的每个原子位置恰好有一个上层单元。
fn owners(grid: &Grid) -> Option<Vec<Vec<usize>>> {
    let (rows, cols) = (grid.rows, grid.cols);
    if rows < if grid.allow_single_row { 1 } else { 2 }
        || cols < if grid.allow_single_column { 1 } else { 2 }
        || rows == 1 && cols == 1
        || grid.specs.is_empty()
    {
        return None;
    }
    if rows.checked_mul(cols)?
        != grid.specs.iter().try_fold(0usize, |n, s| {
            n.checked_add(s.rowspan.checked_mul(s.colspan)?)
        })?
    {
        return None;
    }
    let mut out = vec![vec![usize::MAX; cols]; rows];
    for (i, s) in grid.specs.iter().enumerate() {
        if s.rowspan == 0
            || s.colspan == 0
            || s.row.checked_add(s.rowspan)? > rows
            || s.col.checked_add(s.colspan)? > cols
            || !geo::nonempty(s.bbox)
        {
            return None;
        }
        for row in &mut out[s.row..s.row + s.rowspan] {
            for v in &mut row[s.col..s.col + s.colspan] {
                if *v != usize::MAX {
                    return None;
                }
                *v = i
            }
        }
    }
    Some(out)
}
/// 轨道缺失时由计算内核逐格比较，不从缺失坐标猜测边界。
fn index(grid: &Grid, owners: Vec<Vec<usize>>) -> Option<kernel::GridIndex> {
    if !grid.use_grid_index {
        return None;
    }
    let mut xs = vec![vec![]; grid.cols + 1];
    let mut ys = vec![vec![]; grid.rows + 1];
    for s in &grid.specs {
        xs[s.col].push(s.bbox[0]);
        xs[s.col + s.colspan].push(s.bbox[2]);
        ys[s.row].push(s.bbox[1]);
        ys[s.row + s.rowspan].push(s.bbox[3]);
    }
    Some((tracks(xs)?, tracks(ys)?, owners))
}
/// 检查同一视觉行相邻原字的逻辑格序；跨行单元按共同覆盖行比较。
fn order(text: &Text, grid: &Grid, map: &HashMap<usize, (usize, &Glyph)>) -> f64 {
    let mut count = 0;
    let mut correct = 0;
    for row in &text.rows {
        let mut members = row
            .glyph_ids
            .iter()
            .filter_map(|i| map.get(i))
            .collect::<Vec<_>>();
        members.sort_by(|a, b| {
            a.1.bbox[0]
                .total_cmp(&b.1.bbox[0])
                .then_with(|| a.1.glyph_id.cmp(&b.1.glyph_id))
        });
        let aligned = if grid.align_rowspans {
            members.iter().map(|m| grid.specs[m.0].row).max()
        } else {
            None
        };
        let mut prev = None;
        for &(idx, _) in members {
            let s = grid.specs[idx];
            let pos = (aligned.unwrap_or(s.row), s.col);
            if pos.0 >= s.row + s.rowspan {
                return 0.;
            }
            if let Some(p) = prev {
                count += 1;
                correct += usize::from(pos >= p)
            }
            prev = Some(pos)
        }
    }
    if count == 0 {
        1.
    } else {
        correct as f64 / count as f64
    }
}
/// 同一词元的已分配字形落到多个单元时，记录一次拆分。
fn splits(text: &Text, map: &HashMap<usize, (usize, &Glyph)>) -> usize {
    text.rows
        .iter()
        .flat_map(|r| &r.tokens)
        .filter(|t| {
            let mut ids = t.glyph_ids.iter().filter_map(|i| map.get(i).map(|v| v.0));
            ids.next().is_some_and(|first| ids.any(|i| i != first))
        })
        .count()
}
/// 占位空格无来源，实体文字保留物理字形编号用于脚标物化。
pub(super) fn cell(spec: &Spec, g: &[&Glyph], h: f64) -> Option<Cell> {
    let parts = cell::parts(g, h, Some(spec.bbox))?;
    Some(Cell {
        row: spec.row,
        col: spec.col,
        rowspan: spec.rowspan,
        colspan: spec.colspan,
        bbox: spec.bbox,
        content: parts.iter().map(|x| x.0.as_str()).collect(),
        source_char_indices: parts.into_iter().filter_map(|x| x.1).collect(),
    })
}
impl Grid {
    /// 建立满置信度的初始规格，具体来源覆盖支持率和允许的拓扑。
    pub fn new(source: &str, rows: usize, cols: usize, specs: Vec<Spec>) -> Self {
        Self {
            source: source.to_owned(),
            rows,
            cols,
            specs,
            structure_support: 1.,
            row_stability: 1.,
            column_stability: 1.,
            ..Default::default()
        }
    }
    /// 统一候选入口，调用者不需要额外诊断时只返回候选。
    pub fn build(&self, text: &Text) -> Option<Candidate> {
        self.evaluate(text, &mut Diagnostic::default())
    }
    /// 逐层校验结构、字符归属、原子词和单元方向，置信度取最弱的一项。
    pub(super) fn evaluate(&self, text: &Text, diag: &mut Diagnostic) -> Option<Candidate> {
        diag.gate = Some("grid_specs");
        let index = index(self, owners(self)?);
        let assigned = kernel::assign_cells(
            text.glyphs.iter().map(|g| g.bbox).collect(),
            self.specs.iter().map(|s| s.bbox).collect(),
            index,
        )?;
        let mut by_cell = vec![vec![]; self.specs.len()];
        let mut map = HashMap::new();
        let mut ambiguous = 0;
        for (g, (i, unclear)) in text.glyphs.iter().zip(assigned) {
            let Some(i) = i else { continue };
            by_cell[i].push(g);
            map.insert(g.glyph_id, (i, g));
            ambiguous += usize::from(unclear);
        }
        let n = text.glyphs.len().max(1) as f64;
        let text_capture = map.len() as f64 / n;
        let ambiguity = ambiguous as f64 / n;
        let split = splits(text, &map);
        diag.split = Some(split);
        diag.ambiguity = Some(ambiguity);
        if text_capture < 0.98 || ambiguity > 0.02 {
            diag.gate = Some("text_assignment");
            return None;
        }
        if self.require_atomic_tokens && split != 0 {
            diag.gate = Some("token_split");
            return None;
        }
        diag.gate = Some("cell_writing_direction");
        let cells = self
            .specs
            .iter()
            .zip(&by_cell)
            .map(|(s, g)| cell(s, g, text.median_glyph_height))
            .collect::<Option<Vec<_>>>()?;
        let order_consistency = order(text, self, &map);
        let structure_support = self.structure_support.clamp(0., 1.);
        let row_stability = self.row_stability.clamp(0., 1.);
        let column_stability = self.column_stability.clamp(0., 1.);
        let score = text_capture
            .min(structure_support)
            .min(row_stability)
            .min(column_stability)
            .min(order_consistency);
        diag.gate = None;
        Some(Candidate {
            source: self.source.clone(),
            rows: self.rows,
            cols: self.cols,
            cells,
            score,
            text_capture,
            structure_support,
            row_stability,
            column_stability,
            order_consistency,
            issues: self.issues.clone(),
        })
    }
}
/// 物理结构必须完整、无歧义并覆盖每个来源一次，才可替代原候选。
pub(super) fn full(
    specs: Vec<Spec>,
    text: &Text,
    evidence: &str,
    allow_header_split: bool,
) -> Option<Candidate> {
    let rows = specs.iter().map(|s| s.row + s.rowspan).max()?;
    let cols = specs.iter().map(|s| s.col + s.colspan).max()?;
    let mut grid = Grid::new("sparse_multiline", rows, cols, specs);
    grid.issues.push(format!("evidence={evidence}"));
    grid.align_rowspans = true;
    grid.require_atomic_tokens = !allow_header_split;
    grid.use_grid_index = true;
    let mut diag = Diagnostic::default();
    let c = grid.evaluate(text, &mut diag)?;
    if c.text_capture < 1. || c.order_consistency < 1. || diag.ambiguity != Some(0.) {
        return None;
    }
    let mut ids = HashSet::new();
    for id in c.cells.iter().flat_map(|x| &x.source_char_indices) {
        if !ids.insert(*id) {
            return None;
        }
    }
    (ids.len() == text.glyphs.len()).then_some(c)
}
/// 输出包含空行的完整 HTML 表格，先写跨行再写跨列，单元回调负责内容转义。
pub(super) fn html(rows: usize, cells: &[Cell], mut render: impl FnMut(&Cell) -> String) -> String {
    let mut by_row = vec![vec![]; rows];
    for c in cells {
        if c.row < rows {
            by_row[c.row].push(c)
        }
    }
    let mut out = String::from("<table><tbody>");
    for row in &mut by_row {
        out.push_str("<tr>");
        row.sort_by_key(|c| c.col);
        for c in row.iter() {
            out.push_str("<td");
            if c.rowspan > 1 {
                write!(out, " rowspan=\"{}\"", c.rowspan).unwrap()
            }
            if c.colspan > 1 {
                write!(out, " colspan=\"{}\"", c.colspan).unwrap()
            }
            out.push('>');
            out.push_str(&render(c));
            out.push_str("</td>");
        }
        out.push_str("</tr>")
    }
    out.push_str("</tbody></table>");
    out
}
