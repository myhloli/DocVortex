//! OpenDocument。仅访问文档包内的 XML 和图像，完整命名空间参与匹配。
use crate::{
    DocumentError, DocumentProperties, FileSuffix, Package, PageCountKind, RawPages, Result,
    raw_pages,
    rich::{self, Segment},
};
use docvortex_common::{assets::escape_html, content::spans::*};
use docvortex_formats::limit;
use docvortex_schema::{FormatException as Exception, InlineStyle as S};
use indexmap::IndexMap;
use regex::Regex;
use roxmltree::{Document, Node};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock},
};
mod package;
use package::{Archive, malformed, over, with_document};
mod styles;
use styles::{Level, Style, Styles};
mod metadata;
pub use metadata::read_odf_properties;
const CHART: &str = "urn:oasis:names:tc:opendocument:xmlns:chart:1.0";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const DRAW: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const FO: &str = "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0";
const MANIFEST: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
const MATH: &str = "http://www.w3.org/1998/Math/MathML";
const META: &str = "urn:oasis:names:tc:opendocument:xmlns:meta:1.0";
const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const PRESENT: &str = "urn:oasis:names:tc:opendocument:xmlns:presentation:1.0";
const STYLE: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
const SVG: &str = "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0";
const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
const XLINK: &str = "http://www.w3.org/1999/xlink";
const XML: &str = "http://www.w3.org/XML/1998/namespace";
trait Element<'a>: Sized {
    /// 用 URI 与局部名比较，排除同名扩展元素。
    fn tag(self) -> (&'a str, &'a str);
    /// 缺失属性返回空字符串，显式空值需使用原始 attribute 接口。
    fn attr(self, ns: &str, key: &str) -> &'a str;
    /// 找到首个匹配的直接子元素。
    fn child(self, ns: &str, key: &str) -> Option<Self>;
    /// 只搜索子孙元素，不含自身。
    fn find(self, ns: &str, key: &str) -> Option<Self>;
    /// 读取元素内全部文本，保留子节点之后的尾随文本。
    fn value(self) -> String;
}
impl<'a, 'i: 'a> Element<'a> for Node<'a, 'i> {
    /// 非元素没有名称。
    fn tag(self) -> (&'a str, &'a str) {
        let tag = self.tag_name();
        (tag.namespace().unwrap_or_default(), tag.name())
    }
    /// 属性的前缀允许由文档自由选择。
    fn attr(self, ns: &str, key: &str) -> &'a str {
        self.attribute((ns, key)).unwrap_or_default()
    }
    /// 仅取指定的直接孩子。
    fn child(self, ns: &str, key: &str) -> Option<Self> {
        self.children().find(|n| n.has_tag_name((ns, key)))
    }
    /// 按文档顺序查找第一个匹配的后代。
    fn find(self, ns: &str, key: &str) -> Option<Self> {
        self.descendants()
            .skip(1)
            .find(|n| n.has_tag_name((ns, key)))
    }
    /// XML 的文本投影不包含注释和处理指令。
    fn value(self) -> String {
        self.descendants()
            .filter(|n| n.is_text())
            .filter_map(|n| n.text())
            .collect()
    }
}
mod table;
use table::Grid;
#[derive(Default)]
struct Budget {
    slots: usize,
    copies: usize,
    text: usize,
}
struct Parser<'p, 'd, 'a, 'i> {
    pkg: &'p mut Archive<'d>,
    styles: &'p Styles<'a, 'i>,
    base: String,
    notes: Vec<String>,
    counters: HashMap<(String, usize), usize>,
    ids: HashMap<String, usize>,
    collect: bool,
    visuals: Vec<Value>,
    anchors: HashSet<String>,
    budget: &'p mut Budget,
    objects: HashSet<String>,
}
mod inline;
use inline::{Atom, Flow, anchor, flatten};
mod cells;
mod flow;
mod frames;
mod pages;
#[derive(Default, Clone, Copy, Debug)]
pub struct OdtModel;
impl OdtModel {
    /// 验证 ODT 主文档类型，再按可见的原始内容生成页面。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        pages::predict(data, FileSuffix::Odt)
    }
}
#[derive(Default, Clone, Copy, Debug)]
pub struct OdsModel;
impl OdsModel {
    /// 验证 ODS 主文档类型，再按可见的原始内容生成页面。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        pages::predict(data, FileSuffix::Ods)
    }
}
#[derive(Default, Clone, Copy, Debug)]
pub struct OdpModel;
impl OdpModel {
    /// 验证 ODP 主文档类型，再按可见的原始内容生成页面。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        pages::predict(data, FileSuffix::Odp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::package;
    /// 以自定义前缀封装主文档，让命名空间而非前缀决定元素身份。
    fn data(local: &str, story: &str) -> Vec<u8> {
        let xml = format!(
            r#"<o:document-content xmlns:o="{OFFICE}" xmlns:t="{TEXT}" xmlns:d="{DRAW}" xmlns:p="{PRESENT}" xmlns:s="{TABLE}" xmlns:x="{XLINK}"><o:body><o:{local}>{story}</o:{local}></o:body></o:document-content>"#
        );
        package(&[("content.xml", &xml)])
    }
    #[test]
    /// FTP 保留文字，带片段的文档内链接只在标题锚点存在时保留。
    fn document_links() {
        let raw = data(
            "text",
            r##"<t:h t:outline-level="1"><t:bookmark t:name="a"/>标题</t:h><t:p><t:a x:href="ftp://example.org">ftp</t:a><t:a x:href="#a">跳转</t:a></t:p>"##,
        );
        let pages = OdtModel.predict(&raw).unwrap();
        let spans = &pages[0][1]["content"];
        assert_eq!(spans[0]["type"], "text");
        assert_eq!(spans[0]["content"], "ftp");
        assert_eq!(spans[1]["url"], "#a");
        assert!(OdsModel.predict(&raw).is_err());
    }
    #[test]
    /// 空的可见工作表保留页位置，隐藏表不影响表名前缀。
    fn visible_sheets() {
        let raw = data(
            "spreadsheet",
            r#"<s:table/><s:table s:display="false"/><s:table s:name="sheet"><s:table-row><s:table-cell o:value-type="percentage" o:value="0.125"/></s:table-row></s:table>"#,
        );
        let pages = OdsModel.predict(&raw).unwrap();
        assert_eq!(pages.len(), 2);
        assert!(pages[0].is_empty());
        assert_eq!(pages[1][0]["content"][0]["content"], "12.5%");
    }
    #[test]
    /// 首张隐藏幻灯片不占文档标题，备注单列为页脚注。
    fn speaker_notes() {
        let raw = data(
            "presentation",
            r#"<d:page p:visibility="hidden"/><d:page><d:frame p:class="title"><d:text-box><t:p>A</t:p></d:text-box></d:frame><p:notes><d:frame><d:text-box><t:p>B</t:p></d:text-box></d:frame></p:notes></d:page>"#,
        );
        let pages = OdpModel.predict(&raw).unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0][0]["type"], "doc_title");
        assert_eq!(pages[0][1]["type"], "page_footnote");
    }
    #[test]
    /// DTD、越界部件、绝对地址及超长重复值在外部读取或网格展开前拒绝。
    fn package_limits() {
        let bad = package(&[("content.xml", "<!DOCTYPE body><body/>")]);
        assert!(
            OdtModel
                .predict(&bad)
                .unwrap_err()
                .to_string()
                .contains("DTD")
        );
        for link in ["%2E%2e/secret", "https://host/name", "/etc/xyz"] {
            assert_eq!(package::resolve(link, "content.xml", false), None);
        }
        let raw = data(
            "spreadsheet",
            r#"<s:table><s:table-row s:number-rows-repeated="9999999999999999999999999999999999999"/></s:table>"#,
        );
        assert!(
            OdsModel
                .predict(&raw)
                .unwrap_err()
                .to_string()
                .contains("max_grid_slots")
        );
    }
}
