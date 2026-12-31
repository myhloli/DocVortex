//! 按物理页顺序展开模板和复合图元，保留来源范围、图层、绘制顺序及排序屏障。
use super::{
    geometry::*,
    images::{Picture, picture, uri},
    package::{Archive, El, Element, resolve},
    path::{self, Axis},
    resources::{Resources, Style},
    text::{Line, Text},
    vector::{self, Clips, Vector},
    *,
};
use docvortex_common::unicode::repr;
use docvortex_schema::Diagnostic;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Scene {
    pub index: usize,
    pub physical: BBox,
    pub content: Option<BBox>,
    pub lines: Vec<Line>,
    pub axes: Vec<Axis>,
    pub images: Vec<Picture>,
    pub diagnostics: Vec<Diagnostic>,
    vectors: Vec<Vector>,
    unsupported: bool,
    has_objects: bool,
}
impl Scene {
    /// 仅允许不支持的路径向量作为非致命诊断，资源超限必须向外传播。
    fn unsupported(&mut self, e: DocumentError) -> Result<()> {
        if e.format == Some(FormatException::OfdResourceLimitError) {
            return Err(e);
        }
        self.unsupported = true;
        self.diagnostics.push(Diagnostic::new(
            "ofd_vector_unsupported",
            e.message,
            Some(self.index),
        ));
        Ok(())
    }
    /// 纯矢量页面没有可读文本对象，保留视觉内容，明确无 OCR。
    fn finish(&mut self, archive: &Archive<'_>) -> Result<()> {
        if !self.has_objects && !self.vectors.is_empty() && !self.unsupported {
            let page = Some(self.index);
            let (size, reduced) = vector::size(self.physical);
            if reduced {
                self.diagnostics.push(Diagnostic::new(
                    "ofd_vector_downscaled",
                    "Vector page was downscaled to the raster size limit",
                    page,
                ))
            }
            match vector::render(&self.vectors, self.physical, size, archive) {
                Ok(Some(data)) => {
                    self.images.push(Picture {
                        bbox: self.physical,
                        payload: Some(uri(&data, "png")),
                        order: 0,
                    });
                    self.diagnostics.push(Diagnostic::new(
                        "ofd_vector_rasterized",
                        "Vector-only page preserved as an image; no text recognition was performed",
                        page,
                    ));
                }
                Err(e) if e.format == Some(FormatException::OfdResourceLimitError) => {
                    return Err(e);
                }
                Err(e) => self.diagnostics.push(Diagnostic::new(
                    "ofd_vector_render_failed",
                    e.message,
                    page,
                )),
                Ok(None) => {}
            }
        }
        self.vectors = vec![];
        Ok(())
    }
}
#[derive(Clone)]
pub(crate) struct Context {
    pub m: Matrix,
    pub clip: BBox,
    pub layer: String,
    pub template: Option<usize>,
    style: Style,
    clips: Clips,
}
impl Context {
    /// 对象边界先在父坐标系裁剪，再按边界原点及 CTM 更新子坐标。
    fn child(&self, node: El<'_>) -> Option<Self> {
        let mut next = self.clone();
        if let Some(b) = rect(node.attr("Boundary")) {
            next.clip = intersect(self.clip, transform(b, self.m)?)?;
            next.m = compose(self.m, translation(b));
        }
        next.m = compose(next.m, matrix(node.attr("CTM")));
        Some(next)
    }
}
/// 局部页面大小优先于 CommonData。Area 存在时不再切换到同级 PageArea。
fn area(node: El<'_>, name: &str) -> Option<BBox> {
    let area = node.find("Area").or_else(|| node.find("PageArea"))?;
    rect(&area.find(name)?.content())
}
/// 仅在单节点、正交角和有可信原始基线时允许源序参与跨碎片排序。
fn source_evidence(
    lines: &mut [Line],
    node: El<'_>,
    ctx: &Context,
    container: usize,
    index: usize,
) {
    let [line] = lines else { return };
    if line.dy
        || line.angle % 90 != 0
        || !line.size.is_finite()
        || line.origins.is_empty()
        || node.elements().filter(|n| n.name() == "TextCode").count() != 1
    {
        return;
    }
    let Some(b) = rect(node.attr("Boundary")).and_then(|v| transform(v, ctx.m)) else {
        return;
    };
    let axis = usize::from(line.angle % 180 == 0);
    if b[axis + 2] - b[axis] > 1.5 * line.size {
        return;
    }
    let Some(source) = intersect(b, ctx.clip) else {
        return;
    };
    let (lo, hi) = line
        .origins
        .iter()
        .map(|p| p[axis])
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(x, y), n| {
            (n.min(x), n.max(y))
        });
    if hi - lo <= 0.2 * line.size {
        line.source = Some(source);
        line.interval = Some([container, index, index]);
    }
}

struct Builder<'a> {
    archive: &'a Archive<'a>,
    text: Text<'a>,
    paths: path::Budget,
    order: usize,
    container: usize,
    composites: Vec<usize>,
}
impl<'a> Builder<'a> {
    /// 在整个文档中保留同一资源预算，所有嵌套引用均纳入递归深度和循环检查。
    fn walk(
        &mut self,
        node: El<'_>,
        ctx: &Context,
        res: &Resources<'_>,
        scene: &mut Scene,
        depth: usize,
    ) -> Result<()> {
        if depth > 64 {
            return Err(exceeded("max_object_recursion=64"));
        }
        let container = self.container;
        self.container += 1;
        for (idx, n) in node.children().filter(|n| !n.is_text()).enumerate() {
            if !n.is_element() {
                continue;
            }
            match n.name() {
                "TextObject" => {
                    scene.has_objects = true;
                    let style = res.style(n, &ctx.style)?;
                    let mut lines =
                        self.text
                            .lines(n, ctx, res, self.archive, self.order, &style)?;
                    source_evidence(&mut lines, n, ctx, container, idx);
                    self.order += lines.len().max(1);
                    scene.lines.append(&mut lines)
                }
                "ImageObject" => {
                    scene.has_objects = true;
                    if let Some(image) = picture(
                        n,
                        ctx.m,
                        ctx.clip,
                        &res.style(n, &ctx.style)?,
                        res,
                        self.archive,
                        self.order,
                    )? {
                        scene.images.push(image)
                    }
                    self.order += 1;
                }
                "PathObject" => {
                    let style = res.style(n, &ctx.style)?;
                    match vector::build(n, ctx.m, ctx.clip, style, &mut self.paths, &ctx.clips) {
                        Ok(Some(v)) => {
                            scene.axes.extend(path::axes(
                                &v.commands,
                                v.transform,
                                v.boundary,
                                &v.style,
                                self.order,
                            ));
                            if !scene.has_objects {
                                scene.vectors.push(v)
                            }
                        }
                        Err(e) => scene.unsupported(e)?,
                        Ok(None) => {}
                    }
                    self.order += 1;
                }
                role @ ("Layer" | "PageBlock" | "CompositeObject") => {
                    let (content, id) = if role == "CompositeObject" {
                        let Some(id) = n.number("ResourceID") else {
                            continue;
                        };
                        let Some(unit) = res.composite(id) else {
                            log::warn!("OFD_COMPOSITE_MISSING: resource_id={id}");
                            continue;
                        };
                        if self.composites.contains(&id) {
                            return Err(parse_error(format!(
                                "OFD CompositeObject cycle detected at id={id}"
                            )));
                        }
                        (unit.find("Content"), Some(id))
                    } else {
                        (Some(n), None)
                    };
                    let mut child = if role == "Layer" {
                        let mut c = ctx.clone();
                        c.layer = n
                            .attribute("Type")
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Body")
                            .to_owned();
                        c
                    } else if let Some(c) = ctx.child(n) {
                        c
                    } else {
                        continue;
                    };
                    child.style = res.style(n, &ctx.style)?;
                    match vector::clips(n, child.m, &mut self.paths) {
                        Ok(clips) => child.clips.extend(clips),
                        Err(e) => scene.unsupported(e)?,
                    }
                    if let Some(content) = content {
                        if let Some(id) = id {
                            self.composites.push(id)
                        }
                        self.walk(content, &child, res, scene, depth + 1)?;
                        if id.is_some() {
                            self.composites.pop();
                        }
                    }
                }
                _ => self.walk(n, ctx, res, scene, depth + 1)?,
            }
        }
        Ok(())
    }
    /// 页面和模板局部资源可覆盖上级。没有覆盖时直接借用上级资源表。
    fn local(
        &self,
        name: &str,
        root: El<'_>,
        base: &Resources<'a>,
    ) -> Result<Option<Resources<'a>>> {
        let Some(n) = root.find("PageRes") else {
            return Ok(None);
        };
        let mut overlay = base.clone();
        overlay.add(self.archive, &self.archive.location(name, n)?)?;
        Ok(Some(overlay))
    }
    /// 插入模板内容，透明保留图层及模板标识。
    fn template(
        &mut self,
        node: El<'_>,
        map: &HashMap<usize, String>,
        ctx: &Context,
        res: &Resources<'a>,
        scene: &mut Scene,
    ) -> Result<()> {
        let Some(id) = node.number("TemplateID") else {
            return Ok(());
        };
        let Some(name) = map.get(&id) else {
            log::warn!("OFD_TEMPLATE_MISSING: template_id={id}");
            return Ok(());
        };
        let doc = self.archive.ofd_xml(name)?;
        let root = doc.root_element();
        let local = self.local(name, root, res)?;
        if let Some(content) = root.find("Content") {
            self.walk(
                content,
                &Context {
                    template: Some(id),
                    ..ctx.clone()
                },
                local.as_ref().unwrap_or(res),
                scene,
                0,
            )?;
        }
        Ok(())
    }
    /// 先校验所有页的引用，再依次展开背景模板、正文及前景模板。
    fn document(&mut self, part: &str, scenes: &mut Vec<Scene>) -> Result<()> {
        let doc = self.archive.ofd_xml(part)?;
        let root = doc.root_element();
        let common = root.find("CommonData");
        let mut resources = Resources::default();
        let mut templates = HashMap::new();
        if let Some(common) = common {
            for key in ["PublicRes", "DocumentRes"] {
                if let Some(n) = common.child(key) {
                    resources.add(self.archive, &self.archive.location(part, n)?)?
                }
            }
            for node in common
                .descendants()
                .filter(|n| n.is_element() && n.name() == "TemplatePage")
            {
                if let (Some(id), Some(name)) =
                    (node.number("ID"), resolve(part, node.attr("BaseLoc")))
                {
                    templates.insert(id, name);
                }
            }
        }
        let max = limit("ofd.scene.MAX_PAGE_COUNT", 10_000);
        let refs = root
            .find("Pages")
            .ok_or_else(|| malformed(format!("{} has no Pages", repr(part))))?;
        let mut names = vec![];
        for page in refs.elements().filter(|n| n.name() == "Page") {
            if scenes.len() + names.len() >= max {
                return Err(exceeded(format!("max_page_count={max}")));
            }
            let name = resolve(part, page.attr("BaseLoc"))
                .filter(|s| self.archive.contains(s))
                .ok_or_else(|| malformed(format!("invalid page BaseLoc in {}", repr(part))))?;
            names.push(name);
        }
        let physical = common.and_then(|n| area(n, "PhysicalBox"));
        let content = common.and_then(|n| area(n, "ContentBox"));
        for name in names {
            let page = self.archive.ofd_xml(&name)?;
            let root = page.root_element();
            let physical = area(root, "PhysicalBox")
                .or(physical)
                .ok_or_else(|| malformed(format!("page {} has no PhysicalBox", repr(&name))))?;
            let mut scene = Scene {
                index: scenes.len(),
                physical,
                content: area(root, "ContentBox").or(content),
                ..Default::default()
            };
            let overlay = self.local(&name, root, &resources)?;
            let res = overlay.as_ref().unwrap_or(&resources);
            let ctx = Context {
                m: ID,
                clip: physical,
                layer: "Body".into(),
                template: None,
                style: Style::default(),
                clips: vec![],
            };
            for foreground in [false, true] {
                if foreground && let Some(content) = root.find("Content") {
                    self.walk(content, &ctx, res, &mut scene, 0)?
                }
                for n in root.descendants().filter(|n| {
                    n.is_element()
                        && n.name() == "Template"
                        && n.attr("ZOrder").eq_ignore_ascii_case("foreground") == foreground
                }) {
                    self.template(n, &templates, &ctx, res, &mut scene)?
                }
            }
            scenes.push(scene);
        }
        Ok(())
    }
}
/// 展开字形和轴线后再生成纯矢量图片，保证共享资源预算与诊断顺序一致。
pub(crate) fn expand(archive: &Archive<'_>) -> Result<Vec<Scene>> {
    let mut builder = Builder {
        archive,
        text: Text::default(),
        paths: path::Budget::default(),
        order: 0,
        container: 0,
        composites: vec![],
    };
    let mut scenes = vec![];
    for doc in archive.documents()? {
        builder.document(&doc.part, &mut scenes)?
    }
    Ok(scenes)
}
/// 在所有物理页结构校验完毕后生成纯矢量图片。
pub(crate) fn build(data: &[u8]) -> Result<Vec<Scene>> {
    let archive = Archive::open(data)?;
    let mut scenes = expand(&archive)?;
    for scene in &mut scenes {
        scene.finish(&archive)?
    }
    Ok(scenes)
}
