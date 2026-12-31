//! 只提取文字样式与可见性。相同选择器按属性聚合，避免重复遍历全部 CSS。
use super::{MarkupNode, name};
use docvortex_schema::InlineStyle;
use regex::Regex;
use std::{collections::HashMap, sync::LazyLock};

const STYLES: [InlineStyle; 6] = [
    InlineStyle::Bold,
    InlineStyle::Italic,
    InlineStyle::Underline,
    InlineStyle::Strikethrough,
    InlineStyle::Superscript,
    InlineStyle::Subscript,
];
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextStyle(pub [bool; 6]);
impl TextStyle {
    /// 依行内协议返回当前实际生效的样式。
    pub fn names(self) -> Vec<InlineStyle> {
        STYLES
            .into_iter()
            .zip(self.0)
            .filter_map(|(name, on)| on.then_some(name))
            .collect()
    }
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub text: TextStyle,
    pub subtree_hidden: bool,
    pub visibility_hidden: bool,
}
impl Style {
    /// 整棵子树隐藏时不可恢复，普通 visibility 可以由后代覆盖。
    pub fn hidden(self) -> bool {
        self.subtree_hidden || self.visibility_hidden
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Declaration {
    important: bool,
    specificity: u16,
    order: usize,
    value: bool,
}
#[derive(Default, Debug, Clone)]
struct Cascade([Option<Declaration>; 9]);
impl Cascade {
    /// 按重要性、特异性、源码顺序选择每个属性的获胜声明。
    fn merge(&mut self, other: &Self) {
        for (slot, new) in self.0.iter_mut().zip(other.0) {
            if new > *slot {
                *slot = new;
            }
        }
    }
    /// 与固定版相同的九个状态，包括显式关闭继承效果。
    fn declarations(source: &str, specificity: u16, order: usize) -> Self {
        static IMPORTANT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)!\s*important\s*$").unwrap());
        let mut result = Self::default();
        for item in source.split(';') {
            let Some((property, raw)) = item.split_once(':') else {
                continue;
            };
            let suffix = IMPORTANT.find(raw);
            let value = raw[..suffix.map_or(raw.len(), |m| m.start())]
                .trim()
                .to_ascii_lowercase();
            let important = suffix.is_some();
            let mut set = |i: usize, value: bool| {
                if result.0[i].is_none_or(|prev| important || !prev.important) {
                    result.0[i] = Some(Declaration {
                        important,
                        specificity,
                        order,
                        value,
                    });
                }
            };
            match property.trim().to_ascii_lowercase().as_str() {
                "font-weight" => match value.as_str() {
                    "bold" | "bolder" => set(0, true),
                    "normal" | "lighter" => set(0, false),
                    _ if value.len() <= 4 && value.bytes().all(|c| c.is_ascii_digit()) => {
                        if let Ok(n @ 1..=1000) = value.parse::<u16>() {
                            set(0, n >= 600)
                        }
                    }
                    _ => (),
                },
                "font-style" => set(1, matches!(value.as_str(), "italic" | "oblique")),
                "text-decoration" | "text-decoration-line" => {
                    set(2, value.contains("underline"));
                    set(3, value.contains("line-through"))
                }
                "vertical-align" => {
                    set(4, matches!(value.as_str(), "super" | "text-top"));
                    set(5, matches!(value.as_str(), "sub" | "text-bottom"))
                }
                "display" => set(6, value == "none"),
                "visibility" => match value.as_str() {
                    "hidden" | "collapse" => set(7, true),
                    "visible" | "initial" => set(7, false),
                    _ => (),
                },
                "opacity" => {
                    if let Ok(n) = value.parse::<f64>() {
                        set(8, n <= 0.)
                    }
                }
                _ => (),
            }
        }
        result
    }
}
#[derive(Default, Clone, Debug)]
pub struct Stylesheet {
    tags: HashMap<String, Cascade>,
    classes: HashMap<String, Cascade>,
    both: HashMap<String, HashMap<String, Cascade>>,
    order: usize,
}
impl Stylesheet {
    /// 识别纯标签、类和单个标签加类，忽略协议范围外的选择器。
    pub fn add(&mut self, source: &str) {
        static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/").unwrap());
        for chunk in COMMENT.replace_all(source, "").split('}') {
            let Some((keys, body)) = chunk.split_once('{') else {
                continue;
            };
            let mut fields = Cascade::declarations(body, 1, 0);
            if fields.0.iter().all(Option::is_none) {
                continue;
            }
            for selector in keys.split(',').map(str::trim) {
                if selector.is_empty() || selector.contains([' ', '>', '+', '~', ':', '[', '#']) {
                    continue;
                }
                let (slot, spec) = if let Some((tag, class)) = selector.split_once('.') {
                    if class.is_empty() || class.contains('.') {
                        continue;
                    }
                    if tag.is_empty() {
                        (self.classes.entry(class.to_owned()).or_default(), 10)
                    } else {
                        (
                            self.both
                                .entry(tag.to_lowercase())
                                .or_default()
                                .entry(class.to_owned())
                                .or_default(),
                            11,
                        )
                    }
                } else {
                    (self.tags.entry(selector.to_lowercase()).or_default(), 1)
                };
                for v in fields.0.iter_mut().flatten() {
                    v.specificity = spec;
                    v.order = self.order
                }
                slot.merge(&fields);
                self.order += 1
            }
        }
    }
    /// 先继承父级文本和 visibility，再叠加标签、样式表及行内声明。
    pub fn resolve(&self, n: &MarkupNode, base: Style) -> Style {
        let tag = name(n);
        let mut text = base.text;
        let semantic = match tag {
            "strong" | "b" => Some(0),
            "cite" | "dfn" | "em" | "i" | "var" => Some(1),
            "del" | "s" | "strike" => Some(3),
            "sup" => Some(4),
            "sub" => Some(5),
            _ => None,
        };
        if let Some(index) = semantic {
            text.0[index] = true
        }
        let mut cascade = self.tags.get(tag).cloned().unwrap_or_default();
        if let Some(classes) = n.attr("class") {
            let both = self.both.get(tag);
            for c in classes.split_whitespace() {
                if let Some(m) = self.classes.get(c) {
                    cascade.merge(m)
                }
                if let Some(m) = both.and_then(|map| map.get(c)) {
                    cascade.merge(m)
                }
            }
        }
        if let Some(inline) = n.attr("style") {
            cascade.merge(&Cascade::declarations(inline, 1000, self.order))
        }
        for (value, decl) in text.0.iter_mut().zip(cascade.0) {
            if let Some(d) = decl {
                *value = d.value
            }
        }
        let enabled = |i: usize| cascade.0[i].is_some_and(|d| d.value);
        Style {
            text,
            subtree_hidden: n.attr("hidden").is_some()
                || n.attr("aria-hidden")
                    .is_some_and(|v| v.eq_ignore_ascii_case("true"))
                || enabled(6)
                || enabled(8),
            visibility_hidden: cascade.0[7].map_or(base.visibility_hidden, |v| v.value),
        }
    }
}
