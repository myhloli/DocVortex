//! 图片目的组。二进制内容优先，十六进制流仅接受完整字节。
use super::*;
pub struct Picture {
    pub data: Vec<u8>,
    pub mime: &'static str,
    pub part: &'static str,
}
#[derive(Default)]
pub struct Capture {
    typ: Option<(&'static str, &'static str)>,
    hex: Vec<u8>,
    binary: Option<Vec<u8>>,
}
impl Capture {
    /// 保持 RTF 的 MIME 提示和 DIB 标识，供图片转换器辨别来源。
    pub fn control(&mut self, name: &str) {
        self.typ = Some(match name {
            "pngblip" => ("image/png", "pict.png"),
            "jpegblip" => ("image/jpeg", "pict.jpg"),
            "emfblip" => ("image/x-emf", "pict.emf"),
            "wmetafile" => ("image/x-wmf", "pict.wmf"),
            "dibitmap" | "wbitmap" => ("image/bmp", "pict.dib"),
            _ => return,
        })
    }
    /// 接收当前组的原始文字和转义字节，忽略嵌套的属性组。
    pub fn push(&mut self, t: Kind<'_>) {
        match t {
            Kind::Bin(bytes) => self.binary = Some(bytes.to_vec()),
            Kind::Text(raw) => self.hex.extend_from_slice(raw),
            Kind::Hex(v) => {
                let digits = b"0123456789abcdef";
                self.hex
                    .extend([digits[(v >> 4) as usize], digits[(v & 15) as usize]])
            }
            _ => (),
        }
    }
    /// 数学组无法转写时单独重放首个完整预览。
    pub fn read(d: &[u8]) -> Result<Self> {
        let mut cap = Self::default();
        let mut depth = 0usize;
        let mut lexer = Lexer::new(d);
        while let Some((_, _, k)) = lexer.next()? {
            match k {
                Kind::Open => depth += 1,
                Kind::Close => depth = depth.saturating_sub(1),
                Kind::Word(name, _) if depth == 1 => cap.control(&name),
                _ if depth == 1 => cap.push(k),
                _ => (),
            }
        }
        Ok(cap)
    }
    /// 以实际载荷结算整份文档的资源上限，损坏的十六进制数据就地跳过。
    pub fn image(mut self, total: &mut usize) -> Result<Option<Inline>> {
        let data = if let Some(d) = self.binary {
            d
        } else {
            self.hex
                .retain(|&v| !docvortex_common::unicode::is_space(v as char));
            let (pairs, tail) = self.hex.as_chunks::<2>();
            if !tail.is_empty() {
                return Ok(None);
            }
            let mut out = Vec::with_capacity(pairs.len());
            for &[a, b] in pairs {
                let (Some(x), Some(y)) = ((a as char).to_digit(16), (b as char).to_digit(16))
                else {
                    return Ok(None);
                };
                out.push(((x << 4) | y) as u8)
            }
            out
        };
        if data.is_empty() {
            return Ok(None);
        }
        if data.len() > MAX_ENTRY_BYTES {
            return Err(over(format!(
                "RTF pict exceeds max_entry_bytes={MAX_ENTRY_BYTES}"
            )));
        }
        let max = limit("rtf.parser.MAX_ASSET_TOTAL_BYTES", MAX_ENTRY_BYTES);
        *total += data.len();
        if *total > max {
            return Err(over(format!(
                "RTF pict assets exceed max_asset_total_bytes={max}"
            )));
        }
        let (mime, part) = self.typ.unwrap_or(("application/octet-stream", "pict.bin"));
        Ok(Some(Inline::Image(Picture { data, mime, part })))
    }
}
