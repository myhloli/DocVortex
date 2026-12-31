//! Open Packaging Conventions。部件按关系类型定位，只允许读取压缩包自身。
use super::*;
use roxmltree::{Document, Node};

pub const TYPES: &str = "[Content_Types].xml";
pub const ROOT_RELS: &str = "_rels/.rels";
pub const MAX_PART: u64 = 128 << 20;
pub const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
pub const STRICT_REL_NS: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";
pub const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub const WORD_STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
pub const DRAW: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
pub const MATH: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

/// 等价处理包内 POSIX 路径的相对引用，拒绝越过根目录。禁止传给宿主文件系统。
pub fn normalized(path: &str) -> Option<String> {
    let mut parts = vec![];
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    Some(parts.join("/"))
}
/// 只对包内引用纠正 Windows 分隔符，外链从来不走此路径。
pub fn resolve(part: &str, target: &str) -> Option<String> {
    if target.is_empty() {
        return None;
    }
    let target = target.replace('\\', "/");
    let base = part.rsplit_once('/').map_or("", |v| v.0);
    let result = if target.starts_with('/') || base.is_empty() {
        normalized(&target)?
    } else {
        normalized(&format!("{base}/{target}"))?
    };
    (!result.is_empty()).then_some(result)
}
/// 给定部件名推导其关系文件路径，空路径代表整个包。
pub fn relations_part(part: &str) -> String {
    if part.is_empty() {
        return ROOT_RELS.to_owned();
    }
    match part.rsplit_once('/') {
        Some((base, name)) => format!("{base}/_rels/{name}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}
/// 使用符合 XML 语义的子孙文本，不带目标元素外的尾文本。
pub fn text(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect()
}
/// 解析单个部件，禁用 DTD、网络和外部实体，保留扩展元素的命名空间。
pub fn parse(source: &str) -> Result<Document<'_>> {
    Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            nodes_limit: 16_000_000,
            ..Default::default()
        },
    )
    .map_err(|e| invalid(e.to_string()))
}
/// 取得单个带备选命名空间的关系标识，不访问链接内容。
pub fn relation_id<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attribute((REL_NS, "id"))
        .or_else(|| node.attribute((STRICT_REL_NS, "id")))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relation {
    pub id: String,
    pub kind: String,
    pub target: String,
    pub reference: String,
    pub external: bool,
}
/// 读取关系文件。保留外链的显示目标，包内路径统一为相对包根的名称。
pub fn relations(pkg: &Package<'_>, part: &str) -> Result<Vec<Relation>> {
    let name = relations_part(part);
    if !pkg.contains(&name) {
        return Ok(vec![]);
    }
    let body = pkg.xml(&name, MAX_PART)?;
    let doc = parse(&body)?;
    Ok(doc
        .root_element()
        .children()
        .filter(|n| n.tag_name().name() == "Relationship")
        .filter_map(|node| {
            let id = node.attribute("Id")?;
            let kind = node.attribute("Type")?.rsplit('/').next()?;
            let target = node.attribute("Target")?;
            let reference = target.to_owned();
            let external = node.attribute("TargetMode") == Some("External");
            let target = if external {
                target.to_owned()
            } else {
                resolve(part, target)?
            };
            Some(Relation {
                id: id.into(),
                reference,
                kind: kind.into(),
                target,
                external,
            })
        })
        .collect())
}
/// 确定 OOXML 默认主部件名。
pub fn default_part(suffix: FileSuffix) -> Result<&'static str> {
    Ok(match suffix {
        FileSuffix::Docx => "word/document.xml",
        FileSuffix::Pptx => "ppt/presentation.xml",
        FileSuffix::Xlsx => "xl/workbook.xml",
        _ => return Err(invalid("Unsupported OOXML document type")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 验证标准和非典型布局、反斜线兼容与根路径防护。
    #[test]
    fn internal_paths() {
        assert_eq!(
            resolve("word/a/main.xml", r"..\media\x.png").as_deref(),
            Some("word/media/x.png")
        );
        assert_eq!(
            resolve("word/document.xml", "/x.png").as_deref(),
            Some("x.png")
        );
        assert_eq!(resolve("word/a.xml", "../../evil"), None);
        assert_eq!(relations_part("word/a.xml"), "word/_rels/a.xml.rels");
        assert_eq!(relations_part(""), ROOT_RELS);
        assert!(parse("<!DOCTYPE x [<!ENTITY a 'hello'>]><x>&a;</x>").is_err());
    }
}

/// 对不同版本 Office XML 暴露局部名遍历。安全边界和关系标识由具体命名空间单独验证。
pub trait Element<'a, 'i: 'a>: Copy {
    /// 返回局部名，忽略序列化时选择的命名空间前缀。
    fn name(self) -> &'a str;
    /// 获取给定局部名的直接子节点。
    fn child(self, name: &str) -> Option<Node<'a, 'i>>;
    /// 取得一条直接子节点路径，不越层搜索。
    fn path(self, names: &[&str]) -> Option<Node<'a, 'i>>;
    /// 查找第一个后代，不跨越当前元素。
    fn find(self, name: &str) -> Option<Node<'a, 'i>>;
    /// 读取指定局部名的属性，缺失和空串保持区别。
    fn attr(self, name: &str) -> Option<&'a str>;
    /// 读取缺省为空的常见字符串属性。
    fn attr_s(self, name: &str) -> &'a str {
        self.attr(name).unwrap_or_default()
    }
    /// 读取标准 val 属性。
    fn val(self) -> Option<&'a str> {
        self.attr("val")
    }
    /// 取得子节点 val 属性。
    fn value(self, name: &str) -> Option<&'a str> {
        self.child(name)?.val()
    }
    /// 读取数字属性，失败时不默认补零。
    fn number<T: std::str::FromStr>(self, name: &str) -> Option<T> {
        self.attr(name)?.parse().ok()
    }
}
impl<'a, 'i: 'a> Element<'a, 'i> for Node<'a, 'i> {
    /// 取元素的局部标签。
    fn name(self) -> &'a str {
        self.tag_name().name()
    }
    /// 保持同级文档顺序。
    fn child(self, name: &str) -> Option<Self> {
        self.children().find(|v| v.name() == name)
    }
    /// 在当前节点以下逐级进入第一个命中项。
    fn path(self, names: &[&str]) -> Option<Self> {
        names.iter().try_fold(self, |n, k| n.child(k))
    }
    /// 略过自身再按深度优先顺序匹配。
    fn find(self, name: &str) -> Option<Self> {
        self.descendants().skip(1).find(|v| v.name() == name)
    }
    /// 先匹配无命名空间的属性，再查找同名扩展属性。
    fn attr(self, name: &str) -> Option<&'a str> {
        self.attribute(name).or_else(|| {
            self.attributes()
                .find(|a| a.name() == name)
                .map(|a| a.value())
        })
    }
}
/// 获取指定文档的主部件，允许非典型目录结构。
pub fn main_part(pkg: &Package<'_>, suffix: FileSuffix) -> Result<String> {
    let default = default_part(suffix)?;
    Ok(relations(pkg, "")?
        .into_iter()
        .find(|r| r.kind == "officeDocument" && !r.external && pkg.contains(&r.target))
        .map_or_else(|| default.to_owned(), |r| r.target))
}
/// 按关系编号匹配包内条目；永远不要将外部引用当作包内文件读取。
pub fn local<'a>(rels: &'a [Relation], id: &str) -> Option<&'a str> {
    rels.iter()
        .find(|r| r.id == id && !r.external)
        .map(|r| r.target.as_str())
}

/// 按 OOXML 声明的覆盖项和默认扩展名取得部件 MIME。
#[derive(Default)]
pub struct Types {
    overrides: std::collections::HashMap<String, String>,
    defaults: std::collections::HashMap<String, String>,
}
impl Types {
    /// 对目录和路径使用与关系表相同的包根坐标。
    pub fn load(pkg: &Package<'_>) -> Result<Self> {
        let mut out = Self::default();
        if pkg.contains(TYPES) {
            let xml = pkg.xml(TYPES, MAX_PART)?;
            let doc = parse(&xml)?;
            for n in doc.root_element().children() {
                let Some(mime) = n.attr("ContentType") else {
                    continue;
                };
                match n.name() {
                    "Override" => {
                        out.overrides.insert(
                            n.attr_s("PartName").trim_start_matches('/').into(),
                            mime.into(),
                        );
                    }
                    "Default" => {
                        out.defaults
                            .insert(n.attr_s("Extension").to_ascii_lowercase(), mime.into());
                    }
                    _ => (),
                }
            }
        }
        Ok(out)
    }
    /// 明确的路径覆盖项先于扩展名声明。
    pub fn mime(&self, path: &str) -> &str {
        self.overrides
            .get(path)
            .or_else(|| {
                self.defaults
                    .get(&path.rsplit_once('.')?.1.to_ascii_lowercase())
            })
            .map_or("", String::as_str)
    }
}
/// 一个文档部件独享一组关系编号，页眉和正文可同时使用不同的 rId1。
pub struct Part {
    pub main: bool,
    pub name: String,
    pub rels: Vec<Relation>,
}
impl Part {
    /// 从包内关系表建立只读部件上下文。
    pub fn load(pkg: &Package<'_>, name: &str, main: bool) -> Result<Self> {
        Ok(Self {
            main,
            name: name.into(),
            rels: relations(pkg, name)?,
        })
    }
    /// 按编号定位，调用方区分链接和需要读取的内部资源。
    pub fn rel(&self, id: &str) -> Option<&Relation> {
        self.rels.iter().find(|r| r.id == id)
    }
    /// 解析本地资源路径，外链一概不读取。
    pub fn path(&self, id: &str) -> Option<&str> {
        local(&self.rels, id)
    }
    /// 根据关系名称读取可选 XML 文档。
    pub fn related(&self, pkg: &Package<'_>, kind: &str) -> Result<String> {
        if let Some(r) = self
            .rels
            .iter()
            .find(|r| r.kind == kind && !r.external && pkg.contains(&r.target))
        {
            pkg.xml(&r.target, MAX_PART)
        } else {
            Ok(String::new())
        }
    }
    /// 加载图表及其可选嵌入工作簿，普通损坏保留空图表，预算异常继续上报。
    pub fn chart(&self, pkg: &Package<'_>, id: &str) -> Result<String> {
        let Some(rel) = self.rel(id).filter(|r| !r.external && r.kind == "chart") else {
            return Ok(String::new());
        };
        let Some(xml) = pkg.optional(&rel.target, MAX_PART) else {
            return Ok(String::new());
        };
        let book = relations(pkg, &rel.target)
            .unwrap_or_default()
            .into_iter()
            .find(|r| !r.external && r.kind == "package")
            .and_then(|r| pkg.optional(&r.target, MAX_PART))
            .unwrap_or_default();
        match crate::charts::chart_html(&xml, &book) {
            Err(e) if e.kind != docvortex_schema::ErrorKind::ResourceLimit => Ok(String::new()),
            other => other,
        }
    }
}
