//! MTEF 记录流，按版本共用计数、深度和有界读取，子序列退出后只保留合成结果。
use super::{
    symbols::{self, Symbol},
    template,
};
use crate::ole::{MAX_RECORD_DEPTH, MAX_RECORDS, over};
use docvortex_formats::limit;
use docvortex_schema::Result;

pub(super) enum Issue {
    Broken,
    Records(usize),
    Depth(usize),
}
pub(super) use Issue::Broken;
pub(super) type Parsed<T> = std::result::Result<T, Issue>;

pub(super) struct Part {
    pub text: String,
    line: bool,
}
impl Part {
    /// 创建非行类型的可见片段。
    fn new(text: String) -> Self {
        Self { text, line: false }
    }
}
#[derive(Default)]
struct Sequence {
    parts: Vec<Part>,
    face: i32,
    run: String,
}
impl Sequence {
    /// 在连续文本或函数结束时完成一次整体转义。
    fn flush(&mut self) {
        if !self.run.is_empty() {
            self.parts
                .push(Part::new(symbols::run(&self.run, self.face)));
            self.run.clear();
            self.face = 0;
        }
    }
    /// 模板和独立的符号均会终止连续文本。
    fn push(&mut self, part: Part) {
        self.flush();
        self.parts.push(part)
    }
    /// 只有未修饰且同字体的字符可合并。
    fn character(
        &mut self,
        symbol: Symbol,
        marks: &[u8],
        style: u8,
        face: i32,
        start: bool,
    ) -> Parsed<()> {
        if let Symbol::Unicode(c) = symbol
            && style == 0
            && marks.is_empty()
            && (matches!(face, 1 | 12) || (face == 2 && (start || self.face == 2)))
        {
            if self.face != face {
                self.flush();
                self.face = face;
            }
            self.run.push(c);
        } else {
            self.push(Part::new(symbols::render(symbol, marks, style, face)?))
        }
        Ok(())
    }
}
/// 统一合并根序列和 LINE，不主动在相邻数学字符间补空格。
fn join(parts: Vec<Part>) -> String {
    parts.into_iter().map(|p| p.text).collect()
}

#[derive(Default)]
struct Fonts {
    encodings: Vec<String>,
    fonts: Vec<usize>,
    styles: Vec<(usize, u8)>,
    preferences: Vec<Option<(usize, u8)>>,
    colors: usize,
}
struct Reader<'a> {
    input: &'a [u8],
    v5: bool,
    fonts: Fonts,
    remaining: usize,
    max: usize,
    depth: usize,
}
impl<'a> Reader<'a> {
    /// 建立本公式的字体空间及资源上限。
    fn new(data: &'a [u8], v5: bool) -> Parsed<Self> {
        if data.len() < 5 || data[0] != if v5 { 5 } else { 3 } {
            return Err(Broken);
        }
        let max = limit(
            if v5 {
                "equation.mtef_v5.MAX_RECORDS"
            } else {
                "equation.mtef.MAX_RECORDS"
            },
            MAX_RECORDS,
        );
        let depth = limit(
            if v5 {
                "equation.mtef_v5.MAX_RECORD_DEPTH"
            } else {
                "equation.mtef.MAX_RECORD_DEPTH"
            },
            MAX_RECORD_DEPTH,
        );
        let mut r = Self {
            v5,
            input: &data[5..],
            fonts: Fonts::default(),
            remaining: max,
            max,
            depth,
        };
        if v5 {
            if data[1] > 1 || data[2] > 1 || data[3] < 4 || r.name()?.is_empty() || r.byte()? > 1 {
                return Err(Broken);
            }
            r.fonts.encodings = ["MTCode", "Unknown", "Symbol", "MTExtra"]
                .map(String::from)
                .to_vec();
        }
        Ok(r)
    }
    /// 每次截取后前移剩余输入，任意截断都中止当前公式。
    fn take(&mut self, n: usize) -> Parsed<&'a [u8]> {
        self.input.split_off(..n).ok_or(Broken)
    }
    /// 读单字节。
    fn byte(&mut self) -> Parsed<u8> {
        Ok(self.take(1)?[0])
    }
    /// 读小端双字节。
    fn word(&mut self) -> Parsed<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    /// 读取无符号变长编号，以 255 指示后继双字节。
    fn index(&mut self) -> Parsed<usize> {
        Ok(match self.byte()? {
            255 => usize::from(self.word()?),
            v => usize::from(v),
        })
    }
    /// 第五版的字体、编码、应用名按 Latin-1 保存。
    fn name(&mut self) -> Parsed<String> {
        let n = self
            .input
            .iter()
            .take(4097)
            .position(|v| *v == 0)
            .ok_or(Broken)?;
        Ok(self.take(n + 1)?[..n]
            .iter()
            .copied()
            .map(char::from)
            .collect())
    }
    /// 所有记录（含 END 和修饰）均计入共享预算。
    fn tag(&mut self) -> Parsed<u8> {
        let v = self.byte()?;
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or(Issue::Records(self.max))?;
        Ok(v)
    }
    /// 有两种宽度的局部位置偏移，抽取文本时不保留坐标。
    fn nudge(&mut self) -> Parsed<()> {
        if self.take(2)? == [128, 128] {
            self.take(4)?;
        }
        Ok(())
    }
    /// 第五版选项独立于记录类型。第三版从类型字节高四位取得。
    fn flags(&mut self, tag: u8, allowed: u8) -> Parsed<u8> {
        if self.v5 {
            let flags = self.byte()?;
            if flags & !(allowed | 8) != 0 {
                return Err(Broken);
            }
            if flags & 8 != 0 {
                self.nudge()?
            }
            Ok(flags)
        } else {
            if tag & 128 != 0 {
                self.nudge()?
            }
            Ok(tag >> 4)
        }
    }
    /// 跳过标尺及停靠点，内联标尺在新版单独计费。
    fn ruler(&mut self, inline: bool) -> Parsed<()> {
        if inline
            && if self.v5 {
                self.tag()? != 7
            } else {
                self.byte()? & 15 != 7
            }
        {
            return Err(Broken);
        }
        for _ in 0..self.byte()? {
            if self.byte()? > 4 && self.v5 {
                return Err(Broken);
            }
            self.word()?;
        }
        Ok(())
    }
    /// 两个半字节一组，每组量值以 F 结束，尾部只能有一个零填充。
    fn dimensions(&mut self) -> Parsed<()> {
        let count = self.byte()?;
        let mut low = None;
        let mut next = || -> Parsed<u8> {
            if let Some(v) = low.take() {
                return Ok(v);
            }
            let v = self.byte()?;
            low = Some(v & 15);
            Ok(v >> 4)
        };
        for _ in 0..count {
            if next()? > 4 {
                return Err(Broken);
            }
            loop {
                match next()? {
                    15 => break,
                    0..=11 => (),
                    _ => return Err(Broken),
                }
            }
        }
        if low.unwrap_or_default() != 0 {
            return Err(Broken);
        }
        Ok(())
    }
    /// 解析显式字体或按公式样式设置的引用，字体下标从一开始。
    fn style(&mut self, font: usize) -> Parsed<(usize, u8)> {
        let bits = self.byte()?;
        if bits > 3 || font == 0 || font > self.fonts.fonts.len() {
            return Err(Broken);
        }
        Ok((font - 1, bits))
    }
    /// 解析与校验字体、字号、颜色和偏好设置，不把这些记录当作公式槽位。
    fn meta(&mut self, id: u8) -> Parsed<()> {
        match id {
            7 => self.ruler(false)?,
            8 if !self.v5 => {
                self.take(2)?;
                self.take(self.input.iter().position(|b| *b == 0).ok_or(Broken)? + 1)?;
            }
            8 => {
                let font = self.index()?;
                let s = self.style(font)?;
                self.fonts.styles.push(s)
            }
            9 => match self.byte()? {
                100 => {
                    if self.byte()? > 7 && self.v5 {
                        return Err(Broken);
                    }
                    self.word()?;
                }
                101 => {
                    self.word()?;
                }
                n => {
                    if n > 7 && self.v5 {
                        return Err(Broken);
                    }
                    self.byte()?;
                }
            },
            10..=14 => (),
            _ if !self.v5 => return Err(Broken),
            15 => {
                let n = self.index()?;
                if n == 0 || n > self.fonts.colors {
                    return Err(Broken);
                }
            }
            16 => {
                let f = self.byte()?;
                if f > 7 {
                    return Err(Broken);
                }
                for _ in 0..3 + (f & 1) {
                    if self.word()? > 1000 {
                        return Err(Broken);
                    }
                }
                if f & 4 != 0 {
                    self.name()?;
                }
                self.fonts.colors += 1
            }
            17 => {
                let index = self.index()?;
                if index == 0 || index > self.fonts.encodings.len() || self.name()?.is_empty() {
                    return Err(Broken);
                }
                self.fonts.fonts.push(index - 1)
            }
            18 => {
                if self.byte()? != 0 {
                    return Err(Broken);
                }
                self.dimensions()?;
                self.dimensions()?;
                self.fonts.preferences.clear();
                for _ in 0..self.byte()? {
                    let font = self.index()?;
                    let style = if font == 0 {
                        None
                    } else {
                        Some(self.style(font)?)
                    };
                    self.fonts.preferences.push(style)
                }
            }
            19 => {
                let name = self.name()?;
                if name.is_empty() {
                    return Err(Broken);
                }
                self.fonts.encodings.push(name)
            }
            100.. => {
                let n = self.index()?;
                self.take(n)?;
            }
            _ => return Err(Broken),
        }
        Ok(())
    }
    /// 修饰记录只允许嵌入字符子列表，旧版独立修饰由外层另行处理。
    fn marks(&mut self) -> Parsed<Vec<u8>> {
        let mut marks = vec![];
        loop {
            let tag = self.tag()?;
            let id = if self.v5 { tag } else { tag & 15 };
            if id == 0 {
                return Ok(marks);
            }
            if id != 6 {
                return Err(Broken);
            }
            self.flags(tag, 0)?;
            // 第三版每条 EMBELL 含一组以零结束的修饰码，列表另有 END。第五版每条仅一个码。
            loop {
                let mark = self.byte()?;
                if !self.v5 && mark == 0 {
                    break;
                }
                if !(2..=37).contains(&mark) || (!self.v5 && marks.len() >= self.depth) {
                    return Err(Broken);
                }
                marks.push(mark);
                if self.v5 {
                    break;
                }
            }
        }
    }
    /// MTCode 优先于字体映射。无 MTCode 时按内建字体或显式定义解析。
    fn character(&mut self, tag: u8, out: &mut Sequence) -> Parsed<()> {
        let f = self.flags(tag, 55)?;
        if !self.v5 {
            let face = self.byte()?;
            let high = self.word()?;
            // 第三版的补充字符横跨相邻的两个同字体 CHAR 记录，不能跨模板或修饰拼接。
            let scalar = if (0xd800..=0xdbff).contains(&high) {
                if f != 0 || self.tag()? != 2 || self.byte()? != face {
                    return Err(Broken);
                }
                char::decode_utf16([high, self.word()?])
                    .next()
                    .unwrap()
                    .map_err(|_| Broken)?
            } else {
                char::from_u32(high.into()).ok_or(Broken)?
            };
            let ch = Symbol::Unicode(scalar);
            let marks = if f & 2 != 0 { self.marks()? } else { vec![] };
            return out.character(ch, &marks, 0, 0, false);
        }
        if f & 20 == 20 {
            return Err(Broken);
        }
        let face = match self.byte()? {
            255 => i32::from(self.word()?) - 32768,
            x => i32::from(x) - 128,
        };
        let style = match face {
            ..=-1 => Some(*self.fonts.styles.get((-face - 1) as usize).ok_or(Broken)?),
            1..=12 | 22..=24 => self
                .fonts
                .preferences
                .get(face as usize - 1)
                .copied()
                .flatten(),
            _ => return Err(Broken),
        };
        let code = (f & 32 == 0).then(|| self.word()).transpose()?;
        let pos = match f & 20 {
            4 => Some(self.byte()?.into()),
            16 => Some(self.word()?),
            _ => None,
        };
        let symbol = if let Some(code) = code {
            symbols::mtcode(code)?
        } else {
            let enc = if let Some((index, _)) = style {
                self.fonts.encodings[self.fonts.fonts[index]].as_str()
            } else {
                match face {
                    4..=6 => "Symbol",
                    11 => "MTExtra",
                    _ => "WinAllBasicCodePages",
                }
            };
            symbols::position(enc, pos.ok_or(Broken)?)?
        };
        let marks = if f & 1 != 0 { self.marks()? } else { vec![] };
        out.character(symbol, &marks, style.map_or(0, |v| v.1), face, f & 2 != 0)
    }
    /// 空 LINE 是真实的空槽。第三版在遇到空标记时不消费其余附件。
    fn line(&mut self, tag: u8, depth: usize) -> Parsed<Part> {
        let f = if !self.v5 && tag & 16 != 0 {
            1
        } else {
            self.flags(tag, 7)?
        };
        if f & 4 != 0 {
            self.take(if self.v5 { 2 } else { 1 })?;
        }
        if f & 2 != 0 {
            self.ruler(true)?
        }
        let text = if f & 1 != 0 {
            String::new()
        } else {
            join(self.list(depth + 1, None)?)
        };
        Ok(Part { text, line: true })
    }
    /// 读取变长变体及模板的嵌套子序列。
    fn template(&mut self, tag: u8, depth: usize) -> Parsed<String> {
        self.flags(tag, 0)?;
        let s = self.byte()?;
        let mut v = u16::from(self.byte()?);
        if self.v5 && v & 128 != 0 {
            v = (v & 127) | (u16::from(self.byte()?) << 8)
        }
        let options = self.byte()?;
        let parts = self.list(depth + 1, None)?;
        if self.v5 {
            template::v5(s, v, options, &parts)
        } else {
            template::v3(s, v, &parts)
        }
    }
    /// 纵向排列仅保留行和明确的换行。
    fn pile(&mut self, tag: u8, depth: usize) -> Parsed<String> {
        let f = self.flags(tag, 2)?;
        let h = self.byte()?;
        let v = self.byte()?;
        if self.v5 && (!(1..=5).contains(&h) || v > 4) {
            return Err(Broken);
        }
        if f & 2 != 0 {
            self.ruler(true)?
        }
        let lines = self.list(depth + 1, None)?;
        if self.v5 && lines.iter().any(|p| !p.line) {
            return Err(Broken);
        }
        let body = lines
            .iter()
            .map(|p| p.text.trim())
            .collect::<Vec<_>>()
            .join("\\\\");
        Ok(format!("\\begin{{gathered}}{body}\\end{{gathered}}"))
    }
    /// 矩阵第三版按槽数读取，第五版按终止符读取并严格匹配行列与单元类型。
    fn matrix(&mut self, tag: u8, depth: usize) -> Parsed<String> {
        self.flags(tag, 0)?;
        let align = self.take(3)?;
        if self.v5 && (align[0] > 4 || !(1..=5).contains(&align[1]) || align[2] > 4) {
            return Err(Broken);
        }
        let rows = usize::from(self.byte()?);
        let cols = usize::from(self.byte()?);
        let size = rows * cols;
        if !(1..=4096).contains(&size) {
            return Err(Broken);
        }
        self.take((rows + 1).div_ceil(4) + (cols + 1).div_ceil(4))?;
        let cells = self.list(depth + 1, (!self.v5).then_some(size))?;
        if cells.len() != size || self.v5 && cells.iter().any(|p| !p.line) {
            return Err(Broken);
        }
        let body = cells
            .chunks(cols)
            .map(|row| {
                row.iter()
                    .map(|p| p.text.trim())
                    .collect::<Vec<_>>()
                    .join("&")
            })
            .collect::<Vec<_>>()
            .join("\\\\");
        Ok(format!("\\begin{{matrix}}{body}\\end{{matrix}}"))
    }
    /// 递归前检查深度，主循环每次至少消耗一个带预算的记录头。
    fn list(&mut self, depth: usize, size: Option<usize>) -> Parsed<Vec<Part>> {
        if depth > self.depth {
            return Err(Issue::Depth(self.depth));
        }
        let mut out = Sequence::default();
        loop {
            if size == Some(out.parts.len()) {
                if self.input.first().is_some_and(|v| v & 15 == 0) {
                    self.tag()?;
                }
                break;
            }
            let tag = self.tag()?;
            let id = if self.v5 { tag } else { tag & 15 };
            match id {
                0 if size.is_some() => continue,
                0 => break,
                1 => out.push(self.line(tag, depth)?),
                2 => self.character(tag, &mut out)?,
                3 => out.push(Part::new(self.template(tag, depth)?)),
                4 => out.push(Part::new(self.pile(tag, depth)?)),
                5 => out.push(Part::new(self.matrix(tag, depth)?)),
                6 if !self.v5 => {
                    self.flags(tag, 0)?;
                    self.byte()?;
                    out.push(Part::new(String::new()))
                }
                _ => self.meta(id)?,
            }
        }
        out.flush();
        Ok(out.parts)
    }
    /// 第五版的尾随记录也必须完整消费。
    fn parse(mut self) -> Parsed<String> {
        let root = join(self.list(0, None)?);
        if self.v5 && !self.input.is_empty() || root.trim().is_empty() {
            return Err(Broken);
        }
        Ok(root.trim().to_owned())
    }
}
/// 不支持或损坏的公式交回宿主使用预览，资源限制仍然上报。
pub(super) fn decode(data: &[u8], v5: bool) -> Result<Option<String>> {
    match Reader::new(data, v5).and_then(Reader::parse) {
        Ok(v) => Ok(Some(v)),
        Err(Broken) => Ok(None),
        Err(Issue::Records(n)) => Err(over(format!("MTEF record count exceeds max_records={n}"))),
        Err(Issue::Depth(n)) => Err(over(format!("MTEF nesting exceeds max_record_depth={n}"))),
    }
}
