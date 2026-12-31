//! 协议的完整和精简视图共用类型。仅在导出副本上过滤字段和规范缩进。
use crate::*;
use serde::Serialize;
use serde_json::{Map, Value};
use std::io::{self, Write};

#[derive(Debug, Clone, Copy)]
pub struct JsonOptions<'a> {
    pub skip_defaults: bool,
    pub exclude_none: bool,
    pub exclude_block_fields: &'a [&'a str],
    pub indent: Option<usize>,
}

impl Default for JsonOptions<'_> {
    /// 默认与公开的 to_json 一样，省略默认值并使用四空格缩进。
    fn default() -> Self {
        Self {
            skip_defaults: true,
            exclude_none: false,
            exclude_block_fields: &[],
            indent: Some(4),
        }
    }
}
impl JsonOptions<'_> {
    pub const FULL: Self = Self {
        skip_defaults: false,
        exclude_none: false,
        exclude_block_fields: &[],
        indent: None,
    };
}

/// 对带类型的块及行内节点递归过滤，保留原始分析字段和应用扩展。
fn filter(value: &mut Value, options: JsonOptions<'_>, typed: bool) {
    match value {
        Value::Array(items) => {
            for item in items {
                filter(item, options, typed);
            }
        }
        Value::Object(map) => {
            let block = map.contains_key("type");
            map.retain(|key, v| {
                if block && options.exclude_block_fields.contains(&key.as_str()) {
                    return false;
                }
                if typed {
                    if v.is_null() && (options.skip_defaults || options.exclude_none) {
                        return false;
                    }
                    if options.skip_defaults
                        && matches!(&**key, "styles" | "blocks")
                        && v.as_array().is_some_and(Vec::is_empty)
                    {
                        return false;
                    }
                }
                filter(v, options, typed);
                true
            });
        }
        _ => {}
    }
}

/// 只剔除属性对象中的缺省字段。自由扩展中的空数组和 null 保持原样。
fn trim_metadata(meta: &mut Value, options: JsonOptions<'_>) {
    if !(options.skip_defaults || options.exclude_none) {
        return;
    }
    if let Some(map) = meta.as_object_mut() {
        if map.get("document").is_some_and(Value::is_null) {
            map.shift_remove("document");
        }
        if let Some(props) = map.get_mut("document").and_then(Value::as_object_mut) {
            props.retain(|_, v| {
                !v.is_null() && !(options.skip_defaults && v.as_array().is_some_and(Vec::is_empty))
            });
        }
    }
}

/// 省略默认值时仍保留协议身份及扩展对象，保持旧版的字段顺序。
fn document_view<T: Serialize>(doc: &T, options: JsonOptions<'_>, typed: bool) -> Value {
    let mut result = serde_json::to_value(doc).expect("JSON document");
    let map = result.as_object_mut().expect("object");
    trim_metadata(map.get_mut("metadata").unwrap(), options);
    if (typed && (options.skip_defaults || options.exclude_none))
        || !options.exclude_block_fields.is_empty()
    {
        filter(map.get_mut("pages").unwrap(), options, typed);
    }
    if options.skip_defaults {
        for key in ["schema", "schema_version", "extensions"] {
            if key != "extensions" || map[key].as_object().is_some_and(Map::is_empty) {
                let val = map.shift_remove(key).unwrap();
                map.insert(key.to_owned(), val);
            }
        }
    }
    result
}

/// Model 和 Middle 共享的文档接口，适用于无需了解页面具体类型的消费者。
pub trait DocumentModel: Sized {
    /// 取得文档生产者、格式和源文件属性。
    fn metadata(&self) -> &DocumentMetadata;
    /// 只读访问原始扩展，扩展不参与块字段过滤。
    fn extensions(&self) -> &Extensions;
    /// 从完整 JSON 对象读取并校验版本。
    fn from_dict(value: Value) -> Result<Self>;
    /// 从 UTF-8 字节或字符串读取。
    fn from_json(value: impl AsRef<[u8]>) -> Result<Self>;
    /// 按指定选项投影文档，不改变输入。
    fn to_dict(&self, options: JsonOptions<'_>) -> Value;
    /// 以指定缩进和筛选选项生成 UTF-8 文本。
    fn to_json(&self, options: JsonOptions<'_>) -> Result<String>;
}

macro_rules! document_api {
    ($ty:ty,$typed:expr) => {
        impl DocumentModel for $ty {
            /// 只读访问来源。
            fn metadata(&self) -> &DocumentMetadata {
                &self.metadata
            }
            /// 只读访问扩展。
            fn extensions(&self) -> &Extensions {
                &self.extensions
            }
            /// 复用具体类型的协议校验。
            fn from_dict(value: Value) -> Result<Self> {
                Self::from_dict(value)
            }
            /// 复用具体类型的 UTF-8 解码。
            fn from_json(value: impl AsRef<[u8]>) -> Result<Self> {
                Self::from_json(value)
            }
            /// 严格区分原始块和语义块的缺省字段处理。
            fn to_dict(&self, options: JsonOptions<'_>) -> Value {
                self.to_dict(options)
            }
            /// 输出文档 JSON 文本。
            fn to_json(&self, options: JsonOptions<'_>) -> Result<String> {
                self.to_json(options)
            }
        }
        impl $ty {
            /// 先检查顶层协议身份，防止无版本对象被当作当前文档。
            pub fn from_dict(value: Value) -> Result<Self> {
                if value.get("schema").and_then(Value::as_str) != Some(Self::SCHEMA)
                    || value.get("schema_version").and_then(Value::as_str) != Some(Self::VERSION)
                {
                    return Err(invalid(format!(
                        "Expected {} schema version {}; reparse the source document",
                        Self::SCHEMA,
                        Self::VERSION
                    )));
                }
                Ok(serde_json::from_value(value)?)
            }
            /// 从 UTF-8 字符串或字节解码，不访问外部素材。
            pub fn from_json(value: impl AsRef<[u8]>) -> Result<Self> {
                Self::from_dict(serde_json::from_slice(value.as_ref())?)
            }
            /// 获取独立的 JSON 对象，过滤操作不会修改文档。
            pub fn to_dict(&self, options: JsonOptions<'_>) -> Value {
                document_view(self, options, $typed)
            }
            /// 序列化为与参照相同的非 ASCII 转义策略和字段缩进。
            pub fn to_json(&self, options: JsonOptions<'_>) -> Result<String> {
                json_string(&self.to_dict(options), options.indent)
            }
        }
    };
}
document_api!(ModelJson, false);
document_api!(MiddleJson, true);

macro_rules! node_api {
    ($ty:ty) => {
        impl $ty {
            /// 导出独立节点，保持容器递归过滤规则。
            pub fn to_dict(&self, options: JsonOptions<'_>) -> Value {
                let mut value = serde_json::to_value(self).expect("JSON node");
                filter(&mut value, options, true);
                value
            }
            /// 按给定配置导出节点的 JSON 文本。
            pub fn to_json(&self, options: JsonOptions<'_>) -> Result<String> {
                json_string(&self.to_dict(options), options.indent)
            }
        }
    };
}
node_api!(Block);
node_api!(PageInfo);
node_api!(InlineSpan);

impl DocumentMetadata {
    /// 独立导出元数据，将文档属性中的可选字段按当前策略过滤。
    pub fn to_dict(&self, options: JsonOptions<'_>) -> Value {
        let mut value = serde_json::to_value(self).expect("metadata");
        trim_metadata(&mut value, options);
        value
    }
}
/// 与共享 JSON 读取入口保持同一校验规则。
pub fn load_model(value: Value) -> Result<ModelJson> {
    ModelJson::from_dict(value)
}
/// 读取语义协议，不重新构造分析文档。
pub fn load_middle(value: Value) -> Result<MiddleJson> {
    MiddleJson::from_dict(value)
}

struct WireFormatter {
    compact: bool,
    indent: Option<Vec<u8>>,
    depth: usize,
    occupied: bool,
}
impl WireFormatter {
    /// 为非空集合的下一项或结束符换行并写入缩进。
    fn line<W: Write + ?Sized>(&self, w: &mut W) -> io::Result<()> {
        if let Some(unit) = &self.indent {
            w.write_all(b"\n")?;
            for _ in 0..self.depth {
                w.write_all(unit)?;
            }
        }
        Ok(())
    }
    /// 统一处理数组与对象的首项和逗号间隔。
    fn next<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if !first {
            w.write_all(if !self.compact && self.indent.is_none() {
                b", "
            } else {
                b","
            })?;
        }
        self.occupied = true;
        self.line(w)
    }
    /// 进入新容器，空数组和空对象各自只占一行。
    fn open<W: Write + ?Sized>(&mut self, w: &mut W, token: u8) -> io::Result<()> {
        self.depth += 1;
        self.occupied = false;
        w.write_all(&[token])
    }
    /// 写出当前结束符，并将上一层标记为非空。
    fn close<W: Write + ?Sized>(&mut self, w: &mut W, token: u8) -> io::Result<()> {
        self.depth -= 1;
        if self.occupied {
            self.line(w)?;
        }
        self.occupied = true;
        w.write_all(&[token])
    }
}

impl serde_json::ser::Formatter for WireFormatter {
    /// 按最短表示写浮点，科学计数法指数显式保留正负号和至少两位数字。
    fn write_f64<W: Write + ?Sized>(&mut self, w: &mut W, value: f64) -> io::Result<()> {
        let text = format!("{value:?}");
        if let Some((n, e)) = text.split_once('e') {
            write!(w, "{n}e{:+03}", e.parse::<i32>().expect("float exponent"))
        } else {
            w.write_all(text.as_bytes())
        }
    }
    /// 开始数组。
    fn begin_array<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.open(w, b'[')
    }
    /// 结束数组。
    fn end_array<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.close(w, b']')
    }
    /// 开始对象。
    fn begin_object<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.open(w, b'{')
    }
    /// 结束对象。
    fn end_object<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.close(w, b'}')
    }
    /// 写数组下一项的分隔符。
    fn begin_array_value<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.next(w, first)
    }
    /// 写对象下一项的分隔符。
    fn begin_object_key<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.next(w, first)
    }
    /// 键值间保留一个空格。
    fn begin_object_value<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(if self.compact { b":" } else { b": " })
    }
}

/// 统一 JSON 编码器，同时用于结果包、结构化内容和单独导出。
pub fn json_bytes<T: Serialize + ?Sized>(value: &T, indent: Option<usize>) -> Result<Vec<u8>> {
    encode_json(value, indent, false)
}
/// 共享数字编码，紧凑模式取消键值及元素间的分隔空格。
fn encode_json<T: Serialize + ?Sized>(
    value: &T,
    indent: Option<usize>,
    compact: bool,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let fmt = WireFormatter {
        compact,
        indent: indent.map(|n| vec![b' '; n]),
        depth: 0,
        occupied: false,
    };
    value.serialize(&mut serde_json::Serializer::with_formatter(&mut bytes, fmt))?;
    Ok(bytes)
}
/// 返回 UTF-8 JSON 文本，末尾不添加换行。
pub fn json_string<T: Serialize + ?Sized>(value: &T, indent: Option<usize>) -> Result<String> {
    Ok(String::from_utf8(json_bytes(value, indent)?).expect("UTF-8 JSON"))
}

/// 为 HTML 属性和内嵌协议生成无分隔空白的 JSON。
pub fn compact_json<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    Ok(String::from_utf8(encode_json(value, None, true)?).expect("UTF-8 JSON"))
}
