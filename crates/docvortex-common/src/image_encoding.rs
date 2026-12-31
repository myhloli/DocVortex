//! 文档图片共用的 RGB 与透明位图编码，限定输入尺寸，编码结果独立拥有字节。
use libjpeg_turbo_rs::{Encoder, PixelFormat, Subsampling};
use zlib_rs::{Deflate, DeflateConfig, DeflateFlush, Status, Strategy};

/// 栅格缓冲必须精确匹配声明的总像素，拒绝空图及溢出。
fn dimensions(pixels: &[u8], width: u32, height: u32, n: usize) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    let row = (width as usize).checked_mul(n)?;
    (pixels.len() == row.checked_mul(height as usize)?).then_some(row)
}

/// 沿用标准 JPEG 量化表及 4:2:0 采样。仅接收无行间距的 RGB 字节。
pub fn jpeg_rgb(pixels: &[u8], width: u32, height: u32, quality: u8) -> Option<Vec<u8>> {
    encode_rgb(pixels, width, height, quality, Subsampling::S420)
}

/// 文档内的有损 WebP 再编码使用完整色度采样，保留彩色小字和细线。
pub fn export_jpeg_rgb(pixels: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    encode_rgb(pixels, width, height, 92, Subsampling::S444)
}

/// 只接受与尺寸严格匹配的 RGB 缓冲区，沿用编码器的标准量化表。
fn encode_rgb(
    pixels: &[u8],
    width: u32,
    height: u32,
    quality: u8,
    sampling: Subsampling,
) -> Option<Vec<u8>> {
    dimensions(pixels, width, height, 3)?;
    Encoder::new(pixels, width as usize, height as usize, PixelFormat::Rgb)
        .quality(quality)
        .subsampling(sampling)
        .encode()
        .ok()
}
/// 调用方已独立检查宽高，复核解码结果与头部尺寸完全相符。
pub fn decode_jpeg_rgb(data: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let size = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(3)?;
    if libjpeg_turbo_rs::output_buffer_size(data, PixelFormat::Rgb).ok()? != size {
        return None;
    }
    let img = libjpeg_turbo_rs::decompress_to(data, PixelFormat::Rgb).ok()?;
    (img.width == width as usize && img.height == height as usize && img.data.len() == size)
        .then_some(img.data)
}

/// 计算 Paeth 邻域预测，平分时按左、上、左上顺序选择。
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let x = i16::from(b) - i16::from(c);
    let y = i16::from(a) - i16::from(c);
    let d = (x + y).abs();
    if x.abs() <= y.abs() && x.abs() <= d {
        a
    } else if y.abs() <= d {
        b
    } else {
        c
    }
}
/// PNG 调色前逐行估计残差，沿用原写入器默认的过滤器顺序，不启用优化模式下的平均预测。
fn filtered(pixels: &[u8], stride: usize, channels: usize) -> Vec<u8> {
    let mut rows = Vec::with_capacity(pixels.len() + pixels.len() / stride);
    let mut tmp = vec![0; stride];
    let zeros = vec![0; stride];
    let mut prev = zeros.as_slice();
    for line in pixels.chunks_exact(stride) {
        let at = rows.len();
        rows.push(0);
        rows.extend_from_slice(line);
        let mut cost: usize = line
            .iter()
            .map(|&v| usize::from((v as i8).unsigned_abs()))
            .sum();
        for method in [2, 1, 4] {
            if cost == 0 {
                break;
            }
            let mut score = 0;
            for (x, &v) in line.iter().enumerate() {
                let predict = match method {
                    2 => prev[x],
                    1 => {
                        if x >= channels {
                            line[x - channels]
                        } else {
                            0
                        }
                    }
                    _ => {
                        if x >= channels {
                            paeth(line[x - channels], prev[x], prev[x - channels])
                        } else {
                            prev[x]
                        }
                    }
                };
                let delta = v.wrapping_sub(predict);
                tmp[x] = delta;
                score += usize::from((delta as i8).unsigned_abs());
                if score >= cost {
                    break;
                }
            }
            if score < cost {
                cost = score;
                rows[at] = method;
                rows[at + 1..].copy_from_slice(&tmp)
            }
        }
        prev = line;
    }
    rows
}
/// 追加完整 PNG 块并对块类型与数据统一计算 CRC。
fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    out.extend(crc32fast::hash(&out[start..]).to_be_bytes());
}
/// 以过滤数据策略压缩八位 RGB 或 RGBA，不更改透明像素的 RGB 分量。
pub fn png(pixels: &[u8], width: u32, height: u32, alpha: bool) -> Option<Vec<u8>> {
    png8(pixels, width, height, if alpha { 4 } else { 3 })
}
/// 编码八位单通道、双通道、RGB 或 RGBA。灰阶不经颜色空间往返。
pub fn png8(pixels: &[u8], width: u32, height: u32, channels: usize) -> Option<Vec<u8>> {
    png8_profile(pixels, width, height, channels, None)
}
/// 将源文件明确声明的 ICC 以 iCCP 放在首个数据块前，未声明时不附加颜色解释。
pub fn png8_profile(
    pixels: &[u8],
    width: u32,
    height: u32,
    channels: usize,
    profile: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let kind = match channels {
        1 => 0,
        2 => 4,
        3 => 2,
        4 => 6,
        _ => return None,
    };
    let stride = dimensions(pixels, width, height, channels)?;
    let raw = filtered(pixels, stride, channels);
    write_png(&raw, width, height, stride, kind, None, profile)
}
/// 编码索引 PNG，保留原色表及透明索引。索引样本固定使用无预测过滤器。
pub fn indexed_png(
    indices: &[u8],
    width: u32,
    height: u32,
    palette: &[u8],
    alpha: &[u8],
) -> Option<Vec<u8>> {
    let stride = dimensions(indices, width, height, 1)?;
    let n = palette.len() / 3;
    if n == 0
        || n > 256
        || palette.len() != n * 3
        || alpha.len() > n
        || indices.iter().any(|&i| i as usize >= n)
    {
        return None;
    }
    let mut rows = Vec::with_capacity(indices.len() + height as usize);
    for row in indices.chunks_exact(stride) {
        rows.push(0);
        rows.extend_from_slice(row)
    }
    write_png(
        &rows,
        width,
        height,
        stride,
        3,
        Some((palette, alpha)),
        None,
    )
}
/// 将按行组织的 PNG 预测残差和可选色表写入独立的合规字节流。
fn write_png(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    kind: u8,
    palette: Option<(&[u8], &[u8])>,
    profile: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let mut storage = vec![0; zlib_rs::compress_bound(raw.len())];
    // 与基线 PNG 编码器保持同一输入边界，逐行处理，最后一次单独结束压缩流。
    let mut encoder = Deflate::new_with_config(DeflateConfig {
        mem_level: 9,
        strategy: Strategy::Filtered,
        ..DeflateConfig::new(6)
    });
    // 写满 IDAT 时立即交付，避免跨输出边界改变压缩器的匹配选择和计划身份。
    let block = 65536.max(width as usize * 4);
    for mut row in raw.chunks_exact(stride + 1) {
        while !row.is_empty() {
            let start = encoder.total_in();
            let offset = encoder.total_out() as usize;
            let stop = storage.len().min(offset + block - offset % block);
            encoder
                .compress(row, &mut storage[offset..stop], DeflateFlush::NoFlush)
                .ok()?;
            let consumed = (encoder.total_in() - start) as usize;
            if consumed == 0 && offset == encoder.total_out() as usize {
                return None;
            }
            row = &row[consumed..];
        }
    }
    loop {
        let offset = encoder.total_out() as usize;
        let stop = storage.len().min(offset + block - offset % block);
        if encoder
            .compress(&[], &mut storage[offset..stop], DeflateFlush::Finish)
            .ok()?
            == Status::StreamEnd
        {
            break;
        }
        if encoder.total_out() as usize == offset {
            return None;
        }
    }
    let data = &storage[..encoder.total_out() as usize];
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = width.to_be_bytes().to_vec();
    header.extend(height.to_be_bytes());
    header.extend([8, kind, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    if let Some(icc) = profile {
        let mut buf = vec![0; zlib_rs::compress_bound(icc.len())];
        let (compressed, status) = zlib_rs::compress_slice(&mut buf, icc, DeflateConfig::new(6));
        if status.is_err() {
            return None;
        }
        let mut bytes = b"ICC Profile\0\0".to_vec();
        bytes.extend_from_slice(compressed);
        chunk(&mut out, b"iCCP", &bytes);
    }
    if let Some((colors, alpha)) = palette {
        chunk(&mut out, b"PLTE", colors);
        if !alpha.is_empty() {
            chunk(&mut out, b"tRNS", alpha)
        }
    }
    for window in data.chunks(block) {
        chunk(&mut out, b"IDAT", window)
    }
    chunk(&mut out, b"IEND", &[]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 验证尺寸检查、透明行示例与解码前后的宽高约束。
    #[test]
    fn exact_buffers() {
        assert!(png(&[], 1, 1, true).is_none());
        assert!(png(&[], u32::MAX, u32::MAX, true).is_none());
        assert!(jpeg_rgb(&[0, 0], 1, 1, 75).is_none());
        let bytes = jpeg_rgb(&[255; 3], 1, 1, 75).unwrap();
        assert!(decode_jpeg_rgb(&bytes, 1, 2).is_none());
        assert_eq!(decode_jpeg_rgb(&bytes, 1, 1).unwrap(), [255; 3]);
        assert_eq!(
            filtered(&[1, 2, 3, 4, 1, 2, 3, 4], 4, 4),
            vec![0, 1, 2, 3, 4, 2, 0, 0, 0, 0]
        );
    }
}
