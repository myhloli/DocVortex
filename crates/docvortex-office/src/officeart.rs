//! DOC、XLS、PPT 共用的 OfficeArt 记录、图片存储和形状引用。
//! BLIP 在这里拆除 Office 包装，WMF、EMF 的解析和渲染全部由独立库处理。
use crate::{
    binary::Bytes,
    equation::ImageDecoder,
    images::{ensure_bmp_header, serialize_office_image},
    ole::*,
    *,
};
use flate2::{Decompress, FlushDecompress, Status};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};

#[derive(Copy, Clone, Debug, Default)]
pub struct Record<'a> {
    pub offset: usize,
    pub version: u16,
    pub instance: u16,
    pub kind: u16,
    pub data: &'a [u8],
}

#[derive(Default)]
pub struct Budget {
    pub count: usize,
    pub source: &'static str,
}
impl Budget {
    /// 容器、图片、正文引用共享所属文件的记录预算。
    pub fn charge(&mut self, n: usize) -> Result<()> {
        self.count = self.count.saturating_add(n);
        let max = if self.source == "xls" {
            docvortex_formats::limit("xls.records.MAX_RECORDS", MAX_RECORDS)
        } else {
            MAX_RECORDS
        };
        if self.count > max {
            let msg = match self.source {
                "doc" => "DOC records exceed",
                "xls" => "workbook stream exceeds",
                _ => "record stream exceeds",
            };
            return Err(over(format!("{msg} max_records={max}")));
        }
        Ok(())
    }
}
/// 记录不会借用到父记录以外的字节，严格模式区分头截断和长度损坏。
pub fn record_at<'a>(
    data: &'a [u8],
    at: usize,
    budget: &mut Budget,
    strict: bool,
) -> Result<Option<Record<'a>>> {
    let Some(head) = data.window(at, 8) else {
        return if strict {
            Err(malformed("PowerPoint record header is truncated"))
        } else {
            Ok(None)
        };
    };
    let v = head.le16(0).unwrap();
    let kind = head.le16(2).unwrap();
    let Some(data) = data.window(at + 8, head.le32(4).unwrap() as usize) else {
        return if strict {
            Err(malformed("PowerPoint record extends beyond its container"))
        } else {
            Ok(None)
        };
    };
    budget.charge(1)?;
    Ok(Some(Record {
        offset: at,
        kind,
        instance: v >> 4,
        version: v & 15,
        data,
    }))
}
pub struct Records<'a> {
    stack: Vec<(&'a [u8], usize)>,
    descend: bool,
    ppt: bool,
}
impl<'a> Records<'a> {
    /// 只枚举同一父记录的直接孩子。
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            stack: vec![(data, 0)],
            descend: false,
            ppt: false,
        }
    }
    /// OfficeArt 按容器嵌套遍历，PPT 特有的不透明往返数据由另一入口排除。
    pub fn tree(data: &'a [u8]) -> Self {
        Self {
            descend: true,
            ..Self::new(data)
        }
    }
    /// PowerPoint 仅遍历容器，跳过用于往返保存的二进制私有区。
    pub fn ppt(record: Record<'a>) -> Self {
        Self {
            ppt: true,
            ..Self::tree(if record.version == 15 {
                record.data
            } else {
                &[]
            })
        }
    }
    /// 采用显式栈及时停止，调用者提前找到目标时不会多计后续记录。
    pub fn next(&mut self, budget: &mut Budget) -> Result<Option<Record<'a>>> {
        while !self.stack.is_empty() {
            if self.stack.len() > MAX_RECORD_DEPTH {
                return Err(over(format!(
                    "record nesting exceeds max_record_depth={MAX_RECORD_DEPTH}"
                )));
            }
            let (data, at) = self.stack.last_mut().unwrap();
            let Some(rec) = record_at(data, *at, budget, false)? else {
                self.stack.pop();
                continue;
            };
            *at += 8 + rec.data.len();
            if self.descend && rec.version == 15 && !(self.ppt && (1053..=1064).contains(&rec.kind))
            {
                self.stack.push((rec.data, 0))
            }
            return Ok(Some(rec));
        }
        Ok(None)
    }
}
impl<'a> Record<'a> {
    /// 遍历带属性标志的 FOPT 短记录。
    pub fn props(&self) -> impl Iterator<Item = (u16, u32)> + 'a {
        self.data
            .as_chunks::<6>()
            .0
            .iter()
            .take(self.instance as usize)
            .map(|p| (p.le16(0).unwrap(), p.le32(2).unwrap()))
    }
}
#[derive(Default)]
pub struct Shape {
    pub id: Option<u32>,
    pub anchor: Option<[i64; 4]>,
    pub pib: Option<u32>,
    pub hidden: bool,
}
/// 提取 Excel 或 Word 形状的可见性、图片编号和行列锚点。
pub fn shapes(data: &[u8], budget: &mut Budget) -> Result<Vec<Shape>> {
    let mut shapes = vec![];
    let mut iter = Records::tree(data);
    while let Some(r) = iter.next(budget)? {
        if r.kind != 0xf004 {
            continue;
        }
        let mut shape = Shape::default();
        let mut children = Records::new(r.data);
        while let Some(v) = children.next(budget)? {
            match v.kind {
                0xf00a if v.data.len() >= 4 => shape.id = v.data.le32(0),
                0xf00b | 0xf122 => {
                    for (k, value) in v.props() {
                        match k & 0x3fff {
                            260 => shape.pib = Some(value),
                            959 => shape.hidden = value & 0x20002 == 0x20002,
                            _ => {}
                        }
                    }
                }
                0xf010 => {
                    shape.anchor = (v.data.len() >= 18)
                        .then(|| [6, 2, 14, 10].map(|i| i64::from(v.data.le16(i).unwrap())))
                }
                _ => (),
            }
        }
        if shape.anchor.is_some() || shape.pib.is_some() {
            shapes.push(shape)
        }
    }
    Ok(shapes)
}

#[derive(Clone, Debug)]
pub struct Picture {
    pub data: Arc<[u8]>,
    pub ext: &'static str,
    pub mime: &'static str,
    pub size: Option<[i64; 2]>,
    pub limit_reason: Option<String>,
    pub latex: Option<String>,
}
impl Picture {
    /// 附加格式信息，保留二进制来源以便去重和公式识别。
    pub fn new(data: impl Into<Arc<[u8]>>, ext: &'static str) -> Self {
        let mime = match ext {
            "png" => "image/png",
            "jpg" => "image/jpeg",
            "tiff" => "image/tiff",
            "bmp" => "image/bmp",
            "wmf" => "image/wmf",
            "emf" => "image/emf",
            "gif" => "image/gif",
            _ => "application/octet-stream",
        };
        Self {
            data: data.into(),
            ext,
            mime,
            size: None,
            limit_reason: None,
            latex: None,
        }
    }
    /// 被限额拒绝的图像只保留状态，禁止再次尝试解压。
    fn rejected(reason: impl Into<String>) -> Self {
        Self {
            limit_reason: Some(reason.into()),
            ..Self::new(Vec::new(), "bin")
        }
    }
    /// 显示需要时再调用统一的 Office 图片序列化器。
    pub fn uri(&self) -> Option<String> {
        serialize_office_image(
            &self.data,
            &format!("image.{}", self.ext),
            self.mime,
            self.size,
            self.limit_reason.is_some(),
        )
    }
}
pub struct Images {
    limit: usize,
    pub(crate) total: usize,
    seen: HashMap<[u8; 32], Picture>,
    pub decoder: ImageDecoder,
}
impl Images {
    /// 不同文档的候选公式和图像预算彼此隔离。
    pub fn new(key: &str) -> Self {
        Self {
            limit: docvortex_formats::limit(key, MAX_ENTRY_BYTES),
            total: 0,
            seen: HashMap::new(),
            decoder: ImageDecoder::default(),
        }
    }
    /// 超限的 BLIP 用存储记录去重，正常图片用原图字节去重。仅首个被拒绝的摘要打印定位信息。
    pub fn admit(
        &mut self,
        mut p: Picture,
        source: std::fmt::Arguments<'_>,
        record: &[u8],
    ) -> Picture {
        let raw_limit = p.limit_reason.is_some();
        let key: [u8; 32] = Sha256::digest(if raw_limit { record } else { &p.data }).into();
        if let Some(old) = self.seen.get(&key) {
            return Picture {
                size: p.size,
                ext: p.ext,
                mime: p.mime,
                ..old.clone()
            };
        }
        if !raw_limit && self.total.saturating_add(p.data.len()) > self.limit {
            p.limit_reason = Some(format!(
                "embedded assets exceed max_asset_total_bytes={}",
                self.limit
            ));
        }
        if let Some(reason) = &p.limit_reason {
            let short = u64::from_be_bytes(key[..8].try_into().unwrap());
            let suffix = if raw_limit { "" } else { p.ext };
            let dot = if raw_limit { "" } else { "." };
            log::warn!(
                "OFFICE_IMAGE_LIMIT: source='{source}{dot}{suffix}', payload_sha256={short:016x}: {reason}. Using placeholder."
            );
            p.data = Arc::default();
        } else {
            let probe = self
                .decoder
                .probe(&p.data, &format!("image.{}", p.ext), p.mime);
            if let Some(reason) = probe.limit_reason {
                p = Picture::rejected(reason);
            } else {
                p.latex = probe.latex;
                self.total += p.data.len();
            }
        }
        self.seen.insert(key, p.clone());
        p
    }
    /// 存储编号从一开始，重复图像共享内容，损坏图片不会令后面的记录重新编号。
    pub fn admit_bse(&mut self, p: Picture, entry: Record<'_>, id: usize, ppt: bool) -> Picture {
        let prefix = if ppt { "PPT " } else { "" };
        self.admit(
            p,
            format_args!("{prefix}BSE {id} at offset {}", entry.offset),
            entry.data,
        )
    }
}
/// 对 ZIP 封装或裸 DEFLATE 逐块解压，只接受有流结束标志且未超预算的结果。
pub fn inflate(data: &[u8], zlib: bool, max: usize) -> std::result::Result<Option<Vec<u8>>, ()> {
    inflate_checked(data, zlib, max, None)
}
/// PPT 对象允许在同步刷新边界结束，但必须耗尽输入并符合声明长度。
pub(crate) fn inflate_checked(
    data: &[u8],
    zlib: bool,
    max: usize,
    declared: Option<usize>,
) -> std::result::Result<Option<Vec<u8>>, ()> {
    let mut dec = Decompress::new(zlib);
    let mut buf = [0; 16384];
    let mut out = vec![];
    loop {
        let before = dec.total_in() as usize;
        let Ok(status) = dec.decompress(&data[before..], &mut buf, FlushDecompress::None) else {
            return Ok(None);
        };
        let len = dec.total_out() as usize;
        if len > max {
            return Err(());
        }
        let n = len - out.len();
        out.extend_from_slice(&buf[..n]);
        if status == Status::StreamEnd {
            return Ok(declared
                .is_none_or(|size| len == size && dec.total_in() as usize == data.len())
                .then_some(out));
        }
        if n == 0 && dec.total_in() as usize == before {
            return Ok((declared == Some(len)
                && before == data.len()
                && data.ends_with(&[0, 0, 255, 255]))
            .then_some(out));
        }
    }
}
/// 解开位图或图元文件的 OfficeArt 头，尊重单双 UID、声明尺寸和压缩标志。
pub fn blip(record: Record<'_>) -> Option<Picture> {
    let max = docvortex_formats::limit("legacy.officeart.MAX_ENTRY_BYTES", MAX_ENTRY_BYTES);
    let data = record.data;
    let inst = record.instance;
    let ext = match record.kind {
        0xf01d => "jpg",
        0xf01e => "png",
        0xf01f => "bmp",
        0xf029 => "tiff",
        0xf01a => "emf",
        0xf01b => "wmf",
        _ => return None,
    };
    if !matches!(ext, "emf" | "wmf") {
        let start = if matches!(inst, 1131 | 1763 | 1761 | 1961) {
            33
        } else {
            17
        };
        let body = data.get(start..).filter(|b| !b.is_empty())?;
        if body.len() > max {
            return Some(Picture::rejected("bitmap BLIP exceeds max_entry_bytes"));
        }
        let bytes = if ext == "bmp" {
            ensure_bmp_header(body)
        } else {
            std::borrow::Cow::Borrowed(body)
        };
        return Some(if bytes.len() > max {
            Picture::rejected("bitmap BLIP exceeds max_entry_bytes")
        } else {
            Picture::new(bytes.as_ref(), ext)
        });
    }
    let offset = if matches!((ext, inst), ("emf", 981) | ("wmf", 535)) {
        32
    } else {
        16
    };
    let hdr = data.window(offset, 34)?;
    let size = [i64::from(hdr.i32_le(20)?), i64::from(hdr.i32_le(24)?)];
    let start = offset + 34;
    let payload = &data[start..data.len().min(start + hdr.le32(28)? as usize)];
    if hdr.le32(0)? as usize > max {
        return Some(Picture::rejected("metafile BLIP exceeds max_entry_bytes"));
    }
    let mut image = if hdr[32] == 0 {
        let mut decoded = None;
        for zlib in [false, true] {
            match inflate(payload, zlib, max) {
                Ok(Some(v)) => {
                    decoded = Some(v);
                    break;
                }
                Ok(None) => (),
                Err(()) => {
                    return Some(Picture::rejected(
                        "metafile BLIP decompression exceeded its limit",
                    ));
                }
            }
        }
        Picture::new(decoded?, ext)
    } else if payload.len() <= max {
        Picture::new(payload, ext)
    } else {
        return Some(Picture::rejected("metafile BLIP exceeds max_entry_bytes"));
    };
    image.size = size.into_iter().all(|v| v > 0).then_some(size);
    Some(image)
}
/// BSE 内联图片优先，延迟流必须同时满足有效引用计数和完整范围。
pub(crate) fn bse(
    body: &[u8],
    delayed: Option<&[u8]>,
    budget: &mut Budget,
) -> Result<Option<Picture>> {
    if body.len() < 36 {
        return Ok(None);
    }
    let mut inner = record_at(body, 36 + body[33] as usize, budget, false)?;
    if inner.is_none()
        && let Some(stream) = delayed
        && body.le32(24) != Some(0)
    {
        let start = body.le32(28).unwrap() as usize;
        if let Some(window) = stream.window(start, body.le32(20).unwrap() as usize) {
            inner = record_at(window, 0, budget, false)?
        }
    }
    Ok(inner.and_then(blip))
}
/// 提取图片存储表，保留损坏条目留下的编号空洞。
pub fn bstore(
    data: &[u8],
    delayed: Option<&[u8]>,
    images: &mut Images,
    budget: &mut Budget,
) -> Result<HashMap<u32, Picture>> {
    let mut result = HashMap::new();
    let mut iter = Records::tree(data);
    let mut id = 0;
    while let Some(rec) = iter.next(budget)? {
        if rec.kind != 0xf007 {
            continue;
        }
        id += 1;
        if id <= MAX_PICTURES
            && let Some(img) = bse(rec.data, delayed, budget)?
        {
            result.insert(id as u32, images.admit_bse(img, rec, id, false));
        }
    }
    if id > MAX_PICTURES {
        log::warn!("LEGACY_OFFICE_PICTURE_LIMIT: ignored BSE records after {MAX_PICTURES}");
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    /// 压缩流必须读到结尾，超过限额后不得输出部分图片。
    #[test]
    fn complete_stream() {
        let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
        z.write_all(&[35; 40960]).unwrap();
        let bytes = z.finish().unwrap();
        assert_eq!(inflate(&bytes, true, 40960).unwrap().unwrap().len(), 40960);
        assert!(
            inflate(&bytes[..bytes.len() - 1], true, 40960)
                .unwrap()
                .is_none()
        );
        assert!(inflate(&bytes, true, 40959).is_err())
    }
    /// BSE 的子记录耗尽结构预算时必须向上报告，不能把文档级错误吞成单图占位。
    #[test]
    fn bse_record_limit_propagates() {
        let mut data = vec![0, 0, 7, 240, 44, 0, 0, 0];
        data.resize(44, 0);
        data.extend_from_slice(&[0, 0, 30, 240, 0, 0, 0, 0]);
        let mut budget = Budget {
            count: MAX_RECORDS - 1,
            source: "xls",
        };
        let mut images = Images::new("test");
        let err = bstore(&data, None, &mut images, &mut budget).unwrap_err();
        assert_eq!(err.code, "resource_limit");
        assert_eq!(budget.count, MAX_RECORDS + 1);
        assert_eq!(images.total, 0);
    }
    /// 同内容使用不同格式声明时只复用载荷，不覆盖当前图片的扩展名和显示尺寸。
    #[test]
    fn shared_image_keeps_descriptor() {
        let mut images = Images::new("test");
        let a = images.admit(Picture::new(vec![1, 2, 3], "png"), format_args!("one"), &[]);
        let mut other = Picture::new(vec![1, 2, 3], "jpg");
        other.size = Some([10, 20]);
        let b = images.admit(other, format_args!("two"), &[]);
        assert!(Arc::ptr_eq(&a.data, &b.data));
        assert_eq!(
            (b.ext, b.mime, b.size),
            ("jpg", "image/jpeg", Some([10, 20]))
        );
        assert_eq!(images.total, 3);
    }

    /// 新旧图片重复时只扣除第一次的预算，超限素材保留拒绝状态。
    #[test]
    fn admission() {
        let mut images = Images::new("test");
        images.limit = 5;
        for _ in 0..2 {
            assert!(
                images
                    .admit(Picture::new(vec![0u8; 4], "jpg"), format_args!("test"), &[])
                    .limit_reason
                    .is_none()
            )
        }
        assert!(
            images
                .admit(Picture::new(vec![2u8; 2], "jpg"), format_args!("test"), &[])
                .limit_reason
                .is_some()
        );
        assert_eq!(images.total, 4)
    }
}
