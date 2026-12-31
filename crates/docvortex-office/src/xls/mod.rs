//! BIFF5 和 BIFF8 工作簿，读取单元格缓存、富文本、图表引用和嵌入对象。
use crate::{
    binary::{self, Bytes},
    officeart::{self, Budget, Images, Picture},
    ole::{self, Ole, encrypted, malformed, over},
    spreadsheet::{self as ss, Cell, Chart, Font, Position, Projection, Range, Sheet, Visuals},
    *,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use strings::{Decoded, Segments};
mod embedded;
pub mod number;
pub use embedded::{embedded_chart, storage_chart};
mod objects;
mod sheet;
mod strings;
use objects::Selection;
use sheet::Worksheet;
const BOF: u16 = 0x809;
const EOF: u16 = 10;
const BRAI: u16 = 0x1051;
const ENCRYPTED: &str = "password-protected XLS is not supported";

#[derive(Clone, Copy)]
struct Record<'a> {
    kind: u16,
    data: &'a [u8],
    end: usize,
}
/// 计算下条记录位置前验证完整头部与声明长度。
fn record(data: &[u8], offset: usize) -> Option<Record<'_>> {
    let header = data.window(offset, 4)?;
    let body = data.window(offset + 4, header.le16(2)? as usize)?;
    Some(Record {
        kind: header.le16(0)?,
        data: body,
        end: offset + 4 + body.len(),
    })
}
/// 顺序查看 BIFF 记录。首个全零头触发一次反向定位，保留中间的空记录，对末尾填充不计费。
fn records(
    data: &[u8],
    mut cursor: usize,
    stop_at_eof: bool,
) -> impl Iterator<Item = (usize, Record<'_>)> {
    let mut last = None;
    std::iter::from_fn(move || {
        let rest = data.get(cursor..)?;
        if rest.is_empty() {
            return None;
        }
        if rest.iter().take(4).all(|&x| x == 0) {
            let end = last.get_or_insert_with(|| {
                rest.iter()
                    .rposition(|&v| v != 0)
                    .map_or(cursor, |i| cursor + i + 1)
            });
            if cursor >= *end {
                return None;
            }
        }
        let Some(r) = record(data, cursor) else {
            log::warn!("XLS_TRUNCATED_RECORD: workbook stream ends mid-record at byte {cursor}");
            cursor = data.len();
            return None;
        };
        let start = cursor;
        cursor = if stop_at_eof && r.kind == EOF {
            data.len()
        } else {
            r.end
        };
        Some((start, r))
    })
}

struct Stream<'a> {
    data: &'a [u8],
    cursor: usize,
}
impl<'a> Stream<'a> {
    /// 按 BIFF 物理记录计费，截断的尾记录结束当前子流。
    fn next(&mut self, b: &mut Budget) -> Result<Option<Record<'a>>> {
        let Some(r) = record(self.data, self.cursor) else {
            return Ok(None);
        };
        b.charge(1)?;
        self.cursor = r.end;
        Ok(Some(r))
    }
    /// 合并连续记录时保留分段边界，供 SST、TXO 区分字符和富文本属性。
    fn parts(&mut self, r: Record<'a>, b: &mut Budget) -> Result<Vec<&'a [u8]>> {
        let mut parts = vec![r.data];
        while let Some(next) = record(self.data, self.cursor).filter(|s| s.kind == 60) {
            b.charge(1)?;
            self.cursor = next.end;
            parts.push(next.data)
        }
        Ok(parts)
    }
}
#[derive(Default)]
struct Descriptor {
    title: String,
    offset: usize,
    hidden: bool,
    kind: u8,
}
#[derive(Default)]
struct Globals {
    biff8: bool,
    mac: bool,
    codepage: u16,
    sheets: Vec<Descriptor>,
    strings: Vec<Decoded>,
    fonts: Vec<Font>,
    formats: Vec<Option<String>>,
    images: HashMap<u32, Picture>,
    external: Vec<Option<usize>>,
    active: Option<usize>,
}
impl Globals {
    /// 字符串和数值均按 XF 下标取得显示格式，未知下标使用通用格式。
    fn format(&self, idx: u16) -> Option<&str> {
        self.formats.get(idx as usize).and_then(Option::as_deref)
    }
    /// 解析目录项，工作表偏移稍后再验证，保留损坏项用于空页恢复。
    fn descriptor(&self, d: &[u8]) -> Option<Descriptor> {
        if d.len() < 8 || d[5] == 6 {
            return None;
        }
        let mut title = Segments::new(&[d], 6)
            .string(self.biff8, self.codepage, true, false)?
            .text;
        if title.is_empty() {
            title = "Sheet".into()
        }
        Some(Descriptor {
            title,
            offset: d.le32(0)? as usize,
            hidden: d[4] & 3 != 0,
            kind: d[5],
        })
    }
    /// 在所有 SUPBOOK 记录读完后解析只指向本工作簿单张工作表的引用。
    fn externs(&mut self, body: &[u8], books: &[bool]) {
        let Some(count) = body.le16(0) else { return };
        for v in body[2..].as_chunks::<6>().0.iter().take(count as usize) {
            let idx = v.le16(0).unwrap() as usize;
            let first = v.le16(2).unwrap();
            self.external.push(
                (books.get(idx) == Some(&true) && Some(first) == v.le16(4) && first < 65534)
                    .then_some(first as usize),
            );
        }
    }
    /// 全局表按出现顺序读取，数字格式和图像引用在全局子流结束时绑定。
    fn load(data: &[u8], b: &mut Budget) -> Result<Self> {
        if data.is_empty() {
            return Err(malformed("empty Workbook stream"));
        }
        let mut stream = Stream { data, cursor: 0 };
        let first = stream
            .next(b)?
            .filter(|r| r.kind == BOF)
            .ok_or_else(|| malformed("workbook stream does not start with a BOF record"))?;
        if first.data.le16(2).is_some_and(|v| v != 5) {
            return Err(malformed("first BIFF substream is not workbook globals"));
        }
        let version = first.data.le16(0);
        if !matches!(version, Some(1280 | 1536)) {
            return Err(malformed(format!(
                "unsupported BIFF version: {}",
                version.map_or("None".into(), |v| v.to_string())
            )));
        }
        let mut g = Self {
            biff8: version == Some(1536),
            codepage: 1252,
            ..Self::default()
        };
        let mut codes = HashMap::new();
        let mut xf = vec![];
        let mut books = vec![];
        let mut refs = vec![];
        let mut drawings = vec![];
        let mut depth = 1;
        while let Some(r) = stream.next(b)? {
            let d = r.data;
            match r.kind {
                BOF => depth += 1,
                EOF => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ if depth != 1 => (),
                0x2f => return Err(encrypted(ENCRYPTED)),
                0x42 => {
                    g.codepage = d
                        .le16(0)
                        .filter(|c| matches!(c, 874 | 932 | 936 | 949 | 950 | 1200 | 1250..=1258))
                        .unwrap_or(1252)
                }
                0x22 => g.mac = d.le16(0) == Some(1),
                0x31 => g.fonts.push(strings::font(d)),
                0x85 => {
                    if let Some(s) = g.descriptor(d) {
                        g.sheets.push(s)
                    }
                }
                0x41e => {
                    if let Some(id) = d.le16(0)
                        && let Some(s) =
                            Segments::new(&[d], 2).string(g.biff8, g.codepage, !g.biff8, false)
                    {
                        codes.insert(id, s.text);
                    }
                }
                0xe0 => xf.push(d.le16(2).unwrap_or_default()),
                0xfc if g.biff8 => g.strings = strings::sst(&stream.parts(r, b)?),
                0xeb => {
                    for v in stream.parts(r, b)? {
                        drawings.extend_from_slice(v)
                    }
                }
                0x1ae => books.push(d.le16(2) == Some(1025)),
                0x17 => refs.push(d),
                0x3d => g.active = d.le16(10).map(usize::from),
                _ => (),
            }
        }
        g.formats = xf
            .into_iter()
            .map(|i| {
                codes
                    .get(&i)
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .or_else(|| number::builtin(i).map(String::from))
            })
            .collect();
        for r in refs {
            g.externs(r, &books)
        }
        let mut images = Images::new("xls.parser.MAX_ASSET_TOTAL_BYTES");
        g.images = officeart::bstore(&drawings, None, &mut images, b)?;
        Ok(g)
    }
}

/// 只把工作表 BOF 加入恢复候选，图表和全局表不能替代数据页。
fn sheet_start(r: Record<'_>) -> bool {
    r.kind == BOF && r.data.le16(2) == Some(16)
}
struct ChartSheet {
    order: usize,
    title: String,
    hidden: bool,
    source: Option<Selection>,
}
#[derive(Default)]
struct Workbook {
    sheets: BTreeMap<usize, Worksheet>,
    charts: Vec<ChartSheet>,
    active: Option<usize>,
}
impl Workbook {
    /// 优先使用目录声明，失效或重复时按物理次序取尚未使用的工作表。
    fn read(data: &[u8], equations: &HashMap<String, String>) -> Result<Self> {
        let mut budget = Budget {
            source: "xls",
            count: 0,
        };
        let mut g = Globals::load(data, &mut budget)?;
        let candidates = records(data, 0, false)
            .filter_map(|(pos, r)| sheet_start(r).then_some(pos))
            .collect::<Vec<_>>();
        let recovered = !g.sheets.iter().any(|d| d.kind == 0);
        if recovered && candidates.is_empty() {
            return Err(malformed("workbook contains no worksheet substream"));
        }
        let mut sheets = BTreeMap::new();
        let mut charts = vec![];
        let mut used = HashSet::new();
        let mut fallback = candidates.iter().copied();
        let old = if recovered {
            std::mem::replace(
                &mut g.sheets,
                candidates
                    .iter()
                    .enumerate()
                    .map(|(i, &offset)| Descriptor {
                        title: format!("Recovered Sheet {}", i + 1),
                        offset,
                        ..Default::default()
                    })
                    .collect(),
            )
        } else {
            vec![]
        };
        for (idx, desc) in g.sheets.iter().enumerate().filter(|(_, d)| d.kind == 0) {
            let start = if record(data, desc.offset).is_some_and(sheet_start)
                && !used.contains(&desc.offset)
            {
                Some(desc.offset)
            } else {
                fallback.find(|o| !used.contains(o))
            };
            let mut sheet = Worksheet::new(desc);
            if let Some(at) = start {
                used.insert(at);
                sheet.read(Stream { data, cursor: at }, &g, idx, equations, &mut budget)?
            }
            sheets.insert(idx, sheet);
        }
        if recovered {
            g.sheets = old
        }
        for (idx, desc) in g.sheets.iter().enumerate().filter(|(_, d)| d.kind == 2) {
            let mut stream = Stream {
                data,
                cursor: desc.offset,
            };
            let mut refs = vec![];
            if stream
                .next(&mut budget)?
                .is_some_and(|r| r.kind == BOF && r.data.le16(2) == Some(32))
            {
                // 原入口先独立检查 BOF，再从相同位置迭代至 EOF；两次访问共用预算。
                for (_, r) in records(data, desc.offset, true) {
                    budget.charge(1)?;
                    if r.kind == BRAI {
                        refs.push(r.data)
                    }
                }
            }
            let source = Selection::read(&refs, idx, &g.external)
                .filter(|s| g.sheets.get(s.index).is_some_and(|d| d.kind == 0));
            charts.push(ChartSheet {
                order: idx,
                title: desc.title.clone(),
                hidden: desc.hidden,
                source,
            })
        }
        Ok(Self {
            sheets,
            charts,
            active: g.active,
        })
    }
    /// 先验证全部合并面积，再移除合并范围内非锚点文本，包含隐藏工作表。
    fn prepare(&mut self) -> Result<()> {
        let max = docvortex_formats::limit("xls.xls_converter.MAX_GRID_SLOTS", ole::MAX_GRID_SLOTS);
        let mut used = 0;
        for worksheet in self.sheets.values_mut() {
            let sheet = &mut worksheet.sheet;
            for m in &sheet.merges {
                if m.area() > max - used {
                    return Err(over(format!(
                        "workbook extent exceeds max_grid_slots={max}"
                    )));
                }
                used += m.area();
                let hidden: Vec<_> = sheet
                    .cells
                    .range((m.top, m.left)..=(m.bottom, m.right))
                    .filter_map(|(&p, _)| (p != (m.top, m.left) && m.contains(p)).then_some(p))
                    .collect();
                for p in hidden {
                    sheet.cells.remove(&p);
                }
            }
        }
        Ok(())
    }
    /// 工作表与图表页按原有顺序交织，隐藏页的数据仍可充当图表源。
    fn pages(mut self) -> Result<RawPages> {
        self.prepare()?;
        let mut projection = Projection::new(true);
        let mut pages = vec![];
        for (&idx, w) in self.sheets.iter_mut().filter(|(_, w)| !w.sheet.hidden) {
            pages.push((
                idx,
                0,
                w.sheet.title.clone(),
                projection.page(&w.sheet, std::mem::take(&mut w.visuals))?,
            ))
        }
        for chart in self.charts.into_iter().filter(|v| !v.hidden) {
            let mut page = vec![];
            if let Some(sel) = chart.source
                && let Some(w) = self.sheets.get(&sel.index)
                && let Some((_, _, v)) =
                    projection.chart(&w.sheet, &Visuals::default(), sel.chart((0, 0), 0, None))?
            {
                page.push(v)
            }
            pages.push((chart.order, 1, chart.title, page))
        }
        pages.sort_by_key(|p| (p.0, p.1));
        ss::finish(pages.into_iter().map(|(_, _, s, p)| (s, p)).collect())
    }
}

pub struct XlsModel;
impl XlsModel {
    /// 解析 OLE2 中的 Workbook 或旧式 Book 流，嵌入公式以存储名匹配。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        let mut ole = Ole::open(data)?;
        if ole.contains("EncryptionInfo") || ole.contains("EncryptedPackage") {
            return Err(encrypted(ENCRYPTED));
        }
        let stream = ole.read(if ole.contains("Workbook") {
            "Workbook"
        } else {
            "Book"
        })?;
        let names: Vec<_> = ole.names("MBD").map(str::to_owned).collect();
        let mut equations = HashMap::new();
        for name in names {
            if let Some((id, part)) = name.split_once('/')
                && id.len() == 11
                && id[3..].bytes().all(|v| v.is_ascii_hexdigit())
                && part.eq_ignore_ascii_case("Equation Native")
                && let Some(latex) = equation::decode_equation_native(&ole.read(&name)?)?
            {
                equations.entry(id.to_ascii_uppercase()).or_insert(latex);
            }
        }
        Workbook::read(&stream, &equations)?.pages()
    }
}

/// 对记录起点、载荷、预算和截断行为同时验收，保留发生错误前的读取消耗。
#[cfg(all(test, feature = "validation"))]
pub(crate) fn contract_records(data: &[u8], start: usize, stop: bool) -> serde_json::Value {
    let mut b = Budget {
        source: "xls",
        count: 0,
    };
    let mut items = vec![];
    let mut error = None;
    for (n, r) in records(data, start, stop) {
        if let Err(e) = b.charge(1) {
            error = Some(e.message);
            break;
        }
        assert_eq!(r.data.as_ptr(), data[n + 4..].as_ptr());
        items.push(serde_json::json!([n, r.kind, r.data]));
    }
    serde_json::json!({"items":items,"count":b.count,"error":error})
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 间隔零头仍属于 BIFF 记录，只有整个余量全零才停。显式 EOF 后不再窥探后面的有效记录。
    #[test]
    fn padding_and_eof() {
        let mut data = vec![0u8; 4096];
        data.extend_from_slice(&[1, 0, 4, 0, 0, 0, 0, 0, 10, 0, 0, 0, 2, 0, 0, 0]);
        data.resize(8192, 0);
        let all = records(&data, 0, false)
            .skip(1024)
            .map(|(i, r)| (i, r.kind, r.data.len()))
            .collect::<Vec<_>>();
        assert_eq!(all, [(4096, 1, 4), (4104, 10, 0), (4108, 2, 0)]);
        assert_eq!(records(&data, 0, true).count(), 1026);
        assert_eq!(records(&data, 4112, false).count(), 0);
        assert_eq!(records(&data, usize::MAX, false).count(), 0);
    }

    /// 验证代理对跨记录和字符宽度切换，富文本偏移以 UTF-16 为准。
    #[test]
    fn split_units() {
        let parts = [
            &[4, 0, 9, 1, 0, 61, 216][..],
            &[1, 0, 222, 65, 0][..],
            &[0, 66, 2, 0, 0, 0][..],
        ];
        let data = Segments::new(&parts, 0)
            .string(true, 1252, false, true)
            .unwrap();
        let cell = data.cell(
            &[Font {
                bold: true,
                ..Default::default()
            }],
            None,
        );
        assert_eq!(cell.value.as_deref(), Some("😀AB"));
        assert_eq!(cell.html.as_deref(), Some("😀<strong>AB</strong>"))
    }
    /// 覆盖格式分段、日期边界、分母限制和十进制半入。
    #[test]
    fn display() {
        for (n, p, s) in [
            (2.675, "0.00", "2.68"),
            (-3.5, "0.00;(0.00)", "(3.50)"),
            (60., "mm-dd", "60"),
            (1.5, "[h]:mm:ss", "36:00:00"),
            (5.25, "# ?/?", "5 1/4"),
            (0.125, "# ?/8", "1/8"),
            (46024., "mm-dd", "2026-01-02"),
        ] {
            assert_eq!(number::number(n, Some(p), false), s)
        }
        assert_eq!(number::text("文", Some("0;0;0;\"* \"@\" *\"")), "* 文 *")
    }
}
