// Portions derived from pdftext 0.7.1, Copyright Vik Paruchuri, Apache-2.0.
// DocVortex-RS 以自有 Rust 结构和来源索引表示各层几何。
//! PDF 字符、矩形和字体记录。全部为独立值，字符共享不可变的字体数据。
use super::*;
use docvortex_core::geometry as geo;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 视图坐标下的边界框。旋转及区间运算调用既有几何内核。
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bbox(pub Box4);
impl std::ops::Deref for Bbox {
    type Target = Box4;
    /// 允许使用下标或切片读取四元组。
    fn deref(&self) -> &Box4 {
        &self.0
    }
}
impl From<Box4> for Bbox {
    /// 现有边界已是视觉坐标，按原值保存。
    fn from(b: Box4) -> Self {
        Self(b)
    }
}
impl Bbox {
    /// 调用方显式要求时，在右侧与下侧补一个单位。
    pub fn new(mut b: Box4, ensure_nonzero_area: bool) -> Self {
        if ensure_nonzero_area {
            b[2] = b[0].max(b[2] + 1.);
            b[3] = b[1].max(b[3] + 1.)
        }
        Self(b)
    }
    /// 返回值副本，累加不会影响原矩形。
    pub fn copy(&self) -> Self {
        *self
    }
    /// 计算纵向跨度。
    pub fn height(self) -> f64 {
        self[3] - self[1]
    }
    /// 计算横向跨度。
    pub fn width(self) -> f64 {
        self[2] - self[0]
    }
    /// 使用原始跨度求面积。
    pub fn area(self) -> f64 {
        self.width() * self.height()
    }
    /// 返回页坐标中心。
    pub fn center(self) -> Size {
        geo::center(self.0)
    }
    /// 返回宽高。
    pub fn size(self) -> Size {
        [self.width(), self.height()]
    }
    /// 左边界。
    pub fn x_start(self) -> f64 {
        self[0]
    }
    /// 上边界。
    pub fn y_start(self) -> f64 {
        self[1]
    }
    /// 右边界。
    pub fn x_end(self) -> f64 {
        self[2]
    }
    /// 下边界。
    pub fn y_end(self) -> f64 {
        self[3]
    }
    /// 返回同时覆盖两个矩形的边界框。
    pub fn merge(self, other: Self) -> Self {
        Self(geo::union_pair(self.0, other.0))
    }
    /// 仅修改当前持有的累加框。
    pub fn merge_inplace(&mut self, other: Self) -> &mut Self {
        *self = self.merge(other);
        self
    }
    /// 返回横向交叠长度。
    pub fn overlap_x(self, other: Self) -> f64 {
        geo::axis_overlap(self.0, other.0, 0, false)
    }
    /// 返回纵向交叠长度。
    pub fn overlap_y(self, other: Self) -> f64 {
        geo::axis_overlap(self.0, other.0, 1, false)
    }
    /// 返回实际交叠面积。
    pub fn intersection_area(self, other: Self) -> f64 {
        geo::area(geo::intersection(self.0, other.0))
    }
    /// 以当前矩形为基准计算被覆盖比例。
    pub fn intersection_pct(self, other: Self) -> f64 {
        geo::overlap(self.0, other.0, false)
    }
    /// 只接受标准页面旋转。
    pub fn rotate(self, page_width: f64, page_height: f64, rotation: i32) -> Result<Self> {
        if !matches!(rotation, 0 | 90 | 180 | 270) {
            return Err(invalid(
                "Rotation must be one of [0, 90, 180, 270] degrees.",
            ));
        }
        if rotation == 0 {
            return Ok(self.copy());
        }
        // 字符框按视觉顺时针旋转，与通用坐标还原的方向相反。
        Ok(Self(geo::ordered(geo::rotate(
            self.0,
            [page_width, page_height],
            360 - rotation,
        ))))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Font {
    pub name: String,
    pub flags: i32,
    pub size: f64,
    pub weight: i32,
}

/// 含空值的几何声明和普通字符未声明的字段需要区分。
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Char {
    pub bbox: Bbox,
    #[serde(rename = "char")]
    pub text: String,
    pub rotation: f64,
    pub font: Arc<Font>,
    pub char_idx: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_indices: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_code: Option<u32>,
    #[serde(default)]
    pub text_object_id: Option<usize>,
    #[serde(default)]
    pub text_render_mode: Option<i32>,
    #[serde(default)]
    pub writing_angle: f64,
    #[serde(default)]
    pub origin: Option<Size>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_generated: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub loose_bbox: Option<Option<Box4>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub tight_bbox: Option<Option<Box4>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_is_visible: Option<bool>,
}
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Span {
    pub bbox: Bbox,
    pub text: String,
    pub font: Arc<Font>,
    pub chars: Vec<Char>,
    pub char_start_idx: usize,
    pub char_end_idx: usize,
    pub rotation: f64,
    pub url: String,
    pub superscript: bool,
    pub subscript: bool,
}
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Line {
    pub spans: Vec<Span>,
    pub bbox: Bbox,
    pub rotation: f64,
}
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PdfPageTextGeometry {
    pub chars: Vec<Char>,
    pub tight_bboxes: BTreeMap<usize, Box4>,
    pub origins: BTreeMap<usize, Size>,
    pub loose_bboxes: BTreeMap<usize, Box4>,
}
impl PdfPageTextGeometry {
    /// 按原字符索引构建侧表，零旋转时松框已是基本框，无需重复登记。
    pub fn from_chars(chars: Vec<Char>) -> Self {
        let mut result = Self {
            chars,
            ..Default::default()
        };
        for ch in &result.chars {
            let id = ch.char_idx;
            if let Some(b) = ch.tight_bbox.flatten() {
                result.tight_bboxes.insert(id, b);
            }
            if let Some(b) = ch.loose_bbox.flatten()
                && ch.rotation.abs() > 1e-9
            {
                result.loose_bboxes.insert(id, b);
            }
            if let Some(o) = ch.origin {
                result.origins.insert(id, o);
            }
        }
        result
    }
}
pub(crate) mod lines;
pub(crate) mod native;
pub use lines::get_lines_from_chars;
#[doc(hidden)]
pub use lines::{properties, text_records};
