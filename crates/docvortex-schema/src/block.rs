//! Middle 文档块的判别联合、父子约束和坐标验证。
use crate::{
    InlineSpan, Result, invalid, parse_inline_spans, validate_image_sidecar_path,
    validate_remote_image_url,
};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};
use serde_json::{Map, Value};

pub type BBox = [f64; 4];
pub type IntBBox = [i64; 4];
wire_enum!(RawBlockType {Algorithm=>"algorithm",Caption=>"caption",Footnote=>"footnote",FormulaNumber=>"formula_number",Phonetic=>"phonetic"});
pub const RAW_ALGORITHM: &str = "algorithm";
pub const RAW_CAPTION: &str = "caption";
pub const RAW_FOOTNOTE: &str = "footnote";
pub const RAW_FORMULA_NUMBER: &str = "formula_number";
pub const RAW_PHONETIC: &str = "phonetic";
pub const RAW_ONLY_BLOCK_TYPES: &[&str] = &[
    RAW_ALGORITHM,
    RAW_CAPTION,
    RAW_FOOTNOTE,
    RAW_FORMULA_NUMBER,
    RAW_PHONETIC,
];

wire_enum!(BlockType{
    Image=>"image",ImageBody=>"image_body",ImageCaption=>"image_caption",ImageFootnote=>"image_footnote",
    Table=>"table",TableBody=>"table_body",TableCaption=>"table_caption",TableFootnote=>"table_footnote",
    Chart=>"chart",ChartBody=>"chart_body",ChartCaption=>"chart_caption",ChartFootnote=>"chart_footnote",
    Code=>"code",CodeBody=>"code_body",AlgorithmBody=>"algorithm_body",CodeCaption=>"code_caption",CodeFootnote=>"code_footnote",
    Text=>"text",Equation=>"equation",List=>"list",Index=>"index",RefText=>"ref_text",Header=>"header",Footer=>"footer",
    PageNumber=>"page_number",AsideText=>"aside_text",PageFootnote=>"page_footnote",DocTitle=>"doc_title",ParagraphTitle=>"paragraph_title"
});
use BlockType::*;
pub const BLOCK_TYPES: &[BlockType] = BlockType::ALL;
pub const PAGE_BLOCK_TYPES: &[BlockType] = &[
    Image,
    Table,
    Chart,
    Text,
    Equation,
    List,
    Index,
    Code,
    RefText,
    Header,
    Footer,
    PageNumber,
    AsideText,
    PageFootnote,
    DocTitle,
    ParagraphTitle,
];
pub const PAGE_AUXILIARY_BLOCK_TYPES: &[BlockType] = &[Header, Footer, PageNumber, AsideText];
pub const MERGE_TRANSPARENT_BLOCK_TYPES: &[BlockType] =
    &[Header, Footer, PageNumber, AsideText, PageFootnote];
pub const VISUAL_RELATION_IGNORED_TYPES: &[BlockType] = MERGE_TRANSPARENT_BLOCK_TYPES;
pub const VISUAL_TYPE_MAPPING: &[(BlockType, [BlockType; 3])] = &[
    (Image, [ImageBody, ImageCaption, ImageFootnote]),
    (Table, [TableBody, TableCaption, TableFootnote]),
    (Chart, [ChartBody, ChartCaption, ChartFootnote]),
    (Code, [CodeBody, CodeCaption, CodeFootnote]),
];
pub const VISUAL_MAIN_TYPES: &[(BlockType, BlockType)] = &[
    (ImageBody, Image),
    (TableBody, Table),
    (ChartBody, Chart),
    (CodeBody, Code),
];

impl BlockType {
    /// 依次获取主体、标题和脚注类型，算法在代码容器内单独处理。
    pub fn visual_parts(self) -> Option<[Self; 3]> {
        VISUAL_TYPE_MAPPING
            .iter()
            .find_map(|(k, parts)| (*k == self).then_some(*parts))
    }
    /// 返回该视觉子块的父类型。
    pub fn visual_parent(self) -> Option<Self> {
        if self == AlgorithmBody {
            return Some(Code);
        }
        VISUAL_TYPE_MAPPING
            .iter()
            .find_map(|(k, parts)| parts.contains(&self).then_some(*k))
    }
    /// 判定是否是视觉父块。
    pub const fn is_visual(self) -> bool {
        matches!(self, Image | Table | Chart | Code)
    }
    /// 判定子块是否承载视觉主体。
    pub const fn is_body(self) -> bool {
        matches!(
            self,
            ImageBody | TableBody | ChartBody | CodeBody | AlgorithmBody
        )
    }
    /// 判断是否支持图像载荷。
    pub const fn has_payload(self) -> bool {
        matches!(self, Equation | ImageBody | TableBody | ChartBody)
    }
    /// 判断是否携带自然语言序列。
    pub const fn is_inline(self) -> bool {
        !self.is_container() && !self.has_payload() && !matches!(self, CodeBody)
    }
    /// 判定是否持有子块。
    pub const fn is_container(self) -> bool {
        self.is_visual() || matches!(self, List | Index)
    }
    /// 判定支持的跳转锚点。
    pub const fn has_anchor(self) -> bool {
        matches!(
            self,
            Text | DocTitle
                | ParagraphTitle
                | PageFootnote
                | ImageCaption
                | ImageFootnote
                | TableCaption
                | TableFootnote
                | ChartCaption
                | ChartFootnote
                | CodeCaption
                | CodeFootnote
        )
    }
    /// 判定续接字段的合法类型。
    pub const fn continuable(self) -> bool {
        matches!(self, Text | RefText | List | Table)
    }
    /// 子类型字段只出现在视觉父块和列表。
    pub const fn has_sub_type(self) -> bool {
        matches!(self, List | Image | Chart | Code)
    }
    /// 验证列表、目录和视觉父子关系。
    pub fn accepts(self, child: Self) -> bool {
        match self {
            List => matches!(child, Text | RefText | List),
            Index => matches!(child, Text | DocTitle | ParagraphTitle | Index),
            _ => child.visual_parent() == Some(self),
        }
    }
}

/// 验证归一化矩形，零宽、零高、无穷大和倒置坐标均无效。
pub fn validate_bbox(b: BBox) -> Result<BBox> {
    if b.iter().any(|v| !(0.0..=1.0).contains(v)) {
        return Err(invalid("bbox values must be finite normalized coordinates"));
    }
    if b[2] <= b[0] || b[3] <= b[1] {
        return Err(invalid("bbox must satisfy x1 > x0 and y1 > y0"));
    }
    Ok(b)
}

/// 合并有坐标的元素，空集合没有外接框。
pub fn enclosing_bbox(boxes: impl IntoIterator<Item = BBox>) -> Option<BBox> {
    boxes.into_iter().reduce(|a, b| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum BlockContent {
    Inline(Vec<InlineSpan>),
    Text(String),
    Children(Vec<Block>),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "Value")]
pub struct Block {
    pub kind: BlockType,
    pub index: Option<usize>,
    pub bbox: Option<BBox>,
    pub content: BlockContent,
    pub continues_prev: Option<bool>,
    pub anchor: Option<String>,
    pub level: Option<u8>,
    pub image_base64: Option<String>,
    pub image_path: Option<String>,
    pub image_url: Option<String>,
    pub sub_type: Option<String>,
    pub cell_merge: Option<Vec<u8>>,
    pub guess_lang: Option<String>,
    // 区分输入对象显式传入 null 与字段缺省，页面嵌套块只允许后者。
    pub(crate) explicit_null_continuation: bool,
}

impl PartialEq for Block {
    /// 对象相等只比较协议字段。显式空值的输入记录仅供嵌套校验，回读后可与缺省值相等。
    fn eq(&self, other: &Self) -> bool {
        let Self {
            kind,
            index,
            bbox,
            content,
            continues_prev,
            anchor,
            level,
            image_base64,
            image_path,
            image_url,
            sub_type,
            cell_merge,
            guess_lang,
            explicit_null_continuation: _,
        } = self;
        *kind == other.kind
            && *index == other.index
            && *bbox == other.bbox
            && *content == other.content
            && *continues_prev == other.continues_prev
            && *anchor == other.anchor
            && *level == other.level
            && *image_base64 == other.image_base64
            && *image_path == other.image_path
            && *image_url == other.image_url
            && *sub_type == other.sub_type
            && *cell_merge == other.cell_merge
            && *guess_lang == other.guess_lang
    }
}

impl Block {
    /// 以确定的判别类型和内容创建可补充索引、坐标及专有属性的块。
    pub fn new(kind: BlockType, content: BlockContent) -> Self {
        Self {
            kind,
            content,
            index: None,
            bbox: None,
            continues_prev: None,
            anchor: None,
            level: None,
            image_base64: None,
            image_path: None,
            image_url: None,
            sub_type: None,
            cell_merge: None,
            guess_lang: None,
            explicit_null_continuation: false,
        }
    }
    /// 对容器借用直接子块。
    pub fn children(&self) -> &[Block] {
        if let BlockContent::Children(v) = &self.content {
            v
        } else {
            &[]
        }
    }
    /// 可变访问容器子块，叶节点无子块。
    pub fn children_mut(&mut self) -> &mut [Block] {
        if let BlockContent::Children(v) = &mut self.content {
            v
        } else {
            &mut []
        }
    }
    /// 行内块以有序节点列表返回正文。
    pub fn spans(&self) -> &[InlineSpan] {
        if let BlockContent::Inline(v) = &self.content {
            v
        } else {
            &[]
        }
    }
    /// 读取公式、表格或代码等字符串内容。
    pub fn text(&self) -> Option<&str> {
        if let BlockContent::Text(v) = &self.content {
            Some(v)
        } else {
            None
        }
    }
    /// 视觉块按子类型寻找主体，不假设主体排在说明前。
    pub fn body(&self) -> Option<&Block> {
        self.children().iter().find(|c| c.kind.is_body())
    }
    /// 查找可修改的视觉主体。
    pub fn body_mut(&mut self) -> Option<&mut Block> {
        self.children_mut().iter_mut().find(|c| c.kind.is_body())
    }
    /// 计算同页直接子块的最小外接框。
    pub fn enclosing_bbox(&self) -> Option<BBox> {
        enclosing_bbox(self.children().iter().filter_map(|child| child.bbox))
    }
    /// 对公开块树执行只读结构检查，适用于从 Rust 类型直接构建的结果。
    pub fn validate(&self) -> Result<()> {
        self.validate_node()?;
        for span in self.spans() {
            span.validate()?;
        }
        for c in self.children() {
            c.validate()?;
        }
        Ok(())
    }
    /// 验证节点自身的属性以及直接子块关系，避免递归解码时重复遍历。
    fn validate_node(&self) -> Result<()> {
        let k = self.kind;
        if let Some(b) = self.bbox {
            validate_bbox(b)?;
        }
        if !matches!((&self.content,k),
            (BlockContent::Children(_),_) if k.is_container())
            && !matches!((&self.content,k),(BlockContent::Inline(_),_) if k.is_inline())
            && !matches!((&self.content,k),(BlockContent::Text(_),_) if k.has_payload()||k==CodeBody)
        {
            return Err(invalid(format!("Invalid {k} content")));
        }
        if (self.continues_prev.is_some() && !k.continuable())
            || (self.anchor.is_some() && !k.has_anchor())
            || (self.level.is_some() && !matches!(k, DocTitle | ParagraphTitle))
            || (self.sub_type.is_some() && !k.has_sub_type())
            || (self.cell_merge.is_some() && k != Table)
            || (self.guess_lang.is_some() && k != Code)
            || (!k.has_payload()
                && (self.image_path.is_some()
                    || self.image_url.is_some()
                    || self.image_base64.is_some()))
        {
            return Err(invalid(format!("Unexpected field for block {k}")));
        }
        if let Some(path) = &self.image_path {
            validate_image_sidecar_path(path)?;
        }
        if let Some(url) = &self.image_url {
            validate_remote_image_url(url)?;
        }
        match k {
            DocTitle if self.level != Some(1) => return Err(invalid("doc_title level must be 1")),
            ParagraphTitle if !matches!(self.level, Some(2..=6)) => {
                return Err(invalid("paragraph_title level must be between 2 and 6"));
            }
            List if !matches!(self.sub_type.as_deref(), None | Some("text" | "ref_text")) => {
                return Err(invalid("list sub_type must be text or ref_text"));
            }
            Table
                if self
                    .cell_merge
                    .as_ref()
                    .is_some_and(|v| v.iter().any(|x| *x > 1)) =>
            {
                return Err(invalid("cell_merge values must be 0 or 1"));
            }
            _ => {}
        }
        if let Some(child) = self.children().iter().find(|c| !k.accepts(c.kind)) {
            return Err(invalid(format!(
                "{} is not a valid child of {k}",
                child.kind
            )));
        }
        if k.is_visual() {
            let mut bodies = self.children().iter().filter(|c| c.kind.is_body());
            let body = bodies
                .next()
                .filter(|_| bodies.next().is_none())
                .ok_or_else(|| {
                    let expected = if k == Code {
                        "code_body/algorithm_body"
                    } else {
                        k.visual_parts().unwrap()[0].as_str()
                    };
                    invalid(format!("{k} must contain exactly one {expected}"))
                })?;
            if self.index.is_some() && body.index != self.index {
                return Err(invalid(format!("{k} body index must equal parent index")));
            }
            if k == Code {
                match self.sub_type.as_deref() {
                    Some("code") => {
                        if body.kind != CodeBody {
                            return Err(invalid("code block must contain code_body"));
                        }
                        if self.guess_lang.as_ref().is_none_or(|s| s.trim().is_empty()) {
                            return Err(invalid("code block must contain a non-empty guess_lang"));
                        }
                    }
                    Some("algorithm") => {
                        if body.kind != AlgorithmBody {
                            return Err(invalid("algorithm block must contain algorithm_body"));
                        }
                        if self.guess_lang.is_some() {
                            return Err(invalid("algorithm block must not contain guess_lang"));
                        }
                    }
                    _ => return Err(invalid("code sub_type must be code or algorithm")),
                }
            }
        }
        Ok(())
    }
}
type Fields = Map<String, Value>;

/// 消耗输入字段，便于最后检查是否还存在不受支持的字段。
fn take<T: serde::de::DeserializeOwned>(fields: &mut Fields, key: &str) -> Result<Option<T>> {
    let value = fields.swap_remove(key).unwrap_or(Value::Null);
    serde_json::from_value(value).map_err(|e| invalid(format!("{key}: {e}")))
}

impl TryFrom<Value> for Block {
    type Error = crate::DocumentError;
    /// 按块类型消费合法字段，禁止额外属性和错误内容形态。
    fn try_from(value: Value) -> Result<Self> {
        let Value::Object(mut fields) = value else {
            return Err(invalid("block must be an object"));
        };
        let k: BlockType =
            take(&mut fields, "type")?.ok_or_else(|| invalid("block type is required"))?;
        let content = fields
            .swap_remove("content")
            .ok_or_else(|| invalid("block content is required"))?;
        let content = if k.is_container() {
            let Value::Array(children) = content else {
                return Err(invalid(format!("{k} content must be a list")));
            };
            BlockContent::Children(
                children
                    .into_iter()
                    .map(Self::try_from)
                    .collect::<Result<_>>()?,
            )
        } else if k.is_inline() {
            BlockContent::Inline(parse_inline_spans(content)?)
        } else {
            BlockContent::Text(serde_json::from_value(content)?)
        };
        let mut block = Self::new(k, content);
        block.index = take(&mut fields, "index")?;
        if let Some(value) = fields.swap_remove("bbox").filter(|v| !v.is_null()) {
            let Value::Array(v) = value else {
                return Err(invalid("bbox must contain exactly four numbers"));
            };
            if v.len() != 4 {
                return Err(invalid("bbox must contain exactly four numbers"));
            }
            let mut b = [0.; 4];
            for (dst, v) in b.iter_mut().zip(v) {
                *dst = v
                    .as_f64()
                    .ok_or_else(|| invalid("bbox values must be numbers"))?;
            }
            block.bbox = Some(validate_bbox(b)?);
        }
        if k.continuable() {
            block.explicit_null_continuation = fields.get("continues_prev") == Some(&Value::Null);
            block.continues_prev = take(&mut fields, "continues_prev")?;
        }
        if k.has_anchor() {
            block.anchor = take(&mut fields, "anchor")?;
        }
        if matches!(k, DocTitle | ParagraphTitle) {
            block.level = take(&mut fields, "level")?;
        }
        if k.has_payload() {
            block.image_base64 = take(&mut fields, "image_base64")?;
            block.image_path = take::<String>(&mut fields, "image_path")?
                .as_deref()
                .map(validate_image_sidecar_path)
                .transpose()?;
            block.image_url = take::<String>(&mut fields, "image_url")?
                .as_deref()
                .map(validate_remote_image_url)
                .transpose()?
                .map(ToOwned::to_owned);
        }
        if k.has_sub_type() {
            block.sub_type = take(&mut fields, "sub_type")?;
        }
        if k == Code {
            block.guess_lang = take(&mut fields, "guess_lang")?;
        }
        if k == Table {
            block.cell_merge = take(&mut fields, "cell_merge")?;
        }
        if let Some(extra) = fields.keys().next() {
            return Err(invalid(format!("Unexpected field for {k}: {extra}")));
        }
        block.validate_node()?;
        Ok(block)
    }
}
impl Serialize for Block {
    /// 输出完整默认字段，精简模式和 Bundle 特例在文档写出入口统一处理。
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(None)?;
        let k = self.kind;
        map.serialize_entry("type", &k)?;
        map.serialize_entry("index", &self.index)?;
        map.serialize_entry("bbox", &self.bbox)?;
        if k.has_payload() {
            map.serialize_entry("image_base64", &self.image_base64)?;
            map.serialize_entry("image_path", &self.image_path)?;
            map.serialize_entry("image_url", &self.image_url)?;
        }
        map.serialize_entry("content", &self.content)?;
        if k.has_sub_type() {
            map.serialize_entry("sub_type", &self.sub_type)?;
        }
        if k.continuable() {
            map.serialize_entry("continues_prev", &self.continues_prev)?;
        }
        if k.has_anchor() {
            map.serialize_entry("anchor", &self.anchor)?;
        }
        if matches!(k, DocTitle | ParagraphTitle) {
            map.serialize_entry("level", &self.level)?;
        }
        if k == Code {
            map.serialize_entry("guess_lang", &self.guess_lang)?;
        }
        if k == Table {
            map.serialize_entry("cell_merge", &self.cell_merge)?;
        }
        map.end()
    }
}
/// 提供与原版 parse_block 等价的严格入口。
pub fn parse_block(value: Value) -> Result<Block> {
    Block::try_from(value)
}
