//! 表格候选仲裁。全过程保留相同候选的身份，便于区分生成、保留与最终采用。
use super::*;
use std::sync::Arc;
mod collapse;
type Pick = Arc<Candidate>;
#[derive(Serialize)]
pub(super) struct Evaluation {
    primitive_count: usize,
    text: Option<Text>,
    generated_candidates: Vec<Pick>,
    candidates: Vec<Pick>,
    selected: Option<Pick>,
    physical_topology_conflict: bool,
    first_rejection_gate: Option<&'static str>,
    text_quality: Vec<Quality>,
    collapse_reason: Option<&'static str>,
}
impl Candidate {
    /// 检查决策所依赖的特定证据。
    fn has(&self, s: &str) -> bool {
        self.issues.iter().any(|v| v == s)
    }
    /// 少线和多行来源要求更高的完整度。
    fn verified(&self) -> bool {
        self.score
            >= if matches!(self.source.as_str(), "sparse_hybrid" | "sparse_multiline") {
                0.98
            } else {
                0.95
            }
    }
    /// 同分时按原来源优先级稳定排序。
    fn priority(&self) -> u8 {
        match self.source.as_str() {
            "vector_grid" => 6,
            "sparse_hybrid" => 5,
            "sparse_grid" => 4,
            "key_value" => 3,
            "text_grid" => 2,
            _ => 1,
        }
    }
    /// 已核实的物理表必须没有不确定内边界。
    fn physical(&self, evidence: &str) -> bool {
        self.source == "vector_grid"
            && self.verified()
            && self.has(evidence)
            && self.has("ambiguous_separator_ratio=0.0000")
    }
    /// 满足物理线框的硬性要求。
    fn line(&self) -> bool {
        self.physical("evidence=line_grid")
    }
    /// 满足物理矩形路径的硬性要求。
    fn rect(&self) -> bool {
        self.physical("evidence=rect_grid")
    }
    /// 金额列比原候选提供更多独立记录或叶子列。
    fn extends(&self, old: &Candidate) -> bool {
        self.rows * 2 >= old.rows * 3 || self.cols > old.cols
    }
    /// 检查金额表头细分是否能补回遗漏列，或者恢复被压成单列的组标题。
    fn header_extends(&self, old: &Candidate) -> bool {
        old.cells.iter().take(old.cols * 2).any(|v| {
            v.colspan >= 3
                && self
                    .cells
                    .iter()
                    .filter(|n| {
                        !n.content.is_empty()
                            && v.bbox[0] <= n.bbox[0]
                            && n.bbox[2] <= v.bbox[2]
                            && n.bbox[1] < v.bbox[3]
                            && v.bbox[1] < n.bbox[3]
                    })
                    .take(2)
                    .count()
                    >= 2
        }) || self.cells.iter().any(|n| {
            n.row < 2
                && n.colspan >= 2
                && !n.content.trim_matches(ucd::is_space).is_empty()
                && old
                    .cells
                    .iter()
                    .any(|v| v.row < 2 && v.colspan == 1 && v.content == n.content)
        })
    }
}
/// 排序高分优先，等分比较来源，保持同源生成顺序。
fn compare(a: &Pick, b: &Pick) -> std::cmp::Ordering {
    a.score
        .total_cmp(&b.score)
        .then_with(|| a.priority().cmp(&b.priority()))
}
/// 物理线框与矩形路径若指向不同的行列合并范围则拒绝。
fn conflict(v: &[Pick]) -> bool {
    v.iter()
        .any(|a| a.line() && v.iter().any(|b| b.rect() && b.topology() != a.topology()))
}
/// 先采用唯一可信的线框候选，否则要求不同拓扑的次优候选至少落后五个百分点。
fn choose<'a>(candidates: impl IntoIterator<Item = &'a Pick>) -> Option<Pick> {
    let accepted = candidates
        .into_iter()
        .filter(|c| c.verified())
        .cloned()
        .collect::<Vec<_>>();
    if accepted.is_empty() || conflict(&accepted) {
        return None;
    }
    let mut lines = accepted.iter().filter(|c| c.line());
    if let Some(c) = lines.next()
        && lines.next().is_none()
    {
        return Some(c.clone());
    }
    let best = accepted.iter().cloned().rev().max_by(compare)?;
    let topology = best.topology();
    (!accepted
        .iter()
        .any(|c| best.score - c.score < 0.05 && c.topology() != topology))
    .then_some(best)
}
/// 先比较全部来源的行列计数，再约束最小列数和已验证的嵌套单元。
fn retain(all: &[Pick], min: usize, nested: &[nested::Evidence]) -> Vec<Pick> {
    let text = all
        .iter()
        .filter(|c| {
            c.source != "vector_grid" && c.row_stability >= 0.8 && c.column_stability >= 0.8
        })
        .collect::<Vec<_>>();
    all.iter()
        .filter(|v| {
            v.cols >= min
                && (v.source != "vector_grid"
                    || v.line()
                    || !text.iter().any(|t| {
                        t.rows * 2 >= v.rows * 3 || t.cols as f64 >= (1.3 * v.cols as f64).ceil()
                    }))
                && nested::preserves(v, nested)
        })
        .cloned()
        .collect()
}
struct LineAttempts<'a> {
    line: &'a Value,
    rect: &'a Value,
    min: usize,
    alias: bool,
    undercount: bool,
}
impl<'a> LineAttempts<'a> {
    /// 即使线框被拒绝，也保留可靠的列数、空行和相邻重线影响信息。
    fn new(v: &'a [Value]) -> Self {
        let get = |s: &str| {
            v.iter()
                .find(|a| a["evidence"] == s)
                .unwrap_or(&Value::Null)
        };
        let (line, rect) = (get("line_grid"), get("rect_grid"));
        let cols = line["grid"]["cols"].as_u64().unwrap_or_default() as usize;
        let min = if line["first_rejection_gate"] == "physical_row_undercount"
            && line["canonical_tracks"]
                .as_array()
                .is_some_and(|a| a.len() == cols + 1)
        {
            cols
        } else {
            0
        };
        let (mut alias, mut undercount) = (false, false);
        for a in
            std::iter::once(line).chain(line["track_hypotheses"].as_array().into_iter().flatten())
        {
            undercount |= a["first_rejection_gate"] == "physical_row_undercount";
            alias |= a["first_rejection_gate"] == "empty_row"
                && a["empty_rows"].as_array().is_some_and(|rows| {
                    a["alias_affected_rows"]
                        .as_array()
                        .is_some_and(|v| rows.iter().any(|r| v.contains(r)))
                });
        }
        Self {
            line,
            rect,
            min,
            alias,
            undercount,
        }
    }
    /// 只有矩形路径完整恢复线框漏算的等列数正文时，才允许消除网格冲突。
    fn conflict(&self, candidates: &[Pick], t: &Text) -> bool {
        let (a, b) = (&self.line["grid"], &self.rect["grid"]);
        let mut rects = candidates.iter().filter(|v| v.rect());
        let Some(r) = rects.next() else { return false };
        if !a.is_object() || !b.is_object() || a == b {
            return false;
        }
        !(rects.next().is_none()
            && self.line["first_rejection_gate"] == "physical_row_undercount"
            && a["cols"] == r.cols
            && a["rows"].as_u64().unwrap_or(0) < r.rows as u64
            && r.rows == t.rows.len()
            && r.text_capture == 1.
            && r.order_consistency == 1.)
    }
}
impl Evaluation {
    /// 保持生成集和保留集中的候选身份一致，后续移除诊断依赖该身份。
    fn add(&mut self, c: Candidate, adopt: bool) {
        let p = Arc::new(c);
        self.generated_candidates.push(p.clone());
        self.candidates.push(p.clone());
        if adopt {
            self.selected = Some(p)
        }
    }
    /// 由已验证的基本候选补充记录行、表头列组和居中数值。
    fn additional(&mut self, r: Region, t: &Text, min: usize, hybrid: bool) {
        if self.physical_topology_conflict {
            return;
        }
        if self
            .selected
            .as_ref()
            .is_none_or(|c| c.source == "vector_grid" && c.rows == 2)
            && let Some(c) = body::build(r, t)
            && c.cols >= min.max(self.selected.as_ref().map_or(0, |v| v.cols))
        {
            self.add(c, true);
        }
        if self
            .selected
            .as_ref()
            .is_none_or(|c| c.source == "sparse_multiline")
            && let Some(c) = column_groups::build(r, t, self.selected.as_deref())
            && c.cols >= min
        {
            self.add(c, true)
        }
        if hybrid
            && self.selected.is_none()
            && min <= 3
            && let Some(c) = numeric::centered(r, t)
        {
            self.add(c, true)
        }
        if hybrid
            && self
                .selected
                .as_ref()
                .is_none_or(|c| c.has("evidence=rule_band"))
            && let Some(c) = row_groups::build(r, t)
            && c.cols >= min
            && self
                .selected
                .as_ref()
                .is_none_or(|v| c.rows < v.rows && c.cols > v.cols)
        {
            self.add(c, true)
        }
    }
    /// 已核实的线框才进一步切分重复记录和无竖线的列。
    fn refine(&mut self, r: Region, t: &Text, nested: bool) {
        if let Some(c) = self.selected.as_ref()
            && (c.line()
                || c.score >= 0.98
                    && (c.has("evidence=rule_band") || c.has("evidence=ruled_interleaved_bands")))
            && let Some(v) = repeat::repeated(r, t, c)
        {
            self.add(v, true)
        }
        if let Some(c) = self.selected.as_ref()
            && c.line()
            && !nested
            && !self.physical_topology_conflict
            && !self.candidates.iter().any(|v| v.rect())
        {
            let next = seams::refine(r, t, c).or_else(|| {
                if c.cols == 1 {
                    body::single(r, t, c)
                } else {
                    None
                }
            });
            if let Some(v) = next.filter(Candidate::verified) {
                self.add(v, true)
            }
        }
    }
    /// 没有可采用候选时返回最早的阻断条件。
    fn rejection(&self, min: usize, nested: bool) -> Option<&'static str> {
        if self.selected.is_some() {
            return None;
        }
        Some(if nested && self.candidates.is_empty() {
            "nested_cell_undercount"
        } else if self.generated_candidates.is_empty() {
            "candidate_generation"
        } else if self.candidates.is_empty() {
            if self.generated_candidates.iter().any(|c| c.cols < min) {
                "physical_column_undercount"
            } else {
                "undercount_guard"
            }
        } else if !self.candidates.iter().any(|c| c.verified()) {
            "verified_threshold"
        } else {
            "topology_conflict"
        })
    }
    /// 最终单元再次测量异常文本，并拦截被压扁成同一格的多条记录。
    fn check(&mut self, t: &Text) -> Result<()> {
        let Some(c) = self.selected.as_ref() else {
            return Ok(());
        };
        let q = Quality::measure(c.cells.iter().map(|v| v.content.as_str()), "output");
        if q.rejected() {
            self.selected = None;
            self.first_rejection_gate = Some("text_quality")
        } else if let Some(reason) = collapse::reason(c, t)? {
            self.selected = None;
            self.collapse_reason = Some(reason);
            self.first_rejection_gate = Some("collapsed_body_rows")
        }
        self.text_quality.push(q);
        Ok(())
    }
}
/// 同一调用内的候选按固定顺序生成和淘汰，后续来源不得突破已确认的物理约束。
fn evaluate_with(r: Region, select: impl FnOnce(&[Pick]) -> Option<Pick>) -> Result<Evaluation> {
    let p = r.prepare();
    let mut ev = Evaluation {
        primitive_count: p.primitive_count,
        text: None,
        generated_candidates: vec![],
        candidates: vec![],
        selected: None,
        physical_topology_conflict: false,
        first_rejection_gate: p.rejection,
        text_quality: p.input_quality.into_iter().collect(),
        collapse_reason: None,
    };
    let Some(original) = p.text else {
        return Ok(ev);
    };
    let nested = nested::find(r, &original);
    let hierarchy = nested::build(r, &original, &nested);
    let mut attempts = vec![];
    let mut all = vector::build(r, &original, Some(&mut attempts))
        .into_iter()
        .map(Arc::new)
        .collect::<Vec<_>>();
    let line = LineAttempts::new(&attempts);
    let min = line.min;
    all.retain(|c| c.cols >= min);
    let aligned = aligned::regroup(&original);
    let amount =
        aligned::build(r, &aligned).filter(|c| c.cols >= min && nested::preserves(c, &nested));
    let before = all.len();
    if let Some(c) = &amount {
        all.retain(|v| !c.extends(v))
    }
    let replaced = all.len() != before;
    ev.physical_topology_conflict = line.conflict(&all, &original);
    let conflict = ev.physical_topology_conflict;
    let vector =
        !conflict && choose(all.iter().filter(|c| nested::preserves(c, &nested))).is_some();
    let enough = original.rows.len() >= 2;
    let allow = enough && !vector && !conflict && !line.alias;
    let mut sparse = vec![];
    if allow {
        sparse.extend(multi::rule_band(r, &original, None).map(Arc::new));
        if !sparse.iter().any(|v| v.cols >= min) {
            sparse.extend(hybrid::build(r, &original, None).into_iter().map(Arc::new))
        }
    }
    let hybrid = choose(sparse.iter().filter(|v| v.cols >= min)).is_some();
    let textual = if enough
        && !vector
        && !hybrid
        && !((all.is_empty() || conflict) && (line.alias || line.undercount))
    {
        text_grid::build(r, &original, None)
    } else {
        vec![]
    };
    all.extend(hierarchy.map(Arc::new));
    all.extend(sparse);
    all.extend(textual.into_iter().map(Arc::new));
    let existing = retain(&all, min, &nested);
    if enough && !conflict && !existing.iter().any(|c| c.verified()) && !line.alias {
        let mut candidates = multi::build(r, &original, None);
        if candidates.is_empty() {
            candidates.extend(ruled::build(r, &original, &mut Value::Null))
        }
        if !candidates.iter().any(|c| c.cols >= min) {
            candidates.extend(numeric::banded(r, &original, &mut Value::Null))
        }
        all.extend(candidates.into_iter().map(Arc::new));
    }
    ev.generated_candidates = all;
    ev.candidates = retain(&ev.generated_candidates, min, &nested);
    if !conflict {
        ev.selected = select(&ev.candidates)
    }
    let mut use_aligned = false;
    if let Some(c) = amount
        && !conflict
        && (replaced
            || existing.is_empty()
            || ev
                .selected
                .as_ref()
                .is_some_and(|old| c.extends(old) || c.header_extends(old)))
    {
        ev.add(c, true);
        use_aligned = true
    }
    if allow
        && let Some(c) = repeat::paired(r, if use_aligned { &aligned } else { &original }, &aligned)
        && c.cols >= min
        && nested::preserves(&c, &nested)
    {
        let adopt = ev
            .selected
            .as_ref()
            .is_none_or(|v| v.cols == c.cols && v.rows < c.rows);
        ev.add(c, adopt);
        use_aligned |= adopt
    }
    let t = if use_aligned { aligned } else { original };
    if nested.is_empty() {
        ev.additional(r, &t, min, allow)
    }
    ev.refine(r, &t, !nested.is_empty());
    ev.first_rejection_gate = ev.rejection(min, !nested.is_empty());
    ev.check(&t)?;
    ev.text = Some(t);
    Ok(ev)
}
#[derive(Serialize)]
pub(crate) struct Native {
    pub html: String,
    pub rows: usize,
    pub cols: usize,
    pub cells: Vec<Cell>,
    pub text: Text,
    pub source: String,
    pub confidence: f64,
    pub diagnostics: Vec<String>,
}
/// 输出未添加行内样式的安全 HTML 与用于二次物化的完整字形、行列及分数。
pub(super) fn materialize(result: Evaluation) -> Option<Native> {
    let p = result.selected?;
    let text = result.text?;
    drop(result.generated_candidates);
    drop(result.candidates);
    let c = Arc::unwrap_or_clone(p);
    let mut diagnostics = vec![
        format!("candidate={}", c.source),
        format!("score={:.4}", c.score),
        format!("text_capture={:.4}", c.text_capture),
        format!("structure_support={:.4}", c.structure_support),
        format!("row_stability={:.4}", c.row_stability),
        format!("column_stability={:.4}", c.column_stability),
        format!("order_consistency={:.4}", c.order_consistency),
    ];
    diagnostics.extend(c.issues);
    let html = grid::html(c.rows, &c.cells, |v| {
        docvortex_common::assets::escape_html(&v.content, false)
    });
    Some(Native {
        html,
        rows: c.rows,
        cols: c.cols,
        cells: c.cells,
        text,
        source: c.source,
        confidence: c.score,
        diagnostics,
    })
}
/// 正常调用直接使用固定的仲裁策略。
pub(super) fn evaluate(r: Region) -> Result<Evaluation> {
    evaluate_with(r, |v| choose(v))
}
/// 验证构建模拟选优后文字重建损坏，原始候选的内容和网格分数不得跟随变化。
#[cfg(feature = "validation")]
pub(super) fn corrupted(r: Region) -> Result<Evaluation> {
    evaluate_with(r, |v| {
        let mut selected = choose(v)?;
        for cell in &mut Arc::make_mut(&mut selected).cells {
            cell.content = "\u{8}\u{fffd}".into()
        }
        Some(selected)
    })
}
/// 诊断只返回评分、网格、跨度和证据，不泄漏单元里的正文。
fn record(c: &Pick) -> Value {
    let spans = c
        .cells
        .iter()
        .filter(|v| v.rowspan > 1 || v.colspan > 1)
        .map(|v| [v.row, v.col, v.rowspan, v.colspan])
        .collect::<Vec<_>>();
    json!({"source":c.source,"rows":c.rows,"cols":c.cols,"tracks":{"x":c.cols+1,"y":c.rows+1},"score":c.score,"verified":c.verified(),
        "score_components":{"text_capture":c.text_capture,"structure_support":c.structure_support,"row_stability":c.row_stability,"column_stability":c.column_stability,"order_consistency":c.order_consistency},
        "span_signature":spans,"issues":c.issues})
}
/// 若候选生成全部失败，选择最有定位价值的具体失败阶段。
fn gate(
    why: Option<&str>,
    text: &[Value],
    hybrid: &[Value],
    vector: &[Value],
    multi: &[Value],
) -> Option<String> {
    let s = why?;
    if s == "candidate_generation" {
        for (prefix, attempts) in [
            ("text", text),
            ("sparse_hybrid", hybrid),
            ("vector", vector),
            ("sparse_multiline", multi),
        ] {
            for a in attempts {
                let Some(reason) = a["first_rejection_gate"].as_str() else {
                    continue;
                };
                if prefix == "text"
                    && !matches!(
                        reason,
                        "dense_row_ambiguity" | "header_requires_rowspan" | "token_split"
                    )
                    || prefix == "vector" && a["evidence"] != "line_grid"
                {
                    continue;
                }
                return Some(format!("{prefix}_{reason}"));
            }
        }
    }
    Some(s.to_owned())
}
/// 独立重跑各来源，显式展示未采用的备选、物理冲突和文字质量。
pub(super) fn diagnose(r: Region, ev: Evaluation) -> Value {
    let (mut vector, mut text, mut hybrid, mut multi) = (vec![], vec![], vec![], vec![]);
    let (mut glyphs, mut rows) = (0, 0);
    if let Some(t) = &ev.text {
        glyphs = t.glyphs.len();
        rows = t.rows.len();
        vector::build(r, t, Some(&mut vector));
        text_grid::build(r, t, Some(&mut text));
        hybrid::build(r, t, Some(&mut hybrid));
        if rows >= 4 {
            let mut d = json!({});
            numeric::banded(r, t, &mut d);
            hybrid.push(d)
        }
        multi::rule_band(r, t, Some(&mut multi));
        multi::build(r, t, Some(&mut multi));
        let mut d = json!({});
        ruled::build(r, t, &mut d);
        multi.push(d);
    }
    let why = gate(ev.first_rejection_gate, &text, &hybrid, &vector, &multi);
    let generated = ev
        .generated_candidates
        .iter()
        .map(record)
        .collect::<Vec<_>>();
    let removed = ev
        .generated_candidates
        .iter()
        .filter(|c| !ev.candidates.iter().any(|v| Arc::ptr_eq(c, v)))
        .map(record)
        .collect::<Vec<_>>();
    let best = ev
        .generated_candidates
        .iter()
        .rev()
        .max_by(|a, b| compare(a, b))
        .map(record);
    let quality=ev.text_quality.iter().map(|q|json!({"stage":q.stage,"text_chars":q.text_chars,"abnormal_chars":q.abnormal_chars,
        "abnormal_ratio":q.abnormal_chars as f64/q.text_chars.max(1) as f64,"rejected":q.rejected()})).collect::<Vec<_>>();
    json!({"primitive_count":ev.primitive_count,"glyph_count":glyphs,"visual_text_rows":rows,"first_rejection_gate":why,
        "collapse_reason":ev.collapse_reason,"text_quality":quality,"line_rect_topology_conflict":ev.physical_topology_conflict||conflict(&ev.candidates),
        "vector_attempts":vector,"sparse_hybrid_attempts":hybrid,"sparse_multiline_attempts":multi,"text_attempts":text,"generated_candidates":generated,
        "removed_by_undercount":removed,"counterfactual_best":best,"adopted":ev.selected.as_ref().map(record)})
}
