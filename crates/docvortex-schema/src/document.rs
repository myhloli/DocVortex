//! Model 2.0 和 Middle 2.1 的公共封装。原始页保留未解释的来源字段。
use crate::*;
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::{Map, Value};
use std::collections::HashSet;

wire_enum!(FileSuffix{
    Pdf=>"pdf",Doc=>"doc",Docx=>"docx",Ppt=>"ppt",Pptx=>"pptx",Xls=>"xls",Xlsx=>"xlsx",Rtf=>"rtf",
    Csv=>"csv",Tsv=>"tsv",Epub=>"epub",Html=>"html",Mhtml=>"mhtml",Ofd=>"ofd",Odt=>"odt",Ods=>"ods",
    Odp=>"odp",Tex=>"tex",Pages=>"pages",Numbers=>"numbers",Key=>"key"
});
pub const FILE_SUFFIXES: &[FileSuffix] = FileSuffix::ALL;
wire_enum!(PageCountKind{Physical=>"physical",Declared=>"declared",Slide=>"slide",Sheet=>"sheet",Spine=>"spine",Logical=>"logical"});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Producer {
    #[serde(deserialize_with = "inline::nonempty")]
    pub name: String,
    #[serde(deserialize_with = "inline::nonempty")]
    pub version: String,
}
impl Default for Producer {
    /// 只在创建新结果时使用本实现的实际版本。
    fn default() -> Self {
        Self {
            name: "docvortex".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DocumentProperties {
    pub title: Option<String>,
    #[serde(deserialize_with = "string_list")]
    pub authors: Vec<String>,
    pub subject: Option<String>,
    #[serde(deserialize_with = "string_list")]
    pub keywords: Vec<String>,
    pub description: Option<String>,
    #[serde(deserialize_with = "string_list")]
    pub languages: Vec<String>,
    #[serde(deserialize_with = "string_list")]
    pub identifiers: Vec<String>,
    pub publisher: Option<String>,
    pub created_at: Option<String>,
    pub modified_at: Option<String>,
    pub creator_application: Option<String>,
    pub producer_application: Option<String>,
    pub page_count: Option<usize>,
    pub page_count_kind: Option<PageCountKind>,
}

/// 按首次出现的顺序保留非空值，只裁剪两端空白，不猜测分隔符。
pub fn distinct_strings(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .filter_map(|v| {
            let s = v.trim();
            (!s.is_empty() && seen.insert(s.to_owned())).then(|| s.to_owned())
        })
        .collect()
}
/// 在属性解码时复用同一套规范化逻辑。
fn string_list<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<String>, D::Error> {
    Ok(distinct_strings(Vec::<String>::deserialize(d)?))
}
impl DocumentProperties {
    /// 对 Rust 构造的列表字段执行与协议解码相同的稳定去重。
    pub fn normalize(&mut self) {
        for list in [
            &mut self.authors,
            &mut self.keywords,
            &mut self.languages,
            &mut self.identifiers,
        ] {
            *list = distinct_strings(std::mem::take(list));
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentMetadata {
    pub file_suffix: FileSuffix,
    pub producer: Producer,
    pub document: Option<DocumentProperties>,
}
impl DocumentMetadata {
    /// 生成包含当前生产者和可选源文档属性的元数据。
    pub fn new(file_suffix: FileSuffix, mut document: Option<DocumentProperties>) -> Self {
        if let Some(properties) = &mut document {
            properties.normalize();
        }
        Self {
            file_suffix,
            producer: Producer::default(),
            document,
        }
    }
    /// 验证运行时构建的生产者身份。
    pub fn validate(&self) -> Result<()> {
        if self.producer.name.is_empty() || self.producer.version.is_empty() {
            return Err(invalid("Producer name and version must not be empty"));
        }
        Ok(())
    }
}
pub type RawBlock = Map<String, Value>;
pub type Extensions = Map<String, Value>;
pub const LAYOUT_EXTENSION: &str = "docvortex_layout";

/// 将有效正页尺寸按半点进位，整数不经过浮点转换。
pub fn round_layout_dimension(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return (n > 0).then_some(n);
    }
    let v = value.as_f64()?;
    if !v.is_finite() || v <= 0. || v >= u64::MAX as f64 {
        return None;
    }
    Some(v.trunc() as u64 + u64::from(v.fract() >= 0.5))
}
/// 只规范 v1 扩展中成对的有效页尺寸，保留无法识别的内容供调用方诊断。
pub fn normalize_layout_dimensions(extensions: &mut Extensions) {
    let Some(layout) = extensions.get_mut(LAYOUT_EXTENSION) else {
        return;
    };
    if layout.get("version").and_then(Value::as_u64) != Some(1) {
        return;
    }
    let Some(pages) = layout.get_mut("pages").and_then(Value::as_array_mut) else {
        return;
    };
    pages.retain_mut(|page| {
        if let Some(obj) = page.as_object_mut()
            && let (Some(w), Some(h)) = (
                obj.get("width_pt").and_then(round_layout_dimension),
                obj.get("height_pt").and_then(round_layout_dimension),
            )
        {
            if w == 0 || h == 0 {
                return false;
            }
            obj.insert("width_pt".into(), w.into());
            obj.insert("height_pt".into(), h.into());
        }
        true
    });
}

/// 区分 PDF 列表的扁平行内节点和已成树的列表子块。
pub fn looks_like_raw_inline_span_list(content: &[Value]) -> bool {
    !content.is_empty()
        && content
            .iter()
            .all(|item| match item.get("type").and_then(Value::as_str) {
                Some("text" | "code_inline" | "equation_inline") => {
                    item.get("content").is_some_and(Value::is_string)
                }
                Some("hyperlink") => {
                    item.get("content").is_some_and(Value::is_array)
                        && item.get("url").is_some_and(Value::is_string)
                }
                _ => false,
            })
}

/// 原始分析阶段只验证已定义的自然语言载荷，保留未声明的原始扩展字段及分段。
fn validate_raw_inline(block: &RawBlock, location: &str) -> Result<()> {
    let Some(name) = block.get("type").and_then(Value::as_str) else {
        return Ok(());
    };
    let content = block.get("content").and_then(Value::as_array);
    let inline = matches!(
        name,
        RAW_ALGORITHM | RAW_CAPTION | RAW_FOOTNOTE | RAW_PHONETIC
    ) || name
        .parse::<BlockType>()
        .is_ok_and(|k| k.is_inline() && k != BlockType::AlgorithmBody);
    let items = match (inline, content) {
        (true, None) => {
            return Err(invalid(format!(
                "ModelJson inline content must be a span list: {location}, type={name}"
            )));
        }
        (true, Some(items)) => items,
        (false, Some(items)) if matches!(name, "list" | "index") => {
            if !looks_like_raw_inline_span_list(items) {
                for (i, child) in items.iter().enumerate() {
                    if let Some(child) = child.as_object() {
                        validate_raw_inline(child, &format!("{location}.content[{i}]"))?;
                    }
                }
                return Ok(());
            }
            items
        }
        _ => return Ok(()),
    };
    for item in items {
        InlineSpan::deserialize(item).map_err(|e| {
            invalid(format!(
                "Invalid ModelJson inline spans: {location}, type={name}: {e}"
            ))
        })?;
    }
    Ok(())
}

/// 先报重复再报逆序，保持与原始类型的检查顺序一致。
fn ordered(values: &[usize], field: &str, increasing: &str) -> Result<()> {
    if values.windows(2).all(|v| v[0] < v[1]) {
        return Ok(());
    }
    if values.iter().collect::<HashSet<_>>().len() != values.len() {
        return Err(invalid(format!("{field} must be unique")));
    }
    Err(invalid(format!("{field} must {increasing}")))
}
/// 显式检查协议和版本，缺失时禁止按当前默认值猜测。
fn identity(schema: &str, version: &str, expected: &str, expected_version: &str) -> Result<()> {
    if schema != expected || version != expected_version {
        return Err(invalid(format!(
            "Expected {expected} schema version {expected_version}; reparse the source document"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelJson {
    pub metadata: DocumentMetadata,
    pub extensions: Extensions,
    schema_version: &'static str,
    schema: &'static str,
    pub pages: Vec<Vec<RawBlock>>,
    pub page_index_map: Vec<usize>,
}
impl ModelJson {
    pub const SCHEMA: &'static str = "docvortex.model";
    pub const VERSION: &'static str = "2.0";
    /// 从原始页、来源页码和可序列化扩展构建模型。
    pub fn new(
        metadata: DocumentMetadata,
        pages: Vec<Vec<RawBlock>>,
        page_index_map: Vec<usize>,
        mut extensions: Extensions,
    ) -> Result<Self> {
        normalize_layout_dimensions(&mut extensions);
        let doc = Self {
            metadata,
            pages,
            page_index_map,
            extensions,
            schema: Self::SCHEMA,
            schema_version: Self::VERSION,
        };
        doc.validate()?;
        Ok(doc)
    }
    /// 检查原始页映射、行内载荷和生产者。
    pub fn validate(&self) -> Result<()> {
        self.metadata.validate()?;
        let map = &self.page_index_map;
        if !map.is_empty() && map.len() != self.pages.len() {
            return Err(invalid(format!(
                "page_index_map length mismatch: pages={}, mapping={}",
                self.pages.len(),
                map.len()
            )));
        }
        ordered(
            map,
            "page_index_map values",
            "preserve strictly increasing order",
        )?;
        for (i, page) in self.pages.iter().enumerate() {
            for (j, block) in page.iter().enumerate() {
                validate_raw_inline(block, &format!("pages[{i}][{j}]"))?;
            }
        }
        Ok(())
    }
    /// 空映射表示完整解析，显式选择了所有页仍属于选页。
    pub fn is_full_document(&self) -> bool {
        self.page_index_map.is_empty()
    }
    /// 返回对应源文档的零基页号。
    pub fn resolved_page_indices(&self) -> Vec<usize> {
        if self.is_full_document() {
            (0..self.pages.len()).collect()
        } else {
            self.page_index_map.clone()
        }
    }
}
impl<'de> Deserialize<'de> for ModelJson {
    /// 读取文档时必须同时给出协议身份、版本和选页映射。
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            metadata: DocumentMetadata,
            #[serde(default)]
            extensions: Extensions,
            #[serde(default)]
            schema: String,
            #[serde(default)]
            schema_version: String,
            pages: Vec<Vec<RawBlock>>,
            page_index_map: Vec<i64>,
        }
        let raw = Wire::deserialize(d)?;
        identity(
            &raw.schema,
            &raw.schema_version,
            Self::SCHEMA,
            Self::VERSION,
        )
        .map_err(D::Error::custom)?;
        let map = raw
            .page_index_map
            .into_iter()
            .map(|p| {
                usize::try_from(p).map_err(|_| {
                    D::Error::custom("page_index_map values must be non-negative integers")
                })
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Self::new(raw.metadata, raw.pages, map, raw.extensions).map_err(D::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PageInfo {
    pub page_idx: usize,
    pub blocks: Vec<Block>,
}
impl PageInfo {
    /// 校验顶层块类型、索引顺序与嵌套续接标记。
    pub fn new(page_idx: usize, blocks: Vec<Block>) -> Result<Self> {
        let page = Self { page_idx, blocks };
        page.validate()?;
        Ok(page)
    }
    /// 任何层级的子块都不能自带跨块续接属性。
    pub fn validate(&self) -> Result<()> {
        let mut indices = Vec::with_capacity(self.blocks.len());
        let mut pending = vec![];
        for block in &self.blocks {
            if !PAGE_BLOCK_TYPES.contains(&block.kind) {
                return Err(invalid(format!(
                    "Invalid top-level block type: {}",
                    block.kind
                )));
            }
            block.validate()?;
            indices.push(
                block
                    .index
                    .ok_or_else(|| invalid("top-level block index is required"))?,
            );
            pending.extend(block.children());
        }
        ordered(
            &indices,
            "top-level block indices",
            "be strictly increasing",
        )?;
        while let Some(child) = pending.pop() {
            if child.continues_prev.is_some() || child.explicit_null_continuation {
                return Err(invalid("nested blocks must not contain continues_prev"));
            }
            pending.extend(child.children());
        }
        Ok(())
    }
}
impl<'de> Deserialize<'de> for PageInfo {
    /// 直接反序列化单页也执行完整页面树验证。
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            page_idx: usize,
            #[serde(default)]
            blocks: Vec<Block>,
        }
        let page = Wire::deserialize(d)?;
        Self::new(page.page_idx, page.blocks).map_err(D::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MiddleJson {
    pub metadata: DocumentMetadata,
    pub extensions: Extensions,
    schema_version: &'static str,
    schema: &'static str,
    pub pages: Vec<PageInfo>,
    pub is_full_document: bool,
}
impl MiddleJson {
    pub const SCHEMA: &'static str = "docvortex.middle";
    pub const VERSION: &'static str = "2.1";
    /// 构造规范化文档，保留真实来源页码。
    pub fn new(
        metadata: DocumentMetadata,
        pages: Vec<PageInfo>,
        is_full_document: bool,
        mut extensions: Extensions,
    ) -> Result<Self> {
        normalize_layout_dimensions(&mut extensions);
        let doc = Self {
            metadata,
            pages,
            is_full_document,
            extensions,
            schema: Self::SCHEMA,
            schema_version: Self::VERSION,
        };
        doc.validate()?;
        Ok(doc)
    }
    /// 检查文档页序以及 PDF、OFD 的固定版式边界。
    pub fn validate(&self) -> Result<()> {
        self.metadata.validate()?;
        let indices = self.pages.iter().map(|p| p.page_idx).collect::<Vec<_>>();
        ordered(&indices, "page_idx values", "be strictly increasing")?;
        let suffix = self.metadata.file_suffix;
        for page in &self.pages {
            page.validate()?;
            if matches!(suffix, FileSuffix::Pdf | FileSuffix::Ofd) {
                for block in &page.blocks {
                    let idx = block.index.expect("validated page indices");
                    let page_idx = page.page_idx;
                    if block.bbox.is_none() {
                        return Err(invalid(format!(
                            "Fixed-layout top-level block requires bbox: file_suffix={suffix}, page_idx={page_idx}, index={idx}"
                        )));
                    }
                    if let Some(body) = block.body() {
                        if body.bbox.is_none() {
                            return Err(invalid(format!(
                                "{} requires bbox: page_idx={page_idx}, index={idx}",
                                body.kind
                            )));
                        }
                        if block.bbox != block.enclosing_bbox() {
                            return Err(invalid(format!(
                                "{} bbox must equal child bounds: page_idx={page_idx}, index={idx}",
                                block.kind
                            )));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
impl<'de> Deserialize<'de> for MiddleJson {
    /// 限定 2.1 线格式，拒绝旧字段别名和未知顶层字段。
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            metadata: DocumentMetadata,
            #[serde(default)]
            extensions: Extensions,
            #[serde(default)]
            schema: String,
            #[serde(default)]
            schema_version: String,
            pages: Vec<PageInfo>,
            is_full_document: bool,
        }
        let raw = Wire::deserialize(d)?;
        identity(
            &raw.schema,
            &raw.schema_version,
            Self::SCHEMA,
            Self::VERSION,
        )
        .map_err(D::Error::custom)?;
        Self::new(
            raw.metadata,
            raw.pages,
            raw.is_full_document,
            raw.extensions,
        )
        .map_err(D::Error::custom)
    }
}
