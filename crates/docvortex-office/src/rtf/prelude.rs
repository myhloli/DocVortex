//! 读取字体、样式、列表和文档信息。头部先建立偏移索引，按需解码组文字。
use super::*;
use docvortex_common::properties::{property_count, property_date, property_text, property_values};
use indexmap::IndexMap;
#[derive(Clone, Copy, Default)]
pub struct Definition {
    pub outline: Option<i32>,
    pub title: bool,
    pub block: BlockStyle,
    pub style: Style,
    base: Option<i32>,
    flags: [Option<bool>; 4],
}
impl Definition {
    /// 样式继承仅覆盖已声明字段，显式关闭可以取消父样式。
    fn merge(mut self, parent: Self) -> Self {
        self.outline = self.outline.or(parent.outline);
        self.title |= parent.title;
        if self.block == BlockStyle::Normal {
            self.block = parent.block
        }
        self.style = Style {
            bold: self.flags[0].unwrap_or(parent.style.bold),
            italic: self.flags[1].unwrap_or(parent.style.italic),
            underline: self.flags[2].unwrap_or(parent.style.underline),
            strike: self.flags[3].unwrap_or(parent.style.strike),
            ..Default::default()
        };
        self
    }
}
#[derive(Clone, Copy)]
pub struct Level {
    pub kind: u8,
    pub start: u64,
}
impl Default for Level {
    /// RTF 未指定的列表从十进制一开始。
    fn default() -> Self {
        Self { kind: 0, start: 1 }
    }
}
pub struct Prelude {
    pub cp: u16,
    pub fonts: HashMap<i32, u16>,
    pub styles: HashMap<i32, Definition>,
    pub lists: HashMap<i32, Vec<Level>>,
}
/// 在头部语法中查找控制记录，保留参数缺失与数值零之间的差别。
fn controls(d: &[u8]) -> impl Iterator<Item = (&str, Option<i32>)> {
    static RE: LazyLock<regex::bytes::Regex> =
        LazyLock::new(|| regex::bytes::Regex::new(r"\\([A-Za-z]+)(-?[0-9]+)?").unwrap());
    RE.captures_iter(d).map(|m| {
        let name = std::str::from_utf8(m.get(1).unwrap().as_bytes()).unwrap();
        let param = m
            .get(2)
            .and_then(|v| std::str::from_utf8(v.as_bytes()).ok()?.parse().ok());
        (name, param)
    })
}
/// 选择第一个包含指定数值的控制词。
fn find(data: &[u8], word: &str) -> Option<i32> {
    controls(data).find_map(|(w, n)| (w == word).then_some(n).flatten())
}
/// 优先使用 ansicpg 声明，再按平台标记选择传统默认代码页。
fn encoding(d: &[u8]) -> u16 {
    if let Some(n) = controls(&d[..d.len().min(65536)])
        .find_map(|(w, n)| w.eq_ignore_ascii_case("ansicpg").then_some(n).flatten())
        .filter(|v| *v >= 0)
    {
        return codec::lookup(n, 1252);
    }
    let data = &d[..d.len().min(1024)];
    for (word, cp) in [("mac", 10000), ("pca", 850), ("pc", 437)] {
        if controls(data).any(|(s, n)| s.eq_ignore_ascii_case(word) && n.is_none()) {
            return cp;
        }
    }
    1252
}
/// 字体的显式代码页优先于字符集，未声明的字体跟随文档。
fn fonts(data: &[u8], default: u16) -> Result<HashMap<i32, u16>> {
    let mut out = HashMap::new();
    for d in groups(data, true)? {
        let Some(id) = find(d, "f").filter(|n| *n >= 0) else {
            continue;
        };
        let cp = if let Some(n) = find(d, "cpg").filter(|n| *n >= 0) {
            codec::lookup(n, default)
        } else {
            match find(d, "fcharset").unwrap_or(-1) {
                0 | 2 => 1252,
                77 => 10000,
                128 => 932,
                129 => 949,
                130 => 1361,
                134 => 54936,
                136 => 950,
                161 => 1253,
                162 => 1254,
                163 => 1258,
                177 => 1255,
                178 => 1256,
                186 => 1257,
                204 => 1251,
                222 => 874,
                238 => 1250,
                255 => 437,
                _ => default,
            }
        };
        out.insert(id, cp);
    }
    Ok(out)
}
/// 使用迭代遍历解析样式引用，循环和不存在的父样式只终止当前链。
fn styles(data: &[u8], cp: u16) -> Result<HashMap<i32, Definition>> {
    static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^heading\s+([1-9])$").unwrap());
    let mut raw = IndexMap::new();
    for d in groups(data, true)? {
        let Some(id) = find(d, "s") else { continue };
        let name = group_text(d, cp)?
            .trim()
            .trim_end_matches(';')
            .trim()
            .to_lowercase();
        let outline = find(d, "outlinelevel").filter(|v| *v >= 0).or_else(|| {
            HEADING
                .captures(&name)
                .map(|m| (m[1].as_bytes()[0] - b'1') as i32)
        });
        let block = if name.contains("code")
            || matches!(
                name.as_str(),
                "macro" | "macro text" | "html preformatted" | "preformatted text"
            ) {
            BlockStyle::Code
        } else if name.contains("quote")
            || matches!(name.as_str(), "block text" | "quotation" | "quotations")
        {
            BlockStyle::Quote
        } else {
            BlockStyle::Normal
        };
        let mut flags = [None; 4];
        for (word, n) in controls(d) {
            if let Some(i) = ["b", "i", "ul", "strike"]
                .iter()
                .position(|s| word.eq_ignore_ascii_case(s))
            {
                flags[i] = Some(n != Some(0))
            }
        }
        raw.insert(
            id,
            Definition {
                outline,
                block,
                title: matches!(name.as_str(), "title" | "document title"),
                base: find(d, "sbasedon"),
                flags,
                ..Default::default()
            },
        );
    }
    let mut result = HashMap::new();
    for &id in raw.keys() {
        let mut path = vec![];
        let mut seen = HashSet::new();
        let mut key = Some(id);
        let mut base = Definition::default();
        while let Some(k) = key {
            if let Some(v) = result.get(&k) {
                base = *v;
                break;
            }
            if !seen.insert(k) {
                break;
            }
            let v = raw.get(&k).copied().unwrap_or_default();
            path.push((k, v));
            key = v.base;
        }
        while let Some((k, v)) = path.pop() {
            base = v.merge(base);
            result.insert(k, base);
        }
    }
    Ok(result)
}
/// 列表覆盖可以逐层修改编号类型和起始值。
fn level(d: &[u8], mut value: Level) -> Level {
    if let Some(n) = find(d, "levelnfc").filter(|v| matches!(v, 0..=4 | 23 | 255)) {
        value.kind = n as u8
    }
    if let Some(n) = find(d, "levelstartat") {
        value.start = n.max(0) as u64
    }
    value
}
/// 仅实例化被覆盖表引用的列表，缺失的中间层用默认定义补足。
fn lists(table: &[u8], overrides: &[u8]) -> Result<HashMap<i32, Vec<Level>>> {
    let mut ids = HashMap::new();
    for d in named(table, "list")? {
        if let Some(id) = find(d, "listid") {
            let mut levels = named(d, "listlevel")?
                .into_iter()
                .take(9)
                .map(|v| level(v, Level::default()))
                .collect::<Vec<_>>();
            if levels.is_empty() {
                levels.push(Level::default())
            }
            ids.insert(id, levels);
        }
    }
    let mut out = HashMap::new();
    for d in named(overrides, "listoverride")? {
        if let (Some(id), Some(ls)) = (find(d, "listid"), find(d, "ls").filter(|v| *v >= 0)) {
            let mut levels = ids
                .get(&id)
                .cloned()
                .unwrap_or_else(|| vec![Level::default()]);
            for (i, g) in named(d, "lfolevel")?.into_iter().take(9).enumerate() {
                if levels.len() <= i {
                    levels.push(Level::default())
                }
                levels[i] = level(g, levels[i]);
            }
            out.insert(ls, levels);
        }
    }
    Ok(out)
}
impl Prelude {
    /// 字节上限和文件头检查先于任何索引分配，元数据与正文共用。
    pub fn read(data: &[u8]) -> Result<Self> {
        let max = limit("rtf.parser.MAX_RTF_BYTES", MAX_ENTRY_BYTES);
        if data.len() > max {
            return Err(over(format!("RTF input exceeds max_bytes={max}")));
        }
        let start = docvortex_formats::detection::rtf_header_offset(&data[..data.len().min(128)])
            .ok_or_else(|| malformed("not an RTF document"))?;
        let data = &data[start..];
        let cp = encoding(data);
        let mut index = HashMap::new();
        for group in groups(data, false)? {
            if let Some(name) = lexer::destination(group)
                && matches!(
                    name.as_str(),
                    "fonttbl" | "stylesheet" | "listtable" | "listoverridetable"
                )
            {
                index.entry(name).or_insert(group);
            }
        }
        let first = |key: &str| index.get(key).copied().unwrap_or_default();
        Ok(Self {
            cp,
            fonts: fonts(first("fonttbl"), cp)?,
            styles: styles(first("stylesheet"), cp)?,
            lists: lists(first("listtable"), first("listoverridetable"))?,
        })
    }
}
/// 依次补全有值的日期分量，任一分量缺失后停止，不推测时区。
fn date(d: &[u8], warnings: &mut Vec<String>) -> Option<String> {
    let fields = controls(d)
        .filter_map(|(s, n)| Some((s, n.filter(|v| *v >= 0)?)))
        .collect::<HashMap<_, _>>();
    let mut value = format!("{:04}", fields.get("yr")?);
    for (sep, key) in [
        ("-", "mo"),
        ("-", "dy"),
        ("T", "hr"),
        (":", "min"),
        (":", "sec"),
    ] {
        let Some(n) = fields.get(key) else { break };
        value.push_str(&format!("{sep}{n:02}"))
    }
    property_date(&value, warnings)
}
/// 元数据从 info、generator 与 deflang 中分别读取，页数只作声明值。
pub fn read_rtf_properties(data: &[u8]) -> Result<(DocumentProperties, Vec<String>)> {
    let p = Prelude::read(data)?;
    let info = named(data, "info")?.first().copied().unwrap_or_default();
    let text = |key: &str| -> Result<Option<String>> {
        let Some(d) = named(info, key)?.first().copied() else {
            return Ok(None);
        };
        let val = group_text(d, p.cp)?;
        Ok((!val.trim().is_empty()).then(|| val.trim().to_owned()))
    };
    let mut warnings = vec![];
    let mut time = |key: &str| -> Result<Option<String>> {
        Ok(named(info, key)?
            .first()
            .and_then(|d| date(d, &mut warnings)))
    };
    let creator_application = if let Some(d) = named(data, "generator")?.first() {
        property_text(group_text(d, p.cp)?.trim_end_matches(';'))
    } else {
        None
    };
    let count = find(info, "nofpages").filter(|v| *v >= 0);
    let languages = find(&data[..data.len().min(4096)], "deflang")
        .and_then(|n| codec::MAPS.locale.get(&n))
        .map(|v| v.replace('_', "-"))
        .into_iter()
        .collect();
    Ok((
        DocumentProperties {
            title: text("title")?,
            subject: text("subject")?,
            authors: property_values(text("author")?.as_deref()),
            keywords: property_values(text("keywords")?.as_deref()),
            description: text("doccomm")?.as_deref().and_then(property_text),
            creator_application,
            created_at: time("creatim")?,
            modified_at: time("revtim")?,
            languages,
            page_count: count.and_then(|v| property_count(&v.to_string())),
            page_count_kind: count.map(|_| PageCountKind::Declared),
            ..Default::default()
        },
        warnings,
    ))
}
