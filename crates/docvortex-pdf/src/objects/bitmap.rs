//! 位图视觉取证。按像素中心生成 BOX 或双三次权重，水平和纵向分别量化为八位，无需其他运行时。
use super::{Box4, PageGeometry, PageNode, geo, image_box};
use docvortex_core::pixels::{BLANK_TOP_MAX_PIXELS, blank_top_bitmap};
use docvortex_pdfium as raw;
use raw::Bitmap;

/// 连续的八位 RGB 或单通道缓冲。
#[derive(Debug, Clone)]
pub(super) struct Pixels {
    pub w: usize,
    pub h: usize,
    pub c: usize,
    pub data: Vec<u8>,
}
/// 双三次核支撑半径为二，BOX 核只计入右闭左开的中心区域。
fn weight(x: f64, cubic: bool) -> f64 {
    if !cubic {
        return f64::from(x > -0.5 && x <= 0.5);
    }
    let x = x.abs();
    if x < 1. {
        ((1.5 * x - 2.5) * x) * x + 1.
    } else if x < 2. {
        (((x - 5.) * x + 8.) * x - 4.) * (-0.5)
    } else {
        0.
    }
}
/// 提前归一化边界裁剪后的权重，采用 22 位定点系数。
fn weights(source: usize, dest: usize, cubic: bool) -> Vec<(usize, Vec<i32>)> {
    let scale = source as f64 / dest as f64;
    let filter = scale.max(1.);
    let radius = filter * if cubic { 2. } else { 0.5 };
    (0..dest)
        .map(|i| {
            let center = (i as f64 + 0.5) * scale;
            let start = (center - radius + 0.5) as usize;
            let end = source.min((center + radius + 0.5) as usize);
            let values: Vec<_> = (start..end)
                .map(|j| weight((j as f64 - center + 0.5) * (1. / filter), cubic))
                .collect();
            let sum = values.iter().sum::<f64>();
            (
                start,
                values
                    .iter()
                    .map(|x| (x / sum * 4194304.).round() as i32)
                    .collect(),
            )
        })
        .collect()
}
impl Pixels {
    /// 按照解码后的通道顺序取 RGB；只有白色顶边判定才把透明像素与白色合成。
    pub fn rgb(b: &Bitmap, white: bool) -> Self {
        let mut data = Vec::with_capacity(b.width * b.height * 3);
        for p in b.data.chunks_exact(b.mode.len()) {
            if p.len() == 1 {
                data.extend_from_slice(&[p[0]; 3]);
                continue;
            }
            for &v in p[..3].iter().rev() {
                data.push(if white && b.mode == "BGRA" {
                    255 - (((255 - u32::from(v)) * u32::from(p[3]) + 127) / 255) as u8
                } else {
                    v
                });
            }
        }
        Self {
            w: b.width,
            h: b.height,
            c: 3,
            data,
        }
    }
    /// 提取隔离渲染位图的真实 Alpha，不把缺失通道默认成不透明。
    pub fn alpha(b: &Bitmap) -> Option<Self> {
        if b.mode != "BGRA" {
            return None;
        }
        Some(Self {
            w: b.width,
            h: b.height,
            c: 1,
            data: b.data.as_chunks::<4>().0.iter().map(|p| p[3]).collect(),
        })
    }
    /// 按轴重采样，使用相同的输入像素中心与独立取整，保留边缘效果。
    fn resize_axis(self, n: usize, vertical: bool, cubic: bool) -> Self {
        let (source, lines) = if vertical {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        };
        if n == source {
            return self;
        }
        let (w, h) = if vertical { (self.w, n) } else { (n, self.h) };
        let c = self.c;
        let (step, dest_step) = if vertical {
            (self.w * c, w * c)
        } else {
            (c, c)
        };
        let mut data = vec![0; w * h * c];
        let coeff = weights(source, n, cubic);
        for i in 0..lines {
            let (origin, out) = if vertical {
                (i * c, i * c)
            } else {
                (i * self.w * c, i * w * c)
            };
            for (j, (start, row)) in coeff.iter().enumerate() {
                for ch in 0..c {
                    let mut val = 1i64 << 21;
                    let mut pos = origin + ch + start * step;
                    for &k in row {
                        val += i64::from(k) * i64::from(self.data[pos]);
                        pos += step
                    }
                    data[out + j * dest_step + ch] = (val >> 22).clamp(0, 255) as u8;
                }
            }
        }
        Self { w, h, c, data }
    }
    /// 顺序完成水平和纵向方形采样。
    pub fn sample(self, n: usize, cubic: bool) -> Self {
        self.resize_axis(n, false, cubic)
            .resize_axis(n, true, cubic)
    }
    /// 按半开区间提取局部证据。
    pub fn crop(&self, [x, y, r, b]: [usize; 4]) -> Self {
        let mut data = Vec::with_capacity((r - x) * (b - y) * self.c);
        for row in y..b {
            data.extend_from_slice(
                &self.data[(row * self.w + x) * self.c..(row * self.w + r) * self.c],
            )
        }
        Self {
            w: r - x,
            h: b - y,
            c: self.c,
            data,
        }
    }
    /// 横、纵相邻像素的三通道最大差值超过 12 的比例必须足够低。
    fn smooth(&self) -> bool {
        let mut distinct = 0usize;
        for y in 0..63 {
            for x in 0..63 {
                let i = (y * 64 + x) * 3;
                for d in [3, 64 * 3] {
                    if (0..3).any(|k| self.data[i + k].abs_diff(self.data[i + d + k]) > 12) {
                        distinct += 1
                    }
                }
            }
        }
        distinct as f64 / (63. * 63. * 2.) <= 0.015
    }
}
/// 在取原图前用真实内嵌像素数检查预算。
pub(super) fn within(node: &PageNode<'_, '_>, limit: usize) -> bool {
    node.metadata()
        .is_some_and(|m| (1..=limit).contains(&(m.width as usize * m.height as usize)))
}
/// 先尝试直接扫描原生行距，否则只对带透明度的位图做白底合成。
fn blank_top(b: &Bitmap) -> f64 {
    blank_top_bitmap(&b.data, b.width, b.height, b.stride, b.mode).unwrap_or_else(|| {
        let rgb = Pixels::rgb(b, true);
        blank_top_bitmap(&rgb.data, rgb.w, rgb.h, rgb.w * 3, "RGB").unwrap_or(0.)
    })
}
/// 仅在全页背景和未旋转、正向且顶边未被裁掉的位图上解码视觉证据。
pub(super) fn visual(node: &PageNode<'_, '_>, bbox: Box4, g: PageGeometry) -> (bool, Option<Box4>) {
    let area = geo::area(g.bbox.into());
    let smooth = area > 0. && geo::area(bbox) >= 0.95 * area;
    let [a, b, c, d, _, _] = node.matrix;
    let full = if g.rotation == 0 && a > 0. && d > 0. && b.abs() + c.abs() <= 1e-6 {
        image_box(node.matrix, g).filter(|v| (v[1] - bbox[1]).abs() <= 0.5)
    } else {
        None
    };
    if !smooth && full.is_none() {
        return (false, None);
    }
    let Some(meta) = node.metadata() else {
        return (false, None);
    };
    let count = meta.width as usize * meta.height as usize;
    let smooth = smooth && count <= 16_000_000;
    let full = full.filter(|_| (1..=BLANK_TOP_MAX_PIXELS).contains(&count));
    if !smooth && full.is_none() {
        return (false, None);
    }
    let Some(b) = node.bitmap(false, 16_000_000) else {
        return (false, None);
    };
    let is_smooth = smooth && Pixels::rgb(&b, false).sample(64, true).smooth();
    let blank = full.and_then(|v| {
        let fraction = blank_top(&b);
        let top = v[1] + fraction * (v[3] - v[1]);
        (fraction != 0. && top < bbox[3]).then_some([bbox[0], top, bbox[2], bbox[3]])
    });
    (is_smooth, blank)
}
