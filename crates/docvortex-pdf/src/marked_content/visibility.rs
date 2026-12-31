//! 对图层作有限次实际绘制差分。只有可证实的完全遮挡和同一图体组件才允许移除来源块。
use super::*;
use crate::objects::occlusion::{self as oc, Patch};
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::geometry::{area, intersection, normalize_to_int_bbox};
use docvortex_image::{ImageArray, ImageFormat, crop_pil_image, encode_image};
use docvortex_schema::RawBlock;
use indexmap::IndexMap;
use serde_json::{Value, json};

const MAX_PROOFS: usize = 4;
const MAX_PIXELS: i64 = 2_000_000;
type Node<'a> = PageNode<'a, 'a>;
/// 与原页面 WebP 图像导出共用相同质量和颜色通道。
fn uri(img: &ImageArray) -> Result<String> {
    let data = encode_image(img, ImageFormat::Webp)?.data;
    Ok(format!("data:image/webp;base64,{}", STANDARD.encode(data)))
}
/// 把归一化的框投影到整页像素栅格，不重新缩放裁片。
fn patch(g: PageGeometry, rect: Box4) -> Option<Patch> {
    let scale = oc::primary([g.width, g.height]);
    let [w, h] = [g.width, g.height].map(|v| (v * scale).ceil() as usize);
    let pixels = std::array::from_fn::<_, 4, _>(|i| rect[i] * [w, h][i % 2] as f64);
    let [x, y, r, b] = normalize_to_int_bbox(pixels, Some([h, w])).ok()??;
    if (r - x) * (b - y) > MAX_PIXELS {
        return None;
    }
    let crop = [x, h as i64 - b, w as i64 - r, y].map(|v| (v as f64 - 0.5).max(0.) / scale);
    Patch::from_crop(g, scale, crop)
}
/// 只在唯一、顶层且没有 MCID 的底图上验证说明框覆盖，开孔或半透明时保守保留原件。
pub fn visible_callout_underlay(
    page: &PdfPage<'_>,
    base: Box4,
    note: Box4,
    normalized: Box4,
) -> Result<Option<String>> {
    let g = page.geometry;
    if g.rotation != 0 {
        return Ok(None);
    }
    let Some(p) = patch(g, normalized) else {
        return Ok(None);
    };
    let all = page.inner.image_nodes(15).map_err(read_error)?;
    let mut candidates = all
        .iter()
        .filter(|n| objects::image_region(n, g) == Some(base));
    let Some(n) = candidates.next() else {
        return Ok(None);
    };
    if candidates.next().is_some() || n.depth != 0 || n.marked_content_id().is_none_or(|id| id >= 0)
    {
        return Ok(None);
    }
    let Some(mut original) = p.render(page, false, &[])? else {
        return Ok(None);
    };
    let Some(absent) = p.render(page, false, &[n])? else {
        return Ok(None);
    };
    let mut ink = 0;
    for (i, (pixel, other)) in original
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip(absent.as_chunks::<3>().0)
        .enumerate()
    {
        let [x, y] = p.point(i, [g.width, g.height]);
        let over = x >= note[0] && x < note[2] && y >= note[1] && y < note[3];
        let delta = (0..3).map(|k| pixel[k].abs_diff(other[k])).max().unwrap();
        if over && delta > 4 {
            return Ok(None);
        }
        if !over && delta > 16 {
            ink += 1
        }
        if over || delta == 0 {
            *pixel = [255; 3]
        }
    }
    if ink < 32 || (ink as f64) < 0.035 * (original.len() / 3) as f64 {
        return Ok(None);
    }
    let image = ImageArray::new(p.region[2] as usize, p.region[3] as usize, 3, original)?;
    uri(&image).map(Some)
}
impl PdfDocument {
    /// 只在页面请求时打开，输出的 URI 不再依赖原始页。
    pub fn visible_callout_underlay(
        &self,
        index: usize,
        base: Box4,
        note: Box4,
        normalized: Box4,
    ) -> Result<Option<String>> {
        visible_callout_underlay(
            &self.page(index).map_err(read_error)?,
            base,
            note,
            normalized,
        )
    }
}
#[derive(Default)]
pub struct MarkedVisualOptions<'a> {
    pub marked_page: Option<&'a MarkedPage>,
    pub background_members: BTreeSet<usize>,
    pub frame_parents: BTreeMap<String, String>,
    pub raster_sibling_parents: BTreeMap<String, String>,
}
struct Block<'a> {
    index: usize,
    kind: &'a str,
    rect: Option<Box4>,
    id: &'a str,
    parent: Option<&'a str>,
    members: BTreeSet<usize>,
    linked: bool,
    component: bool,
}
impl<'a> Block<'a> {
    /// 模型标记仅借用一次，后续图层判别不依赖原始 JSON 的可变地址。
    fn new(index: usize, raw: &'a RawBlock) -> Self {
        let m = raw.get("_pdf_structure").unwrap_or(&Value::Null);
        let field = |k: &str| m[k].as_str().filter(|s| !s.is_empty());
        Self {
            index,
            kind: raw.get("type").and_then(Value::as_str).unwrap_or_default(),
            rect: raw
                .get("bbox")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            id: field("node_id").unwrap_or_default(),
            parent: field("visual_parent").or_else(|| field("inferred_visual_parent")),
            members: m["members"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_u64().map(|n| n as usize))
                .collect(),
            linked: field("link_target").is_some(),
            component: field("component_node_id").is_some(),
        }
    }
    /// 只有有明确对象成员的插图和公式可以独立渲染。
    fn candidate(&self) -> bool {
        matches!(self.kind, "image" | "equation") && !self.members.is_empty()
    }
    /// 匹配单个有效的根图像，排除 Form 中重复调用的图像对象。
    fn raster(&self, page: &MarkedPage) -> Option<(usize, Box4)> {
        if self.kind != "image" {
            return None;
        }
        let mut images = self
            .members
            .iter()
            .filter_map(|&i| page.objects.get(i))
            .filter(|o| o.kind == 3);
        let o = images.next()?;
        let rect = o.bbox?;
        (images.next().is_none() && o.occurrence.is_empty() && area(rect) > 0.)
            .then_some((o.index, rect))
    }
}
struct View<'a> {
    page: &'a PdfPage<'a>,
    marked: &'a MarkedPage,
    nodes: &'a [Node<'a>],
    blocks: &'a [Block<'a>],
    parents: &'a BTreeMap<String, String>,
    attached: HashSet<&'a str>,
}
#[derive(Clone, Copy)]
struct Pair {
    lower: usize,
    upper: usize,
    base: usize,
    top: usize,
}
struct Proof {
    pixels: Vec<u8>,
    mask: Vec<bool>,
    width: usize,
    components: Vec<usize>,
}
/// 判断包含关系时按实际页面尺寸给出半点的坐标容差。
fn inside(a: Box4, b: Box4, size: Size) -> bool {
    [a[0] - b[0], a[1] - b[1], b[2] - a[2], b[3] - a[3]]
        .iter()
        .enumerate()
        .all(|(i, v)| v * size[i % 2] >= -0.5)
}
impl View<'_> {
    /// 同级标记图体中检查随后八个覆盖候选，只有移除下层不变且上层仍可见时才隐藏。
    fn covered(&self, parents: &BTreeMap<String, String>) -> Result<HashSet<usize>> {
        let mut siblings = IndexMap::<_, Vec<_>>::new();
        for b in self.blocks {
            if let Some(parent) = parents.get(b.id)
                && !self.attached.contains(b.id)
                && !b.linked
                && b.members.len() == 1
                && let Some((n, rect)) = b.raster(self.marked)
            {
                siblings.entry(parent).or_default().push((n, rect, b));
            }
        }
        let mut hidden = HashSet::new();
        let mut attempts = 0;
        let g = self.page.geometry;
        for items in siblings.values_mut() {
            items.sort_by_key(|v| v.0);
            for (i, &(n, rect, block)) in items.iter().enumerate() {
                for &(j, upper, _) in items.iter().skip(i + 1).take(8) {
                    if area(rect) < 0.55 * area(upper) || !oc::covers(rect, upper) {
                        continue;
                    }
                    if attempts >= MAX_PROOFS {
                        return Ok(hidden);
                    }
                    attempts += 1;
                    if hidden.contains(&block.index)
                        || rect[0] < 0.
                        || rect[1] < 0.
                        || rect[2] > g.width
                        || rect[3] > g.height
                    {
                        continue;
                    }
                    let (low, high) = (&self.nodes[n], &self.nodes[j]);
                    if !oc::fully_obscured(self.page, low, high, rect)? {
                        continue;
                    }
                    if let Some(crop) = block.rect.and_then(|b| patch(g, b))
                        && let Some(original) = crop.render(self.page, false, &[])?
                        && let Some(absent) = crop.render(self.page, false, &[high])?
                        && original != absent
                    {
                        hidden.insert(block.index);
                    }
                }
            }
        }
        Ok(hidden)
    }
    /// 后绘图片需覆盖前图的明确部分，嵌套不清或候选过多时不据此改变原布局。
    fn pairs(&self, hidden: &HashSet<usize>) -> Vec<Pair> {
        let images = self
            .blocks
            .iter()
            .filter(|b| !hidden.contains(&b.index))
            .filter_map(|b| b.raster(self.marked).map(|(i, r)| (b, i, r)))
            .collect::<Vec<_>>();
        let mut pairs = Vec::new();
        for &(base, lower, b) in &images {
            for &(top, upper, a) in &images {
                if top.members.first() <= base.members.last()
                    || !(0.35..=0.95).contains(&(area(a) / area(b)))
                    || !inside(a, b, [1., 1.])
                {
                    continue;
                }
                pairs.push(Pair {
                    lower,
                    upper,
                    base: base.index,
                    top: top.index,
                });
                if pairs.len() > MAX_PROOFS {
                    return Vec::new();
                }
            }
        }
        pairs
    }
    /// 局部帧保留整页采样相位，隐藏条件始终排除 Form 容器。
    fn render(&self, p: Patch, alpha: bool, hide: impl Fn(usize) -> bool) -> Result<Vec<u8>> {
        let hidden = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(i, n)| n.kind() != NodeKind::Form && hide(*i))
            .map(|(_, n)| n)
            .collect::<Vec<_>>();
        self.page
            .inner
            .render_isolated(p.full, p.region, alpha, &hidden)
            .map_err(read_error)
    }
    /// 隔离位图的透明度提供可见或完全不透明两种独立证据。
    fn opacity(&self, p: Patch, index: usize, solid: bool) -> Result<Vec<bool>> {
        Ok(self
            .render(p, true, |i| i != index)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| if solid { px[3] == 255 } else { px[3] > 0 })
            .collect())
    }
    /// 仅接纳同父框架、未被其他结构引用且不含文本的图形组件。
    fn eligible(&self, b: &Block<'_>, parent: &str) -> bool {
        b.kind == "image"
            && self.parents.get(b.id).is_some_and(|p| p == parent)
            && !self.attached.contains(b.id)
            && !b.linked
            && !b.component
            && !b.members.is_empty()
            && b.members.iter().all(|&i| self.marked.objects[i].kind != 1)
    }
    /// 关闭组成对象后必须有实际贡献，且贡献像素全部位于已证实的覆盖区内。
    fn absorbed(&self, b: &Block<'_>, actual: &[u8], covered: &[bool], p: Patch) -> Result<bool> {
        let without = self.render(p, false, |i| b.members.contains(&i))?;
        let mut any = false;
        for ((orig, new), &mask) in actual
            .as_chunks::<3>()
            .0
            .iter()
            .zip(without.as_chunks::<3>().0)
            .zip(covered)
        {
            if orig != new {
                if !mask {
                    return Ok(false);
                }
                any = true
            }
        }
        Ok(any)
    }
    /// 有竞争的图片或文字不能被吸收，后续矢量部件最多验证四个。
    fn components(
        &self,
        pair: Pair,
        actual: &[u8],
        covered: &[bool],
        p: Patch,
    ) -> Result<Vec<usize>> {
        let (base, top) = (&self.blocks[pair.base], &self.blocks[pair.top]);
        let (Some(parent), Some(bounds)) = (self.parents.get(base.id), top.rect) else {
            return Ok(vec![]);
        };
        if !self.eligible(base, parent) || !self.eligible(top, parent) {
            return Ok(vec![]);
        }
        let others = || {
            self.blocks
                .iter()
                .filter(|b| b.index != pair.base && b.index != pair.top)
        };
        if others().any(|b| {
            matches!(b.kind, "image" | "chart" | "table" | "equation")
                && !self.eligible(b, parent)
                && b.rect
                    .is_some_and(|r| area(intersection(r, bounds)) >= 0.75 * area(bounds))
        }) {
            return Ok(vec![]);
        }
        if !self.absorbed(top, actual, covered, p)? {
            return Ok(vec![]);
        }
        let mut merged = vec![pair.top];
        for b in others()
            .filter(|b| {
                self.eligible(b, parent)
                    && b.members.first() > top.members.last()
                    && b.rect.is_some_and(|r| inside(r, bounds, self.marked.size))
                    && b.members.iter().all(|&i| self.marked.objects[i].kind != 3)
            })
            .take(MAX_PROOFS)
        {
            if self.absorbed(b, actual, covered, p)? {
                merged.push(b.index)
            }
        }
        Ok(merged)
    }
    /// 从原页、隔离透明通道及隐藏下层后的像素三者求证可替换区域。
    fn prove(&self, pair: Pair) -> Result<Option<Proof>> {
        let (base, top) = (&self.blocks[pair.base], &self.blocks[pair.top]);
        let (lower, upper) = (&self.nodes[pair.lower], &self.nodes[pair.upper]);
        let Some(p) = base.rect.and_then(|b| patch(self.page.geometry, b)) else {
            return Ok(None);
        };
        if !oc::axis(lower) || !oc::axis(upper) || upper.has_transparency() {
            return Ok(None);
        }
        let mut mask = self.opacity(p, pair.upper, true)?;
        if (mask.iter().filter(|&&b| b).count() as f64) < 0.3 * mask.len() as f64 {
            return Ok(None);
        }
        let ink = self.opacity(p, pair.lower, false)?;
        let pixels = self.render(p, false, |_| false)?;
        let without = self.render(p, false, |i| i == pair.lower)?;
        let mut visible = 0;
        let mut total = 0;
        for (((a, b), &inside), active) in pixels
            .as_chunks::<3>()
            .0
            .iter()
            .zip(without.as_chunks::<3>().0)
            .zip(&ink)
            .zip(&mut mask)
        {
            visible += usize::from(inside && a != b);
            total += usize::from(inside);
            *active &= inside && a == b
        }
        if visible < 16 || (visible as f64) < 0.005 * total as f64 || !mask.iter().any(|&v| v) {
            return Ok(None);
        }
        let components = self.components(pair, &pixels, &mask, p)?;
        let foreign = |i: usize| {
            i > pair.lower
                && self.nodes[i].kind() == NodeKind::Text
                && !base.members.contains(&i)
                && !top.members.contains(&i)
        };
        let pixels = if (0..self.nodes.len()).any(foreign) {
            self.render(p, false, foreign)?
        } else {
            pixels
        };
        Ok(Some(Proof {
            pixels,
            mask,
            width: p.region[2] as usize,
            components,
        }))
    }
    /// 只有唯一的覆盖和组件所有者才允许改变结构归属。
    fn patches(&self, hidden: &HashSet<usize>) -> Result<HashMap<usize, Proof>> {
        let pairs = self.pairs(hidden);
        let mut patches = HashMap::new();
        let mut claims = HashMap::new();
        for pair in &pairs {
            if pairs.iter().filter(|p| p.base == pair.base).count() == 1
                && let Some(proof) = self.prove(*pair)?
            {
                for &i in &proof.components {
                    *claims.entry(i).or_insert(0) += 1
                }
                patches.insert(pair.base, proof);
            }
        }
        let keys: HashSet<_> = patches.keys().copied().collect();
        for proof in patches.values_mut() {
            if proof
                .components
                .iter()
                .any(|i| claims[i] != 1 || keys.contains(i))
            {
                proof.components.clear()
            }
        }
        Ok(patches)
    }
}
/// 仅对掌握遮挡证明的像素回贴页面可见值，保留原裁片边缘。
fn paste(crop: &mut ImageArray, proof: &Proof) {
    let [w, h] = crop.size();
    for (i, &active) in proof.mask.iter().enumerate() {
        if !active {
            continue;
        }
        let (x, y) = (i % proof.width, i / proof.width);
        if x < w && y < h {
            let p = (y * w + x) * 3;
            crop.pixels_mut()[p..p + 3].copy_from_slice(&proof.pixels[3 * i..3 * i + 3])
        }
    }
}
/// 只显示指定成员及背景，关闭其他原生叶对象，并在隔离状态下求自适应渲染尺寸。
fn render_one(
    page: &PdfPage<'_>,
    nodes: &[Node<'_>],
    block: &Block<'_>,
    background: &BTreeSet<usize>,
    proof: Option<&Proof>,
) -> Result<String> {
    let hidden = nodes
        .iter()
        .enumerate()
        .filter(|(i, n)| {
            n.kind() != NodeKind::Form && !block.members.contains(i) && !background.contains(i)
        })
        .map(|(_, v)| v)
        .collect::<Vec<_>>();
    let opts = if proof.is_some() {
        RasterOptions {
            dpi: Some(DEFAULT_RENDER_DPI),
            auto_upscale: Some(false),
            ..Default::default()
        }
    } else {
        RasterOptions::default()
    };
    let raw = page
        .inner
        .render_isolated_scaled(&hidden, || raster::resolve_page_render_scale(page, opts))
        .map_err(read_error)?;
    let image = ImageArray::new(raw.width as usize, raw.height as usize, 3, raw.data)?;
    let mut crop = crop_pil_image(block.rect.ok_or_else(|| invalid("invalid bbox"))?, &image)?;
    if let Some(p) = proof {
        paste(&mut crop, p)
    }
    uri(&crop)
}
/// 隔离带标签图片与公式，全部渲染成功后再回写裁片、组件编号与剩余块。
pub fn render_marked_visuals(
    document: &PdfDocument,
    index: usize,
    blocks: &mut Vec<RawBlock>,
    options: MarkedVisualOptions<'_>,
) -> Result<()> {
    let input = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| Block::new(i, b))
        .collect::<Vec<_>>();
    if !input.iter().any(Block::candidate) {
        return Ok(());
    }
    let page = document.page(index).map_err(read_error)?;
    let nodes = page.inner.page_nodes(MAX_DEPTH).map_err(read_error)?;
    if nodes
        .iter()
        .any(|n| n.depth + 1 >= MAX_DEPTH && n.kind() == NodeKind::Form)
    {
        return Err(invalid("PDF marked-content Form depth exceeded"));
    }
    let (mut removed, proofs) = if let Some(marked) = options
        .marked_page
        .filter(|m| m.objects.len() == nodes.len() && page.geometry.rotation == 0)
    {
        if input
            .iter()
            .any(|b| b.members.last().is_some_and(|&id| id >= nodes.len()))
        {
            return Err(invalid("Invalid marked object index"));
        }
        let view = View {
            page: &page,
            marked,
            nodes: &nodes,
            blocks: &input,
            parents: &options.frame_parents,
            attached: input.iter().filter_map(|b| b.parent).collect(),
        };
        let hidden = view.covered(&options.raster_sibling_parents)?;
        let proofs = view.patches(&hidden)?;
        (hidden, proofs)
    } else {
        (HashSet::new(), HashMap::new())
    };
    for proof in proofs.values() {
        removed.extend(&proof.components)
    }
    let mut updates = Vec::new();
    for b in &input {
        if !b.candidate() || removed.contains(&b.index) {
            continue;
        }
        let proof = proofs.get(&b.index);
        let image = render_one(&page, &nodes, b, &options.background_members, proof)?;
        let parts = proof.filter(|p| !p.components.is_empty()).map(|p| {
            let mut members = b.members.clone();
            let ids = p
                .components
                .iter()
                .map(|&i| {
                    members.extend(&input[i].members);
                    input[i].id.to_owned()
                })
                .collect::<Vec<_>>();
            (ids, members)
        });
        updates.push((b.index, image, parts))
    }
    for (idx, image, parts) in updates {
        let block = &mut blocks[idx];
        block.insert("image_base64".into(), Value::String(image));
        let marker = block
            .get_mut("_pdf_structure")
            .ok_or_else(|| invalid("missing structure marker"))?;
        marker["image_ready"] = Value::Bool(true);
        if let Some((ids, members)) = parts {
            marker["component_node_ids"] = json!(ids);
            marker["members"] = json!(members);
        }
    }
    if !removed.is_empty() {
        let mut i = 0;
        blocks.retain(|_| {
            i += 1;
            !removed.contains(&(i - 1))
        });
    }
    Ok(())
}
