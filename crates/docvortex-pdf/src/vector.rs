//! 一次 Path 遍历生成可见绘图线和路径证据，合并坐标时始终保持视觉坐标轴。
use super::*;
use raw::path_evidence::{Line as RawLine, PathInfo, axis_line};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PdfDrawingLine {
    pub start: Size,
    pub end: Size,
    pub bbox: Box4,
    pub width: f64,
    pub orientation: Orientation,
}
impl From<RawLine> for PdfDrawingLine {
    /// 将原生的方向编码和点对转入 SDK。
    fn from((s, e, b, w, o): RawLine) -> Self {
        Self {
            start: s.into(),
            end: e.into(),
            bbox: b.into(),
            width: w,
            orientation: if o == 0 {
                Orientation::Horizontal
            } else {
                Orientation::Vertical
            },
        }
    }
}
impl PdfDrawingLine {
    /// 返回垂直于主轴的恒定坐标。
    pub fn coordinate(&self) -> f64 {
        self.start[usize::from(self.orientation == Orientation::Horizontal)]
    }
    /// 返回主轴上的有序起止。
    pub fn interval(&self) -> [f64; 2] {
        let i = usize::from(self.orientation == Orientation::Vertical);
        [self.start[i], self.end[i]]
    }
    /// 在页面内裁剪和吸附近水平或近垂直线段。
    pub fn axis(start: Size, end: Size, width: f64, page: Size) -> Option<Self> {
        axis_line(start.into(), end.into(), width, page.into()).map(Self::from)
    }
    /// 区间合并时用于坐标加权，极短线段至少占百分之一点。
    fn weight(&self) -> f64 {
        let [a, b] = self.interval();
        (b - a).max(0.01)
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfPathInfo {
    pub bbox: Box4,
    pub segment_count: i32,
    pub fill_visible: bool,
    pub stroke_visible: bool,
    pub form_depth: usize,
    pub source_index: usize,
    pub fill_rgba: Option<[u32; 4]>,
    pub rectangle_bboxes: Vec<Box4>,
}
impl From<PathInfo> for PdfPathInfo {
    /// 路径来源保留原始遍历序号，过滤不可见路径后不重新编号。
    fn from(
        (b,segment_count,fill_visible,stroke_visible,form_depth,source_index,c,rects):PathInfo,
    ) -> Self {
        Self {
            bbox: b.into(),
            segment_count,
            fill_visible,
            stroke_visible,
            form_depth,
            source_index,
            fill_rgba: c.map(Into::into),
            rectangle_bboxes: rects.into_iter().map(Into::into).collect(),
        }
    }
}
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfPageVectorGeometry {
    pub drawing_lines: Vec<PdfDrawingLine>,
    pub path_infos: Vec<PdfPathInfo>,
}

/// Neumaier 补偿求和，保持源算法按区间顺序累加的精度。
pub(crate) fn sum(values: impl Iterator<Item = f64>) -> f64 {
    let (mut s, mut r) = (0f64, 0f64);
    for x in values {
        let t = s + x;
        r += if s.abs() >= x.abs() {
            (s - t) + x
        } else {
            (x - t) + s
        };
        s = t;
    }
    if r.is_finite() { s + r } else { s }
}
/// 将同一坐标簇内相接的区间按长度合成中心线，线宽覆盖整个法向跨度。
fn combine(lines: &[PdfDrawingLine], page: Size) -> Option<PdfDrawingLine> {
    let c = sum(lines.iter().map(|line| line.coordinate() * line.weight()))
        / sum(lines.iter().map(PdfDrawingLine::weight));
    let (mut low, mut high, mut end, mut w) =
        (f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, 0f64);
    for l in lines {
        let axis = l.coordinate();
        low = low.min(axis);
        high = high.max(axis);
        end = end.max(l.interval()[1]);
        w = w.max(l.width)
    }
    let first = lines.first()?;
    let a = first.interval()[0];
    let width = high - low + w;
    if first.orientation == Orientation::Horizontal {
        PdfDrawingLine::axis([a, c], [end, c], width, page)
    } else {
        PdfDrawingLine::axis([c, a], [c, end], width, page)
    }
}
/// 坐标簇以首条线为锚，簇内按连续区间合并，避免跨越连续小间距的多行。
pub fn merge_drawing_lines(lines: Vec<PdfDrawingLine>, page: Size) -> Vec<PdfDrawingLine> {
    const GAP: f64 = 2.;
    let mut out = vec![];
    for orientation in [Orientation::Horizontal, Orientation::Vertical] {
        let mut rows: Vec<_> = lines
            .iter()
            .filter(|l| l.orientation == orientation)
            .copied()
            .collect();
        rows.sort_by(|a, b| {
            a.coordinate()
                .total_cmp(&b.coordinate())
                .then_with(|| a.interval()[0].total_cmp(&b.interval()[0]))
        });
        let mut i = 0;
        while i < rows.len() {
            let a = i;
            i += 1;
            while i < rows.len() && rows[i].coordinate() - rows[a].coordinate() <= GAP {
                i += 1
            }
            let cluster = &mut rows[a..i];
            cluster.sort_by(|a, b| a.interval()[0].total_cmp(&b.interval()[0]));
            let mut j = 0;
            while j < cluster.len() {
                let start = j;
                let mut end = cluster[j].interval()[1];
                j += 1;
                while j < cluster.len() && cluster[j].interval()[0] <= end + GAP {
                    end = end.max(cluster[j].interval()[1]);
                    j += 1
                }
                out.extend(combine(&cluster[start..j], page));
            }
        }
    }
    out.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
            .then(a.orientation.cmp(&b.orientation))
    });
    out
}
impl PdfPage<'_> {
    /// 共用可见性、裁剪与矩阵处理，可按需跳过线或路径摘要。
    fn paths(&self, lines: bool, infos: bool) -> Result<PdfPageVectorGeometry> {
        let (l, p) = self
            .inner
            .path_evidence(lines, infos, docvortex_common::geometry::hypot)
            .map_err(read_error)?;
        Ok(PdfPageVectorGeometry {
            drawing_lines: merge_drawing_lines(
                l.into_iter().map(Into::into).collect(),
                self.size(),
            ),
            path_infos: p.into_iter().map(Into::into).collect(),
        })
    }
    /// 一次读取页面绘图线及路径摘要。
    pub fn get_vector_geometry(&self) -> Result<PdfPageVectorGeometry> {
        self.paths(true, true)
    }
    /// 按视觉顺序返回可见的水平、垂直线段。
    pub fn get_drawing_lines(&self) -> Result<Vec<PdfDrawingLine>> {
        Ok(self.paths(true, false)?.drawing_lines)
    }
    /// 按绘制顺序返回含来源编号的路径摘要。
    pub fn get_path_infos(&self) -> Result<Vec<PdfPathInfo>> {
        Ok(self.paths(false, true)?.path_infos)
    }
}
impl PdfDocument {
    /// 单次借用页面，读取完整矢量几何。
    pub fn get_page_vector_geometry(&self, index: usize) -> Result<PdfPageVectorGeometry> {
        self.page(index).map_err(read_error)?.get_vector_geometry()
    }
    /// 读取指定页可见绘图线。
    pub fn get_page_drawing_lines(&self, index: usize) -> Result<Vec<PdfDrawingLine>> {
        self.page(index).map_err(read_error)?.get_drawing_lines()
    }
    /// 读取指定页路径摘要。
    pub fn get_page_path_infos(&self, index: usize) -> Result<Vec<PdfPathInfo>> {
        self.page(index).map_err(read_error)?.get_path_infos()
    }
}
