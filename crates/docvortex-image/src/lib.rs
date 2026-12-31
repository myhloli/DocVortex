//! 连续自有图像及图像计算。尺寸参数遵循宽、高，数组形状遵循高、宽、通道。
//! 解码彩色数组时采用 BGR/BGRA，资产、裁片与 PDF 渲染图采用 RGB/RGBA。
#![forbid(unsafe_code)]
use bytemuck::Pod;
use docvortex_core::image_numeric as native;
use docvortex_schema::{Result, invalid};
use serde::{Deserialize, Serialize};

mod resize;
pub use resize::*;
mod transform;
pub use transform::*;
mod shape;
pub use shape::*;
mod draw;
pub use draw::*;
mod codec;
pub use codec::*;
mod crop;
pub use crop::*;

/// 数组始终独占连续像素。宽高和通道数通过构造检查，避免下游混用字节跨度。
#[derive(Clone, Debug, PartialEq)]
pub struct ImageArray<T = u8> {
    width: usize,
    height: usize,
    channels: usize,
    pixels: Vec<T>,
}
impl<T> ImageArray<T> {
    /// 裁剪无交集时允许保留通道约定的空图，向编码器提交时仍需通过非空检查。
    pub fn empty(channels: usize) -> Self {
        Self {
            width: 0,
            height: 0,
            channels,
            pixels: Vec::new(),
        }
    }

    /// 接收像素裁剪结果，允许某一条边为零且保留另一条边的长度。一般输入仍由 new 严格校验。
    pub fn from_crop(width: usize, height: usize, channels: usize, pixels: Vec<T>) -> Result<Self> {
        if (width == 0 || height == 0)
            && width.max(height) <= isize::MAX as usize
            && pixels.is_empty()
            && channels > 0
        {
            return Ok(Self {
                width,
                height,
                channels,
                pixels,
            });
        }
        Self::new(width, height, channels, pixels)
    }

    /// 从按行优先、最后一个维度交织排列的样本构造图像。
    pub fn new(width: usize, height: usize, channels: usize, pixels: Vec<T>) -> Result<Self> {
        if width == 0 || height == 0 || channels == 0 {
            return Err(invalid("Expected a non-empty HW/HWC image"));
        }
        if width
            .checked_mul(height)
            .and_then(|s| s.checked_mul(channels))
            != Some(pixels.len())
        {
            return Err(invalid("Image shape does not match pixel count"));
        }
        Ok(Self {
            width,
            height,
            channels,
            pixels,
        })
    }
    /// 返回每行的像素数。
    pub fn width(&self) -> usize {
        self.width
    }
    /// 返回行数。
    pub fn height(&self) -> usize {
        self.height
    }
    /// 返回每像素的样本数。
    pub fn channels(&self) -> usize {
        self.channels
    }
    /// 按通用二维图像习惯省略单通道维度。
    pub fn shape(&self) -> Vec<usize> {
        if self.channels == 1 {
            vec![self.height, self.width]
        } else {
            vec![self.height, self.width, self.channels]
        }
    }
    /// 返回以宽度在前的图像尺寸。
    pub fn size(&self) -> [usize; 2] {
        [self.width, self.height]
    }
    /// 以不可变方式读取连续数组。
    pub fn pixels(&self) -> &[T] {
        &self.pixels
    }
    /// 允许调用者原位改值，不可更改已验证的长度。
    pub fn pixels_mut(&mut self) -> &mut [T] {
        &mut self.pixels
    }
    /// 将像素所有权转交给下游。
    pub fn into_pixels(self) -> Vec<T> {
        self.pixels
    }
    /// 对只允许 HW/HWC 数值图的算子集中检查通道数。
    fn check(&self) -> Result<()> {
        if self.pixels.is_empty() {
            return Err(invalid("Expected a non-empty HW/HWC image"));
        }
        if self.channels > 4 {
            Err(invalid("Expected one to four image channels"))
        } else {
            Ok(())
        }
    }
    /// 从独立运算结果构造相同位深和通道数的新图。
    fn output(&self, [w, h]: [usize; 2], raw: Vec<u8>) -> Result<Self>
    where
        T: Pod,
    {
        let pixels = bytemuck::try_cast_vec(raw)
            .unwrap_or_else(|(_, raw)| bytemuck::pod_collect_to_vec(&raw));
        Self::new(w, h, self.channels, pixels)
    }
}

/// 保持语义明确的宽高顺序，避免调用者依赖数组索引。
pub fn image_size<T>(image: &ImageArray<T>) -> [usize; 2] {
    image.size()
}

mod sealed {
    pub trait Sample {}
    impl Sample for u8 {}
    impl Sample for u16 {}
    impl Sample for f32 {}
}
/// 采样内核只允许公开协议支持的三种位深。
pub trait Sample: sealed::Sample + Pod + Into<f64> {
    /// 将灰度计算得到的非负有限值写回输入位深。
    fn gray(v: f32) -> Self;
}
impl Sample for u8 {
    /// 灰度计算在转为八位前已经完成取整。
    fn gray(v: f32) -> Self {
        v as u8
    }
}
impl Sample for u16 {
    /// 灰度计算在转为十六位前已经完成取整。
    fn gray(v: f32) -> Self {
        v as u16
    }
}
impl Sample for f32 {
    /// 浮点输出不附加舍入。
    fn gray(v: f32) -> Self {
        v
    }
}
#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ColorOrder {
    #[default]
    Rgb,
    Bgr,
}

/// 计算灰度图，保持 15 位整数系数和浮点向量块尾的两种融合乘加次序。
pub fn gray_image<T: Sample>(image: &ImageArray<T>, order: ColorOrder) -> Result<ImageArray<T>> {
    image.check()?;
    let (c, w) = (image.channels, image.width);
    if c < 3 {
        return Err(invalid(
            "Gray conversion expects RGB/BGR with optional alpha",
        ));
    }
    let (r, b) = if order == ColorOrder::Rgb {
        (0, 2)
    } else {
        (2, 0)
    };
    let mut k = [0.299_f32, 0.587, 0.114];
    if r == 2 {
        k.swap(0, 2)
    }
    let pixels = image
        .pixels
        .chunks_exact(c)
        .enumerate()
        .map(|(i, p)| {
            let value = if size_of::<T>() < 4 {
                let y = p[r].into() as u32 * 9798
                    + p[1].into() as u32 * 19235
                    + p[b].into() as u32 * 3735;
                ((y + 16384) >> 15) as f32
            } else {
                let [a, g, z] = [0, 1, 2].map(|i| p[i].into() as f32);
                let pair = if i % w < w / 4 * 4 {
                    g.mul_add(k[1], a * k[0])
                } else {
                    a.mul_add(k[0], g * k[1])
                };
                z.mul_add(k[2], pair)
            };
            T::gray(value)
        })
        .collect();
    ImageArray::new(w, image.height, 1, pixels)
}

impl std::str::FromStr for ColorOrder {
    type Err = docvortex_schema::DocumentError;
    /// 只接受明确的两种三通道顺序，避免默默交换红、蓝。
    fn from_str(value: &str) -> Result<Self> {
        match value {
            "rgb" => Ok(Self::Rgb),
            "bgr" => Ok(Self::Bgr),
            _ => Err(invalid(
                "Invalid image mode. Please provide 'rgb' or 'bgr'.",
            )),
        }
    }
}
#[cfg(test)]
mod tests;
