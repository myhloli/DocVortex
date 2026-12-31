//! 共用 XML 输出工具，只将受信任的静态元素名和已验证的数学子树作为标记。
use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use docvortex_common::unicode::is_space;
use docvortex_schema::{Result, invalid};
use std::{
    borrow::Cow,
    fmt::Write as _,
    io::{Cursor, Write},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

/// 用可见替代符保留非法控制字符的位置。
pub(crate) fn normalize(value: &str) -> Cow<'_, str> {
    let bad = |c: char| {
        (c.is_ascii_control() && !matches!(c, '\n' | '\r' | '\t'))
            || matches!(c, '\u{fffe}' | '\u{ffff}')
    };
    if value.contains(bad) {
        Cow::Owned(value.replace(bad, "�"))
    } else {
        Cow::Borrowed(value)
    }
}
/// 文本和属性分开转义，防止引号、换行或实体破坏 XML。
pub(crate) fn escape(input: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for c in normalize(input).chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' if attribute => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\t' if attribute => out.push_str("&#9;"),
            _ => out.push(c),
        }
    }
    out
}
#[derive(Default)]
pub(crate) struct Element {
    pub(crate) name: String,
    attrs: String,
    inner: String,
    has_child: bool,
}
impl Element {
    /// 只允许调用方传入静态名称或经过允许列表的标签名。
    pub(crate) fn new(tag: &str) -> Self {
        Self {
            name: tag.into(),
            ..Default::default()
        }
    }
    /// 在正文前后均可增补非重复属性。
    pub(crate) fn set(&mut self, key: &str, value: impl AsRef<str>) {
        write!(self.attrs, r#" {key}="{}""#, escape(value.as_ref(), true)).unwrap()
    }
    /// 通过链式调用为新元素提供属性。
    pub(crate) fn attr(mut self, key: &str, value: impl AsRef<str>) -> Self {
        self.set(key, value);
        self
    }
    /// 添加普通文本，保留原始空白。
    pub(crate) fn text(&mut self, value: &str) {
        self.inner.push_str(&escape(value, false))
    }
    /// 添加已序列化的可信子树，调用点必须验证其来源。
    pub(crate) fn raw(&mut self, xml: &str) {
        self.inner.push_str(xml);
        self.has_child = true
    }
    /// 在当前节点内追加子项，透明父级直接传递内文和可见性。
    pub(crate) fn push(&mut self, child: Self) {
        if child.name.is_empty() {
            self.has_child |= child.has_child;
            self.inner.push_str(&child.inner)
        } else {
            self.has_child = true;
            child.write(&mut self.inner)
        }
    }
    /// 保留有子元素或至少一个非空白字符的块。
    pub(crate) fn visible(&self) -> bool {
        self.has_child || !self.inner.trim_matches(is_space).is_empty()
    }
    /// 输出 XML 片段，空节点使用自闭合写法。
    fn write(self, out: &mut String) {
        if self.name.is_empty() {
            out.push_str(&self.inner);
            return;
        }
        out.push('<');
        out.push_str(&self.name);
        out.push_str(&self.attrs);
        if self.inner.is_empty() {
            out.push_str("/>")
        } else {
            out.push('>');
            out.push_str(&self.inner);
            out.push_str("</");
            out.push_str(&self.name);
            out.push('>')
        }
    }
    /// 消费根节点，转为无声明的 XML。
    pub(crate) fn finish(self) -> String {
        let mut s =
            String::with_capacity(self.inner.len() + self.attrs.len() + 2 * self.name.len() + 5);
        self.write(&mut s);
        s
    }
}
/// 供 OCF 与 OOXML 写入器共用。调用方控制文件名、顺序、压缩标记和时间。
pub(crate) struct Archive {
    zip: ZipWriter<Cursor<Vec<u8>>>,
    modified: zip::DateTime,
}
impl Archive {
    /// 将 UTC 时间映射到 DOS 时间，单独处理跨年限后不存在的闰日。
    pub(crate) fn new(stamp: DateTime<Utc>) -> Self {
        let year = stamp.year().clamp(1980, 2107);
        let month = stamp.month();
        let day = if NaiveDate::from_ymd_opt(year, month, stamp.day()).is_some() {
            stamp.day()
        } else {
            28
        };
        let modified = zip::DateTime::from_date_and_time(
            year as u16,
            month as u8,
            day as u8,
            stamp.hour() as u8,
            stamp.minute() as u8,
            (stamp.second() / 2 * 2) as u8,
        )
        .unwrap();
        Self {
            zip: ZipWriter::new(Cursor::new(Vec::new())),
            modified,
        }
    }
    /// 按指定压缩方式写入单个普通文件，无注释和扩展字段。
    pub(crate) fn add(&mut self, name: &str, bytes: impl AsRef<[u8]>, stored: bool) -> Result<()> {
        let options = SimpleFileOptions::default()
            .compression_method(if stored {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            })
            .last_modified_time(self.modified)
            .unix_permissions(0o644);
        self.zip
            .start_file(name, options)
            .map_err(|e| invalid(e.to_string()))?;
        self.zip.write_all(bytes.as_ref())?;
        Ok(())
    }
    /// 完成中央目录后再向宿主返回字节。
    pub(crate) fn finish(self) -> Result<Vec<u8>> {
        Ok(self
            .zip
            .finish()
            .map_err(|e| invalid(e.to_string()))?
            .into_inner())
    }
}
