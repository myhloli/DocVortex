//! Office 公式，优先保留可解析的语义，对损坏的私有对象保留原图回退路径。
use crate::{
    binary::Bytes,
    ole::{MAX_ENTRY_BYTES, Ole, over},
};
use docvortex_formats::limit;
use docvortex_schema::Result;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
mod reader;
mod symbols;
mod template;

/// 读取 Microsoft Equation 第三版记录。
pub fn decode_mtef_v3(data: &[u8]) -> Result<Option<String>> {
    reader::decode(data, false)
}
/// 读取 MathType 第五版记录。
pub fn decode_mtef_v5(data: &[u8]) -> Result<Option<String>> {
    reader::decode(data, true)
}
/// 仅处理存在可靠解码器的 MTEF 版本。
pub fn decode_mtef(data: &[u8]) -> Result<Option<String>> {
    match data.first() {
        Some(3) => decode_mtef_v3(data),
        Some(5) => decode_mtef_v5(data),
        _ => Ok(None),
    }
}
/// 只读取 Equation Native 明确声明的对象范围。
pub fn decode_equation_native(data: &[u8]) -> Result<Option<String>> {
    match native_records(data) {
        Some(raw) => decode_mtef(raw),
        None => Ok(None),
    }
}
/// 先校验所有对象共用的头长、版本与声明长度。
fn native_records(data: &[u8]) -> Option<&[u8]> {
    let n = data.le16(0)? as usize;
    if n < 28 || data.len() < 28 || data.le32(2) != Some(0x20000) {
        return None;
    }
    data.window(n, data.le32(8)? as usize)
}
/// 从嵌入 OLE 中取出公式。资源超限不能伪装成未支持的对象。
pub fn decode_equation_object(data: &[u8]) -> Result<Option<String>> {
    match Ole::open(data).and_then(|mut ole| ole.read("Equation Native")) {
        Ok(data) => decode_equation_native(&data),
        Err(e) if e.code == "resource_limit" => Err(e),
        Err(_) => Ok(None),
    }
}
/// 旧 DOC 按 ObjectPool 中的十进制 storage 编号与正文对象进行关联。
pub fn object_pool(ole: &mut Ole<'_>) -> Result<HashMap<u64, String>> {
    let mut out = HashMap::new();
    let names: Vec<_> = ole.names("ObjectPool/").map(str::to_owned).collect();
    for name in names {
        let mut seg = name.split('/');
        let num = seg
            .nth(1)
            .and_then(|s| s.strip_prefix('_'))
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse().ok());
        if let Some(id) = num
            && seg
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("Equation Native"))
            && seg.next().is_none()
            && let Some(v) = decode_equation_native(&ole.read(&name)?)?
        {
            out.entry(id).or_insert(v);
        }
    }
    Ok(out)
}
/// Equation 与带有非空版本后缀的 Equation.* 均允许读取。
pub fn equation_id(prog_id: &str) -> bool {
    let id = prog_id.trim().to_ascii_lowercase();
    id == "equation" || id.strip_prefix("equation.").is_some_and(|v| !v.is_empty())
}
#[derive(Default)]
pub struct OoxmlEquationDecoder {
    pub total_bytes: usize,
    cache: HashMap<[u8; 32], Option<String>>,
}
impl OoxmlEquationDecoder {
    /// 每份文档按内容去重计费。以图标显示的对象由普通图片路径接手。
    pub fn decode(
        &mut self,
        data: &[u8],
        prog_id: &str,
        show_as_icon: bool,
    ) -> Result<Option<String>> {
        if show_as_icon || !equation_id(prog_id) {
            return Ok(None);
        }
        let single = limit("equation.ooxml.MAX_ENTRY_BYTES", MAX_ENTRY_BYTES);
        if data.len() > single {
            return Err(over(format!(
                "OOXML equation object exceeds max_entry_bytes={single}"
            )));
        }
        if !data.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
            return Ok(None);
        }
        let key: [u8; 32] = Sha256::digest(data).into();
        if let Some(v) = self.cache.get(&key) {
            return Ok(v.clone());
        }
        let max = limit("equation.ooxml.MAX_ASSET_TOTAL_BYTES", MAX_ENTRY_BYTES);
        if self.total_bytes.saturating_add(data.len()) > max {
            return Err(over(format!(
                "OOXML equation objects exceed max_asset_total_bytes={max}"
            )));
        }
        self.total_bytes += data.len();
        let latex = decode_equation_object(data)?;
        self.cache.insert(key, latex.clone());
        Ok(latex)
    }
}
mod embedded;
pub use embedded::{ImageDecoder, ImageProbe};
mod omml;
pub(crate) use omml::slide_math;
pub use omml::{omml, omml_latex};

/// 相邻的高低代理项恢复为同一个数学字符，孤立、错序、跨字体和跨边界则交回预览。
#[test]
fn doc_equation_utf16_records() {
    let mut object = vec![0u8; 28];
    object[0] = 28;
    object[4] = 2;
    let records = [3, 1, 1, 3, 0, 2, 129, 0x35, 0xd8, 2, 129, 0x99, 0xdc, 0];
    object[8] = records.len() as u8;
    object.extend_from_slice(&records);
    assert_eq!(
        decode_equation_native(&object).unwrap().as_deref(),
        Some("𝒙")
    );
    for (idx, value) in [(8, 0xdc), (9, 0), (10, 130), (12, 0xd8), (12, 0)] {
        let mut broken = records;
        broken[idx] = value;
        assert_eq!(decode_mtef_v3(&broken).unwrap(), None);
    }
    object[8] += 1;
    assert!(decode_equation_native(&object).unwrap().is_none());
}

/// 修饰码序列和外层记录各有结束字节，后面的分母、下标和加项都必须保留。
#[test]
fn v3_embellished_fraction() {
    let equation = [
        3, 1, 1, 3, 0, 10, 1, 3, 14, 0, 0, 1, 0x32, 131, b'I', 0, 6, 6, 0, 0, 0, 1, 2, 131, b'n',
        0, 0, 0, 2, 131, b'-', 0, 0x32, 131, b'x', 0, 6, 5, 0, 0, 3, 15, 1, 0, 1, 2, 131, b'i', 0,
        0, 17, 0, 2, 131, b'+', 0, 2, 131, b'1', 0, 0, 0,
    ];
    assert_eq!(
        decode_mtef_v3(&equation).unwrap().as_deref(),
        Some(r"\frac{I''}{n}-x'_{i}+1")
    );
}

/// 单个字符的上限累计所有修饰记录，任意一层截断都要交回预览。
#[test]
fn v3_embellishment_lists() {
    let mut data = vec![3, 1, 1, 3, 0, 10, 1, 0x22, 131, b'x', 0, 6];
    for marks in [&[9, 5, 0, 0][..], &[9, 0, 6, 5, 0, 0]] {
        let bytes = [&data[..], marks, &[2, 131, b'+', 0, 2, 131, b'1', 0, 0, 0]].concat();
        assert_eq!(
            decode_mtef_v3(&bytes).unwrap().as_deref(),
            Some(r"\widehat{x}'+1")
        );
    }
    data.extend([9, 0, 0, 0, 0]);
    for i in 1..=4 {
        assert_eq!(decode_mtef_v3(&data[..data.len() - i]).unwrap(), None);
    }
    data.truncate(12);
    data.extend([9; crate::ole::MAX_RECORD_DEPTH]);
    assert!(
        decode_mtef_v3(&[&data[..], &[0; 4]].concat())
            .unwrap()
            .is_some()
    );
    for extra in [&[9, 0, 0, 0, 0][..], &[0, 6, 9, 0, 0, 0, 0]] {
        assert_eq!(decode_mtef_v3(&[&data[..], extra].concat()).unwrap(), None);
    }
}
