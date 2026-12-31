//! 统一图像和 Form 的坐标变换，隔离实际对象遍历与声明资源树。
use super::*;
use docvortex_core::{
    extraction::{apply_matrix, mapped_box, visual_box, visual_point},
    geometry as geo,
};
use raw::{NodeKind, PageNode, objects::Matrix};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
mod declarations;
mod forms;
pub use forms::{FormGeometry, PdfFormInfo};
const MAX_DEPTH: usize = 15;
pub(crate) const IDENTITY: Matrix = [1., 0., 0., 1., 0., 0.];

/// 视觉坐标排序优先上边、左边，再按下边和右边裁决。
pub(crate) fn compare_boxes(a: &Box4, b: &Box4) -> std::cmp::Ordering {
    [1, 0, 3, 2]
        .into_iter()
        .map(|i| a[i].partial_cmp(&b[i]).unwrap_or(std::cmp::Ordering::Equal))
        .find(|x| !x.is_eq())
        .unwrap_or(std::cmp::Ordering::Equal)
}
/// 先执行对象矩阵，再用原始页面框和旋转变换四角。
pub(crate) fn mapped(b: Box4, matrix: Matrix, g: PageGeometry) -> Box4 {
    mapped_box(b, |p| {
        visual_point(apply_matrix(p, matrix), g.bbox.into(), g.rotation)
    })
}
/// 将父坐标裁剪投影到视觉坐标后求交。
pub(crate) fn clipped(b: Box4, clip: Option<Box4>, g: PageGeometry) -> Option<Box4> {
    raw::path_evidence::clipped_bbox(b.into(), clip, g.bbox.into(), g.rotation)
        .filter(|b| b.2 > b.0 && b.3 > b.1)
        .map(Into::into)
}
/// 图像绘制以单位正方形为原点，不能用图片像素边长替代。
pub(crate) fn image_box(matrix: Matrix, g: PageGeometry) -> Option<Box4> {
    let b = mapped([0., 0., 1., 1.], matrix, g);
    if !b.iter().all(|v| v.is_finite()) {
        return None;
    }
    geo::clip(Some(b), document::visual_size(g))
}
/// 先截到页框，再与对象有效裁剪求交。
pub(crate) fn image_region(node: &PageNode<'_, '_>, g: PageGeometry) -> Option<Box4> {
    clipped(image_box(node.matrix, g)?, node.clip, g)
}
mod bitmap;
mod images;
pub use images::{PdfImageInfo, PdfPageObjects};
mod backdrops;
mod composites;
mod frame;
pub use composites::read_frame_opening;
pub use frame::fits as screen_fits_opening;
pub(crate) mod occlusion;
