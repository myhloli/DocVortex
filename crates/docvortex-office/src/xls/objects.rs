//! BIFF 内嵌图片、表单对象、图表区域和超链接。
use super::*;
use crate::officeart::Shape;

#[derive(Default)]
pub struct Selection {
    pub index: usize,
    pub rows: Vec<(i64, i64)>,
    pub cols: Vec<(i64, i64)>,
}
impl Selection {
    /// 只消费单一工作表的 Ref、Area 和 3D 引用，不运行公式或追踪外链。
    pub fn read(records: &[&[u8]], idx: usize, external: &[Option<usize>]) -> Option<Self> {
        let mut sel = Self::default();
        let mut source = None;
        for d in records {
            let Some(n) = d.le16(6).filter(|n| *n > 0) else {
                continue;
            };
            let token = d.window(8, n as usize)?;
            let typ = token[0] & 31;
            let (at, sheet) = match typ {
                4 | 5 => (1, idx),
                26 | 27 => (3, external.get(token.le16(1)? as usize).copied().flatten()?),
                _ => return None,
            };
            if source.replace(sheet).is_some_and(|v| v != sheet) {
                return None;
            }
            let a = token.le16(at)? as i64;
            let b = token.le16(at + 2)? as i64;
            if matches!(typ, 4 | 26) {
                sel.rows.push((a, a));
                sel.cols.push((b & 255, b & 255));
            } else {
                let c = (token.le16(at + 4)? & 255) as i64;
                let d = (token.le16(at + 6)? & 255) as i64;
                sel.rows.push((a.min(b), a.max(b)));
                if typ == 27 {
                    sel.cols.push((c.min(d), c.max(d)))
                } else if d >= c {
                    sel.cols.push((c, d))
                }
            }
        }
        sel.index = source?;
        (!sel.cols.is_empty()).then_some(sel)
    }
    /// 保留未压缩的区间，面积检查和轴展开由共用投影器完成。
    pub fn chart(self, position: Position, order: usize, image: Option<String>) -> Chart {
        Chart {
            position,
            order,
            image,
            rows: self.rows,
            cols: self.cols,
        }
    }
}

pub struct Object {
    kind: u16,
    checked: Option<bool>,
    storage: Option<String>,
    pub text: Option<Cell>,
}
/// 通过图片公式的本地存储编号引用 MBD，不对链接或图标作公式探测。
fn storage(d: &[u8], flags: Option<u16>) -> Option<String> {
    if flags? & 0xb2 != 0 || d.len() < 10 {
        return None;
    }
    let len = d.le16(0)? as usize;
    if len < 7 || !len.is_multiple_of(2) {
        return None;
    }
    let formula = d.window(2, len)?;
    if formula.le16(0)? & 32767 != 5
        || ![6, 2]
            .into_iter()
            .any(|o| formula.window(o, 5).is_some_and(|f| f[0] == 2))
    {
        return None;
    }
    Some(format!("MBD{:08X}", d.le32(len + 2)?))
}
impl Object {
    /// 读取 OBJ 记录内的子记录，复选框状态保留未定义值。
    pub fn parse(d: &[u8]) -> Option<Self> {
        let mut cursor = 0;
        let mut kind = None;
        let mut checked = None;
        let mut flags = None;
        let mut picture = None;
        while let Some(r) = record(d, cursor) {
            cursor = r.end;
            match r.kind {
                0 => break,
                21 if r.data.len() >= 4 => kind = r.data.le16(0),
                18 if r.data.len() >= 2 => {
                    checked = r.data.le16(0).filter(|v| *v <= 1).map(|v| v == 1)
                }
                8 if r.data.len() >= 2 => flags = r.data.le16(0),
                9 => picture = Some(r.data),
                _ => (),
            }
        }
        Some(Self {
            kind: kind?,
            checked,
            storage: picture.and_then(|p| storage(p, flags)),
            text: None,
        })
    }
}
/// 根据 OBJ 与绘图出现的配对顺序放置图片，原生公式优先于图片注释。
pub fn bind(
    w: &mut Worksheet,
    objects: Vec<Object>,
    shapes: Vec<Shape>,
    charts: Vec<Option<Selection>>,
    g: &Globals,
    equations: &HashMap<String, String>,
) {
    let mut charts = charts.into_iter();
    let mut eq = 0;
    for (obj, shape) in objects.into_iter().zip(shapes) {
        let chart = if obj.kind == 5 {
            charts.next().flatten()
        } else {
            None
        };
        let Some([row, col, _, _]) = shape.anchor.filter(|_| !shape.hidden) else {
            continue;
        };
        let p = (row, col);
        let picture = shape.pib.and_then(|id| g.images.get(&id));
        if obj.kind == 8
            && let Some(latex) = obj
                .storage
                .as_ref()
                .and_then(|id| equations.get(id))
                .or_else(|| picture.and_then(|v| v.latex.as_ref()))
        {
            w.visuals.equation(p, 20000 + eq, latex.clone(), false);
            eq += 1;
            continue;
        }
        if obj.kind == 6
            && let Some(cell) = obj.text
        {
            w.append(p, cell)
        } else if obj.kind == 11
            && let Some(checked) = obj.checked
        {
            let label = obj.text.and_then(|v| v.value).unwrap_or_default();
            let mark = if checked { "[x]" } else { "[ ]" };
            w.append(
                p,
                Cell::plain(format!("{mark} {}", label.trim()).trim_end()),
            )
        }
        let image = picture.and_then(Picture::uri);
        if obj.kind == 5 {
            if chart.is_some() || image.is_some() {
                let order = 10000 + w.visuals.charts.len();
                w.visuals
                    .charts
                    .push(chart.unwrap_or_default().chart(p, order, image))
            }
        } else if let Some(uri) = image {
            w.visuals.image(p, None, uri)
        }
    }
}
/// 按字符计数或字节计数读取 UTF-16 超链接，URL Moniker 在首个 NUL 终止。
fn link_string(d: &[u8], at: &mut usize, url: bool) -> Option<String> {
    let n = d.le32(*at)? as usize * if url { 1 } else { 2 };
    let bytes = d.window(*at + 4, n)?;
    *at += 4 + n;
    let text = binary::utf16le(bytes);
    Some(strings::clean(if url {
        text.split('\0').next().unwrap_or_default()
    } else {
        &text
    }))
}
/// 本地文件 Moniker 一律拒绝，保留 URL 和工作表内跳转。
pub fn hyperlink(d: &[u8]) -> Option<(Range, String)> {
    if d.le32(24)? != 2 {
        return None;
    }
    let r = sheet::bounds(d)?;
    let flags = d.le32(28)?;
    let mut cursor = 32;
    for flag in [16, 128] {
        if flags & flag != 0 {
            link_string(d, &mut cursor, false)?;
        }
    }
    let mut target = String::new();
    if flags & 1 != 0 {
        if flags & 256 != 0 {
            target = link_string(d, &mut cursor, false)?
        } else {
            let cls = d.window(cursor, 16)?;
            cursor += 16;
            if cls == b"\x03\x03\x00\x00\x00\x00\x00\x00\xc0\x00\x00\x00\x00\x00\x00\x46" {
                return None;
            }
            if cls == b"\xe0\xc9\xea\x79\xf9\xba\xce\x11\x8c\x82\x00\xaa\x00\x4b\xa9\x0b" {
                target = link_string(d, &mut cursor, true)?
            }
        }
    }
    if flags & 8 != 0
        && let Some(loc) = link_string(d, &mut cursor, false).filter(|s| !s.is_empty())
    {
        target.push('#');
        target.push_str(&loc)
    }
    Some((r, crate::rich::target(&target)?.into()))
}
