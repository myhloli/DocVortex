//! 每一处位图放置分别记录视觉框、压缩数据指纹和可供版面判断使用的像素证据。
use super::*;
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PdfImageInfo {
    pub bbox: Box4,
    pub fingerprint: Option<String>,
    pub smooth_background: bool,
    pub blank_top_bbox: Option<Box4>,
    pub composite_inner_bboxes: Vec<Box4>,
    pub shadow_ink_bbox: Option<Box4>,
    pub quiet_band_backdrop: bool,
    pub occluded_inner_bboxes: Vec<Box4>,
    pub repainted_inner_bboxes: Vec<Box4>,
    pub raster_pair: Option<(Box4, Box4)>,
    pub form_raster_id: Option<usize>,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PdfPageObjects {
    pub form_bboxes: Vec<Box4>,
    pub form_infos: Vec<PdfFormInfo>,
    pub image_infos: Vec<PdfImageInfo>,
    pub signature_bboxes: Vec<Box4>,
    pub text_visibility_uncertain: bool,
}
impl PdfPage<'_> {
    /// 先按绘制顺序取证，再按视觉顺序输出，Form 内的同一图像在本页有稳定身份。
    pub(super) fn collect_images(
        &self,
        nodes: &[PageNode<'_, '_>],
        ids: &HashMap<usize, usize>,
    ) -> Result<Vec<PdfImageInfo>> {
        let mut infos = vec![];
        let mut members = vec![];
        for node in nodes.iter().filter(|n| n.kind() == NodeKind::Image) {
            let Some(bbox) = image_region(node, self.geometry) else {
                continue;
            };
            let fingerprint = node.fingerprint(16 * 1024 * 1024);
            let (smooth_background, blank_top_bbox) = bitmap::visual(node, bbox, self.geometry);
            members.push(node);
            infos.push(PdfImageInfo {
                bbox,
                fingerprint,
                smooth_background,
                blank_top_bbox,
                form_raster_id: ids.get(&node.identity).copied(),
                ..Default::default()
            });
        }
        composites::attach(&members, &mut infos, self.geometry);
        backdrops::attach(&members, &mut infos, self.geometry);
        occlusion::attach(self, &members, &mut infos)?;
        infos.sort_by(|a, b| compare_boxes(&a.bbox, &b.bbox));
        Ok(infos)
    }
    /// 只读取位图四角，不计算压缩指纹和像素。
    pub fn get_image_bboxes(&self) -> Result<Vec<Box4>> {
        let mut b: Vec<_> = self
            .inner
            .image_nodes(MAX_DEPTH)
            .map_err(read_error)?
            .iter()
            .filter_map(|n| image_region(n, self.geometry))
            .collect();
        b.sort_by(compare_boxes);
        Ok(b)
    }
    /// 上传给独立图像消费者的位图证据不绑定内部 Form 编号。
    pub fn get_image_infos(&self) -> Result<Vec<PdfImageInfo>> {
        self.collect_images(
            &self.inner.image_nodes(MAX_DEPTH).map_err(read_error)?,
            &HashMap::new(),
        )
    }
    /// 和页面快照共用一次真实对象遍历，文字可见性疑义来自同一页。
    pub fn get_page_objects(&self) -> Result<PdfPageObjects> {
        let nodes = self.inner.page_nodes(MAX_DEPTH).map_err(read_error)?;
        let forms = forms::assemble(self, &nodes)?;
        let _visible = self.get_text_snapshot(true)?;
        let image_infos = self.collect_images(&nodes, &forms.raster_ids)?;
        Ok(PdfPageObjects {
            form_bboxes: forms.form_bboxes,
            form_infos: forms.form_infos,
            image_infos,
            signature_bboxes: self.get_signature_bboxes()?,
            text_visibility_uncertain: self.text_visibility_uncertain(),
        })
    }
}
impl PdfDocument {
    /// 获取指定页的位图区域。
    pub fn get_page_image_bboxes(&self, index: usize) -> Result<Vec<Box4>> {
        self.page(index).map_err(read_error)?.get_image_bboxes()
    }
    /// 获取指定页的完整位图证据。
    pub fn get_page_image_infos(&self, index: usize) -> Result<Vec<PdfImageInfo>> {
        self.page(index).map_err(read_error)?.get_image_infos()
    }
}
