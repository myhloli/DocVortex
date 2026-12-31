//! 按文档、页面与模板的作用域解析资源。复合对象保存对原 XML 的稳定引用。
use super::{
    package::{Archive, El, Element, resolve},
    *,
};
use roxmltree::{Document, NodeId};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};
pub(crate) type Style = HashMap<String, String>;
#[derive(Clone)]
pub(crate) struct Font {
    pub part: Option<String>,
    pub bold: bool,
    pub italic: bool,
}
#[derive(Clone, Default)]
pub(crate) struct Resources<'a> {
    pub fonts: HashMap<usize, Font>,
    pub media: HashMap<usize, String>,
    composites: HashMap<usize, (Rc<Document<'a>>, NodeId)>,
    draw: HashMap<usize, Style>,
}
/// OFD 的布尔属性兼容文字及数字形式。
pub(crate) fn yes(s: &str) -> bool {
    s == "1" || s.eq_ignore_ascii_case("true")
}
/// 仅明确的否定值关闭默认开启的属性。
pub(crate) fn no(s: &str) -> bool {
    s == "0" || s.eq_ignore_ascii_case("false")
}
/// 将颜色子元素展平；不能解释的绘制类型需在输出前给出诊断。
fn attrs(node: El<'_>) -> Style {
    let mut raw: Style = node
        .attributes()
        .filter(|a| a.namespace().is_none())
        .map(|a| (a.name().into(), a.value().into()))
        .collect();
    for c in node
        .elements()
        .filter(|n| matches!(n.name(), "FillColor" | "StrokeColor"))
    {
        let name = c.name();
        if !c.has_attribute("Value") || c.elements().next().is_some() {
            raw.insert(format!("{name}.Unsupported"), "true".into());
        }
        for a in c.attributes() {
            raw.insert(format!("{name}.{}", a.name()), a.value().to_owned());
        }
    }
    raw
}
/// 整组覆盖颜色，避免继承上一组的透明度或颜色空间。
fn merge(base: &mut Style, other: &Style, inherit: bool) {
    for prefix in ["FillColor.", "StrokeColor."] {
        if other.keys().any(|k| k.starts_with(prefix)) {
            base.retain(|k, _| !k.starts_with(prefix));
        }
    }
    base.extend(
        other
            .iter()
            .filter(|(k, _)| !inherit || !matches!(k.as_str(), "ID" | "Relative"))
            .map(|(k, v)| (k.clone(), v.clone())),
    )
}
impl<'a> Resources<'a> {
    /// 在已有作用域上添加一个资源文档。相同标识按后声明覆盖。
    pub fn add(&mut self, archive: &'a Archive<'_>, part: &str) -> Result<()> {
        let doc = Rc::new(archive.ofd_xml(part)?);
        let root = doc.root_element();
        let base = root.attr("BaseLoc").trim();
        let base = if base.is_empty() {
            Some(part.to_owned())
        } else {
            resolve(part, base).map(|path| format!("{path}/_resource.xml"))
        };
        let file = |s: String| base.as_ref().and_then(|b| resolve(b, &s));
        for n in root.descendants().filter(|n| n.is_element()) {
            let Some(id) = n.number("ID") else { continue };
            match n.name() {
                "Font" => {
                    self.fonts.insert(
                        id,
                        Font {
                            part: file(n.value("FontFile")),
                            bold: yes(n.attr("Bold").trim()),
                            italic: yes(n.attr("Italic").trim()),
                        },
                    );
                }
                "MultiMedia" => {
                    if let Some(part) = file(n.value("MediaFile")) {
                        self.media.insert(id, part);
                    }
                }
                "CompositeGraphicUnit" => {
                    self.composites.insert(id, (doc.clone(), n.id()));
                }
                "DrawParam" => {
                    self.draw.insert(id, attrs(n));
                }
                _ => {}
            }
        }
        Ok(())
    }
    /// 资源文档保持存活时才能取得其中的复合对象。
    pub fn composite(&self, id: usize) -> Option<El<'_>> {
        let (doc, node) = self.composites.get(&id)?;
        doc.get_node(*node)
    }
    /// 从祖先绘制参数合并到直接声明，检测循环并限制继承深度。
    pub fn style(&self, element: El<'_>, parent: &Style) -> Result<Style> {
        let mut current = element.number("DrawParam");
        let mut seen = HashSet::new();
        let mut chain = vec![];
        while let Some(id) = current {
            if !seen.insert(id) {
                return Err(parse_error(format!(
                    "OFD DrawParam cycle detected at id={id}"
                )));
            }
            let Some(node) = self.draw.get(&id) else {
                break;
            };
            if chain.len() >= 64 {
                return Err(exceeded("max_draw_param_inheritance=64"));
            }
            chain.push(node);
            current = node.get("Relative").and_then(|s| s.trim().parse().ok());
        }
        let mut style = parent.clone();
        for node in chain.into_iter().rev() {
            merge(&mut style, node, true);
        }
        merge(&mut style, &attrs(element), false);
        Ok(style)
    }
}
