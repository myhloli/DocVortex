//! 标准代码页映射，只保存有效双字节前导行。非法序列消费一个字节，便于下一字符重新同步。
use super::*;
use crate::binary::Bytes;
#[derive(serde::Deserialize)]
pub struct Maps {
    offsets: HashMap<u16, Vec<usize>>,
    pub locale: HashMap<i32, String>,
    pub math: HashMap<String, String>,
    pub props: HashSet<String>,
    pub script: HashMap<i32, String>,
}
pub static MAPS: LazyLock<Maps> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../resources/office/rtf.json")).expect("RTF 映射表")
});
const DATA: &[u8] = include_bytes!("../../../../resources/office/codepages.bin");
/// ansicpg 与 cpg 控制只接受支持的代码页，字体表专用编号不在此处添加别名。
pub fn lookup(index: i32, default: u16) -> u16 {
    match u16::try_from(index) {
        Ok(65001) => 65001,
        Ok(id) if id != 10000 && MAPS.offsets.contains_key(&id) => id,
        _ => default,
    }
}
/// 使用与固定参照相同的替换边界解码，GB18030 四字节序列走公共解码路径。
pub fn decode(data: &[u8], code: u16) -> Cow<'_, str> {
    if code == 65001 {
        return String::from_utf8_lossy(data);
    }
    if code == 54936 {
        return docvortex_common::encoding::decode_gb18030(data)
            .unwrap_or_else(|| crate::binary::decode(data, code));
    }
    if data.is_ascii()
        && matches!(
            code,
            1250..=1258 | 932 | 936 | 949 | 950 | 1361 | 10000 | 437 | 850
        )
    {
        return String::from_utf8_lossy(data);
    }
    let rows = &MAPS.offsets[&code];
    let mut out = String::with_capacity(data.len());
    let mut i = 0;
    while let Some(&c) = data.get(i) {
        let mut unit = DATA.le16(rows[0] + 2 * c as usize).unwrap();
        i += 1;
        if unit == 0xfffd
            && let Some(&start) = rows.get(c as usize + 1).filter(|&&v| v != 0)
            && let Some(&next) = data.get(i)
        {
            unit = DATA.le16(start + 2 * next as usize).unwrap();
            if unit != 0xfffd {
                i += 1
            }
        }
        out.push(char::from_u32(unit as u32).unwrap_or(char::REPLACEMENT_CHARACTER))
    }
    Cow::Owned(out)
}
/// RTF 的有符号 Unicode 控制按 UTF-16 码元配对，孤立代理项使用替换字符。
pub fn unicode(pending: &mut Option<u16>, value: i32, text: &mut String) {
    let v = value as u16;
    if (0xd800..=0xdbff).contains(&v) {
        *pending = Some(v);
        return;
    }
    if let Some(high) = pending.take() {
        if (0xdc00..=0xdfff).contains(&v) {
            text.push(
                char::from_u32(65536 + (((high - 0xd800) as u32) << 10) + (v - 0xdc00) as u32)
                    .unwrap(),
            );
            return;
        } else {
            text.push(char::REPLACEMENT_CHARACTER)
        }
    }
    text.push(char::from_u32(v as u32).unwrap_or(char::REPLACEMENT_CHARACTER))
}
#[cfg(test)]
mod tests {
    use super::*;
    /// 每个受支持的单、双字节代码页及 UTF-8 核对所有两字节输入与拆分边界。
    #[test]
    #[ignore = "先运行 dev/rtf_resources.py"]
    fn pairs() {
        use sha2::{Digest, Sha256};
        let expected: HashMap<u16, String> = serde_json::from_slice(
            &std::fs::read("../../output/native/rtf-codepages.json").unwrap(),
        )
        .unwrap();
        assert_eq!(expected.len(), 47);
        for (code, hash) in expected {
            let mut h = Sha256::new();
            for v in 0..=u16::MAX {
                let bytes = v.to_be_bytes();
                let s = decode(&bytes, code);
                h.update([s.len() as u8]);
                h.update(s.as_bytes())
            }
            assert_eq!(
                h.finalize()
                    .iter()
                    .map(|v| format!("{v:02x}"))
                    .collect::<String>(),
                hash,
                "cp{code}"
            )
        }
    }
}
