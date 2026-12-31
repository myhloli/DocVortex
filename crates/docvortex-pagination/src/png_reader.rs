//! PNG 元数据扫描、CRC 校验和逐行解压。IDAT 仅保存起止偏移，不合并压缩输入。
use super::*;
use docvortex_core::png_stream::unfilter_to_rgb;
use flate2::{Decompress, FlushDecompress, Status};
use normalized::{BAD_ICC, MULTI, SOURCE_LIMIT};

pub(crate) const MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
pub(crate) struct Info<'a> {
    pub w: usize,
    pub h: usize,
    pub mode: &'static str,
    pub profile: Option<Vec<u8>>,
    kind: u8,
    channels: usize,
    plain: bool,
    palette: Option<&'a [u8]>,
    trns: Option<&'a [u8]>,
    idat: &'a [u8],
}
impl Info<'_> {
    /// 仅流式读取无需交换行列、无需交错解码的单帧 8 位纵图。
    pub fn can_stream(&self, o: &ImagePaginationOptions, l: &Limits) -> bool {
        self.plain
            && o.mode == PaginationMode::Auto
            && self.w * self.h > l.threshold
            && self.w <= 8192
            && self.h > self.w
    }
}
/// 读取调用方已经核验长度的四字节字段。
fn be(s: &[u8]) -> usize {
    u32::from_be_bytes(s[..4].try_into().unwrap()) as usize
}
/// IHDR 必须包含 CRC，缺失头部时转由普通解码器报错。
pub(crate) fn pixels(data: &[u8]) -> usize {
    if data.len() < 33 || !data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return 0;
    }
    be(&data[16..]) * be(&data[20..])
}
/// 流式图片必须能排除翻转和旋转；错误或可疑的 TIFF 目录一律回到普通解码。
fn unrotated(exif: &[u8]) -> bool {
    if exif.len() < 8 {
        return false;
    }
    let little = match &exif[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return false,
    };
    let u16_at = |s: &[u8]| {
        if little {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        }
    };
    let u32_at = |s: &[u8]| {
        if little {
            u32::from_le_bytes(s[..4].try_into().unwrap()) as usize
        } else {
            be(s)
        }
    };
    let start = u32_at(&exif[4..]);
    if u16_at(&exif[2..]) != 42 || start < 8 || start + 2 > exif.len() {
        return false;
    }
    let end = start + 2 + 12 * u16_at(&exif[start..]) as usize;
    if end + 4 > exif.len() {
        return false;
    }
    for tag in exif[start + 2..end].as_chunks::<12>().0 {
        if u16_at(tag) == 274 {
            return u16_at(&tag[2..]) == 3 && u32_at(&tag[4..]) == 1 && u16_at(&tag[8..]) == 1;
        }
    }
    true
}
/// 按固定上限完整解压嵌入的 ICC。校验结束标记、尾随数据和色彩空间。
fn color(chunk: &[u8]) -> Result<Option<Vec<u8>>> {
    let error = || invalid("Malformed PNG iCCP");
    let end = chunk
        .iter()
        .take(80)
        .position(|x| *x == 0)
        .ok_or_else(error)?;
    if end == 0 || chunk.get(end + 1) != Some(&0) {
        return Err(error());
    }
    let data = &chunk[end + 2..];
    let mut z = Decompress::new(true);
    let mut out = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let (i, j) = (z.total_in(), z.total_out());
        let status = z
            .decompress(&data[i as usize..], &mut buf, FlushDecompress::None)
            .map_err(|_| error())?;
        out.extend_from_slice(&buf[..(z.total_out() - j) as usize]);
        if out.len() > 4194304 {
            return Err(invalid(BAD_ICC));
        }
        if status == Status::StreamEnd {
            if z.total_in() as usize != data.len() {
                return Err(invalid(BAD_ICC));
            }
            return normalized::profile(Some(out));
        }
        if (i, j) == (z.total_in(), z.total_out()) {
            return Err(invalid("Truncated PNG iCCP"));
        }
    }
}
/// 在申请扫描行前核实块边界、顺序和校验和。关键块无法解释时拒绝流式处理。
pub(crate) fn probe(data: &[u8], max: usize) -> Result<Info<'_>> {
    if !data.starts_with(MAGIC) {
        return Err(invalid("Invalid PNG signature"));
    }
    let (mut pos, mut start, mut stop) = (8, 0, 0);
    let (mut w, mut h, mut kind) = (0, 0, 0);
    let (mut mode, mut channels) = ("", 0);
    let (mut palette, mut trns, mut profile) = (None, None, None);
    let (mut plain, mut control) = (true, false);
    while pos + 12 <= data.len() {
        let n = be(&data[pos..]);
        let tag = &data[pos + 4..pos + 8];
        let end = pos + 8 + n;
        if end + 4 > data.len() || crc32fast::hash(&data[pos + 4..end]) as usize != be(&data[end..])
        {
            return Err(invalid("Invalid PNG chunk length or checksum"));
        }
        let chunk = &data[pos + 8..end];
        if pos == 8 {
            if tag != b"IHDR" || n != 13 {
                return Err(invalid("Invalid PNG header"));
            }
            w = be(chunk);
            h = be(&chunk[4..]);
            kind = chunk[9];
            let error = || invalid("Invalid PNG dimensions or color type");
            if w == 0 || h == 0 {
                return Err(error());
            }
            (mode, channels) = match kind {
                0 => ("L", 1),
                2 => ("RGB", 3),
                3 => ("P", 1),
                4 => ("LA", 2),
                6 => ("RGBA", 4),
                _ => return Err(error()),
            };
            if w * h > max {
                return Err(limit(SOURCE_LIMIT));
            }
            plain = chunk[8] == 8 && chunk[10..] == [0, 0, 0];
        } else {
            match tag {
                b"IHDR" => return Err(invalid("Duplicate PNG header")),
                b"IDAT" => {
                    if stop != 0 && stop != pos {
                        return Err(invalid("Nonconsecutive PNG IDAT"));
                    }
                    if start == 0 {
                        start = pos
                    }
                    stop = end + 4;
                }
                b"IEND" => {
                    if n != 0 || stop == 0 {
                        return Err(invalid("Invalid PNG end or missing IDAT"));
                    }
                    return Ok(Info {
                        w,
                        h,
                        kind,
                        mode,
                        channels,
                        profile,
                        palette,
                        trns,
                        plain,
                        idat: &data[start..stop],
                    });
                }
                b"PLTE" => {
                    if stop != 0
                        || palette.is_some()
                        || !(1..=768).contains(&n)
                        || !n.is_multiple_of(3)
                    {
                        return Err(invalid("Invalid PNG palette"));
                    }
                    palette = Some(chunk);
                }
                b"tRNS" => {
                    if stop != 0 || trns.is_some() || n > 256 {
                        return Err(invalid("Invalid PNG transparency"));
                    }
                    trns = Some(chunk);
                }
                b"tEXt" | b"iTXt" | b"zTXt" => {
                    plain &= !(chunk.starts_with(b"XML:com.adobe.xmp\0")
                        || chunk.starts_with(b"Raw profile type exif\0"))
                }
                b"eXIf" => plain &= unrotated(chunk),
                b"iCCP" if matches!(kind, 2 | 3 | 6) => profile = color(chunk)?,
                b"acTL" => {
                    if n != 8 || stop != 0 {
                        return Err(invalid("Invalid PNG animation control"));
                    }
                    if be(chunk) != 1 {
                        return Err(invalid(MULTI));
                    }
                }
                b"fcTL" => {
                    if stop != 0 || control {
                        return Err(invalid(MULTI));
                    }
                    control = true;
                }
                _ if tag[0].is_ascii_uppercase() => {
                    return Err(invalid("Unsupported critical PNG chunk"));
                }
                _ => {}
            }
        }
        pos = end + 4;
    }
    Err(invalid("Truncated PNG or missing IEND"))
}

/// 活动缓冲只包含上一行、解压批次和跨 IDAT 的状态。
pub(crate) struct Reader<'a> {
    info: &'a Info<'a>,
    pub rows: usize,
    previous: Vec<u8>,
    batch: usize,
    chunk: usize,
    pending: &'a [u8],
    idat: &'a [u8],
    z: Decompress,
    end: bool,
    hash: Sha256,
}
impl<'a> Reader<'a> {
    /// 依据原始分量和 RGB 中较大者分配读批次。
    pub fn new(info: &'a Info<'a>, limits: &Limits) -> Self {
        let stride = info.w * info.channels;
        Self {
            info,
            rows: 0,
            previous: vec![0; stride],
            batch: (limits.batch / (stride + 1).max(info.w * 3)).max(1),
            chunk: limits.chunk.max(1),
            pending: &[],
            idat: info.idat,
            z: Decompress::new(true),
            end: false,
            hash: Sha256::new(),
        }
    }
    /// 顺序消费已校验的块。数据结束与压缩流结束分别跟踪，拒绝所有尾随压缩字节。
    fn inflate(&mut self, out: &mut [u8]) -> Result<usize> {
        let mut pos = 0;
        while pos < out.len() {
            while self.pending.is_empty() && !self.idat.is_empty() {
                let len = be(self.idat);
                self.pending = &self.idat[8..8 + len];
                self.idat = &self.idat[12 + len..];
            }
            if self.end {
                if !self.pending.is_empty() {
                    return Err(invalid("Trailing data in PNG zlib stream"));
                }
                break;
            }
            let n = self.pending.len().min(self.chunk);
            let (a, b) = (self.z.total_in(), self.z.total_out());
            let status = self
                .z
                .decompress(&self.pending[..n], &mut out[pos..], FlushDecompress::None)
                .map_err(|_| invalid("Corrupt PNG zlib stream"))?;
            let (used, decoded) = (
                (self.z.total_in() - a) as usize,
                (self.z.total_out() - b) as usize,
            );
            self.pending = &self.pending[used..];
            pos += decoded;
            if status == Status::StreamEnd {
                self.end = true;
                continue;
            }
            if used + decoded == 0 {
                break;
            }
        }
        Ok(pos)
    }
    /// 每批完成 PNG 五种过滤器、透明合成和增量哈希，最后一批同时复核流尾。
    pub fn read(&mut self, until: usize) -> Result<Vec<u8>> {
        let n = self
            .batch
            .min(until.min(self.info.h).saturating_sub(self.rows));
        if n == 0 {
            return Ok(vec![]);
        }
        let mut raw = vec![0; n * (self.previous.len() + 1)];
        if self.inflate(&mut raw)? != raw.len() {
            return Err(invalid("Truncated PNG scanlines"));
        }
        let p = self.info;
        let (rgb, prev) = unfilter_to_rgb(&raw, &self.previous, p.w, p.kind, p.palette, p.trns)
            .map_err(invalid)?;
        self.previous = prev;
        self.hash.update(&rgb);
        self.rows += n;
        if self.rows == p.h && (self.inflate(&mut [0])? != 0 || !self.end) {
            return Err(invalid(
                "Incorrect PNG scanline length or truncated zlib stream",
            ));
        }
        Ok(rgb)
    }
    /// 冻结已顺序读取的全部 RGB 像素摘要。
    pub fn finish(self) -> String {
        hex::encode(self.hash.finalize())
    }
}
