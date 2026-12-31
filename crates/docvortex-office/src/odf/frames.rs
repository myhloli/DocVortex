//! ODF 图片、文本框、内联公式和独立图表。仅允许包内对象引用。
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::content::mathml::mathml_to_latex;
use docvortex_formats::images::{image_uri, svg_uri};
/// 统一 SVG 长度到 point，无法识别的单位不参与布局或渲染提示。
pub fn length(s: &str) -> f64 {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*([+-]?(?:\d+(?:\.\d*)?|\.\d+))(cm|mm|in|pt|pc|px)?\s*$").unwrap()
    });
    let Some(m) = RE.captures(s) else { return 0. };
    let factor = match m.get(2).map(|w| w.as_str()) {
        Some("pc") => 12.,
        Some("in") => 72.,
        Some("cm") => 72. / 2.54,
        Some("mm") => 72. / 25.4,
        Some("px") => 0.75,
        _ => 1.,
    };
    m[1].parse::<f64>().unwrap_or_default() * factor
}
/// 只有宽高都明确时才使用框尺寸按 200 DPI 渲染 SVG。
fn size(n: Node<'_, '_>) -> Option<[u32; 2]> {
    let dims = ["width", "height"].map(|key| length(n.attr(SVG, key)));
    dims.iter()
        .all(|&n| n > 0. && n.is_finite())
        .then(|| dims.map(|v| (v / 72. * 200.).round_ties_even().max(1.) as u32))
}
/// 显式声明的 SVG 和 SVM 各用独立的预览失败图，其余交给 Office 公共图片模块。
fn serialize(data: &[u8], name: &str, mime: &str, hint: Option<[u32; 2]>) -> Option<String> {
    let typ = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let ext = name
        .rsplit_once('.')
        .map(|v| v.1.to_ascii_lowercase())
        .unwrap_or_default();
    if typ == "image/svg+xml" || ext == "svg" {
        return svg_uri(data, hint).or_else(|| {
            image_uri(
                include_bytes!("../../../../resources/office/odf-svg.jpg"),
                "image/jpeg",
            )
        });
    }
    if ext == "svm" || typ.contains("gdimetafile") || data.starts_with(b"VCLMTF") {
        return image_uri(
            include_bytes!("../../../../resources/office/odf-svm.jpg"),
            "image/jpeg",
        );
    }
    crate::images::serialize_office_image(data, name, mime, None, false)
}
type Frame = (Option<Atom>, Vec<Value>);
impl Parser<'_, '_, '_, '_> {
    /// 先按链接读取包内图片，未找到时才解码内嵌 Base64，保留替代标题和描述。
    fn image(&mut self, n: Node<'_, '_>) -> Result<(Option<String>, String)> {
        let part = package::resolve(n.attr(XLINK, "href"), &self.base, false);
        let mut data = if let Some(name) = &part {
            self.pkg.asset(name)?
        } else {
            None
        };
        if data.is_none()
            && let Some(binary) = n.find(OFFICE, "binary-data").and_then(|e| e.text())
        {
            let b = binary.split_whitespace().collect::<String>();
            data = STANDARD.decode(b).ok().map(Arc::from)
        }
        let parent = n.parent_element();
        let alt = ["title", "desc"]
            .iter()
            .filter_map(|key| parent?.child(SVG, key))
            .map(|e| e.value().trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let uri = data.filter(|v| !v.is_empty()).and_then(|bytes| {
            let name = part.as_deref().unwrap_or_default();
            let mime = self.pkg.types.get(name).map_or("", String::as_str);
            serialize(&bytes, name, mime, parent.and_then(size))
        });
        Ok((uri, alt))
    }
    /// 图表嵌套读取时切换相对路径，循环引用不再进入对象。共享注释与展开预算。
    fn object(
        &mut self,
        path: String,
        preview: Option<Node<'_, '_>>,
        loaded: &mut Option<(Option<String>, String)>,
    ) -> Result<Option<Frame>> {
        if self.objects.len() >= 64 || self.objects.contains(&path) {
            return Ok(None);
        }
        let src = self.pkg.source(&path, false)?;
        let Some(doc) = package::parse(src.as_deref(), &path, false)? else {
            return Ok(None);
        };
        let root = doc.root_element();
        if let Some(tex) = root
            .descendants()
            .find(|n| n.tag() == (MATH, "math"))
            .and_then(mathml_to_latex)
            .filter(|s| !s.is_empty())
        {
            return Ok(Some((Some(Atom::Math(tex)), vec![])));
        }
        if let Some(n) = preview {
            *loaded = Some(self.image(n)?)
        }
        self.objects.insert(path.clone());
        let prev = std::mem::replace(&mut self.base, path);
        let result = table::chart(self, root, loaded.as_ref().and_then(|v| v.0.as_deref()));
        self.objects.remove(&self.base);
        self.base = prev;
        Ok(result?.map(|v| (None, vec![v])))
    }
    /// 优先还原数学和图表语义，随后处理文本框、表格和备用图。
    pub fn frame(&mut self, n: Node<'_, '_>) -> Result<Frame> {
        let preview = n.find(DRAW, "image");
        let mut loaded = None;
        if let Some(obj) = n.find(DRAW, "object") {
            if let Some(math) = obj.find(MATH, "math") {
                if let Some(tex) = mathml_to_latex(math).filter(|s| !s.is_empty()) {
                    return Ok((Some(Atom::Math(tex)), vec![]));
                }
            } else if let Some(path) = package::resolve(obj.attr(XLINK, "href"), &self.base, true)
                && let Some(frame) = self.object(path, preview, &mut loaded)?
            {
                return Ok(frame);
            }
        }
        if let Some(tb) = n.find(DRAW, "text-box") {
            return Ok((None, self.container(tb)?));
        }
        if let Some(t) = n.find(TABLE, "table")
            && let Some(v) = self.table(t)?
        {
            return Ok((None, vec![v]));
        }
        if loaded.is_none()
            && let Some(p) = preview
        {
            loaded = Some(self.image(p)?)
        }
        let (uri, alt) = loaded.unwrap_or_default();
        if let Some(uri) = uri {
            let v = inline::image_block(&uri, &alt);
            return Ok((Some(Atom::Image(uri, alt)), vec![v]));
        }
        Ok((
            (!alt.is_empty()).then_some(Atom::Text(alt, Style::default(), None)),
            vec![],
        ))
    }
    /// 独立框中的公式由行内节点提升为公式块，无法渲染的预览保留替代文本。
    pub fn frame_blocks(&mut self, n: Node<'_, '_>) -> Result<Vec<Value>> {
        let (atom, blocks) = self.frame(n)?;
        if !blocks.is_empty() {
            return Ok(blocks);
        }
        if let Some(a) = atom {
            if let Atom::Math(tex) = a {
                return Ok(vec![json!({"type":"equation","content":tex})]);
            }
            let content = inline::model(&[a])?;
            if !content.is_empty() {
                return Ok(vec![json!({"type":"text","content":content})]);
            }
        }
        Ok(vec![])
    }
}
