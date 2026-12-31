//! PDF 原生分析和区域证据。页面读入只由 docvortex-pdf 持有原生对象，分析中使用独立记录。
#![forbid(unsafe_code)]
use docvortex_common::unicode as ucd;
use docvortex_pdf::{Box4, Char, PdfPageTextGeometry, Size};
use docvortex_schema::{Result, invalid};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
/// 为固定文本规则各保留一个惰性正则，避免每页反复编译。
macro_rules! re {
    ($pattern:literal) => {{
        static RULE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).unwrap());
        &*RULE
    }};
}
mod assembly;
mod code;
mod spacing;
pub use spacing::{
    is_generated_cjk_space, is_ligature_expansion_space, join_tight_text, needs_tight_space,
};
mod scripts;
use docvortex_core::geometry as geo;
use regex::Regex;
pub use scripts::{ScriptRole, classify_char_script_roles};
use std::sync::LazyLock;
mod lines;
pub use lines::{Item, merge_text_line_clusters};
mod inline;
#[cfg(feature = "validation")]
pub mod validation;
pub use inline::*;
pub mod table;
pub use table::{
    PdfTablePage, PdfTableRecoveryError, PdfTableResult, TablePageOptions, diagnose_table_region,
    prepare_table_page, project_native_table_text, project_table_text, recover_table_region,
};

pub mod tagged;

mod annotations;

mod source;
use docvortex_core::median;
/// 返回原始 PDFium 序号，没发生合并的字形只占用自身。
fn char_ids(c: &Char) -> &[usize] {
    if c.source_indices.is_empty() {
        std::slice::from_ref(&c.char_idx)
    } else {
        &c.source_indices
    }
}
/// 文献标题允许汉字间留白、括号和末尾中英文冒号。
fn reference_heading(text: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:references|bibliography|参考文献(?:[（(]references[）)])?)$").unwrap()
    });
    let compact = text
        .chars()
        .filter(|&c| !ucd::is_space(c))
        .collect::<String>();
    RE.is_match(
        compact
            .trim_end_matches([':', '：'])
            .trim_matches(['[', ']', '［', '］', '【', '】', '(', ')', '（', '）']),
    )
}
mod graphics;
use docvortex_pdf::{Orientation, PdfDrawingLine, PdfPathInfo};
use source::Source;
/// 根据较大间隙计算最短欧氏距离，框相接或交叠时取零。
fn distance(a: Box4, b: Box4) -> f64 {
    (a[0] - b[2])
        .max(b[0] - a[2])
        .max(0.)
        .hypot((a[1] - b[3]).max(b[1] - a[3]).max(0.))
}
/// 四周同时外扩，负数用于向内收缩。
fn expand([x, y, r, b]: Box4, d: f64) -> Box4 {
    [x - d, y - d, r + d, b + d]
}
/// 与原页视觉阅读顺序一致的包围框排序。
fn by_position(a: &Box4, b: &Box4) -> std::cmp::Ordering {
    [a[1], a[0], a[3], a[2]]
        .partial_cmp(&[b[1], b[0], b[3], b[2]])
        .unwrap_or(std::cmp::Ordering::Equal)
}
/// 仅在输入非空时计算并集。
fn union(boxes: impl IntoIterator<Item = Box4>) -> Option<Box4> {
    boxes.into_iter().reduce(geo::union_pair)
}
mod regions;
/// 普通样本先取整数尾数的精确和，不同数量级跨度超出 i128 时使用有理数累加。
fn exact_mean(values: &[f64]) -> f64 {
    use num_bigint::BigInt;
    use num_rational::BigRational;
    use num_traits::ToPrimitive;
    match values {
        [] => return 0.,
        [one] => return *one,
        _ => (),
    }
    if values.iter().all(|v| *v == values[0]) {
        return values[0];
    }
    let n = BigInt::from(values.len());
    let ratio = if let Some((total, power)) = docvortex_core::exact_mean::exact_sum_parts(values) {
        let x = BigInt::from(total);
        if power >= 0 {
            BigRational::new_raw(x << power as usize, n)
        } else {
            BigRational::new_raw(x, n << (-power) as usize)
        }
    } else {
        values
            .iter()
            .filter_map(|&v| BigRational::from_float(v))
            .sum::<BigRational>()
            / n
    };
    ratio.to_f64().unwrap_or(0.)
}
/// 先精确累加再除以样本数，用于按几何中心聚合视觉行。
fn fmean(values: &[f64]) -> f64 {
    if values.len() <= 1 {
        return values.first().copied().unwrap_or(0.);
    }
    if let Some((n, e)) = docvortex_core::exact_mean::exact_sum_parts(values)
        && (-1022..=1023).contains(&e)
    {
        return (n as f64 * 2f64.powi(e)) / values.len() as f64;
    }
    exact_mean(values)
}
/// 以精确十进制有效位执行偶数舍入，保留负零和进位边界。
fn round(value: f64, digits: usize) -> f64 {
    format!("{value:.digits$}").parse().unwrap_or(value)
}
mod geometry;
mod repair;
pub use repair::{UnicodeErrorLineCandidate, UnicodeErrorLineRepairer};
mod forms;
mod layout;
mod margins;
mod roles;

mod formula;
mod index;
mod page;
mod title;

/// 正文装配时分开保存块属性与真实来源行，避免将内部字形重复序列化到输出协议。
#[derive(Clone, Debug)]
pub(crate) struct Assembled {
    pub value: serde_json::Value,
    pub members: Vec<Item>,
}
/// 归一化页面单位框，按千分位偶数舍入，窄线和页边标志至少保留一个刻度。
fn unit(b: Box4, size: Size) -> Box4 {
    let mut ticks: Box4 = std::array::from_fn(|i| {
        (b[i] / size[i % 2] * 1000.)
            .round_ties_even()
            .clamp(0., 1000.)
    });
    for i in 0..2 {
        if ticks[i + 2] <= ticks[i] {
            if ticks[i] < 1000. {
                ticks[i + 2] = ticks[i] + 1.
            } else {
                ticks[i] = (ticks[i + 2] - 1.).max(0.)
            }
        }
    }
    ticks.map(|v| v / 1000.)
}
mod diagnostics;
mod model;
pub use model::{NativePrediction, PdfModel, PdfPredictOptions, predict_prepared};
mod risk;
pub use risk::{PageLayoutAssessment, assess_layout_page, extract_layout_risk};
