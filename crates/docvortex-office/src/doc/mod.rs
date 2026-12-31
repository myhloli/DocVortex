//! Word 97–2003 文档。从 OLE 流重建文本、样式、对象和独立的节。
use crate::{
    RawPages, Result,
    binary::{self, Bytes},
    officeart::{self, Budget, Images, Picture},
    ole::{Ole, encrypted, malformed, over},
    raw_pages,
    rich::{self, Segment},
    word_notes::{self, Notes},
};
use docvortex_schema::InlineStyle as S;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, LazyLock},
};
mod pieces;
use pieces::{Fib, Text, Unit, plc};
mod convert;
mod fields;
mod formatting;
mod images;
mod lists;
mod sprm;
mod stories;
mod tables;
use fields::Run;
#[derive(Default)]
struct Paragraph {
    start: usize,
    runs: Vec<Run>,
    images: Vec<Visual>,
    heading: Option<usize>,
    title: bool,
    toc: Option<usize>,
    caption: bool,
    code: bool,
    anchor: Option<String>,
    list: Option<lists::Info>,
    depth: usize,
    cell: bool,
    row: bool,
    format: Option<sprm::TableFormat>,
}
struct Visual {
    chart: Option<String>,
    picture: Option<Picture>,
}
struct Reader<'a> {
    b: Budget,
    text: Text,
    format: formatting::Formatting<'a>,
    lists: lists::Lists,
    bookmarks: BTreeMap<usize, Vec<String>>,
    data: &'a [u8],
    images: Images,
    equations: HashMap<u64, String>,
    charts: HashMap<u64, String>,
    comments: Notes,
    refs: HashMap<usize, usize>,
}
#[derive(PartialEq, Eq, Clone, Copy)]
enum Story {
    Main,
    Comment,
    Other,
}
/// 读取对象池的工作簿，以存储名末尾编号关联 EMBED 域。
fn charts(ole: &mut Ole<'_>) -> Result<HashMap<u64, String>> {
    static CHART: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^ObjectPool/_([0-9]+)/(?:Workbook|Book)$").unwrap());
    let mut out = HashMap::new();
    for name in ole
        .names("ObjectPool/")
        .map(str::to_owned)
        .collect::<Vec<_>>()
    {
        if let Some(id) = CHART.captures(&name).and_then(|m| m[1].parse::<u64>().ok())
            && !out.contains_key(&id)
            && let Some(chart) = crate::xls::embedded_chart(&ole.read(&name)?)?
            && !chart.is_empty()
        {
            out.insert(id, chart);
        }
    }
    Ok(out)
}
#[derive(Default, Clone, Copy, Debug)]
pub struct DocModel;
impl DocModel {
    /// 读取未加密的二进制 DOC，按 FIB 决定主表和备用表流。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        let mut ole = Ole::open(data)?;
        if ole.contains("EncryptedPackage") || ole.contains("EncryptionInfo") {
            return Err(encrypted("encrypted OOXML package is not a binary DOC"));
        }
        let word = ole.read("WordDocument")?;
        let fib = Fib::read(&word)?;
        if fib.flags & 0x8100 != 0 {
            return Err(encrypted("password-protected DOC is unsupported"));
        }
        let (preferred, alternate) = if fib.flags & 512 != 0 {
            ("1Table", "0Table")
        } else {
            ("0Table", "1Table")
        };
        let mut table = ole.optional(preferred)?;
        if table.is_empty() {
            table = if fib.flags & 4 != 0 {
                ole.read(alternate)?
            } else {
                ole.optional(alternate)?
            }
        }
        let data = ole.optional("Data")?;
        let equations = crate::equation::object_pool(&mut ole)?;
        let charts = charts(&mut ole)?;
        let mut b = Budget {
            count: 0,
            source: "doc",
        };
        let text = Text::read(&word, &table, &fib, &mut b)?;
        let format = formatting::Formatting::read(&fib, &word, &table, &data, &mut b)?;
        let lists = lists::Lists::read(&fib, &table, &mut b)?;
        let bookmarks = stories::bookmarks(&fib, &table, &mut b)?;
        let mut reader = Reader {
            b,
            text,
            format,
            lists,
            bookmarks,
            data: &data,
            images: Images::new("doc.images.MAX_ASSET_TOTAL_BYTES"),
            equations,
            charts,
            comments: Notes::default(),
            refs: HashMap::new(),
        };
        reader.document(&fib, &table, &word)
    }
}

/// 不建立伪造的 Word 主文档，直接核对原测试传入的 PICF 和剩余图像预算。
#[cfg(all(test, feature = "validation"))]
pub(crate) fn contract_image(data: &[u8], offset: usize) -> Result<(Option<Picture>, usize)> {
    let mut images = Images::new("doc.images.MAX_ASSET_TOTAL_BYTES");
    let image = images::inline(data, offset, &mut Budget::default(), &mut images)?;
    Ok((image, images.total))
}
