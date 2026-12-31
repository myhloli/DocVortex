//! 基线明确支持的单字节 ToUnicode 子集。只读词法，不执行 PostScript；继承、复合编码、重复目的值一律保留原件。
use regex::bytes::Regex;
use std::{collections::BTreeMap, sync::LazyLock};
static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u)%[^\r\n]*|/[^\s<>{}\[\]()/%]+|\((?:\\[\s\S]|[^\\()])*\)|<<|>>|<[0-9A-Fa-f\s]*>|[^\s<>{}\[\]()/%]+|[^\s]").unwrap()
});
pub(super) const MAX_BYTES: usize = 1024 * 1024;
#[derive(Clone, Default)]
pub(super) struct Map {
    pub mapping: BTreeMap<u8, Vec<u8>>,
    pub ranges: Vec<[u8; 2]>,
}
/// 仅解码完整偶数位的十六进制字符串。名称、注释和带括号的字符串不可作为目的值。
fn bytes(tok: &[u8]) -> Option<Vec<u8>> {
    let value = tok.strip_prefix(b"<")?.strip_suffix(b">")?;
    hex::decode(
        value
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect::<Vec<_>>(),
    )
    .ok()
}
/// 单字节字体的源槽位必须恰好一个字节。
fn code(tok: &[u8]) -> Option<u8> {
    let [value]: [u8; 1] = bytes(tok)?.try_into().ok()?;
    Some(value)
}
/// bfrange 目标使用任意偶数字节的大端递增，不允许最高位进位溢出。
fn step(value: &mut [u8]) -> Option<()> {
    for b in value.iter_mut().rev() {
        *b = b.wrapping_add(1);
        if *b != 0 {
            return Some(());
        }
    }
    None
}
impl Map {
    /// 仅接受有唯一映射、长度合规的 UTF-16 目的值。
    fn add(&mut self, code: u8, dest: Vec<u8>) -> Option<()> {
        if dest.is_empty()
            || dest.len() > 512
            || !dest.len().is_multiple_of(2)
            || self.mapping.contains_key(&code)
        {
            return None;
        }
        self.mapping.insert(code, dest);
        Some(())
    }
    /// 与 v0.11.2 一致，只采纳有完整起止、计数和声明代码空间的三个区段。
    pub fn read(data: &[u8]) -> Option<Self> {
        if data.len() > MAX_BYTES {
            return None;
        }
        let toks = TOKENS
            .find_iter(data)
            .map(|m| m.as_bytes())
            .filter(|s| !s.starts_with(b"%"))
            .collect::<Vec<_>>();
        if toks.iter().any(|x| {
            matches!(
                *x,
                b"usecmap" | b"begincidchar" | b"begincidrange" | b"(" | b")"
            )
        }) {
            return None;
        }
        let unique = |s: &[u8]| {
            let mut ix = toks.iter().enumerate().filter(|(_, item)| **item == s);
            let pos = ix.next()?.0;
            ix.next().is_none().then_some(pos)
        };
        let mut i = unique(b"begincmap")? + 1;
        let end = unique(b"endcmap")?;
        let mut result = Self::default();
        while i < end {
            let op = toks[i];
            let close: &[u8] = match op {
                b"begincodespacerange" => b"endcodespacerange",
                b"beginbfchar" => b"endbfchar",
                b"beginbfrange" => b"endbfrange",
                _ => {
                    i += 1;
                    continue;
                }
            };
            let n = std::str::from_utf8(toks[i - 1])
                .ok()?
                .parse::<usize>()
                .ok()?;
            if n > 256 {
                return None;
            }
            i += 1;
            for _ in 0..n {
                let a = code(toks.get(i)?)?;
                let second = toks.get(i + 1)?;
                i += 2;
                if op == b"beginbfchar" {
                    result.add(a, bytes(second)?)?;
                    continue;
                }
                let b = code(second)?;
                if a > b {
                    return None;
                }
                if op == b"begincodespacerange" {
                    result.ranges.push([a, b]);
                    continue;
                }
                let value = *toks.get(i)?;
                i += 1;
                if value == b"[" {
                    for slot in a..=b {
                        result.add(slot, bytes(toks.get(i)?)?)?;
                        i += 1
                    }
                    if *toks.get(i)? != b"]" {
                        return None;
                    }
                    i += 1;
                } else {
                    let mut dest = bytes(value)?;
                    for slot in a..=b {
                        if slot != a {
                            step(&mut dest)?
                        }
                        result.add(slot, dest.clone())?;
                    }
                }
            }
            if *toks.get(i)? != close {
                return None;
            }
            i += 1;
        }
        if result.ranges.is_empty()
            || result
                .mapping
                .keys()
                .any(|k| !result.ranges.iter().any(|[lo, hi]| lo <= k && k <= hi))
        {
            return None;
        }
        Some(result)
    }
    /// 只为隔离验证副本构造确定性的 ToUnicode，不变更原字体或源文件。
    pub fn probe(&self) -> Vec<u8> {
        use std::fmt::Write;
        let mut s="/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /DocVortexGlyphFallback def\n/CMapType 2 def\n".to_owned();
        writeln!(s, "{} begincodespacerange", self.ranges.len()).unwrap();
        for [lo, hi] in &self.ranges {
            writeln!(s, "<{lo:02x}><{hi:02x}>").unwrap()
        }
        s.push_str("endcodespacerange\n");
        for batch in self.mapping.iter().collect::<Vec<_>>().chunks(100) {
            writeln!(s, "{} beginbfchar", batch.len()).unwrap();
            for (code, value) in batch {
                writeln!(s, "<{code:02x}><{}>", hex::encode(value)).unwrap()
            }
            s.push_str("endbfchar\n");
        }
        s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend");
        s.into_bytes()
    }
}
