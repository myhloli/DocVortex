//! 私有 MathType 载荷恢复。WMF 记录由独立图元库读取，GIF 只查询应用扩展，不解码图像帧。
use super::*;
use crate::{
    images::serialize_office_image,
    ole::{MAX_PICTURES, MAX_RECORDS},
};
use docvortex_schema::DocumentError;
use metafile_render::{MetafileError, MetafileSourceFormat, identify_metafile, wmf_comments};
use std::collections::HashSet;

#[derive(Copy, Clone, PartialEq, Eq, Hash)]
enum Format {
    Wmf,
    Gif,
}
/// 扩展名和声明类型只在缺少明确魔数时作为候选。
fn hint(data: &[u8], part: &str, mime: &str) -> Option<Format> {
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some(Format::Gif);
    }
    if identify_metafile(data) == Some(MetafileSourceFormat::Wmf) {
        return Some(Format::Wmf);
    }
    let ext = part.rsplit_once('.').map_or("", |v| v.1);
    let mime = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if ext.eq_ignore_ascii_case("gif") || mime == "image/gif" {
        Some(Format::Gif)
    } else if ext.eq_ignore_ascii_case("wmf")
        || matches!(
            mime.as_str(),
            "image/wmf" | "image/x-wmf" | "application/x-msmetafile"
        )
    {
        Some(Format::Wmf)
    } else {
        None
    }
}

#[derive(Clone, Debug, Default)]
pub struct ImageProbe {
    pub latex: Option<String>,
    pub limit_reason: Option<String>,
}
impl ImageProbe {
    /// 图片可由调用方按局部错误降级；公用预算失败仍保留确切原因。
    pub fn limited(&self) -> bool {
        self.limit_reason.is_some()
    }
}
#[derive(Default)]
pub struct ImageDecoder {
    pub total_bytes: usize,
    cache: HashMap<(Format, [u8; 32]), ImageProbe>,
}
#[derive(Clone, Copy)]
struct Budgets {
    entry: usize,
    records: usize,
    pictures: usize,
    total: usize,
}
impl Budgets {
    /// 解析开始前固定该次调用的条目、候选、图片记录与子块预算。
    fn new() -> Self {
        Self {
            entry: limit("equation.image.MAX_ENTRY_BYTES", MAX_ENTRY_BYTES),
            total: limit(
                "equation.image.MAX_EQUATION_CANDIDATE_TOTAL_BYTES",
                MAX_ENTRY_BYTES,
            ),
            pictures: limit("equation.image.MAX_PICTURE_RECORDS", MAX_PICTURES),
            records: limit("equation.image.MAX_RECORDS", MAX_RECORDS),
        }
    }
    /// GIF 与 WMF 的全部记录均计数。
    fn picture_error(self) -> DocumentError {
        over(format!(
            "image equation records exceed max_picture_records={}",
            self.pictures
        ))
    }
    /// 文档中所有去重图片共享的候选总额。
    fn candidate_error(self) -> DocumentError {
        over(format!(
            "image equation candidates exceed max_equation_candidate_total_bytes={}",
            self.total
        ))
    }
}
impl ImageDecoder {
    /// 依图像内容复用公式及资源判定，重复引用不重复计费。
    pub fn probe(&mut self, data: &[u8], part: &str, mime: &str) -> ImageProbe {
        let Some(format) = hint(data, part, mime) else {
            return ImageProbe::default();
        };
        let key = (format, Sha256::digest(data).into());
        if let Some(cached) = self.cache.get(&key) {
            return cached.clone();
        }
        let result = match self.read(data, format) {
            Ok(latex) => ImageProbe {
                latex,
                limit_reason: None,
            },
            Err(e) => {
                log::warn!("OFFICE_IMAGE_LIMIT {part} {e}");
                ImageProbe {
                    latex: None,
                    limit_reason: Some(e.message),
                }
            }
        };
        self.cache.insert(key, result.clone());
        result
    }
    /// 严格调用在超出公式资源限制时抛出兼容的格式错误。
    pub fn decode(&mut self, data: &[u8], part: &str, mime: &str) -> Result<Option<String>> {
        let p = self.probe(data, part, mime);
        if let Some(e) = p.limit_reason {
            Err(over(e))
        } else {
            Ok(p.latex)
        }
    }
    /// 调用方指定保留图片时仍检查预算并使用专门的降级图。
    pub fn preview(
        &mut self,
        data: &[u8],
        part: &str,
        mime: &str,
        size: Option<[i64; 2]>,
    ) -> Option<String> {
        serialize_office_image(
            data,
            part,
            mime,
            size,
            self.probe(data, part, mime).limited(),
        )
    }
    /// 对完整候选集合计费，只接受恰好一个不同的非空成功结果。
    fn read(&mut self, data: &[u8], format: Format) -> Result<Option<String>> {
        let budget = Budgets::new();
        let candidates = match format {
            Format::Wmf => {
                if data.len() > budget.entry {
                    return Err(over(format!(
                        "office image exceeds max_entry_bytes={}",
                        budget.entry
                    )));
                }
                // 验收构建在同一读取点注入容量分配失败，确认文档降级不会吞掉非格式异常。
                #[cfg(feature = "validation")]
                if limit("equation.image.comments.reserve", 1) == 0 {
                    let failure = Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err();
                    std::panic::resume_unwind(Box::new(failure))
                }
                let comments = match wmf_comments(data, budget.pictures) {
                    Ok(c) => c,
                    Err(MetafileError::ResourceLimit(_)) => return Err(budget.picture_error()),
                    Err(_) => return Ok(None),
                };
                wmf(&comments, budget.entry)
            }
            Format::Gif => gif(data, budget, self.total_bytes)?,
        };
        let bytes = candidates.iter().map(Vec::len).sum::<usize>();
        if self.total_bytes.saturating_add(bytes) > budget.total {
            return Err(budget.candidate_error());
        }
        self.total_bytes += bytes;
        let mut decoded = HashSet::new();
        for value in &candidates {
            if let Some(v) = decode_mtef(value)? {
                decoded.insert(v);
            }
        }
        if decoded.len() == 1 {
            Ok(decoded.into_iter().next())
        } else {
            if !candidates.is_empty() {
                log::warn!("OFFICE_IMAGE_MTEF_FALLBACK 候选公式冲突或无法解码")
            }
            Ok(None)
        }
    }
}

struct Chunk<'a> {
    key: Vec<String>,
    total: usize,
    body: &'a [u8],
}
/// 解析 AppsMFCC 签名，斜杠可转义；只拼接同一应用及相同目标总长的分片。
fn apps(comment: &[u8], max: usize) -> Option<Chunk<'_>> {
    if comment.len() > 32766 || comment.le16(8)? != 1 {
        return None;
    }
    let total = comment.le32(10)? as usize;
    let size = comment.le32(14)? as usize;
    if size == 0 || size > total || total > max {
        return None;
    }
    let rest = comment.get(18..)?;
    let n = rest.iter().take(4097).position(|&c| c == 0)?;
    let signature = &rest[..n];
    if !signature.is_ascii() {
        return None;
    }
    let mut components = vec![];
    let mut value = String::new();
    let mut chars = signature.iter().copied();
    while let Some(c) = chars.next() {
        match c {
            b'\\' => value.push(char::from(chars.next()?)),
            b'/' => {
                if value.is_empty() {
                    return None;
                }
                components.push(value.trim().to_ascii_lowercase());
                value.clear()
            }
            _ => value.push(char::from(c)),
        }
    }
    if value.is_empty() {
        return None;
    }
    components.push(value.trim().to_ascii_lowercase());
    if components.get(1).map(String::as_str) != Some("mtef")
        && !(components.len() == 1
            && matches!(
                components[0].as_str(),
                "design science" | "design science, inc." | "wiris"
            ))
    {
        return None;
    }
    components.truncate(2);
    let body = rest.get(n + 1..n + 1 + size)?;
    if rest[n + 1 + size..].iter().any(|&v| v != 0) {
        return None;
    }
    Some(Chunk {
        key: components,
        total,
        body,
    })
}
/// 兼容旧式 MathType 单块与新版多片注释，不在原始图元中搜索疑似公式字节。
fn wmf(comments: &[&[u8]], max: usize) -> Vec<Vec<u8>> {
    let mut out = vec![];
    let mut pending: Option<(Vec<String>, usize, Vec<u8>)> = None;
    for &comment in comments {
        if comment.starts_with(b"MathType") {
            if !(12..=32766).contains(&comment.len()) {
                return vec![];
            }
            if comment.le16(8) == Some(0x5555) {
                let end = 12 + comment.le16(10).unwrap() as usize;
                if end > comment.len() || comment[end..].iter().any(|&x| x != 0) {
                    return vec![];
                }
                out.push(comment[12..end].to_vec());
            }
        } else if comment.starts_with(b"AppsMFCC") {
            let Some(chunk) = apps(comment, max) else {
                pending = None;
                continue;
            };
            let mut bytes = match pending.take() {
                Some((key, length, bytes)) if key == chunk.key && length == chunk.total => bytes,
                _ => vec![],
            };
            bytes.extend_from_slice(chunk.body);
            match bytes.len().cmp(&chunk.total) {
                std::cmp::Ordering::Equal => out.push(bytes),
                std::cmp::Ordering::Less => pending = Some((chunk.key, chunk.total, bytes)),
                _ => (),
            }
        }
    }
    out
}

/// 读取 GIF 全局与局部调色板长度，像素数据按子块跳过。
fn palette(p: u8) -> usize {
    if p & 128 != 0 {
        3usize << ((p & 7) + 1)
    } else {
        0
    }
}
/// GIF 扩展与图像帧共用结构计数。仅 MathType001 占用公式字节额度。
fn gif(data: &[u8], budget: Budgets, used: usize) -> Result<Vec<Vec<u8>>> {
    if data.len() < 13 || !(data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")) {
        return Ok(vec![]);
    }
    let mut rest = &data[13..];
    macro_rules! take {
        ($n:expr) => {
            match rest.split_off(..$n) {
                Some(b) => b,
                None => return Ok(vec![]),
            }
        };
    }
    take!(palette(data[10]));
    let (mut records, mut subs, mut consumed) = (0, 0, used);
    let mut candidates = vec![];
    while !rest.is_empty() {
        records += 1;
        if records > budget.pictures {
            return Err(budget.picture_error());
        }
        let collect = match take!(1)[0] {
            0x3b => {
                return Ok(if rest.iter().all(|&v| v == 0) {
                    candidates
                } else {
                    vec![]
                });
            }
            0x2c => {
                let spec = take!(9)[8];
                take!(palette(spec) + 1);
                false
            }
            0x21 => {
                if take!(1)[0] == 255 {
                    let n = take!(1)[0] as usize;
                    take!(n) == b"MathType001"
                } else {
                    false
                }
            }
            _ => return Ok(vec![]),
        };
        let mut payload = vec![];
        loop {
            subs += 1;
            if subs > budget.records {
                return Err(over(format!(
                    "GIF sub-block count exceeds max_records={}",
                    budget.records
                )));
            }
            let n = take!(1)[0] as usize;
            if n == 0 {
                break;
            }
            let bytes = take!(n);
            if collect {
                if payload.len() + n > budget.entry {
                    return Err(over(format!(
                        "GIF sub-block payload exceeds max_entry_bytes={}",
                        budget.entry
                    )));
                }
                consumed = consumed.saturating_add(n);
                if consumed > budget.total {
                    return Err(budget.candidate_error());
                }
                payload.extend_from_slice(bytes)
            }
        }
        if collect {
            candidates.push(payload)
        }
    }
    Ok(vec![])
}
