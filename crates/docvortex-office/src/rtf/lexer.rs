//! 复用二进制感知的 RTF 扫描器，只在确实需要时借用原始负载。
use super::*;
use docvortex_core::rtf_groups::{self, ScanError, Scanner, Token};
const MAX_DEPTH: usize = 256;
/// 保留原扫描器区分输入损坏与资源超限的错误语义。
fn error(e: ScanError) -> DocumentError {
    if e.resource_limit {
        over(e.message)
    } else {
        malformed(e.message)
    }
}
pub enum Kind<'a> {
    Open,
    Close,
    Word(Cow<'a, str>, Option<i32>),
    Symbol(u8),
    Hex(u8),
    Text(&'a [u8]),
    Bin(&'a [u8]),
}
pub struct Lexer<'a> {
    scanner: Scanner,
    data: &'a [u8],
}
impl<'a> Lexer<'a> {
    /// 子组可独立重放，所有偏移均以当前切片为原点。
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            scanner: Scanner::default(),
            data,
        }
    }
    /// 控制词为 ASCII，不改变文本或二进制数据的大小写。
    pub fn next(&mut self) -> Result<Option<(usize, usize, Kind<'a>)>> {
        let a = self.scanner.cursor;
        let Some(t) = self
            .scanner
            .next(self.data, MAX_RECORDS, MAX_DEPTH)
            .map_err(error)?
        else {
            return Ok(None);
        };
        let z = self.scanner.cursor;
        let kind = match t {
            Token::Open => Kind::Open,
            Token::Close => Kind::Close,
            Token::Symbol(c) => Kind::Symbol(c),
            Token::Hex(v) => Kind::Hex(v as u8),
            Token::Word(end, n) => {
                let s = std::str::from_utf8(&self.data[a + 1..end]).unwrap();
                Kind::Word(
                    if s.bytes().any(|c| c.is_ascii_uppercase()) {
                        Cow::Owned(s.to_ascii_lowercase())
                    } else {
                        Cow::Borrowed(s)
                    },
                    n,
                )
            }
            Token::Text => Kind::Text(&self.data[a..z]),
            Token::Binary(at) => Kind::Bin(&self.data[at..z]),
        };
        Ok(Some((a, z, kind)))
    }
}
/// 闭合顺序与原始组索引一致，未闭合组不进入头部定义。
pub fn groups(data: &[u8], direct: bool) -> Result<Vec<&[u8]>> {
    Ok(
        rtf_groups::group_spans(data, direct, MAX_RECORDS, MAX_DEPTH)
            .map_err(error)?
            .into_iter()
            .map(|(a, z)| &data[a..z])
            .collect(),
    )
}
/// 只检查前 256 字节内的三个控制词，跳过通用头标记。
pub fn destination(d: &[u8]) -> Option<String> {
    static WORD: LazyLock<regex::bytes::Regex> =
        LazyLock::new(|| regex::bytes::Regex::new(r"\\([A-Za-z]+)").unwrap());
    WORD.captures_iter(&d[..d.len().min(256)])
        .take(3)
        .map(|m| String::from_utf8_lossy(&m[1]).to_ascii_lowercase())
        .find(|s| !matches!(s.as_str(), "rtf" | "ansi" | "deff"))
}
/// 找出目标控制组，二进制数据内的花括号绝不改变组层级。
pub fn named<'a>(data: &'a [u8], name: &str) -> Result<Vec<&'a [u8]>> {
    Ok(groups(data, false)?
        .into_iter()
        .filter(|d| destination(d).as_deref() == Some(name))
        .collect())
}
/// 文本控制词在标题、正文和元数据间共享同一替代字符。
pub fn special(s: &str) -> Option<char> {
    Some(match s {
        "bullet" => '•',
        "emdash" => '—',
        "emspace" | "enspace" | "qmspace" | "tab" => ' ',
        "endash" => '–',
        "ldblquote" => '“',
        "line" => '\n',
        "lquote" => '‘',
        "rdblquote" => '”',
        "rquote" => '’',
        _ => return None,
    })
}
/// 去掉物理换行，按剩余回退计数消费原始字节，避免双字节文字按字符错位。
pub fn bytes(buffer: &mut Vec<u8>, raw: &[u8], skip: &mut usize) {
    for &c in raw {
        if matches!(c, b'\r' | b'\n') {
            continue;
        }
        if *skip != 0 {
            *skip -= 1
        } else {
            buffer.push(c)
        }
    }
}
/// 提取组内纯文字，十六进制转义与连续文本字节共同解码。
pub fn group_text(data: &[u8], cp: u16) -> Result<String> {
    let mut out = String::new();
    let mut buf = vec![];
    let mut uc = 1;
    let mut skip = 0;
    let mut high = None;
    let mut lexer = Lexer::new(data);
    while let Some((_, _, k)) = lexer.next()? {
        if !matches!(k, Kind::Text(_) | Kind::Hex(_)) && !buf.is_empty() {
            out.push_str(&decode(&buf, cp));
            buf.clear()
        }
        match k {
            Kind::Word(s, n) => match s.as_ref() {
                "uc" => uc = n.unwrap_or_default().max(0) as usize,
                "u" if n.is_some() => {
                    unicode(&mut high, n.unwrap(), &mut out);
                    skip = uc
                }
                word => out.extend(special(word)),
            },
            Kind::Hex(c) => {
                if skip > 0 {
                    skip -= 1
                } else {
                    buf.push(c)
                }
            }
            Kind::Text(raw) => bytes(&mut buf, raw, &mut skip),
            Kind::Symbol(c) => match c {
                b'\\' | b'{' | b'}' => out.push(c as char),
                b'~' => out.push('\u{a0}'),
                b'_' => out.push('-'),
                _ => (),
            },
            _ => (),
        }
    }
    if !buf.is_empty() {
        out.push_str(&decode(&buf, cp))
    }
    if high.is_some() {
        out.push(char::REPLACEMENT_CHARACTER)
    }
    Ok(out)
}
