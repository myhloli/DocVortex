//! RTF 组范围扫描：完整校验词法边界，只保留按闭合顺序排列的子组偏移。

#[derive(Debug, PartialEq, Eq)]
pub struct ScanError {
    pub resource_limit: bool,
    pub message: String,
}

impl ScanError {
    /// 保留词法资源错误的分类和原始消息，绑定层不推断错误类型。
    fn resource(message: impl Into<String>) -> Self {
        Self {
            resource_limit: true,
            message: message.into(),
        }
    }

    /// 保留二进制长度错误的格式分类，避免变成通用原生异常。
    fn malformed(message: impl Into<String>) -> Self {
        Self {
            resource_limit: false,
            message: message.into(),
        }
    }
}

/// 兼容两个 ASCII 字节的十六进制解析，允许单个符号或首尾空白。
fn hex_pair(pair: &[u8]) -> Option<i32> {
    let raw = std::str::from_utf8(pair).ok()?;
    let trimmed = raw.trim_matches(|c| matches!(c, ' ' | '\t'..='\r'));
    i32::from_str_radix(trimmed, 16).ok()
}

#[derive(Clone, Copy, Debug)]
pub enum Token {
    Open,
    Close,
    Text,
    Symbol(u8),
    Hex(i32),
    Word(usize, Option<i32>),
    Binary(usize),
}

#[derive(Default)]
pub struct Scanner {
    pub cursor: usize,
    pub depth: usize,
    pub count: usize,
}

impl Scanner {
    /// 正文词法与组扫描共用一个游标，保持二进制跳过、参数校验和错误优先级。
    pub fn next(
        &mut self,
        data: &[u8],
        max_tokens: usize,
        max_depth: usize,
    ) -> Result<Option<Token>, ScanError> {
        let Some(&value) = data.get(self.cursor) else {
            return Ok(None);
        };
        self.cursor += 1;
        let cursor = &mut self.cursor;
        let token = match value {
            b'{' => {
                if self.depth >= max_depth {
                    return Err(ScanError::resource(format!(
                        "RTF group nesting exceeds max_group_depth={max_depth}"
                    )));
                }
                self.depth += 1;
                Token::Open
            }
            b'}' => {
                self.depth = self.depth.saturating_sub(1);
                Token::Close
            }
            b'\\' if *cursor == data.len() => Token::Symbol(b'\\'),
            b'\\' => match data[*cursor] {
                b'\r' | b'\n' => {
                    *cursor += 1;
                    if data[*cursor - 1] == b'\r' && data.get(*cursor) == Some(&b'\n') {
                        *cursor += 1;
                    }
                    Token::Symbol(b'\n')
                }
                b'\'' => {
                    *cursor += 1;
                    if let Some(byte) = data[*cursor..].get(..2).and_then(hex_pair) {
                        *cursor += 2;
                        Token::Hex(byte)
                    } else {
                        Token::Symbol(b'\'')
                    }
                }
                first if first.is_ascii_alphabetic() => {
                    let name_start = *cursor;
                    while data.get(*cursor).is_some_and(u8::is_ascii_alphabetic) {
                        *cursor += 1;
                    }
                    let name_end = *cursor;
                    let negative = data.get(*cursor) == Some(&b'-');
                    if negative {
                        *cursor += 1;
                    }
                    let number_start = *cursor;
                    while data.get(*cursor).is_some_and(u8::is_ascii_digit) {
                        *cursor += 1;
                    }
                    if *cursor - number_start > 10 {
                        return Err(ScanError::resource(
                            "RTF control parameter exceeds max_digits=10",
                        ));
                    }
                    let parameter = if *cursor == number_start {
                        None
                    } else {
                        let mut number = 0_i64;
                        for digit in &data[number_start..*cursor] {
                            number = number * 10 + i64::from(digit - b'0');
                        }
                        if negative {
                            number = -number;
                        }
                        Some(i32::try_from(number).map_err(|_| {
                            ScanError::resource("RTF control parameter exceeds signed 32-bit range")
                        })?)
                    };
                    if data.get(*cursor) == Some(&b' ') {
                        *cursor += 1;
                    }
                    if data[name_start..name_end].eq_ignore_ascii_case(b"bin") {
                        let length =
                            parameter
                                .and_then(|n| usize::try_from(n).ok())
                                .ok_or_else(|| {
                                    ScanError::malformed(
                                        "RTF bin control requires a non-negative length",
                                    )
                                })?;
                        let available = data.len() - *cursor;
                        if length > available {
                            return Err(ScanError::malformed(format!(
                                "RTF bin payload is truncated: declared={length}, available={available}"
                            )));
                        }
                        let payload = *cursor;
                        *cursor += length;
                        Token::Binary(payload)
                    } else {
                        Token::Word(name_end, parameter)
                    }
                }
                symbol => {
                    *cursor += 1;
                    Token::Symbol(symbol)
                }
            },
            _ => {
                while *cursor < data.len() && !matches!(data[*cursor], b'{' | b'}' | b'\\') {
                    *cursor += 1;
                }
                Token::Text
            }
        };
        if self.count >= max_tokens {
            return Err(ScanError::resource(format!(
                "RTF token count exceeds max_tokens={max_tokens}"
            )));
        }
        self.count += 1;
        Ok(Some(token))
    }
}

/// 只保留闭合的子组偏移，不为前导索引物化整份文档的词法对象。
pub fn group_spans(
    data: &[u8],
    direct_only: bool,
    max_tokens: usize,
    max_depth: usize,
) -> Result<Vec<(usize, usize)>, ScanError> {
    let mut scanner = Scanner::default();
    let mut starts = Vec::new();
    let mut groups = Vec::new();
    while let Some(token) = scanner.next(data, max_tokens, max_depth)? {
        match token {
            Token::Open => starts.push(scanner.cursor - 1),
            Token::Close => {
                if let Some(open) = starts.pop()
                    && (scanner.depth == 1 || (!direct_only && scanner.depth > 1))
                {
                    groups.push((open, scanner.cursor));
                }
            }
            _ => {}
        }
    }
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同时覆盖闭合顺序、直接子组和多余右括号后的新根组。
    #[test]
    fn closing_order_and_root_recovery() {
        let data = b"}{{a{b}}{c}}{d}";
        assert_eq!(
            group_spans(data, false, 100, 256).unwrap(),
            vec![(4, 7), (2, 8), (8, 11)]
        );
        assert_eq!(
            group_spans(data, true, 100, 256).unwrap(),
            vec![(2, 8), (8, 11)]
        );
        assert!(
            group_spans(b"{{unfinished", false, 100, 256)
                .unwrap()
                .is_empty()
        );
    }

    /// 二进制内容中的结构字符和伪控制参数不得进入词法扫描。
    #[test]
    fn binary_payload_is_opaque() {
        assert_eq!(
            group_spans(br"{\BIN4 }{\x{ok}}", false, 100, 256).unwrap(),
            vec![(11, 15)]
        );
        assert!(group_spans(br"{\bin0 {ok}}", false, 100, 256).is_ok());
    }

    /// 固定参数限制在预算检查之前报告，长度错误不会被计数错误覆盖。
    #[test]
    fn lexical_errors_precede_token_budget() {
        for (data, resource, message) in [
            (
                br"\bin-1".as_slice(),
                false,
                "RTF bin control requires a non-negative length",
            ),
            (
                br"\bin3 a".as_slice(),
                false,
                "RTF bin payload is truncated: declared=3, available=1",
            ),
            (
                br"\x99999999999".as_slice(),
                true,
                "RTF control parameter exceeds max_digits=10",
            ),
            (
                br"\x2147483648".as_slice(),
                true,
                "RTF control parameter exceeds signed 32-bit range",
            ),
            (
                br"\x-2147483649".as_slice(),
                true,
                "RTF control parameter exceeds signed 32-bit range",
            ),
        ] {
            assert_eq!(
                group_spans(data, false, 0, 256).unwrap_err(),
                ScanError {
                    resource_limit: resource,
                    message: message.into()
                }
            );
        }
        assert!(group_spans(br"\x2147483647\y-2147483648", false, 2, 256).is_ok());
    }

    /// 分别检查恰好预算、超出预算和深度与计数同时越界时的顺序。
    #[test]
    fn exact_resource_limits() {
        assert!(group_spans(b"{{}}", false, 4, 2).is_ok());
        assert_eq!(
            group_spans(b"{{}}", false, 3, 2).unwrap_err().message,
            "RTF token count exceeds max_tokens=3"
        );
        assert_eq!(
            group_spans(b"{{}}", false, 1, 1).unwrap_err().message,
            "RTF group nesting exceeds max_group_depth=1"
        );
        assert!(group_spans(b"", false, 0, 0).is_ok());
    }

    /// 兼容十六进制解析对符号、空白、大小写和高位字节的既有接受范围。
    #[test]
    fn python_hex_pair_acceptance() {
        for pair in [b"ff", b"Af", b"+f", b"-f", b" f", b"f ", b"\tf", b"f\r"] {
            assert!(hex_pair(pair).is_some());
            let mut data = br"\'".to_vec();
            data.extend(pair);
            assert!(group_spans(&data, false, 1, 256).is_ok());
        }
        for pair in [b"  ", b"0x", b"_f", b"f_", b"{f", b"\x1cf", b"\xfff"] {
            assert!(hex_pair(pair).is_none());
        }
    }
}
