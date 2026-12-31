//! Word 二进制样式增量。未知属性按照操作数宽度跳过，截断时保留已读值。
use super::*;
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Font {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub emphasis: bool,
    pub strike: bool,
    pub superscript: bool,
    pub subscript: bool,
    pub hidden: bool,
    pub deleted: bool,
}
impl Font {
    /// 把已解析字符样式映射到公共行内协议。
    pub fn styles(self) -> Vec<S> {
        [
            (self.bold, S::Bold),
            (self.italic, S::Italic),
            (self.underline, S::Underline),
            (self.emphasis, S::Emphasis),
            (self.strike, S::Strikethrough),
            (self.superscript, S::Superscript),
            (self.subscript && !self.superscript, S::Subscript),
        ]
        .into_iter()
        .filter_map(|(f, v)| f.then_some(v))
        .collect()
    }
    /// 切换类操作数相对于样式基准求值，显式布尔值直接覆盖。
    pub fn apply(mut self, d: &[u8], base: Self, b: &mut Budget) -> Result<Self> {
        for (op, data) in modifiers(d) {
            b.charge(1)?;
            let v = data[0];
            let change = |target: &mut bool, inherit: bool| match v {
                0 => *target = false,
                1 => *target = true,
                128 => *target = inherit,
                129 => *target = !inherit,
                _ => (),
            };
            match op {
                2048 => change(&mut self.deleted, base.deleted),
                2050 | 2108 => change(&mut self.hidden, base.hidden),
                2101 => change(&mut self.bold, base.bold),
                2102 => change(&mut self.italic, base.italic),
                2103 => change(&mut self.strike, base.strike),
                10814 => self.underline = !matches!(v, 0 | 5),
                10824 => {
                    self.superscript = v == 1;
                    self.subscript = v == 2
                }
                10835 => self.strike = v != 0,
                10836 => self.emphasis = v != 0,
                _ => (),
            }
        }
        Ok(self)
    }
}
/// 按 SPRA 位标识选择固定长度或变长操作数，宽表定义有独立的长度字段。
pub fn modifiers(mut d: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let op = d.le16(0)?;
        let rest = &d[2..];
        let len = match op >> 13 {
            0 | 1 => 1,
            2 | 4 | 5 => 2,
            3 => 4,
            7 => 3,
            _ if op == 54792 => rest.le16(0).filter(|n| *n > 0)? as usize + 1,
            _ => *rest.first()? as usize + 1,
        };
        let data = rest.get(..len)?;
        d = &rest[len..];
        Some((op, data))
    })
}
/// 字符格式中的最后一个显式样式编号生效。
pub fn style_id(data: &[u8]) -> Option<u16> {
    modifiers(data)
        .filter(|v| v.0 == 18992)
        .filter_map(|v| v.1.le16(0))
        .last()
}
/// 图片位置和嵌入对象标识来自同一字符属性。
pub fn picture(data: &[u8]) -> Option<usize> {
    modifiers(data)
        .filter(|v| v.0 == 27139)
        .filter_map(|v| v.1.le32(0))
        .last()
        .map(|n| n as usize)
}
/// 特殊字符标志关闭后不再应用同一段中先前声明的符号。
pub fn symbol(data: &[u8], prm: &[u8], b: &mut Budget) -> Result<Option<(usize, u32)>> {
    let mut result = None;
    let mut active = false;
    for (op, body) in modifiers(data).chain(modifiers(prm)) {
        b.charge(1)?;
        match op {
            27145 => {
                result = Some((body.le16(0).unwrap() as usize, body.le16(2).unwrap() as u32));
                active = true
            }
            2133 if body[0] <= 1 => active = body[0] != 0,
            _ => (),
        }
    }
    Ok(result.filter(|_| active))
}
#[derive(Clone, Copy, Default)]
pub struct CellFormat {
    pub h: u8,
    pub v: u8,
}
#[derive(Default, Clone)]
pub struct TableFormat {
    pub boundaries: Vec<i32>,
    pub cells: Vec<CellFormat>,
    pub header: bool,
}
impl TableFormat {
    /// 行定义包含列边界和每格的横纵合并位。
    fn read(d: &[u8]) -> Option<Self> {
        let n = *d.get(2)? as usize;
        if n > 63 {
            return None;
        }
        let mut boundaries = vec![];
        let mut cells = vec![];
        for i in 0..=n {
            boundaries.push(d.i16_le(3 + 2 * i)? as i32)
        }
        for i in 0..n {
            let flags = d.le16(3 + (n + 1) * 2 + i * 20).unwrap_or_default();
            cells.push(CellFormat {
                h: (flags & 3) as u8,
                v: ((flags >> 5) & 3) as u8,
            })
        }
        Some(Self {
            boundaries,
            cells,
            header: false,
        })
    }
}
#[derive(Default, Clone)]
pub struct Para {
    pub table: Option<bool>,
    pub row: Option<bool>,
    pub outline: Option<i32>,
    pub list: Option<u16>,
    pub level: Option<u8>,
    pub depth: Option<usize>,
    pub inner_cell: Option<bool>,
    pub inner_row: Option<bool>,
    pub format: Option<TableFormat>,
}
impl Para {
    /// 未指定属性沿用原值，明确设置为零的属性保留。
    pub fn merge(&mut self, other: &Self) {
        self.table = other.table.or(self.table);
        self.row = other.row.or(self.row);
        self.outline = other.outline.or(self.outline);
        self.list = other.list.or(self.list);
        self.level = other.level.or(self.level);
        self.depth = other.depth.or(self.depth);
        self.inner_cell = other.inner_cell.or(self.inner_cell);
        self.inner_row = other.inner_row.or(self.inner_row);
        if other.format.is_some() {
            self.format.clone_from(&other.format)
        }
    }
    /// 解析段落、嵌套表和大纲属性。Data 间接属性仅跟随一层。
    pub fn apply(&mut self, body: &[u8], data: &[u8], b: &mut Budget) -> Result<()> {
        for (op, d) in modifiers(body) {
            b.charge(1)?;
            let flag = d[0] != 0;
            match op {
                9238 => self.table = Some(flag),
                9239 => self.row = Some(flag),
                26182 => {
                    let pos = d.le32(0).unwrap() as usize;
                    if let Some(n) = data.le16(pos)
                        && let Some(s) = data.window(pos + 2, n as usize)
                    {
                        self.apply(s, &[], b)?
                    }
                }
                9792 => self.outline = Some(if d[0] < 9 { d[0] as i32 + 1 } else { -1 }),
                9738 => self.level = Some(d[0]),
                17931 => self.list = d.le16(0),
                26185 => self.depth = d.le32(0).map(|v| v as usize),
                26186 => {
                    self.depth = Some(
                        self.depth
                            .unwrap_or_default()
                            .saturating_add_signed(d.i32_le(0).unwrap() as isize),
                    )
                }
                9291 => self.inner_cell = Some(flag),
                9292 => self.inner_row = Some(flag),
                54792 => {
                    if let Some(mut format) = TableFormat::read(d) {
                        format.header = self.format.as_ref().is_some_and(|v| v.header);
                        self.format = Some(format)
                    }
                }
                13316 => self.format.get_or_insert_with(TableFormat::default).header = flag,
                54827 if d.len() >= 3 => {
                    if let Some(cell) = self
                        .format
                        .as_mut()
                        .and_then(|s| s.cells.get_mut(d[1] as usize))
                    {
                        cell.v = d[2]
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }
}
