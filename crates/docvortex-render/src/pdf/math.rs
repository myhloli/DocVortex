//! 复用统一数学入口，在 PDF 中以可缩放路径表示字形、分数线、矩阵及编号。
mod stix;
use super::canvas::{Canvas, Pos};
use crate::formula;
use docvortex_common::{
    content::tex::{Token, outer_environment, tokens},
    unicode::repr,
};
use std::{collections::HashMap, fmt::Write, sync::Arc};
use usvg::{FillRule, Group, Node, Paint, tiny_skia_path::PathSegment};

#[derive(Clone, Debug)]
pub(super) struct Vector {
    commands: Arc<str>,
    pub width: f64,
    pub height: f64,
    pub descent: f64,
    axis: f64,
    multiline: bool,
}
impl Vector {
    /// 只有缩放后不足六磅的正文公式才考虑换行。缓存仍然持有自然宽度的完整矢量。
    pub fn wrap_additive(&self, latex: &str, size: f64, width: f64) -> Option<Vec<Self>> {
        if self.multiline || width <= 0. || self.width <= width || size * width >= 6. * self.width {
            return None;
        }
        let xml = explicit_scripts(latex, formula::mathml_for_layout(latex, false).ok()?);
        stix::additive_lines(&xml, size, width)
    }
    /// 每行携带整式生成的编号。仅切分顶层的表格行，无法完整重排时保留原矢量。
    pub fn display_rows(&self, latex: &str, size: f64, height: f64) -> Option<Vec<Self>> {
        if !height.is_finite() || height <= 0. || self.height <= height {
            return None;
        }
        let (env, _) = outer_environment(latex)?;
        // 基线将 gather 展开为带换行符的单组表达式，不产生可分页的表格。
        if !matches!(env, "align" | "align*" | "eqnarray" | "eqnarray*") {
            return None;
        }
        let xml = explicit_scripts(latex, formula::mathml_for_layout(latex, true).ok()?);
        let pages = (self.height / height).ceil() as usize;
        stix::display_parts(&xml, pages)?
            .into_iter()
            .map(|part| {
                stix::typeset(&part, false, size, true).or_else(|| {
                    let svg = formula::vector_from_mathml(&part, size).ok()?;
                    from_svg(&svg, size, true).ok()
                })
            })
            .collect()
    }
    /// 在目标排版位置绘制矢量，不产生位图、字体依赖或可提取的 LaTeX 源码。
    pub fn draw(&self, canvas: &mut Canvas, pos: Pos) {
        canvas.vector(pos, &self.commands)
    }
}
#[derive(Default)]
pub(super) struct FormulaCache {
    data: HashMap<(String, bool, u64), Vector>,
    #[cfg(test)]
    pub failure: Option<&'static str>,
}
impl FormulaCache {
    /// 文档级缓存只保存成功结果，不在测量时覆盖原始尺寸。
    pub fn get(&mut self, latex: &str, inline: bool, size: f64) -> Result<Vector, String> {
        #[cfg(test)]
        if let Some(error) = self.failure {
            return Err(error.into());
        }
        let key = (latex.to_owned(), inline, size.to_bits());
        if let Some(v) = self.data.get(&key) {
            return Ok(v.clone());
        }
        if latex.trim().is_empty() {
            return Err("formula must contain non-blank LaTeX".into());
        }
        if latex.chars().count() > formula::MAX_FORMULA_CHARACTERS {
            return Err(format!(
                "formula exceeds max_formula_characters={}",
                formula::MAX_FORMULA_CHARACTERS
            ));
        }
        let vector = make(latex, inline, size).map_err(|_| {
            let preview = if latex.chars().count() > 200 {
                format!("{}...", latex.chars().take(197).collect::<String>())
            } else {
                latex.to_owned()
            };
            format!("LaTeX formula cannot be rendered: {}", repr(&preview))
        })?;
        if self.data.len() < 512 {
            self.data.insert(key, vector.clone());
        }
        Ok(vector)
    }
}

/// SVG 使用 PDF 顶层翻转后的坐标。每条路径采用已解析的绝对变换，避免重复应用父变换。
fn paint(out: &mut String, p: &Paint, stroke: bool) -> Result<(), String> {
    let Paint::Color(c) = p else {
        return Err("Unsupported formula paint".into());
    };
    writeln!(
        out,
        "{:.6} {:.6} {:.6} {}",
        f64::from(c.red) / 255.,
        f64::from(c.green) / 255.,
        f64::from(c.blue) / 255.,
        if stroke { "RG" } else { "rg" }
    )
    .unwrap();
    Ok(())
}
/// 保留路径的闭合方式、奇偶填充和笔画宽度；二次曲线按数学恒等式升为三次曲线。
fn paths(group: &Group, parent: usvg::Transform, out: &mut String) -> Result<(), String> {
    // usvg 将 use 引用的局部位移和放缩提升到组。只按实际组树累乘，路径的绝对缓存可能已两次包含此引用。
    let m = parent.pre_concat(group.transform());
    for item in group.children() {
        let path = match item {
            Node::Group(g) => {
                paths(g, m, out)?;
                continue;
            }
            Node::Path(p) if p.is_visible() => p,
            Node::Path(_) => continue,
            _ => return Err("Formula must consist of vector paths".into()),
        };

        writeln!(
            out,
            "q {:.9} {:.9} {:.9} {:.9} {:.9} {:.9} cm",
            m.sx, m.ky, m.kx, m.sy, m.tx, m.ty
        )
        .unwrap();
        let even = if let Some(f) = path.fill() {
            paint(out, f.paint(), false)?;
            f.rule() == FillRule::EvenOdd
        } else {
            false
        };
        if let Some(s) = path.stroke() {
            paint(out, s.paint(), true)?;
            writeln!(out, "{:.6} w", s.width().get()).unwrap();
        }
        let mut last = usvg::tiny_skia_path::Point::from_xy(0., 0.);
        let mut first = last;
        for seg in path.data().segments() {
            match seg {
                PathSegment::MoveTo(p) => {
                    first = p;
                    last = p;
                    writeln!(out, "{} {} m", p.x, p.y).unwrap()
                }
                PathSegment::LineTo(p) => {
                    last = p;
                    writeln!(out, "{} {} l", p.x, p.y).unwrap()
                }
                PathSegment::CubicTo(a, b, p) => {
                    last = p;
                    writeln!(out, "{} {} {} {} {} {} c", a.x, a.y, b.x, b.y, p.x, p.y).unwrap()
                }
                PathSegment::QuadTo(q, p) => {
                    let a = usvg::tiny_skia_path::Point::from_xy(
                        (last.x + 2. * q.x) / 3.,
                        (last.y + 2. * q.y) / 3.,
                    );
                    let b = usvg::tiny_skia_path::Point::from_xy(
                        (p.x + 2. * q.x) / 3.,
                        (p.y + 2. * q.y) / 3.,
                    );
                    last = p;
                    writeln!(out, "{} {} {} {} {} {} c", a.x, a.y, b.x, b.y, p.x, p.y).unwrap()
                }
                PathSegment::Close => {
                    last = first;
                    out.push_str("h\n")
                }
            }
        }
        let op = match (path.fill().is_some(), path.stroke().is_some(), even) {
            (true, true, true) => "B*",
            (true, true, false) => "B",
            (false, true, _) => "S",
            (true, false, true) => "f*",
            (true, false, false) => "f",
            _ => "n",
        };
        writeln!(out, "{op} Q").unwrap();
    }
    Ok(())
}
/// 恢复单字符上标的显式分组，脚本的斜体修正取决于是否经由行容器。
/// 当语法树节点数与词法范围不能一一对应时直接保留写入器的树。
fn explicit_scripts(source: &str, xml: String) -> String {
    // TeX 撇号是独立脚标。原始竖线保持固定高度，仅成对的伸缩符号参与组装。
    let xml = xml
        .replace("<mo>′</mo>", "<mi>′</mi>")
        .replace("<mi>|</mi>", r#"<mo stretchy="false">|</mo>"#)
        .replace(
            r#"<mo stretchy="false">̃</mo>"#,
            r#"<mo stretchy="false">~</mo>"#,
        );
    let xml = if let Some(spacing) = formula::column_spacing(source) {
        xml.replacen(
            "<mtable>",
            &format!(r#"<mtable columnspacing="{spacing}">"#),
            1,
        )
    } else {
        xml
    };
    if !source.contains('^') {
        return xml;
    }
    let markers: Vec<_> = tokens(source)
        .filter_map(|(t, r)| {
            matches!(t, Token::Caret).then(|| source[r.end..].trim_start().starts_with('{'))
        })
        .collect();
    let Ok(doc) = roxmltree::Document::parse(&xml) else {
        return xml;
    };
    let nodes: Vec<_> = doc
        .descendants()
        .filter(|n| {
            matches!(n.tag_name().name(), "msup" | "msubsup")
                || matches!(n.tag_name().name(), "mover" | "munderover")
                    && n.first_element_child()
                        .is_some_and(|child| child.has_attribute("movablelimits"))
        })
        .filter_map(|n| n.last_element_child())
        .collect();
    if nodes.len() != markers.len() {
        return xml;
    }
    let mut out = String::with_capacity(xml.len());
    let mut from = 0;
    for (el, marked) in nodes.into_iter().zip(markers) {
        if !marked || !matches!(el.tag_name().name(), "mi" | "mo" | "mn") {
            continue;
        }
        let r = el.range();
        if r.start < from {
            return xml;
        }
        out.push_str(&xml[from..r.start]);
        out.push_str("<mrow>");
        out.push_str(&xml[r.clone()]);
        out.push_str("</mrow>");
        from = r.end;
    }
    out.push_str(&xml[from..]);
    out
}
/// 优先使用 STIX 排版，不支持的结构转入通用矢量引擎。
fn make(source: &str, inline: bool, size: f64) -> Result<Vector, String> {
    let env = outer_environment(source);
    let multiline = source.contains(r"\begin{aligned}")
        || env.as_ref().is_some_and(|(name, _)| {
            matches!(
                name.trim_end_matches('*'),
                "aligned" | "align" | "gathered" | "gather" | "split" | "eqnarray"
            )
        });
    let mathml = formula::mathml_for_layout(source, !inline)?;
    let mathml = explicit_scripts(source, mathml);
    if !inline
        && matches!(env, Some(("gather" | "gather*", _)))
        && let Some(v) = stix::gathered_lines(&mathml, size)
    {
        return Ok(v);
    }
    if let Some(vector) = stix::typeset(&mathml, inline, size, multiline) {
        return Ok(vector);
    }
    let svg = formula::vector(source, inline, size, "#1f2937")?;
    from_svg(&svg, size, multiline)
}
/// 解析引擎自有 SVG 的基线和字形轮廓，拒绝空路径、未解析引用与外部图片。
fn from_svg(svg: &str, size: f64, multiline: bool) -> Result<Vector, String> {
    let xml = roxmltree::Document::parse(svg).map_err(|e| e.to_string())?;
    let root = xml.root_element();
    let shift = root
        .attribute("style")
        .and_then(|t| t.strip_prefix("vertical-align:"))
        .map(str::trim)
        .and_then(|s| s.strip_suffix("px"))
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or_default();
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).map_err(|e| e.to_string())?;
    let mut commands = String::new();
    paths(tree.root(), usvg::Transform::default(), &mut commands)?;
    if commands.is_empty() {
        return Err("Empty formula".into());
    }
    let width = f64::from(tree.size().width());
    let height = f64::from(tree.size().height());
    Ok(Vector {
        commands: commands.into(),
        width,
        height,
        descent: (-shift).clamp(0., height),
        axis: size * 0.258,
        multiline,
    })
}

#[derive(Clone, Debug)]
pub(super) struct Display {
    pub main: Vector,
    pub tag: Option<Vector>,
    pub page_height: Option<f64>,
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Placed {
    pub width: f64,
    pub height: f64,
    pub main: Pos,
    pub tag: Option<Pos>,
}
impl Placed {
    /// 获取最终字号用于原版诊断和可读性判断。
    pub fn sizes(&self) -> (f64, Option<f64>) {
        (self.main.scale * 10.5, self.tag.map(|t| t.scale * 10.5))
    }
}
impl Display {
    /// 水平空间够时将编号右对齐并按数学轴对齐；窄列单独占一行。
    fn position(&self, width: f64, scale: f64, tag_scale: f64, gap: f64, stacked: bool) -> Placed {
        let fw = self.main.width * scale;
        let fh = self.main.height * scale;
        let mut fx = ((width - fw) / 2.).max(0.);
        let mut fy = 0.;
        let mut height = fh;
        let mut at = None;
        if let Some(t) = &self.tag {
            let tw = t.width * tag_scale;
            let th = t.height * tag_scale;
            let tx = width - tw;
            let mut ty = 0.;
            if stacked {
                fy = th + gap
            } else {
                fx = fx.min(tx - gap - fw).max(0.);
                ty = if self.main.multiline {
                    (fh - th) / 2.
                } else {
                    (self.main.descent + self.main.axis) * scale - (t.descent + t.axis) * tag_scale
                };
                fy = (-ty).max(0.);
                ty += fy
            }
            height = (fy + fh).max(ty + th);
            at = Some(Pos::new(tx, height - ty - th).scaled(tag_scale))
        }
        Placed {
            width,
            height,
            main: Pos::new(fx, height - fy - fh).scaled(scale),
            tag: at,
        }
    }
    /// 通过有界二分满足垂直约束，编号字号独立，不因公式较长一起缩小。
    pub fn fit(&self, width: f64, size: f64, height: Option<f64>) -> Placed {
        let width = width.max(0.001);
        let target = size / 10.5;
        let mut gap = if self.tag.is_some() { size } else { 0. };
        let mut tag_scale = self
            .tag
            .as_ref()
            .map_or(target, |tag| target.min(width / tag.width));
        let tw = self.tag.as_ref().map_or(0., |t| t.width * tag_scale);
        let stacked = self.tag.is_some() && (tw > width * 0.4 || width - tw - gap < size);
        let limit = if stacked {
            width
        } else {
            (width - tw - gap).max(0.001)
        };
        let scale = target.min(limit / self.main.width);
        let placed = self.position(width, scale, tag_scale, gap, stacked);
        let Some(height) = height.or(self.page_height).filter(|&h| placed.height > h) else {
            return placed;
        };
        let limit = height.max(0.001);
        let h = self.position(width, 0., tag_scale, gap, stacked).height;
        if h >= limit {
            let ratio = limit / h.max(0.001) * 0.5;
            tag_scale *= ratio;
            gap *= ratio;
        }
        let (mut low, mut high) = (0., scale);
        for _ in 0..40 {
            let mid = (low + high) * 0.5;
            if self.position(width, mid, tag_scale, gap, stacked).height <= limit {
                low = mid
            } else {
                high = mid
            }
        }
        self.position(width, low, tag_scale, gap, stacked)
    }
    /// 正文与编号分开绘制，两者均为原生路径。
    pub fn draw(&self, canvas: &mut Canvas, at: Pos, p: Placed) {
        self.main
            .draw(canvas, at.offset(p.main.x, p.main.y).scaled(p.main.scale));
        if let (Some(tag), Some(pos)) = (&self.tag, p.tag) {
            tag.draw(canvas, at.offset(pos.x, pos.y).scaled(pos.scale))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// 自动编号和手写标签均须按完整的序列跨页，跳过无编号行和嵌套矩阵的内行。
    #[test]
    fn continuous_alignment_numbers() {
        let mut auto = vec![];
        let mut manual = vec![];
        let mut number = 0;
        for i in 1..=72 {
            let row = if matches!(i, 23 | 25 | 48) {
                r"b&=\begin{matrix}1\\2\end{matrix}"
            } else {
                r"x&=\frac{1}{2}"
            };
            if i % 8 == 0 {
                auto.push(format!(r"{row}\nonumber"));
                manual.push(row.to_owned());
            } else {
                number += 1;
                auto.push(row.to_owned());
                manual.push(format!(r"{row}\tag{{{number}}}"));
            }
        }
        let paginate = |env: &str, rows: &[String]| {
            let source = format!(r"\begin{{{env}}}{}\end{{{env}}}", rows.join(r"\\"));
            let full = make(&source, false, 10.5).unwrap();
            assert!(full.display_rows(&source, 10.5, full.height).is_none());
            let parts = full.display_rows(&source, 10.5, 716.).unwrap();
            assert_eq!(parts.len(), 3);
            let xml = explicit_scripts(&source, formula::mathml_for_layout(&source, true).unwrap());
            let segments = stix::display_parts(&xml, 3).unwrap();
            let mut next = 1;
            for (page, (part, xml)) in parts.iter().zip(&segments).enumerate() {
                let doc = roxmltree::Document::parse(xml).unwrap();
                let labels: Vec<_> = doc
                    .descendants()
                    .filter(|n| n.tag_name().name() == "mtext")
                    .map(|n| n.text().unwrap())
                    .collect();
                let expected: Vec<_> = (next..next + 21).map(|n| format!("({n})")).collect();
                assert_eq!(labels, expected, "{env} page {page}");
                next += 21;
                let numbered = stix::typeset(xml, false, 10.5, true).unwrap();
                assert!(!part.commands.is_empty() && part.commands == numbered.commands);
            }
            assert_ne!(parts[0].commands, parts[1].commands);
        };
        assert_eq!(number, 63);
        paginate("align", &auto);
        paginate("align*", &manual);
    }

    /// 旁边仍有内容、表行不完整或属于基线的单组换行时，避免局部拆分。
    #[test]
    fn whole_math_only() {
        let table =
            "<mtable><mtr><mtd><mi>a</mi></mtd></mtr><mtr><mtd><mi>b</mi></mtd></mtr></mtable>";
        let one = format!("<math><mrow>{table}</mrow></math>");
        assert!(stix::display_parts(&one, 1).is_none());
        assert_eq!(stix::display_parts(&one, 5).unwrap().len(), 2);
        assert!(stix::display_parts(&format!("<math>{table}<mi>c</mi></math>"), 2).is_none());
        let mixed = one.replacen("<mtable>", "<mtable><mtd/>", 1);
        assert!(stix::display_parts(&mixed, 2).is_none());
        let source = r"\begin{gather}x=1\\x=2\end{gather}";
        let full = make(source, false, 10.5).unwrap();
        assert!(full.display_rows(source, 10.5, 10.).is_none());
    }

    /// 验证含彩色片段的对齐环境可以经通用引擎分页，且两段保留各自的编号。
    #[test]
    fn generic_vector_rows() {
        let source = r"\begin{align}x&=\textcolor{red}{a}\\x&=\textcolor{red}{a}\end{align}";
        let xml = explicit_scripts(source, formula::mathml_for_layout(source, true).unwrap());
        assert!(stix::typeset(&xml, false, 10.5, true).is_none(), "{xml}");
        let full = make(source, false, 10.5).unwrap();
        let parts = full.display_rows(source, 10.5, full.height * 0.6).unwrap();
        assert_eq!(parts.len(), 2);
        assert_ne!(parts[0].commands, parts[1].commands);
        for part in parts {
            assert!(part.commands.contains("1.000000 0.000000 0.000000 rg"));
        }
    }

    /// 验证分行保留每个字形的完整轮廓，宽栏、括号和无法放入一栏的操作数不走新分支。
    #[test]
    fn additive_rows() {
        let expr = vec!["x_i"; 80].join("+");
        let original = make(&expr, true, 10.5).unwrap();
        let Some(rows) = original.wrap_additive(&expr, 10.5, 120.) else {
            panic!(
                "unexpected MathML: {}",
                formula::mathml_for_layout(&expr, false)
                    .unwrap()
                    .chars()
                    .take(320)
                    .collect::<String>()
            )
        };
        assert!(rows.len() > 2 && rows.iter().all(|r| r.width <= 120.));
        let count = |s: &Vector| s.commands.matches("f Q").count();
        assert_eq!(count(&original), 239);
        assert_eq!(rows.iter().map(count).sum::<usize>(), count(&original));
        for width in [0., 5., original.width * 0.7, f64::INFINITY] {
            assert!(original.wrap_additive(&expr, 10.5, width).is_none());
        }
        for other in [
            format!("({expr})"),
            format!("{expr}=t"),
            format!(r"\frac{{{expr}}}{{2}}"),
        ] {
            assert!(
                make(&other, true, 10.5)
                    .unwrap()
                    .wrap_additive(&other, 10.5, 120.)
                    .is_none()
            );
        }
    }
    /// 大运算符和长公式需有实际轮廓，编号右对齐且不随本体一起过度缩小。
    #[test]
    fn vector_position() {
        let mut cache = FormulaCache::default();
        let main = cache
            .get(r"\sum_{i=0}^{n}\frac{x_i}{2}", false, 10.5)
            .unwrap();
        let tag = cache.get(r"\mathrm{(4)}", true, 10.5).unwrap();
        assert!(main.commands.contains(" c\n") && main.commands.contains("f Q"));
        let display = Display {
            main,
            tag: Some(tag),
            page_height: None,
        };
        let p = display.fit(60., 10.5, Some(28.));
        let right = p.tag.unwrap().x + display.tag.as_ref().unwrap().width * p.tag.unwrap().scale;
        assert!((right - 60.).abs() < 0.001 && p.height <= 28.);
        assert!(cache.get(r"\undefinedTest", true, 10.5).is_err());
    }
}

/// 引用的字体轮廓不能重复应用缩放。用端点核对最终 PDF 局部坐标，避免路径数量正常却不可见。
#[cfg(test)]
#[test]
fn svg_use_transform() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="-1 -2 16 16"><defs><path id="x" d="M0 0L500 0L500 700Z"/></defs><use href="#x" transform="translate(2,3) scale(.01)"/></svg>"##;
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap();
    let mut commands = String::new();
    paths(tree.root(), usvg::Transform::default(), &mut commands).unwrap();
    let coords: Vec<f64> = commands
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    let [a, b, c, d, e, f] = coords[..] else {
        panic!("{commands}")
    };
    assert!(
        (500. * a + 700. * c + e - 8.).abs() < 1e-5 && (500. * b + 700. * d + f - 12.).abs() < 1e-5,
        "{commands}"
    );
}

/// 将实际输入交给 Rust 数学转换器并导出每个度量，供开发环境对照和人工检查矢量输出。
#[cfg(test)]
#[test]
#[ignore = "依赖 dev/pdf_math.py 的冻结样本"]
fn stix_corpus() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/exports");
    let mut cases: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(path.join("pdf-math.json")).unwrap()).unwrap();
    assert_eq!(cases.len(), 94);
    for case in &mut cases {
        let latex = case["latex"].as_str().unwrap();
        let inline = case["inline"].as_bool().unwrap();
        let size = case["font_size"].as_f64().unwrap();
        let mml = formula::mathml_for_layout(latex, !inline).unwrap_or_default();
        let v = make(latex, inline, size).unwrap();
        assert_eq!(case["multiline"], v.multiline);
        assert_eq!(case["axis_height"], v.axis);
        let metrics = [v.width, v.height, v.descent];
        let original = ["width", "height", "descent"].map(|k| case[k].as_f64().unwrap());
        // ZiaMath 对 double-struck 退回一般斜体。这里校验输入要求的双线体及原版偏差，避免把其他式子带入豁免。
        let (expected, tolerance) = match latex {
            r"\mathbb{ABCDEFGHIJKLMNOPQRSTUVWXYZ}" => {
                assert_eq!(original, [189.714, 8.851, 1.8160000000000007]);
                ([183.603, 7.707, 0.682], 1e-8)
            }
            r"\mathbb{abcdefghijklmnopqrstuvwxyz}" => {
                assert_eq!(original, [137.466, 9.828, 2.361999999999999]);
                ([141.855, 9.828, 2.342], 1e-8)
            }
            _ => (original, 0.0010001),
        };
        assert!(
            metrics
                .into_iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < tolerance),
            "{latex} {metrics:?} {expected:?}"
        );
        case["rust"] = serde_json::json!([v.width, v.height, v.descent, v.axis, v.multiline]);
        case["xml"] = mml.into();
    }
    std::fs::write(
        path.join("pdf-typeset.json"),
        serde_json::to_vec_pretty(&cases).unwrap(),
    )
    .unwrap();
}

/// 独立论文中的真实公式。保留每个生成的几何框，检查公式及基线均可正常绘制。
#[cfg(test)]
#[test]
#[ignore = "依赖 dev/tex_visuals.py --measure"]
fn paper_typeset() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/illustrated");
    let mut rows: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(dir.join("math.json")).unwrap()).unwrap();
    assert_eq!(rows.len(), 146);
    for r in &mut rows {
        let latex = r["latex"].as_str().unwrap();
        let inline = r["inline"].as_bool().unwrap();
        let size = r["font_size"].as_f64().unwrap();
        let xml = explicit_scripts(latex, formula::mathml_for_layout(latex, !inline).unwrap());
        let v = make(latex, inline, size).unwrap();
        let native = stix::typeset(&xml, inline, size, v.multiline).is_some();
        assert!(native, "{latex}");
        assert_eq!(r["multiline"], v.multiline, "{latex}");
        assert!(
            v.width.is_finite()
                && v.width > 0.
                && v.height.is_finite()
                && v.height > 0.
                && !v.commands.is_empty()
        );
        r["rust"] = serde_json::json!([v.width, v.height, v.descent, native]);
        r["xml"] = xml.into();
    }
    std::fs::write(
        dir.join("typeset.json"),
        serde_json::to_vec_pretty(&rows).unwrap(),
    )
    .unwrap();
}

/// 单独回放窄标题与结构表的真实字号，不因原版版面溢出而改变公式的自然尺寸。
#[cfg(test)]
#[test]
#[ignore = "需要 dev/layout_math.py 的固定版公式度量"]
fn layout_math() {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/exports/layout-cases");
    let mut rows: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(root.join("math.json")).unwrap()).unwrap();
    assert_eq!(rows.len(), 5);
    let mut failed = 0;
    for row in &mut rows {
        let source = row["latex"].as_str().unwrap();
        let inline = row["inline"].as_bool().unwrap();
        let xml = explicit_scripts(source, formula::mathml_for_layout(source, !inline).unwrap());
        let v = make(source, inline, row["font_size"].as_f64().unwrap()).unwrap();
        let desired =
            ["width", "height", "descent", "axis_height"].map(|key| row[key].as_f64().unwrap());
        let actual = [v.width, v.height, v.descent, v.axis];
        if actual
            .into_iter()
            .zip(desired)
            .any(|(x, y)| (x - y).abs() > 0.0010001)
        {
            failed += 1;
        }
        row["rust"] = serde_json::json!(actual);
        row["mathml"] = serde_json::json!(xml);
    }
    std::fs::write(
        root.join("math-rust.json"),
        serde_json::to_vec_pretty(&rows).unwrap(),
    )
    .unwrap();
    assert_eq!(failed, 0);
}

/// 独立检查原始公式绘制和显示区域内的定位。外部回放只需 PDF 数学模块。
#[cfg(test)]
#[test]
#[ignore = "需要原版公式尺寸输入"]
fn observed_display() {
    use serde_json::{Value, json};
    /// 使用几何量还原试排输入，不承接原版的绘图命令。
    fn raw(v: &Value) -> Vector {
        Vector {
            commands: Arc::default(),
            width: v[0].as_f64().unwrap(),
            height: v[1].as_f64().unwrap(),
            descent: v[2].as_f64().unwrap(),
            axis: v[3].as_f64().unwrap(),
            multiline: v[4].as_bool().unwrap(),
        }
    }
    /// 将画布的左上坐标换回试排对象的左下坐标。
    fn bounds(v: &Vector, pos: Pos, h: f64) -> [f64; 4] {
        [
            pos.x,
            h - pos.y - v.height * pos.scale,
            pos.x + v.width * pos.scale,
            h - pos.y,
        ]
    }
    /// 只比较可见行、表数量和行号，允许等价的分组节点与空标识符。
    fn structure(xml: String) -> Value {
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let tables: Vec<_> = doc
            .descendants()
            .filter(|e| e.tag_name().name() == "mtable")
            .collect();
        let labels: Vec<_> = doc
            .descendants()
            .filter(|e| e.tag_name().name() == "mtext")
            .map(|e| e.text().unwrap_or_default())
            .collect();
        let body: Vec<String> = tables[0]
            .children()
            .filter(|e| e.tag_name().name() == "mtr")
            .map(|e| {
                e.descendants()
                    .filter(|t| t.is_text())
                    .filter_map(|n| n.text())
                    .collect()
            })
            .collect();
        json!({"tables":tables.len(),"labels":labels,"rows":body})
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/display-options");
    let rows: Vec<Value> =
        serde_json::from_slice(&std::fs::read(dir.join("index.json")).unwrap()).unwrap();
    assert_eq!(rows.len(), 55);
    let mut out = vec![];
    for row in rows {
        let q = &row["request"];
        if row["op"] == "split" {
            let source = q["source"].as_str().unwrap();
            let xml = explicit_scripts(source, formula::mathml_for_layout(source, true).unwrap());
            let chunks = stix::display_parts(&xml, q["pages"].as_u64().unwrap() as usize).unwrap();
            out.push(json!(chunks.into_iter().map(structure).collect::<Vec<_>>()));
            continue;
        }
        let size = q["size"].as_f64().unwrap();
        let call = if row["op"] == "display" {
            let source = q["source"].as_str().unwrap();
            let v = make(source, false, size).unwrap();
            let vectors = v
                .display_rows(source, size, q["height"].as_f64().unwrap())
                .unwrap_or_else(|| vec![v]);
            json!(
                vectors
                    .into_iter()
                    .map(|part| json!([
                        part.width,
                        part.height,
                        part.descent,
                        part.axis,
                        part.multiline
                    ]))
                    .collect::<Vec<_>>()
            )
        } else if row["op"] == "vector" {
            match make(
                q["source"].as_str().unwrap(),
                q["inline"].as_bool().unwrap(),
                size,
            ) {
                Ok(v) => json!([v.width, v.height, v.descent, v.axis, v.multiline]),
                Err(error) => json!({"error":error}),
            }
        } else {
            assert_eq!(row["op"], "fit");
            assert_eq!(q["original"].as_f64(), Some(10.5));
            let d = Display {
                main: raw(&q["main"]),
                tag: (!q["tag"].is_null()).then(|| raw(&q["tag"])),
                page_height: None,
            };
            let p = d.fit(q["width"].as_f64().unwrap(), size, q["height"].as_f64());
            json!({"width":p.width,"height":p.height,"sizes":p.sizes(),"main":bounds(&d.main,p.main,p.height),"tag":p.tag.map(|t|bounds(d.tag.as_ref().unwrap(),t,p.height))})
        };
        out.push(call)
    }
    std::fs::write(
        dir.join("rust.json"),
        serde_json::to_vec_pretty(&out).unwrap(),
    )
    .unwrap();
}
