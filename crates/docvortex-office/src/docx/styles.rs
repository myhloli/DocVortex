//! 段落、字符和编号样式的继承。沿 basedOn 迭代查找，遇到环立即结束。
use super::*;
#[derive(Default, Clone, Copy)]
struct Flags([Option<bool>; 4]);
/// Word 的开关属性允许空元素表示开启。
pub(super) fn enabled(n: Node<'_, '_>) -> bool {
    !matches!(n.val(), Some("0" | "false" | "off" | "none"))
}
impl Flags {
    /// 缺失值在继承链上继续查找，显式关闭会截断继承。
    fn read(props: Option<Node<'_, '_>>) -> Self {
        Self(["b", "i", "u", "strike"].map(|name| props?.child(name).map(enabled)))
    }
    /// 仅使用父级已知值补全当前未知值。
    fn inherit(&mut self, other: Self) {
        for (slot, inherited) in self.0.iter_mut().zip(other.0) {
            *slot = slot.or(inherited)
        }
    }
}
#[derive(Default)]
struct Style {
    id: String,
    name: String,
    base: String,
    character: bool,
    flags: Flags,
    outline: Option<i64>,
    number: Option<NumPr>,
}
#[derive(Default, Clone, Copy)]
pub(super) struct NumPr {
    pub id: Option<i64>,
    pub level: Option<i64>,
}
/// 保留未指定层级的编号，允许稍后通过抽象编号的段落样式推断。
fn number(n: Node<'_, '_>) -> NumPr {
    NumPr {
        id: n.value("numId").and_then(|s| s.parse().ok()),
        level: n.value("ilvl").and_then(|s| s.parse().ok()),
    }
}
#[derive(Default)]
pub(super) struct Styles {
    all: HashMap<String, Style>,
    defaults: [String; 2],
}
#[derive(Default)]
pub(super) struct Paragraph {
    pub label: String,
    pub level: Option<i64>,
    pub toc: Option<i64>,
    pub style_ids: Vec<String>,
    pub num: NumPr,
    flags: Flags,
}
impl Paragraph {
    /// 标题类与普通列表互斥。
    pub fn title(&self) -> bool {
        matches!(self.label.as_str(), "Title" | "Heading")
    }
}
/// 识别原始样式编号、英文 Heading 名称，以及前置或后置的层级数字。
fn heading(style: &Style) -> Option<(String, Option<i64>)> {
    static LEVEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(\D+)(\d+)$|^(\d+)(\D+)").unwrap());
    if let Some((name, level)) = style.id.split_once(':').filter(|(_, s)| !s.contains(':')) {
        return Some((name.to_owned(), level.parse().ok()));
    }
    for s in [&style.id, &style.name] {
        if !s.to_lowercase().contains("heading") {
            continue;
        }
        if let Some(m) = LEVEL.captures(s) {
            let (word, level) = if m.get(1).is_some() {
                (&m[1], &m[2])
            } else {
                (&m[4], &m[3])
            };
            if word.trim().eq_ignore_ascii_case("heading") {
                return Some(("Heading".into(), level.parse().ok()));
            }
            return Some(("Normal".into(), None));
        }
        return Some((s.clone(), None));
    }
    None
}
impl Styles {
    /// 一次解析全书样式，忽略表格和编号样式对正文的影响。
    pub fn read(xml: &str) -> Result<Self> {
        let mut out = Self::default();
        if xml.is_empty() {
            return Ok(out);
        }
        let doc = opc::parse(xml)?;
        for n in doc
            .root_element()
            .children()
            .filter(|v| v.name() == "style")
        {
            let character = match n.attr_s("type") {
                "character" => true,
                "paragraph" | "" => false,
                _ => continue,
            };
            let id = n.attr_s("styleId").to_owned();
            if matches!(n.attr_s("default"), "1" | "true" | "on") {
                out.defaults[character as usize] = id.clone()
            }
            let props = n.child("pPr");
            let style = Style {
                id: id.clone(),
                name: n.value("name").unwrap_or_default().to_owned(),
                base: n.value("basedOn").unwrap_or_default().to_owned(),
                character,
                flags: Flags::read(n.child("rPr")),
                outline: props
                    .and_then(|v| v.value("outlineLvl"))
                    .and_then(|v| v.parse().ok()),
                number: props.and_then(|v| v.child("numPr")).map(number),
            };
            out.all.entry(id).or_insert(style);
        }
        Ok(out)
    }
    /// 由最具体的样式迭代到默认样式，缺失引用只在起点回退。
    fn chain<'a>(&'a self, id: Option<&str>, character: bool) -> impl Iterator<Item = &'a Style> {
        let mut next = id
            .and_then(|v| self.all.get(v))
            .filter(|s| s.character == character)
            .or_else(|| self.all.get(&self.defaults[character as usize]));
        let mut seen = HashSet::new();
        std::iter::from_fn(move || {
            let style = next.take()?;
            if !seen.insert(style.id.as_str()) {
                return None;
            }
            next = self.all.get(&style.base);
            Some(style)
        })
    }
    /// 段落直接属性优先，其次是样式链，目录层级只看当前样式名称。
    pub fn paragraph(&self, p: Node<'_, '_>) -> Paragraph {
        static TOC: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^(?:TOC|目录)\s*(\d+)$").unwrap());
        let prop = p.child("pPr");
        let mut outline = prop
            .and_then(|v| v.value("outlineLvl"))
            .and_then(|v| v.parse::<i64>().ok());
        let mut num = prop.and_then(|v| v.child("numPr")).map(number);
        let mut out = Paragraph {
            label: "Normal".into(),
            ..Default::default()
        };
        let mut title = None;
        for (i, s) in self
            .chain(prop.and_then(|v| v.value("pStyle")), false)
            .enumerate()
        {
            if i == 0 {
                out.label = if s.name.is_empty() {
                    s.id.clone()
                } else {
                    s.name.clone()
                };
                out.toc = TOC
                    .captures(&s.name)
                    .and_then(|m| m[1].parse::<i64>().ok())
                    .map(|x| x - 1);
            }
            if title.is_none() {
                title = heading(s)
            }
            outline = outline.or(s.outline);
            num = num.or(s.number);
            out.flags.inherit(s.flags);
            out.style_ids.push(s.id.clone());
        }
        if let Some((label, level)) = title {
            out.label = label;
            out.level = level;
        } else if !out.style_ids.is_empty()
            && let Some(n) = outline
        {
            out.label = "Heading".into();
            out.level = Some(n.saturating_add(1));
        }
        out.num = num.unwrap_or_default();
        if out.num.id == Some(0) {
            out.num = NumPr::default()
        }
        out
    }
    /// 返回有效样式和单词下划线标志。链接字符样式自带的装饰不进入正文。
    pub fn run(&self, r: Node<'_, '_>, p: &Paragraph) -> (Vec<S>, bool) {
        let prop = r.child("rPr");
        let mut flags = Flags::read(prop);
        let id = prop.and_then(|v| v.value("rStyle"));
        for (i, style) in self.chain(id, true).enumerate() {
            if i == 0
                && (style.id.eq_ignore_ascii_case("hyperlink")
                    || style.name.to_lowercase().contains("hyperlink"))
            {
                break;
            }
            flags.inherit(style.flags)
        }
        flags.inherit(p.flags);
        let mut out = vec![];
        for (style, on) in [S::Bold, S::Italic, S::Underline, S::Strikethrough]
            .into_iter()
            .zip(flags.0)
        {
            if on == Some(true) {
                out.push(style)
            }
        }
        if let Some(pr) = prop {
            if pr.value("em").is_some_and(|v| !matches!(v, "" | "none")) {
                out.push(S::Emphasis)
            }
            match pr.value("vertAlign") {
                Some("subscript") => out.push(S::Subscript),
                Some("superscript") => out.push(S::Superscript),
                _ => (),
            }
        }
        (out, prop.and_then(|v| v.value("u")) == Some("words"))
    }
}
