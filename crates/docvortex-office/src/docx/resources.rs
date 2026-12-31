//! Word 图像、OLE 和兼容模式公式共同使用的选择顺序。替代预览图仅在无可用公式时保留。
use super::*;
use sha2::{Digest, Sha256};
const VML: &str = "urn:schemas-microsoft-com:vml";
/// 判断图片引用。形状本身和图像填充容器不能重复占用引用。
pub(super) fn picture(n: Node<'_, '_>) -> bool {
    let ns = n.tag_name().namespace().unwrap_or_default();
    n.name() == "blip" && matches!(ns, opc::DRAW | "http://purl.oclc.org/ooxml/drawingml/main")
        || n.name() == "imagedata" && ns == VML
}
/// 不解析外部图片路径，仅允许内嵌引用和传统关系编号。
pub(super) fn image_id<'a>(n: Node<'a, '_>) -> Option<&'a str> {
    n.attribute((opc::REL_NS, "embed"))
        .or_else(|| n.attribute((opc::STRICT_REL_NS, "embed")))
        .or_else(|| opc::relation_id(n))
}
/// 读取图片显示替代文本，VML 和 DrawingML 的属性所在位置不同。
pub(super) fn alt<'a>(n: Node<'a, '_>) -> &'a str {
    for a in n.ancestors() {
        if matches!(a.name(), "inline" | "anchor") {
            return a.child("docPr").map_or("", |n| n.attr_s("descr").trim());
        }
        if a.name() == "shape" && a.tag_name().namespace() == Some(VML) {
            return a.attr_s("alt").trim();
        }
    }
    ""
}
/// Word 2003 equationxml 必须包含一个无附加标注的独立数学段落。
fn equation_xml(xml: &str) -> Option<String> {
    const W: &str = "http://schemas.microsoft.com/office/word/2003/wordml";
    let doc = opc::parse(xml).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name((W, "wordDocument"))
        || doc.descendants().any(|n| {
            n.is_comment()
                || matches!(
                    n.name(),
                    "annotation"
                        | "endnote"
                        | "footnote"
                        | "ftr"
                        | "hdr"
                        | "pict"
                        | "textbox"
                        | "txbxContent"
                )
        })
    {
        return None;
    }
    let mut paras = root.descendants().filter(|n| n.has_tag_name((W, "p")));
    let mut math = paras
        .next()?
        .children()
        .filter(|n| n.has_tag_name((opc::MATH, "oMathPara")));
    let eq = math
        .next()?
        .children()
        .find(|n| n.has_tag_name((opc::MATH, "oMath")))?;
    if paras.next().is_some()
        || math.next().is_some()
        || root
            .descendants()
            .filter(|n| n.has_tag_name((opc::MATH, "oMath")))
            .count()
            != 1
    {
        return None;
    }
    equation::omml(eq)
}
#[derive(Default)]
pub(super) struct Resources {
    pub image: equation::ImageDecoder,
    ole: equation::OoxmlEquationDecoder,
    cache: HashMap<[u8; 32], Option<String>>,
    size: usize,
}
#[derive(PartialEq, Eq, Clone, Copy, PartialOrd, Ord)]
pub(super) enum Kind {
    Omml,
    EquationXml,
    Ole,
    Picture,
    Text,
}
pub(super) type Tokens = Vec<(Kind, String)>;
impl State<'_, '_> {
    /// 对相同 VML 载荷仅计费一次，失败结果同样缓存。
    pub fn vml(&mut self, n: Node<'_, '_>) -> Result<Option<String>> {
        let Some(s) = n
            .attribute("equationxml")
            .filter(|s| !s.trim().is_empty() && n.has_tag_name((VML, "shape")))
        else {
            return Ok(None);
        };
        let single = limit(
            "docx.equationxml.MAX_ENTRY_BYTES",
            crate::ole::MAX_ENTRY_BYTES,
        );
        if s.len() > single {
            return Err(crate::ole::over(format!(
                "DOCX equationxml exceeds max_entry_bytes={single}"
            )));
        }
        let digest = Sha256::digest(s.as_bytes()).into();
        if let Some(val) = self.resources.cache.get(&digest) {
            return Ok(val.clone());
        }
        let total = limit("docx.equationxml.MAX_ASSET_TOTAL_BYTES", 128 << 20);
        self.resources.size += s.len();
        if self.resources.size > total {
            return Err(crate::ole::over(format!(
                "DOCX equationxml payloads exceed max_asset_total_bytes={total}"
            )));
        }
        let value = equation_xml(s);
        self.resources.cache.insert(digest, value.clone());
        Ok(value)
    }
    /// 只在嵌入且内容可见的 MathType 对象上尝试解析。
    pub fn object(&mut self, n: Node<'_, '_>, part: &Part) -> Result<Option<String>> {
        let prog = n
            .attribute("ProgID")
            .or_else(|| n.attribute("ProgId"))
            .unwrap_or_default();
        if !equation::equation_id(prog)
            || !n
                .attribute("Type")
                .filter(|s| !s.is_empty())
                .unwrap_or("Embed")
                .trim()
                .eq_ignore_ascii_case("embed")
            || n.attr_s("DrawAspect").trim().eq_ignore_ascii_case("icon")
        {
            return Ok(None);
        }
        let Some(data) = opc::relation_id(n)
            .and_then(|k| part.rel(k))
            .filter(|r| !r.external && r.kind.eq_ignore_ascii_case("oleObject"))
            .and_then(|r| self.pkg.optional(&r.target, MAX_PART))
        else {
            return Ok(None);
        };
        self.resources.ole.decode(&data, prog, false)
    }
    /// 优先检查图片内部可恢复的公式，普通插图由图像路径单独处理。
    fn image_formula(&mut self, n: Node<'_, '_>, part: &Part) -> Option<String> {
        let path = part.path(image_id(n)?)?;
        let data = self.pkg.optional(path, MAX_PART)?;
        self.resources
            .image
            .probe(&data, path, self.types.mime(path))
            .latex
    }
    /// 获取按原文排列的文本与公式序列，在兼容分支间选择最高优先级。
    fn collect(
        &mut self,
        n: Node<'_, '_>,
        part: &Part,
        out: &mut Tokens,
        depth: usize,
    ) -> Result<()> {
        if depth >= 256 {
            return Err(invalid("Word equation nesting too deep"));
        }
        let tag = n.name();
        if matches!(tag, "txbxContent" | "del" | "moveFrom" | "rt") {
            return Ok(());
        }
        if matches!(tag, "object" | "AlternateContent") {
            let mut best = None;
            for child in n.children().filter(|n| {
                n.is_element() && (tag == "object" || matches!(n.name(), "Choice" | "Fallback"))
            }) {
                let mut branch = vec![];
                self.collect(child, part, &mut branch, depth + 1)?;
                let rank = branch.iter().map(|v| v.0).min().unwrap_or(Kind::Text);
                if best.as_ref().is_none_or(|(r, _)| rank < *r) {
                    best = Some((rank, branch))
                }
            }
            if let Some((_, v)) = best {
                out.extend(v)
            }
            return Ok(());
        }
        let eq = match tag {
            "oMath"
                if matches!(
                    n.tag_name().namespace(),
                    Some(opc::MATH | "http://purl.oclc.org/ooxml/officeDocument/math")
                ) =>
            {
                (Kind::Omml, equation::omml(n))
            }
            "OLEObject" => (Kind::Ole, self.object(n, part)?),
            "shape" if let Some(s) = self.vml(n)? => (Kind::EquationXml, Some(s)),
            _ if picture(n) => (Kind::Picture, self.image_formula(n, part)),
            "t" | "sym" | "tab" | "ptab" | "br" | "cr" | "noBreakHyphen" => {
                let mut val = String::new();
                fields::add_text(n, false, &mut val);
                if !val.is_empty() {
                    out.push((Kind::Text, val))
                }
                return Ok(());
            }
            _ => {
                if let Some(mark) = self.marker(n, part) {
                    out.push((Kind::Text, mark.label.clone()))
                }
                for c in n.children().filter(Node::is_element) {
                    self.collect(c, part, out, depth + 1)?
                }
                return Ok(());
            }
        };
        if let Some(val) = eq.1 {
            out.push((eq.0, val))
        }
        Ok(())
    }
    /// 仅在至少解出一个公式时返回混合序列。
    pub fn tokens(&mut self, n: Node<'_, '_>, part: &Part) -> Result<Tokens> {
        if !n.descendants().any(|v| {
            matches!(
                v.name(),
                "oMath" | "OLEObject" | "blip" | "imagedata" | "shape"
            )
        }) {
            return Ok(vec![]);
        }
        let mut out = vec![];
        self.collect(n, part, &mut out, 0)?;
        if !out.iter().any(|t| t.0 != Kind::Text) {
            out.clear()
        }
        Ok(out)
    }
    /// 已被兼容分支内的公式替代时，不再重复输出预览资源。
    pub fn preview(&mut self, n: Node<'_, '_>, part: &Part) -> Result<bool> {
        if self.image_formula(n, part).is_some() {
            return Ok(true);
        }
        for parent in n.ancestors().skip(1) {
            if parent.name() == "shape" && self.vml(parent)?.is_some()
                || matches!(parent.name(), "object" | "AlternateContent")
                    && !self.tokens(parent, part)?.is_empty()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// 一段内重复引用同一张图片只输出一次，替代文本沿用首个有效位置。
    pub fn pictures(&mut self, refs: &[Node<'_, '_>], part: &Part) -> Result<()> {
        let mut seen = HashSet::new();
        for &n in refs {
            if self.preview(n, part)? {
                continue;
            }
            let Some(id) = image_id(n) else { continue };
            if !seen.insert(id) {
                continue;
            }
            let Some(path) = part.path(id) else { continue };
            let Some(data) = self.pkg.optional(path, MAX_PART) else {
                continue;
            };
            if let Some(uri) =
                self.resources
                    .image
                    .preview(&data, path, self.types.mime(path), None)
            {
                let mut image = json!({"type":"image","image_base64":uri});
                let desc = alt(n);
                if !desc.is_empty() {
                    image["content"] = json!(desc)
                }
                self.page().push(image)
            }
        }
        Ok(())
    }
}
