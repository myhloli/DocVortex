//! 供 Word、电子书与 PDF 共用的公式入口。先做来源检查，只有通过诊断的语法树才能进入目标写入器。
pub use docvortex_common::content::tex::split_formula_tag;
use docvortex_common::content::tex::{Token, arguments, display_source, outer_environment, tokens};
use mathema::{Config, ConvertResult, MathmlOptions, OmmlOptions, SvgOptions, ast::DisplayStyle};
use regex::Regex;
use std::{borrow::Cow, sync::LazyLock};
mod layout;
pub(crate) use layout::column_spacing;
mod office;
mod presentation;
mod vocabulary;
pub const MAX_FORMULA_CHARACTERS: usize = 20_000;
const UNKNOWN: &str = "MathML 中仍有未转换的 LaTeX 命令";
type FormulaResult<T> = Result<T, String>;

/// 含有用户定义时在解析之前中止转换，交由上层按基线顺序选择图片或原文。
pub fn mathml_source(source: &str) -> FormulaResult<Cow<'_, str>> {
    static DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\(?:newcommand|def|DeclareMathOperator|newenvironment)(?:[^A-Za-z]|$)")
            .unwrap()
    });
    if DEFINITION.is_match(source) {
        return Err("公式含用户定义".into());
    }
    display_source(source, false).map_err(str::to_owned)
}
/// Word 的无分隔线二项式在原版以两行矩阵表达，保留内部的嵌套分组。
fn word_fractions(source: &str, depth: usize) -> FormulaResult<Cow<'_, str>> {
    if !source.contains(r"\genfrac") {
        return Ok(Cow::Borrowed(source));
    }
    if depth > 96 {
        return Err("公式嵌套过深".into());
    }
    let mut out = String::new();
    let mut end = 0;
    for (kind, r) in tokens(source) {
        if r.start < end
            || !matches!(kind, Token::CommandName(_))
            || &source[r.clone()] != r"\genfrac"
        {
            continue;
        }
        let Some([l, right, bar, style, num, den]) = arguments(source, r.end) else {
            return Err(UNKNOWN.into());
        };
        if !source[l].trim().is_empty()
            || !source[right].trim().is_empty()
            || source[bar].trim() != "0pt"
            || !source[style].trim().is_empty()
        {
            return Err(UNKNOWN.into());
        }
        out.push_str(&source[end..r.start]);
        end = den.end + 1;
        let numerator = word_fractions(&source[num], depth + 1)?;
        let denominator = word_fractions(&source[den], depth + 1)?;
        out.push_str(&format!(
            r"\begin{{matrix}}{{{numerator}}}\\{{{denominator}}}\end{{matrix}}"
        ));
    }
    if end == 0 {
        return Ok(Cow::Borrowed(source));
    }
    out.push_str(&source[end..]);
    Ok(Cow::Owned(out))
}
/// 对各输出共用的代数结构做有界解析，禁止把带有未识别命令的错误节点写入文档。
fn formula(latex: &str, display: bool) -> FormulaResult<(ConvertResult, String)> {
    let source = mathml_source(latex)?;
    if vocabulary::unresolved(&source)
        || source.trim().is_empty()
        || source.contains(r"\label")
        || source
            .chars()
            .any(|c| c < ' ' && !matches!(c, '\r' | '\t' | '\n'))
    {
        return Err(UNKNOWN.into());
    }
    if source.contains(r"\genfrac")
        && tokens(&source)
            .any(|(t, r)| matches!(t, Token::CommandName(_)) && &source[r] == r"\genfrac")
    {
        return Err(UNKNOWN.into());
    }
    if source.contains(r"\notag")
        && !outer_environment(&source).is_some_and(|(env, _)| {
            matches!(
                env,
                "align"
                    | "align*"
                    | "aligned"
                    | "array"
                    | "matrix"
                    | "pmatrix"
                    | "bmatrix"
                    | "cases"
            )
        })
    {
        return Err(UNKNOWN.into());
    }
    let cfg = Config::default().with_display(if display {
        DisplayStyle::Block
    } else {
        DisplayStyle::Inline
    });
    let normalized = layout::layout(&source);
    let source = layout::symbols(&normalized);
    let expr = mathema::from_latex_with(&source, &cfg).map_err(|e| e.to_string())?;
    let xml = expr
        .to_mathml_with_options(&MathmlOptions::standard())
        .map_err(|e| e.to_string())?;
    if xml.contains("<merror")
        || xml.contains('\\')
        || expr
            .diagnostics()
            .iter()
            .any(|d| d.message.starts_with("undefined control sequence "))
    {
        return Err(UNKNOWN.into());
    }
    Ok((expr, xml))
}
/// EPUB 使用标准 Presentation MathML，省去转换器私有元数据。
pub fn mathml(latex: &str, display: bool) -> FormulaResult<String> {
    if vocabulary::invalid_alignment(latex) {
        return Err(UNKNOWN.into());
    }
    let input = vocabulary::styled_letters(latex);
    let xml = mathml_for_layout(&input, display)?;
    // EPUB 读端按独立操作符解释上方修饰，使用非组合码位，避免复制后粘到前一字符。
    Ok(xml
        .replace(
            r#"<mo stretchy="false">̃</mo>"#,
            r#"<mo stretchy="false">~</mo>"#,
        )
        .replace(r#"<mo stretchy="false">̂</mo>"#, "<mo>^</mo>")
        .replace("<mo>‾</mo>", r#"<mo accent="true">―</mo>"#))
}
/// PDF 数学布局保留原始字体样式，允许分行，按 STIX 度量计算字形。
pub(crate) fn mathml_for_layout(latex: &str, display: bool) -> FormulaResult<String> {
    let source = presentation::empty_scripts(latex);
    let xml = match formula(&source, display) {
        Ok((_, xml)) => presentation::presentation(xml, latex, display)?,
        Err(error) => return layout::incomplete_fraction(latex, display).map_err(|_| error),
    };
    let xml = xml
        .replace(
            r#"<mo stretchy="false">⃗</mo>"#,
            r#"<mo stretchy="true">→</mo>"#,
        )
        .replace(
            r#"<mo stretchy="false">‾</mo>"#,
            r#"<mo stretchy="true">¯</mo>"#,
        );
    Ok(if latex.contains(r"\sim") && !latex.contains('∼') {
        xml.replace(">∼<", ">~<")
    } else {
        xml
    })
}
/// 写入原生 Office Math，消除没有底数的上下标占位框并保持独立公式段标记。
pub fn omml(latex: &str, display: bool) -> FormulaResult<String> {
    static EMPTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[_^]\s*\{\s*\}").unwrap());
    if vocabulary::invalid_alignment(latex) {
        return Err(UNKNOWN.into());
    }
    let normalized = word_fractions(latex, 0)?;
    let normalized = EMPTY.replace_all(&normalized, "");
    let (expr, _) = formula(&normalized, display)?;
    let mut opts = OmmlOptions::default();
    if display {
        opts = opts.with_display_block(None)
    }
    let (mut xml, _) = expr
        .to_omml_with_options(&opts)
        .map_err(|e| e.to_string())?;
    if xml.contains("<m:acc>") {
        for (from, to) in [("⃗", "→"), ("̄", "¯")] {
            let head = format!(r#"<m:acc><m:accPr><m:chr m:val="{from}"/></m:accPr>"#);
            let converted = format!(
                r#"<m:groupChr><m:groupChrPr><m:chr m:val="{to}"/><m:pos m:val="top"/></m:groupChrPr>"#
            );
            if xml.contains(&head) {
                let doc = roxmltree::Document::parse(&xml).map_err(|e| e.to_string())?;
                let mut ranges = doc
                    .descendants()
                    .filter(|n| n.tag_name().name() == "acc" && xml[n.range()].starts_with(&head))
                    .flat_map(|n| {
                        let r = n.range();
                        [
                            (r.start..r.start + head.len(), converted.as_str()),
                            (r.end - "</m:acc>".len()..r.end, "</m:groupChr>"),
                        ]
                    })
                    .collect::<Vec<_>>();
                ranges.sort_unstable_by_key(|(r, _)| r.start);
                for (r, new) in ranges.into_iter().rev() {
                    xml.replace_range(r, new)
                }
            }
        }
    }
    xml = xml
        .replace("<m:sub></m:sub>", "<m:sub/>")
        .replace("<m:sup></m:sup>", "<m:sup/>");
    if xml.contains("<m:e></m:e>") {
        for name in ["sSup", "sSub", "sSubSup"] {
            xml = xml.replace(
                &format!("<m:{name}><m:e></m:e>"),
                &format!("<m:{name}><m:e><m:r><m:t>\u{200b}</m:t></m:r></m:e>"),
            );
        }
    }
    let xml = office::explicit(xml, latex)?;
    Ok(if latex.contains(r"\sim") && !latex.contains('∼') {
        xml.replace(">∼<", ">~<")
    } else {
        xml
    })
}
/// 获取带内嵌轮廓、不依赖浏览器字体的公式 SVG。来源信息不随图形保存。
pub fn vector(latex: &str, inline: bool, size: f64, color: &str) -> FormulaResult<String> {
    if latex.trim().is_empty() {
        return Err("formula must contain non-blank LaTeX".into());
    }
    if !size.is_finite() || size <= 0.0 {
        return Err("font_size must be a positive number".into());
    }
    if latex.chars().count() > MAX_FORMULA_CHARACTERS {
        return Err(format!(
            "formula exceeds max_formula_characters={MAX_FORMULA_CHARACTERS}"
        ));
    }
    let (expr, _) = formula(latex, !inline)?;
    vector_from_expression(&expr, inline, size, color)
}
/// 让通用引擎重排已编号的分页片段，不在分页后再次生成行号。
pub(crate) fn vector_from_mathml(xml: &str, size: f64) -> FormulaResult<String> {
    let expr = mathema::from_mathml(xml).map_err(|e| e.to_string())?;
    vector_from_expression(&expr, false, size, "#1f2937")
}
/// 正文与分页片段共享相同的 SVG 转轮廓和复杂度限制。
fn vector_from_expression(
    expr: &ConvertResult,
    inline: bool,
    size: f64,
    color: &str,
) -> FormulaResult<String> {
    let mut opts = SvgOptions::default().with_source_metadata(false);
    opts.render = opts
        .render
        .with_font_size_px(size)
        .with_display_mode(!inline)
        .with_fg_color(color);
    let (svg, _) = expr
        .to_svg_with_svg_options_and_diagnostics(&opts)
        .map_err(|e| e.to_string())?;
    let svg = outline::vectors(svg)?;
    let doc = roxmltree::Document::parse(&svg).map_err(|e| e.to_string())?;
    if doc
        .descendants()
        .filter(|n| n.is_element())
        .take(20_001)
        .count()
        > 20_000
        || doc
            .descendants()
            .filter_map(|n| n.attribute("d"))
            .map(str::len)
            .sum::<usize>()
            > 20_000_000
    {
        return Err("formula SVG exceeds limits".into());
    }
    Ok(svg)
}
mod outline;
#[cfg(test)]
mod tests;
