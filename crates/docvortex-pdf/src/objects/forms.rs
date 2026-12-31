//! Form 所属关系与真实绘制顺序。实测边界只在整棵声明树和对应变换一致时用声明框收窄。
use super::*;
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PdfFormInfo {
    pub instance_id: usize,
    pub parent_id: Option<usize>,
    pub occurrence: Vec<usize>,
    pub bbox: Box4,
    pub declared_bbox: Option<Box4>,
    pub media_bbox: Box4,
    pub matrix: Matrix,
    pub clip: Option<Box4>,
    pub paint_order: usize,
    pub text_indices: BTreeSet<usize>,
    pub path_indices: BTreeSet<usize>,
    pub image_bboxes: Vec<Box4>,
    pub structure_valid: bool,
    pub parallel_rules_only: bool,
    pub image_source_ids: Vec<Option<usize>>,
    pub declared_watermark: bool,
    pub has_untracked_content: bool,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FormGeometry {
    pub form_bboxes: Vec<Box4>,
    pub form_infos: Vec<PdfFormInfo>,
    #[serde(skip)]
    pub(crate) raster_ids: HashMap<usize, usize>,
}
/// 只当 Form 中存在裁剪时计算叶子实际范围。空交集和完全没有裁剪分别处理。
fn extent(nodes: &[PageNode<'_, '_>], g: PageGeometry) -> Option<Box4> {
    let leaves = || {
        nodes
            .iter()
            .filter(|n| n.valid && n.kind() != NodeKind::Form)
    };
    if !leaves().any(|n| n.clip.is_some()) {
        return None;
    }
    let bounds = leaves()
        .filter_map(|n| {
            let mut b = mapped_box(n.bounds()?, |p| apply_matrix(p, n.parent));
            if let Some(clip) = n.clip {
                b = geo::intersection(b, clip)
            }
            geo::nonempty(b).then(|| visual_box(b, g.bbox.into(), g.rotation))
        })
        .reduce(geo::union_pair);
    Some(bounds.unwrap_or_default())
}
/// 顶层可见范围与结构证据共享一次后代裁剪计算，输出按阅读顺序排列。
fn root_boxes(nodes: &[PageNode<'_, '_>], g: PageGeometry) -> (Vec<Box4>, HashMap<usize, Box4>) {
    let mut boxes = vec![];
    let mut extents = HashMap::new();
    for (i, node) in nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.depth == 0 && n.kind() == NodeKind::Form)
    {
        let tail = &nodes[i + 1..];
        let n = tail.iter().take_while(|child| child.depth > 0).count();
        let bounded = extent(&tail[..n], g);
        if let Some(b) = bounded {
            extents.insert(i, b);
        }
        let Some(b) = node.bounds().filter(|b| b.iter().all(|v| v.is_finite())) else {
            continue;
        };
        let b = visual_box(b, g.bbox.into(), g.rotation);
        if let Some(mut b) = geo::clip(Some(b), document::visual_size(g)) {
            if let Some(clip) = bounded {
                b = geo::intersection(b, clip)
            }
            if geo::nonempty(b) {
                boxes.push(b)
            }
        }
    }
    boxes.sort_by(compare_boxes);
    (boxes, extents)
}
/// 只接受四条以上近等长、互不重叠的平行描边，避免用普通图案冒充网格。
fn parallel(node: &PageNode<'_, '_>) -> bool {
    use docvortex_common::geometry::hypot;
    let Some(path) = node.path() else {
        return false;
    };
    if path.fill != 0
        || !path.stroke
        || path.parts.len() < 4
        || path
            .parts
            .iter()
            .any(|p| p.closed || p.points.len() != 2 || p.lines.len() != 1)
    {
        return false;
    }
    let m = node.matrix;
    let width = path.width * hypot(m[0], m[1]).max(hypot(m[2], m[3]));
    let pairs: Vec<[[f64; 2]; 2]> = path
        .parts
        .iter()
        .map(|p| {
            [
                apply_matrix(p.points[0], m).into(),
                apply_matrix(p.points[1], m).into(),
            ]
        })
        .collect();
    for axis in [0, 1] {
        if pairs.iter().any(|[a, b]| (a[axis] - b[axis]).abs() > 0.01) {
            continue;
        }
        let mut positions: Vec<_> = pairs.iter().map(|p| p[0][axis]).collect();
        positions.sort_by(f64::total_cmp);
        if positions
            .windows(2)
            .any(|p| p[1] - p[0] <= (4. * width).max(0.5))
        {
            continue;
        }
        let side = 1 - axis;
        let interval = |[a, b]: &[[f64; 2]; 2]| (a[side].min(b[side]), a[side].max(b[side]));
        let (low, high) = interval(&pairs[0]);
        let eps = (high - low) * 0.01;
        if eps > 0.
            && pairs
                .iter()
                .map(interval)
                .all(|(a, b)| (a - low).abs() <= eps && (b - high).abs() <= eps)
        {
            return true;
        }
    }
    false
}
/// 对照真实矩阵、声明 BBox 和父级边界，保留剩余的位图及其放置编号。
fn match_declarations(
    page: &PdfPage<'_>,
    nodes: &[PageNode<'_, '_>],
    forms: &mut [PdfFormInfo],
    sole: HashMap<usize, usize>,
) {
    let g = page.geometry;
    let (declared, media) = page
        .doc
        .reader()
        .and_then(|r| declarations::read(r, page.index, g))
        .unwrap_or_else(|| (HashMap::new(), [0., 0., g.width, g.height]));
    let matched =
        declared.len() == forms.len() && forms.iter().all(|f| declared.contains_key(&f.occurrence));
    let roots: Vec<_> = forms
        .iter()
        .filter(|f| f.parent_id.is_none())
        .map(|f| f.bbox)
        .collect();
    for i in 0..forms.len() {
        let parent_clip = forms[i].parent_id.and_then(|parent| forms[parent].clip);
        let f = &mut forms[i];
        f.media_bbox = media;
        let Some(dec) = declared.get(&f.occurrence).filter(|d| {
            matched
                && d.matrix
                    .iter()
                    .zip(f.matrix)
                    .all(|(&a, b)| (a - b).abs() <= 0.001f64.max(1e-5 * a.abs().max(b.abs())))
        }) else {
            continue;
        };
        f.structure_valid = true;
        f.declared_watermark = dec.watermark;
        let mut b = mapped(dec.bounds, dec.matrix, g);
        f.declared_bbox = Some(b);
        if let Some(c) = f.clip {
            b = geo::intersection(b, mapped(c, IDENTITY, g))
        }
        if let Some(c) = parent_clip {
            b = geo::intersection(b, c)
        }
        f.clip = Some(b);
        f.bbox = geo::intersection(f.bbox, b);
        for (raw, id) in std::mem::take(&mut f.image_bboxes)
            .into_iter()
            .zip(std::mem::take(&mut f.image_source_ids))
        {
            let rect = geo::intersection(raw, b);
            if geo::nonempty(rect) {
                f.image_bboxes.push(rect);
                f.image_source_ids.push(id)
            }
        }
        f.parallel_rules_only = sole.get(&i).is_some_and(|&j| {
            let bound = f.bbox;
            geo::nonempty(bound)
                && roots.iter().any(|&root| {
                    geo::area(root) >= 4. * geo::area(bound)
                        && geo::intersection(bound, root) == bound
                })
                && parallel(&nodes[j])
        });
    }
}
/// 逐个处理调用实例，路径和文字索引始终基于原始遍历，父级汇总所有后代。
pub(super) fn assemble(page: &PdfPage<'_>, nodes: &[PageNode<'_, '_>]) -> Result<FormGeometry> {
    let g = page.geometry;
    let (form_bboxes, extents) = root_boxes(nodes, g);
    let mut result = FormGeometry {
        form_bboxes,
        ..Default::default()
    };
    if result.form_bboxes.is_empty() {
        return Ok(result);
    }
    let (mut path_id, mut order) = (0, 0);
    let mut ancestors = Vec::<usize>::new();
    let mut owners = HashMap::new();
    let mut sole = HashMap::new();
    let mut counts = HashMap::<Option<usize>, usize>::new();
    let forms = &mut result.form_infos;
    for (i, n) in nodes.iter().enumerate() {
        ancestors.truncate(n.depth);
        let parent_id = ancestors.last().copied();
        if !n.valid || matches!(n.kind(), NodeKind::Unknown | NodeKind::Shading) {
            for &id in &ancestors {
                forms[id].has_untracked_content = true
            }
            if !n.valid {
                continue;
            }
        }
        match n.kind() {
            NodeKind::Form => {
                let mut occurrence =
                    parent_id.map_or_else(Vec::new, |p| forms[p].occurrence.clone());
                let count = counts.entry(parent_id).or_default();
                occurrence.push(*count);
                *count += 1;
                let b = mapped(n.bounds().unwrap_or_default(), n.parent, g);
                let bbox = clipped(b, n.clip, g)
                    .and_then(|mut b| {
                        if let Some(&extent) = extents.get(&i) {
                            b = geo::intersection(b, extent)
                        }
                        geo::clip(Some(b), page.size())
                    })
                    .unwrap_or_default();
                let instance_id = forms.len();
                forms.push(PdfFormInfo {
                    instance_id,
                    parent_id,
                    occurrence,
                    bbox,
                    matrix: n.matrix,
                    clip: n.clip,
                    paint_order: order,
                    ..Default::default()
                });
                ancestors.push(instance_id);
                if ancestors.len() >= MAX_DEPTH {
                    for &id in &ancestors {
                        forms[id].has_untracked_content = true
                    }
                }
            }
            NodeKind::Text => {
                if let Some(id) = parent_id {
                    owners.insert(n.identity, id);
                }
            }
            NodeKind::Path => {
                if ancestors.len() == 1 && n.sibling_count == 1 {
                    sole.insert(ancestors[0], i);
                }
                for &id in &ancestors {
                    forms[id].path_indices.insert(path_id);
                }
                path_id += 1;
            }
            NodeKind::Image => {
                if !ancestors.is_empty()
                    && let Some(b) = image_region(n, g)
                {
                    let next = result.raster_ids.len();
                    let raster_id = *result.raster_ids.entry(n.identity).or_insert(next);
                    for &id in &ancestors {
                        forms[id].image_bboxes.push(b);
                        forms[id].image_source_ids.push(Some(raster_id))
                    }
                }
            }
            _ => (),
        }
        order += 1;
    }
    if !owners.is_empty() {
        for (i, node) in page
            .inner
            .char_node_ids(nodes)
            .map_err(read_error)?
            .into_iter()
            .enumerate()
        {
            let mut parent = node.and_then(|n| owners.get(&n).copied());
            while let Some(id) = parent {
                forms[id].text_indices.insert(i);
                parent = forms[id].parent_id;
            }
        }
    }
    match_declarations(page, nodes, forms, sole);
    Ok(result)
}
impl PdfPage<'_> {
    /// 一次读取全部表单边界和可复用的成员证据。
    pub fn get_form_geometry(&self) -> Result<FormGeometry> {
        assemble(self, &self.inner.page_nodes(MAX_DEPTH).map_err(read_error)?)
    }
    /// 只取可见顶层表单，无需加载内容声明或文字页。
    pub fn get_form_bboxes(&self) -> Result<Vec<Box4>> {
        Ok(root_boxes(
            &self.inner.page_nodes(MAX_DEPTH).map_err(read_error)?,
            self.geometry,
        )
        .0)
    }
}
impl PdfDocument {
    /// 取得指定页的可见顶层表单框。
    pub fn get_page_form_bboxes(&self, index: usize) -> Result<Vec<Box4>> {
        self.page(index).map_err(read_error)?.get_form_bboxes()
    }
}
