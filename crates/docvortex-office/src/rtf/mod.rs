//! 富文本格式读取器。正文、样式、公式和元数据共用同一个词法扫描和字节边界。
use crate::{
    DocumentError, DocumentProperties, PageCountKind, RawPages, Result,
    ole::{MAX_ENTRY_BYTES, MAX_GRID_SLOTS, MAX_RECORDS, malformed, over},
    raw_pages,
    rich::{self, Segment},
};
use docvortex_formats::limit;
use docvortex_schema::InlineStyle as S;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
};
pub(crate) mod codec;
use codec::{decode, unicode};
mod lexer;
use lexer::{Kind, Lexer, group_text, groups, named};
mod prelude;
pub use prelude::read_rtf_properties;
use prelude::{Level, Prelude};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    superscript: bool,
    subscript: bool,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum BlockStyle {
    #[default]
    Normal,
    Code,
    Quote,
}
mod math;
mod parser;
mod picture;
mod table;
use picture::Picture;
use table::{Builder, Row};
enum Inline {
    Text(String, Style, Option<String>),
    Equation(String),
    Image(Picture),
    Note(usize),
    Anchor(String),
    Break,
}
struct List {
    id: i32,
    level: usize,
    ordered: bool,
    start: u64,
    label: String,
}
struct Paragraph {
    parts: Vec<Inline>,
    outline: Option<i32>,
    title: bool,
    style: BlockStyle,
    list: Option<List>,
}
enum Block {
    Paragraph(Paragraph),
    Equation(String),
    Table(Vec<Row>),
}
#[derive(Default)]
struct Document {
    blocks: Vec<Block>,
    headers: Vec<Block>,
    footers: Vec<Block>,
    notes: Vec<(bool, Vec<Block>)>,
}
mod convert;
mod html;
#[derive(Default, Clone, Copy, Debug)]
pub struct RtfModel;
impl RtfModel {
    /// RTF 使用单个文档页，页眉、页脚、脚注按顺序追加。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        let document = parser::read(data)?;
        raw_pages(vec![convert::Converter::new(&document).page(&document)?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 代码页切换、星号组和成对代理项不混淆原始字节及回退字符。
    #[test]
    fn encodings() {
        let data=br"{\rtf1\ansi{\fonttbl{\f0\fcharset134 Font;}}\f0\'b2\'e2{\*\discard other}\u-10179?\u-8704?}";
        let pages = RtfModel.predict(data).unwrap();
        assert_eq!(pages[0][0]["content"][0]["content"], "测😀")
    }
    /// 滞后的行头可覆写合并状态，但不能合并有内容的续格。
    #[test]
    fn late_row() {
        let data = br"{\rtf1\trowd Left\cell Right\cell\trowd\clmgf\cellx100\clmrg\cellx200\row}";
        let pages = RtfModel.predict(data).unwrap();
        assert_eq!(
            pages[0][0]["content"],
            "<table><tr><td><p>Left</p></td><td><p>Right</p></td></tr></table>"
        )
    }
    /// 受限的表层数和二进制长度错误应独立返回，不污染下一份文档。
    #[test]
    fn invalid() {
        assert!(RtfModel.predict(br"{\rtf1\itap5 hi}").is_err());
        assert!(RtfModel.predict(br"{\rtf1\bin234 xyz}").is_err());
        assert_eq!(RtfModel.predict(br"{\rtf1}").unwrap()[0].len(), 0)
    }
}
