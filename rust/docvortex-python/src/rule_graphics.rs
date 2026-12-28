//! 图形数值批量绑定，返回布尔标志而不重复物化框坐标。
use pyo3::prelude::*;

/// 普通坐标和整数页框统一由原生几何核完成重叠统计。
#[pyfunction]
pub(super) fn overlap_member_groups(
    py: Python<'_>,
    members: Vec<[f64; 4]>,
    regions: Vec<[f64; 4]>,
    threshold: f64,
) -> Vec<Vec<usize>> {
    py.detach(|| {
        docvortex_core::rule_graphics::overlap_member_groups(&members, &regions, threshold)
    })
}

/// 按批次处理横线对，拒绝无效页框。
#[pyfunction]
pub(super) fn code_rule_windows(
    py: Python<'_>,
    horizontal: Vec<[f64; 4]>,
    vertical: Vec<[f64; 4]>,
    lines: Vec<[f64; 4]>,
    excluded: Vec<[f64; 4]>,
    em: f64,
    page_height: f64,
) -> Option<Vec<docvortex_core::rule_graphics::CodeRuleWindow>> {
    if !em.is_finite()
        || !page_height.is_finite()
        || em <= 0.0
        || page_height <= 0.0
        || horizontal
            .iter()
            .chain(&vertical)
            .chain(&lines)
            .chain(&excluded)
            .flatten()
            .any(|value| !value.is_finite() || value.abs() > 2f64.powi(50))
    {
        return None;
    }
    Some(py.detach(|| {
        docvortex_core::rule_graphics::code_rule_windows(
            &horizontal,
            &vertical,
            &lines,
            &excluded,
            em,
            page_height,
        )
    }))
}

/// 仅物化分量索引，候选数超过旧邻接表上限时仍在原生内核完成稳定扫描。
#[pyfunction]
pub(super) fn detached_formula_component(
    py: Python<'_>,
    boxes: Vec<[f64; 4]>,
    operators: Vec<bool>,
    em: f64,
    available: Vec<usize>,
) -> PyResult<Vec<usize>> {
    if boxes.len() != operators.len() || available.iter().any(|index| *index >= boxes.len()) {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "formula boxes and operator flags must have equal lengths",
        ));
    }
    Ok(py.detach(|| {
        docvortex_core::rule_text::detached_formula_component(&boxes, &operators, em, &available)
    }))
}

/// 一次传入本页所有未缓存复合路径，纯数值计算可释放 GIL。
#[pyfunction]
pub(super) fn compound_baselines(
    py: Python<'_>,
    groups: Vec<Vec<[f64; 4]>>,
    em: f64,
) -> Vec<(bool, bool)> {
    py.detach(|| docvortex_core::rule_graphics::compound_baselines(&groups, em))
}

/// 只借用不可变内容字节，返回原始操作数区间而不创建无关 PDF 对象。
#[pyfunction]
pub(super) fn form_state_events(
    py: Python<'_>,
    data: Vec<u8>,
) -> Option<Vec<docvortex_core::form_events::FormEvent>> {
    py.detach(|| docvortex_core::form_events::form_state_events(&data))
}

/// 数字转换批量完成，资源名称保留原始区间以沿用 pypdf 的解码语义。
#[pyfunction]
pub(super) fn form_state_program(
    py: Python<'_>,
    data: Vec<u8>,
) -> Option<Vec<docvortex_core::form_events::FormProgramEvent>> {
    py.detach(|| docvortex_core::form_events::form_state_program(&data))
}

/// 一次处理数字噪声的全部几何候选，输出稳定的源行索引。
#[pyfunction]
pub(super) fn numeric_noise_candidates(
    py: Python<'_>,
    lines: Vec<docvortex_core::rule_text::NoiseLine>,
    visual: Vec<[f64; 4]>,
) -> Vec<(usize, Vec<usize>)> {
    py.detach(|| docvortex_core::rule_text::numeric_noise_candidates(&lines, &visual))
}

/// 原始数值和几何一次传入，返回通过规则的刻度源索引与实际中位字号。
#[pyfunction]
pub(super) fn raster_axis_groups(
    py: Python<'_>,
    lines: Vec<([f64; 4], f64, f64)>,
) -> Vec<(bool, Vec<usize>, f64)> {
    py.detach(|| docvortex_core::rule_graphics::raster_axis_groups(&lines))
}

/// 只迁移公式的连通扫描，种子选择和业务屏障由 Python 保留。
#[pyfunction]
pub(super) fn grow_formula_component(
    py: Python<'_>,
    lines: Vec<docvortex_core::rule_text::FormulaLine>,
    seed_count: usize,
    tables: Vec<[f64; 4]>,
) -> Vec<usize> {
    py.detach(|| docvortex_core::rule_text::grow_formula_component(&lines, seed_count, &tables))
}

/// 整栏事件一次扫描，只返回需要迁移的行和目标栏，Python 继续持有原始对象。
#[pyfunction]
pub(super) fn short_tail_destinations(
    py: Python<'_>,
    lines: Vec<docvortex_core::rule_text::TailLine>,
    lanes: Vec<(f64, f64)>,
    median: f64,
) -> Vec<(usize, usize)> {
    py.detach(|| docvortex_core::rule_text::short_tail_destinations(&lines, &lanes, median))
}

/// 路径几何一次分组；图体最终成员与文本过滤仍由原有阶段独立计算。
#[pyfunction]
pub(super) fn isolated_path_groups(
    py: Python<'_>,
    boxes: Vec<[f64; 4]>,
    em: f64,
) -> Vec<Vec<usize>> {
    py.detach(|| docvortex_core::rule_graphics::isolated_path_groups(&boxes, em))
}

/// 只使用自有数值做包含计算，不在释放 GIL 时访问 PDFium 或 Python 页面对象。
#[pyfunction]
pub(super) fn overpainted_addresses(
    py: Python<'_>,
    texts: Vec<(usize, usize, [f64; 4])>,
    covers: Vec<(usize, [f64; 4])>,
) -> Vec<usize> {
    py.detach(|| docvortex_core::rule_graphics::overpainted_addresses(&texts, &covers))
}

/// 由同一个数值内核判断全部横线候选与正文冲突，拒绝可能破坏排序的无效几何。
#[pyfunction]
pub(super) fn prose_rule_conflicts(
    py: Python<'_>,
    drafts: Vec<docvortex_core::rule_text::ProseRuleDraft>,
    grids: Vec<[f64; 4]>,
    rules: Vec<([f64; 4], bool)>,
    lines: Vec<docvortex_core::rule_text::ProseRuleLine>,
) -> PyResult<Vec<bool>> {
    if drafts
        .iter()
        .any(|d| !d.0.is_finite() || !d.1.is_finite() || !d.2.is_finite())
        || drafts
            .iter()
            .map(|d| &d.3)
            .chain(grids.iter())
            .chain(rules.iter().map(|r| &r.0))
            .chain(lines.iter().map(|l| &l.0))
            .flatten()
            .any(|v| !v.is_finite())
    {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "invalid prose rule geometry",
        ));
    }
    Ok(py.detach(|| {
        docvortex_core::rule_text::prose_rule_conflicts(&drafts, &grids, &rules, &lines)
    }))
}

/// 不复制源成员地批量检查全部必要几何条件，为后续完整正文判断选择输入。
#[pyfunction]
pub(super) fn prose_rule_eligible(
    py: Python<'_>,
    drafts: Vec<docvortex_core::rule_text::ProseRuleDraft>,
    grids: Vec<[f64; 4]>,
) -> Vec<bool> {
    py.detach(|| docvortex_core::rule_text::prose_rule_eligible(&drafts, &grids))
}

/// 年份表头按原始行次序批量匹配横线。
#[pyfunction]
pub(super) fn year_header_groups(
    py: Python<'_>,
    lines: Vec<[f64; 4]>,
    rules: Vec<[f64; 4]>,
    em: f64,
) -> Vec<Vec<usize>> {
    py.detach(|| docvortex_core::rule_graphics::year_header_groups(&lines, &rules, em))
}
