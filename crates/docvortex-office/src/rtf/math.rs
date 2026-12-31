//! 把 RTF 数学组重建成标准 OMML，再复用 Word 公式转换。
use super::*;
use codec::MAPS;
use docvortex_common::assets::escape_html;
use std::fmt::Write;
#[derive(Default)]
struct Group {
    name: Option<&'static str>,
    text: String,
    controls: Vec<(&'static str, Option<i32>)>,
    children: Vec<usize>,
}
/// 构建有序的分组索引，保留文本码元与属性的归属。
fn groups(data: &[u8], cp: u16) -> Result<Vec<Group>> {
    let mut all = vec![Group::default()];
    let mut stack = vec![0];
    let mut lexer = Lexer::new(data);
    let mut high = None;
    let mut uc = 1;
    let mut skip = 0;
    while let Some((_, _, tok)) = lexer.next()? {
        let i = *stack.last().unwrap();
        match tok {
            Kind::Open => {
                let next = all.len();
                all[i].children.push(next);
                stack.push(next);
                all.push(Group::default())
            }
            Kind::Close => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            Kind::Word(s, n) => match s.as_ref() {
                "uc" => uc = n.unwrap_or_default().max(0) as usize,
                "u" => {
                    if let Some(n) = n {
                        unicode(&mut high, n, &mut all[i].text)
                    }
                    skip = uc
                }
                w => {
                    if let Some(name) = MAPS.math.get(w) {
                        let g = &mut all[i];
                        if g.name.is_none() {
                            g.name = Some(name)
                        } else {
                            g.controls.push((name, n))
                        }
                    }
                }
            },
            Kind::Text(raw) => {
                let mut buf = vec![];
                lexer::bytes(&mut buf, raw, &mut skip);
                all[i].text.push_str(&decode(&buf, cp))
            }
            Kind::Hex(c) => {
                if skip != 0 {
                    skip -= 1
                } else {
                    all[i].text.push_str(&decode(&[c], cp))
                }
            }
            _ => (),
        }
    }
    if high.is_some() {
        all[*stack.last().unwrap()]
            .text
            .push(char::REPLACEMENT_CHARACTER)
    }
    Ok(all)
}
/// 仅写入已登记的 OMML 元素名。文本与属性分别按 XML 上下文转义。
fn write_group(groups: &[Group], idx: usize, out: &mut String) {
    let g = &groups[idx];
    let Some(local) = g.name.filter(|s| *s != "math") else {
        return;
    };
    let _ = write!(out, "<m:{local}");
    if local == "r" {
        out.push('>');
        let mut opened = false;
        for &(name, v) in &g.controls {
            let val = match (name, v) {
                ("scr", Some(v)) => MAPS
                    .script
                    .get(&v)
                    .cloned()
                    .unwrap_or_else(|| v.to_string()),
                ("sty" | "nor", _) => v.unwrap_or(1).to_string(),
                _ => continue,
            };
            if !opened {
                out.push_str("<m:rPr>");
                opened = true
            }
            let _ = write!(out, r#"<m:{name} m:val="{val}"/>"#);
        }
        if opened {
            out.push_str("</m:rPr>")
        }
        if !g.text.is_empty() {
            let _ = write!(out, "<m:t>{}</m:t>", escape_html(&g.text, false));
        }
    } else if MAPS.props.contains(local) {
        let val = if !g.text.trim().is_empty() {
            escape_html(g.text.trim(), true)
        } else {
            g.controls
                .last()
                .map_or(1, |(_, v)| v.unwrap_or_default())
                .to_string()
        };
        let _ = write!(out, r#" m:val="{val}">"#);
    } else {
        out.push('>');
        if !g.text.is_empty() {
            let _ = write!(out, "<m:r><m:t>{}</m:t></m:r>", escape_html(&g.text, false));
        }
    }
    for &child in &g.children {
        write_group(groups, child, out)
    }
    let _ = write!(out, "</m:{local}>");
}
/// 深度优先顺序与源文档一致，显示公式只从段落内选取。
fn equations(all: &[Group], idx: usize, out: &mut Vec<usize>) {
    if all[idx].name == Some("oMath") {
        out.push(idx)
    }
    for &child in &all[idx].children {
        equations(all, child, out)
    }
}
/// 无法完整转换时让上层使用原始预览图，不制造部分公式。
pub fn parse(data: &[u8], cp: u16) -> Option<(Vec<String>, bool)> {
    let all = groups(data, cp).ok()?;
    let mut display = false;
    let mut found = vec![];
    for (i, g) in all.iter().enumerate() {
        if g.name == Some("oMathPara") {
            display = true;
            equations(&all, i, &mut found)
        }
    }
    if !display {
        equations(&all, 0, &mut found)
    }
    let mut out = vec![];
    for i in found {
        let mut xml = format!(r#"<root xmlns:m="{}">"#, crate::opc::MATH);
        write_group(&all, i, &mut xml);
        xml.push_str("</root>");
        let tree = crate::opc::parse(&xml).ok()?;
        let latex = crate::equation::omml_latex(tree.root_element().first_element_child()?).ok()?;
        if !latex.trim().is_empty() {
            // 参考入口调用 OMML 的显示字符串，只折叠一次成对空格。
            out.push(latex.replace("  ", " ").trim().to_owned())
        }
    }
    Some((out, display))
}

/// RTF 按原格式显示 OMML，必须保留奇数空格折叠后余下的间隔。
#[test]
fn display_spacing() {
    let (out, _) = parse(br"{\mmath{\*\moMath{\mr a  b   c}}}", 1252).unwrap();
    assert_eq!(out, ["a b  c"]);
}
