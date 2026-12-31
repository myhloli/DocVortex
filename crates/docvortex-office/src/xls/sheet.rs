//! 将工作表子流拆分为有值单元格、合并区、链接、绘图和嵌入式图表。
use super::*;
use objects::Object;

/// BIFF5/8 的列号只有低八位有效，合并末端最多到第 256 列。
pub(super) fn bounds(d: &[u8]) -> Option<Range> {
    let a = d.le16(0)? as i64;
    let b = d.le16(2)? as i64;
    let c = d.le16(4)? as i64;
    let e = d.le16(6)? as i64;
    (c.min(e) < 256).then_some(Range {
        top: a.min(b),
        bottom: a.max(b),
        left: c.min(e),
        right: c.max(e).min(255),
    })
}
/// 将 RK 的带符号整数或压缩浮点值转换为标准浮点数。
fn rk(raw: u32) -> f64 {
    let v = if raw & 2 != 0 {
        ((raw as i32) >> 2) as f64
    } else {
        f64::from_bits(((raw & !3) as u64) << 32)
    };
    if raw & 1 != 0 { v / 100. } else { v }
}
/// 以原格式的布尔值和错误常量显示公式缓存。
pub(super) fn literal(value: u8, error: bool) -> Option<&'static str> {
    if !error {
        return Some(if value == 0 { "FALSE" } else { "TRUE" });
    }
    Some(match value {
        0 => "#NULL!",
        7 => "#DIV/0!",
        15 => "#VALUE!",
        23 => "#REF!",
        29 => "#NAME?",
        36 => "#NUM!",
        42 => "#N/A",
        43 => "#GETTING_DATA",
        _ => return None,
    })
}
/// 单元格引用带有独立的 XF 样式索引。
fn address(d: &[u8]) -> Option<(Position, u16)> {
    let p = (d.le16(0)? as i64, d.le16(2)? as i64);
    (p.1 < 256).then_some((p, d.le16(4)?))
}
#[derive(Default)]
pub(super) struct Worksheet {
    pub sheet: Sheet,
    pub visuals: Visuals,
}
impl Worksheet {
    /// 保留目录声明的可见性，与隐藏行或隐藏列无关。
    pub fn new(d: &Descriptor) -> Self {
        Self {
            sheet: Sheet {
                title: d.title.clone(),
                hidden: d.hidden,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    /// 没有可见文本的记录不覆盖先前读到的值。
    pub fn put(&mut self, p: Position, c: Cell) {
        if c.value.as_ref().is_some_and(|v| !v.is_empty()) {
            self.sheet.cells.insert(p, c);
        }
    }
    /// 追加文本框时只在有样式的情况下生成 HTML，保留既有超链接。
    pub fn append(&mut self, p: Position, c: Cell) {
        let Some(text) = c.value.as_deref().filter(|s| !s.is_empty()) else {
            return;
        };
        let Some(old) = self.sheet.cells.get_mut(&p) else {
            self.put(p, c);
            return;
        };
        let raw = old.value.get_or_insert_with(String::new);
        if old.html.is_some() || c.html.is_some() {
            let mut html = old.html.take().unwrap_or_else(|| ss::line_html(raw));
            if !raw.is_empty() {
                html.push_str("<br>")
            }
            html.push_str(&c.html.unwrap_or_else(|| ss::line_html(text)));
            old.html = Some(html)
        }
        if !raw.is_empty() {
            raw.push('\n')
        }
        raw.push_str(text)
    }
    /// 按 XF 解析各类数字和文本记录的显示值，字符串型公式等待随后的 STRING。
    fn value(&mut self, r: Record<'_>, g: &Globals, pending: &mut Option<(Position, u16)>) {
        let d = r.data;
        let Some((p, idx)) = address(d) else { return };
        let code = g.format(idx);
        let num = |v: f64| Cell::plain(number::number(v, code, g.mac));
        let cell = match r.kind {
            0xfd => d
                .le32(6)
                .and_then(|n| g.strings.get(n as usize))
                .map(|s| s.cell(&g.fonts, code)),
            0x27e => d.le32(6).map(|x| num(rk(x))),
            0x205 if d.len() >= 8 => literal(d[6], d[7] == 1).map(Cell::plain),
            6 if d.le16(12) == Some(65535) => match d[6] {
                0 => {
                    *pending = Some((p, idx));
                    None
                }
                t @ (1 | 2) => literal(d[8], t == 2).map(Cell::plain),
                _ => None,
            },
            0x203 | 6 => d.f64_le(6).map(num),
            _ => None,
        };
        if let Some(c) = cell {
            self.put(p, c)
        }
    }
    /// 支持工作表内的图表子流，跨段文本和图片由各自的解码器处理。
    pub fn read(
        &mut self,
        mut stream: Stream<'_>,
        g: &Globals,
        index: usize,
        equations: &HashMap<String, String>,
        b: &mut Budget,
    ) -> Result<()> {
        if !stream.next(b)?.is_some_and(sheet_start) {
            return Ok(());
        }
        let mut depth = 1;
        let mut chart = None;
        let mut charts = vec![];
        let mut drawing = vec![];
        let mut objects = Vec::<Object>::new();
        let mut pending = None;
        let mut links = vec![];
        while let Some(r) = stream.next(b)? {
            let d = r.data;
            match r.kind {
                BOF => {
                    depth += 1;
                    if depth == 2 && d.le16(2) == Some(32) {
                        chart = Some(vec![])
                    }
                }
                EOF => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    if depth == 1
                        && let Some(items) = chart.take()
                    {
                        charts.push(
                            Selection::read(&items, index, &g.external)
                                .filter(|c| c.index == index),
                        )
                    }
                }
                BRAI if chart.is_some() => chart.as_mut().unwrap().push(d),
                _ if depth != 1 => (),
                0xe5 if d.len() >= 2 => {
                    let n = d.le16(0).unwrap() as usize;
                    for m in d[2..].as_chunks::<8>().0.iter().take(n) {
                        if let Some(r) = bounds(m)
                            && r.area() > 1
                        {
                            self.sheet.merges.push(r)
                        }
                    }
                }
                0x204 | 0xd6 => {
                    let parts = stream.parts(r, b)?;
                    if let Some((pos, style)) = address(d)
                        && let Some(value) = strings::label(&parts, g, r.kind == 0xd6)
                    {
                        self.put(pos, value.cell(&g.fonts, g.format(style)))
                    }
                }
                0xbd if d.len() >= 6 => {
                    let row = d.le16(0).unwrap() as i64;
                    let start = d.le16(2).unwrap() as i64;
                    for (i, pair) in d[4..d.len() - 2].as_chunks::<6>().0.iter().enumerate() {
                        let col = start + i as i64;
                        if col >= 256 {
                            break;
                        }
                        let style = g.format(pair.le16(0).unwrap());
                        self.put(
                            (row, col),
                            Cell::plain(number::number(rk(pair.le32(2).unwrap()), style, g.mac)),
                        )
                    }
                }
                0x207 => {
                    let parts = stream.parts(r, b)?;
                    if let Some((p, style)) = pending.take()
                        && let Some(mut v) =
                            Segments::new(&parts, 0).string(g.biff8, g.codepage, false, false)
                    {
                        let name = v.text.trim_start().to_ascii_uppercase();
                        if name.starts_with("=DISPIMG(") || name.starts_with("=_XLFN.DISPIMG(") {
                            v.text = "#NAME?".into()
                        }
                        self.put(p, v.cell(&g.fonts, g.format(style)))
                    }
                }
                0xec => {
                    for part in stream.parts(r, b)? {
                        drawing.extend_from_slice(part)
                    }
                }
                0x5d => {
                    if let Some(obj) = Object::parse(d) {
                        objects.push(obj)
                    }
                }
                0x1b6 => {
                    let parts = stream.parts(r, b)?;
                    if let Some(obj) = objects.last_mut() {
                        obj.text = strings::textbox(d, &parts[1..], &g.fonts)
                    }
                }
                0x1b8 => {
                    if let Some(link) = objects::hyperlink(d) {
                        links.push(link)
                    }
                }
                _ => self.value(r, g, &mut pending),
            }
        }
        for (r, url) in links {
            for (&p, c) in self
                .sheet
                .cells
                .range_mut((r.top, r.left)..=(r.bottom, r.right))
            {
                if r.contains(p) {
                    c.link = Some(url.clone())
                }
            }
        }
        objects::bind(
            self,
            objects,
            officeart::shapes(&drawing, b)?,
            charts,
            g,
            equations,
        );
        Ok(())
    }
}
