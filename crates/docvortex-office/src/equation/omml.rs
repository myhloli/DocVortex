//! Office Math 的结构化转写。按元素展开，不执行外部宏，也不回收写入器的原始 LaTeX。
use crate::opc::MATH;
use regex::Regex;
use roxmltree::Node;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::LazyLock};

type Map = BTreeMap<String, String>;
#[derive(Deserialize)]
struct Tables {
    symbols: Map,
    accents: Map,
    operators: Map,
    delimiters: Map,
    functions: Map,
    limits: Map,
}
static VOCAB: LazyLock<Tables> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../resources/office/omml.json"))
        .expect("OMML 字符表")
});
type Converted = std::result::Result<String, &'static str>;

/// 只取明确的 Office Math 元素；同名的 Word 样式属性不参与数学内容。
fn children<'a, 'i>(node: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(|e| e.is_element() && e.tag_name().namespace() == Some(MATH))
}
/// 属性节点读取以最后一个同名元素为准。
fn property<'a>(node: Node<'a, '_>, key: &str) -> Option<&'a str> {
    children(node)
        .filter(|n| n.tag_name().name() == key)
        .last()?
        .attribute((MATH, "val"))
}
/// 括号转义保持手写文本与内建命令各自的边界。
fn escape(s: &str) -> String {
    let mut prev = false;
    let mut out = String::new();
    for c in s.replace("\\\\", "\\").chars() {
        if !prev && "{}_^#&$%".contains(c) {
            out.push('\\')
        }
        out.push(c);
        prev = c == '\\';
    }
    out
}
/// 每个 Unicode 码点独立映射后再合并 Run，原文中的花括号按字面量保留。
fn run(node: Node<'_, '_>) -> String {
    let raw = children(node)
        .find(|v| v.tag_name().name() == "t")
        .and_then(|v| v.text())
        .unwrap_or_default();
    let mut s = String::new();
    let mut tmp = [0u8; 4];
    for ch in raw.chars() {
        let token: &str = ch.encode_utf8(&mut tmp);
        s.push_str(VOCAB.symbols.get(token).map_or(token, String::as_str));
    }
    let mut result = escape(&s);
    if !raw.contains('{') {
        result = result.replace("\\{", "{")
    }
    if !raw.contains('}') {
        result = result.replace("\\}", "}")
    }
    if !result.trim().is_empty()
        && let Some(scr) = children(node)
            .find(|v| v.tag_name().name() == "rPr")
            .and_then(|p| property(p, "scr"))
    {
        let cmd = match scr {
            "script" => "mathscr",
            "fraktur" => "mathfrak",
            "double-struck" => "mathbb",
            "sans-serif" => "mathsf",
            "monospace" => "mathtt",
            _ => return result,
        };
        return format!("\\{cmd}{{{}}}", result.trim());
    }
    result
}
/// 仅替换词汇表中已知的参数槽，绝不把公式正文当作格式字符串。
fn mark(format: &str, body: &str) -> String {
    format.split_once("{{{0}}}").map_or_else(
        || format.to_owned(),
        |(left, right)| format!("{left}{{{body}}}{right}"),
    )
}
/// 处理复合极限、分组括号和带上下注的标记。
fn limits(base: &str, arg: &str, upper: bool) -> String {
    if let Some(cmd) = VOCAB.accents.get(arg)
        && cmd.contains("{0}")
    {
        return mark(cmd, base);
    }
    if !upper && let Some(cmd) = VOCAB.limits.get(base) {
        return cmd.replace("{{{lim}}}", &format!("{{{arg}}}"));
    }
    let (side, script) = if upper { ("over", "^") } else { ("under", "_") };
    if ["brace", "bracket", "paren"]
        .iter()
        .any(|n| base.trim_start().starts_with(&format!("\\{side}{n}{{")))
    {
        format!("{base}{script}{{{arg}}}")
    } else {
        format!("\\{side}set{{{arg}}}{{{base}}}")
    }
}
/// 显式空定界符用不可见点，平行线保持数学分隔语义。
fn delimiter(value: Option<&str>, default: &str) -> String {
    let Some(s) = value else {
        return default.to_owned();
    };
    let token = VOCAB.delimiters.get(s).map_or(s, String::as_str);
    match token {
        "" => ".".into(),
        "∥" | "‖" => "\\|".into(),
        _ => escape(token),
    }
}
/// 单行等式数组可包含尾随的井号编号；多行保持行边界。
fn array(rows: &[&str]) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\#\s*\(([^)]*)\)\s*$").unwrap());
    if let [row] = rows {
        if let Some(m) = TAG.captures(row) {
            return format!(
                "{}\\tag{{{}}}",
                row[..m.get(0).unwrap().start()].trim_end(),
                &m[1]
            );
        }
        return (*row).to_owned();
    }
    format!("\\begin{{array}}{{c}}{}\\end{{array}}", rows.join("\\\\"))
}
/// 逐层收集必要子项，未知节点在所属位置跳过；与原实现一致，缺失必需的属性使整个公式回退。
fn convert(node: Node<'_, '_>, depth: usize, slide_defaults: bool) -> Converted {
    if depth > 192 {
        return Err("depth");
    }
    let kind = node.tag_name().name();
    if kind == "r" {
        return Ok(run(node));
    }
    if kind.ends_with("Pr") {
        return Ok(children(node)
            .filter(|n| n.tag_name().name() == "brk")
            .map(|_| "\\\\")
            .collect());
    }
    let mut items = vec![];
    for n in children(node) {
        let k = n.tag_name().name();
        if matches!(kind, "mr" | "eqArr") && k != "e"
            || matches!(kind, "limLow" | "limUpp") && !matches!(k, "e" | "lim")
        {
            continue;
        }
        if k.ends_with("Pr")
            || matches!(
                k,
                "box"
                    | "sSub"
                    | "sSup"
                    | "sSubSup"
                    | "num"
                    | "den"
                    | "deg"
                    | "e"
                    | "acc"
                    | "r"
                    | "bar"
                    | "sub"
                    | "sup"
                    | "f"
                    | "func"
                    | "fName"
                    | "groupChr"
                    | "d"
                    | "rad"
                    | "eqArr"
                    | "limLow"
                    | "limUpp"
                    | "lim"
                    | "m"
                    | "mr"
                    | "nary"
            )
        {
            items.push((k, n, convert(n, depth + 1, slide_defaults)?));
        }
    }
    let get = |key: &str| items.iter().rev().find(|v| v.0 == key);
    let val = |key: &str| get(key).map(|v| v.2.as_str());
    let all = || items.iter().map(|v| v.2.as_str()).collect::<String>();
    let rows = |name: &str| {
        items
            .iter()
            .filter_map(|v| (v.0 == name).then_some(v.2.as_str()))
            .collect::<Vec<_>>()
    };
    let e = val("e");
    Ok(match kind {
        "acc" | "groupChr" => {
            let part = if kind == "acc" { "accPr" } else { "groupChrPr" };
            let (_, pr, text) = get(part).ok_or(part)?;
            let key = property(*pr, "chr")
                .or(if kind == "acc" { Some("̂") } else { None })
                .ok_or("chr")?;
            let result = mark(
                VOCAB.accents.get(key).map_or(key, String::as_str),
                e.ok_or("e")?,
            );
            if kind == "acc" {
                result
            } else {
                format!("{text}{result}")
            }
        }
        "bar" => {
            let (_, pr, prefix) = get("barPr").ok_or("barPr")?;
            let text = e.ok_or("e")?;
            let core = match property(*pr, "pos") {
                Some("bot") => format!("\\underline{{{text}}}"),
                None | Some("top") => format!("\\overline{{{text}}}"),
                Some(v) => v.to_owned(),
            };
            format!("{prefix}{core}")
        }
        "d" if slide_defaults && get("dPr").is_none() => {
            format!("\\left({}\\right)", rows("e").join("|"))
        }
        "d" => {
            let (_, pr, prefix) = get("dPr").ok_or("dPr")?;
            let left = delimiter(property(*pr, "begChr"), "(");
            let right = delimiter(property(*pr, "endChr"), ")");
            format!("{prefix}\\left{left}{}\\right{right}", e.ok_or("e")?)
        }
        "sub" | "sup" if slide_defaults => {
            let sign = if kind == "sub" { '_' } else { '^' };
            let body = all();
            if body.is_empty() {
                String::new()
            } else if body.chars().count() == 1 && !body.contains(|c| r"\ {}[]()^_".contains(c)) {
                format!("{sign}{body}")
            } else {
                format!("{sign}{{{body}}}")
            }
        }
        "sub" => format!("_{{{}}}", all()),
        "sup" => format!("^{{{}}}", all()),
        "f" => {
            let a = val("num").unwrap_or("None");
            let b = val("den").unwrap_or("None");
            let prefix = val("fPr").unwrap_or_default();
            let core = match get("fPr").and_then(|p| property(p.1, "type")) {
                None | Some("bar") => format!("\\frac{{{a}}}{{{b}}}"),
                Some("skw") => format!("^{{{a}}}/_{{{b}}}"),
                Some("noBar") => format!("\\genfrac{{}}{{}}{{0pt}}{{}}{{{a}}}{{{b}}}"),
                Some("lin") => format!("{{{a}}}/{{{b}}}"),
                Some(t) => t.to_owned(),
            };
            format!("{prefix}{core}")
        }
        "func" => val("fName").ok_or("fName")?.replace("{fe}", e.ok_or("e")?),
        "fName" => {
            let mut s = String::new();
            for (k, _, text) in &items {
                if *k == "r" {
                    s.push_str(VOCAB.functions.get(text).unwrap_or(text))
                } else if !k.ends_with("Pr") {
                    s.push_str(text)
                }
            }
            if !s.contains("{fe}") {
                s.push_str("{fe}")
            }
            s
        }
        "rad" => {
            let a = e.unwrap_or("None");
            if let Some(deg) = val("deg").filter(|d| !d.is_empty()) {
                format!("\\sqrt[{deg}]{{{a}}}")
            } else {
                format!("\\sqrt{{{a}}}")
            }
        }
        "eqArr" => array(&rows("e")),
        "limLow" | "limUpp" => limits(
            e.unwrap_or_default(),
            val("lim").unwrap_or_default(),
            kind == "limUpp",
        ),
        "lim" => all().replace("\\rightarrow", "\\to"),
        "m" => format!(
            "\\begin{{matrix}}{}\\end{{matrix}}",
            rows("mr").join("\\\\")
        ),
        "mr" => rows("e").join("&"),
        "nary" if slide_defaults => {
            let pr = get("naryPr").map(|v| v.1);
            let key = pr.and_then(|n| property(n, "chr")).unwrap_or("\\int");
            let mut out = VOCAB
                .operators
                .get(key)
                .map_or(key, String::as_str)
                .trim()
                .to_owned();
            for tag in ["sub", "sup"] {
                if !matches!(
                    pr.and_then(|n| property(n, &format!("{tag}Hide"))),
                    Some("1" | "true" | "on")
                ) {
                    out.push_str(val(tag).unwrap_or_default())
                }
            }
            let body = e.unwrap_or_default();
            if !body.is_empty()
                && !body.starts_with(['(', '[', '{'])
                && !body.starts_with("\\left")
                && !body.starts_with("\\begin")
            {
                out.push(' ')
            }
            out.push_str(body);
            out
        }
        "nary" => {
            let mut s = String::new();
            if let Some((_, pr, _)) = get("naryPr") {
                let k = property(*pr, "chr").unwrap_or("\\int");
                s.push_str(VOCAB.operators.get(k).map_or(k, String::as_str));
            }
            for (k, _, text) in items {
                if k != "naryPr" {
                    s.push_str(&text)
                }
            }
            s
        }
        _ => all(),
    })
}
/// 返回 OMML 的完整 LaTeX 属性；缺失必要字段时携带其键名用于诊断。
pub fn omml_latex(node: Node<'_, '_>) -> std::result::Result<String, &'static str> {
    convert(node, 0, false)
}
/// 文件读取器按原有展示规则消去一层连续空格。
pub fn omml(node: Node<'_, '_>) -> Option<String> {
    let s = omml_latex(node).ok()?.replace("  ", " ");
    (!s.trim().is_empty()).then(|| s.trim().to_owned())
}

/// 演示文稿的 DrawingML 在主解码器缺少可选属性时采用标准定界符和紧凑上下标。
pub(crate) fn slide_math(node: Node<'_, '_>) -> Option<String> {
    let s = convert(node, 0, true).ok()?;
    (!s.trim().is_empty()).then(|| s.trim().to_owned())
}
