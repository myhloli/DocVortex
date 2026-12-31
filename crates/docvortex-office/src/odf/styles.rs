//! 命名样式与自动样式合并。三态字段区分继承、开启和明确关闭。
use super::*;
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Style(pub(super) [Option<bool>; 6]);
impl Style {
    /// 将已声明字段覆盖到当前样式，其余保持不变。
    fn merge(self, child: Self) -> Self {
        Self(std::array::from_fn(|i| child.0[i].or(self.0[i])))
    }
    /// 标准样式顺序同时用于正文和表格文字。
    pub fn names(self) -> Vec<S> {
        [
            S::Bold,
            S::Italic,
            S::Underline,
            S::Strikethrough,
            S::Superscript,
            S::Subscript,
        ]
        .into_iter()
        .zip(self.0)
        .filter_map(|(s, v)| (v == Some(true)).then_some(s))
        .collect()
    }
    /// 读取 CSS 字重、字体姿态、修饰线和文字位置，限制数值字重的词法长度。
    fn read(n: Node<'_, '_>) -> Self {
        let Some(p) = n.child(STYLE, "text-properties") else {
            return Self::default();
        };
        let bold = p.attribute((FO, "font-weight")).map(|v| {
            let w = v.trim();
            w.eq_ignore_ascii_case("bold")
                || w.len() <= 4
                    && w.bytes().all(|b| b.is_ascii_digit())
                    && w.parse::<u16>().is_ok_and(|v| (600..=1000).contains(&v))
        });
        let italic = p
            .attribute((FO, "font-style"))
            .map(|v| v.eq_ignore_ascii_case("italic") || v.eq_ignore_ascii_case("oblique"));
        let marked = |key: &str| {
            p.attribute((STYLE, key))
                .map(|v| !v.eq_ignore_ascii_case("none"))
        };
        let pos = p.attr(STYLE, "text-position").trim().to_ascii_lowercase();
        let value = pos
            .split('%')
            .next()
            .unwrap_or_default()
            .trim()
            .parse::<f64>()
            .unwrap_or_default();
        Self([
            bold,
            italic,
            marked("text-underline-style"),
            marked("text-line-through-style"),
            (!pos.is_empty()).then(|| pos.starts_with("super") || value > 0.),
            (!pos.is_empty()).then(|| pos.starts_with("sub") || value < 0.),
        ])
    }
}
#[derive(Clone, Copy)]
pub struct Level {
    pub ordered: bool,
    pub start: usize,
}
impl Default for Level {
    /// 未定义样式的列表沿用普通项目符号。
    fn default() -> Self {
        Self {
            ordered: false,
            start: 1,
        }
    }
}
#[derive(Default)]
pub struct Styles<'a, 'i> {
    defaults: HashMap<&'a str, Style>,
    defs: HashMap<&'a str, HashMap<&'a str, Node<'a, 'i>>>,
    lists: HashMap<&'a str, HashMap<usize, Level>>,
    masters: IndexMap<&'a str, Node<'a, 'i>>,
    text: std::cell::RefCell<HashMap<(&'static str, String), Style>>,
}
impl<'a, 'i: 'a> Styles<'a, 'i> {
    /// 样式文件先入表，正文自动样式随后覆盖同族同名定义。
    pub fn new(root: Option<Node<'a, 'i>>, main: Node<'a, 'i>) -> Self {
        let mut s = Self::default();
        for el in root
            .into_iter()
            .chain([main])
            .flat_map(|n| n.descendants().filter(Node::is_element))
        {
            let name = el.attr(STYLE, "name");
            let family = el.attr(STYLE, "family");
            match el.tag() {
                (STYLE, "default-style") if !family.is_empty() => {
                    s.defaults.insert(family, Style::read(el));
                }
                (STYLE, "style") if !family.is_empty() && !name.is_empty() => {
                    s.defs.entry(family).or_default().insert(name, el);
                }
                (STYLE, "master-page") if !name.is_empty() => {
                    s.masters.insert(name, el);
                }
                (TEXT, "list-style") if !name.is_empty() => {
                    let mut levels = HashMap::new();
                    for c in el.children().filter(Node::is_element) {
                        let local = c.tag_name().name();
                        if !matches!(
                            local,
                            "list-level-style-number"
                                | "list-level-style-bullet"
                                | "list-level-style-image"
                        ) {
                            continue;
                        }
                        let num =
                            |k: &str| c.attr(TEXT, k).trim().parse::<usize>().unwrap_or(1).max(1);
                        let ordered = local == "list-level-style-number"
                            && c.attribute((STYLE, "num-format")) != Some("");
                        levels.insert(
                            num("level") - 1,
                            Level {
                                ordered,
                                start: num("start-value"),
                            },
                        );
                    }
                    s.lists.insert(name, levels);
                }
                _ => (),
            }
        }
        s
    }
    /// 按子到父顺序遍历继承链，遇到循环只保留各样式一次。
    fn chain(&self, family: &str, name: &str) -> Vec<Node<'a, 'i>> {
        let mut out = vec![];
        let Some(group) = self.defs.get(family) else {
            return out;
        };
        let mut seen = HashSet::new();
        let mut current = name;
        while !current.is_empty()
            && seen.insert(current)
            && let Some(&node) = group.get(current)
        {
            out.push(node);
            current = node.attr(STYLE, "parent-style-name")
        }
        out
    }
    /// 家族默认值与父样式逐级叠加，缓存结果不含当前父文本片段的行内状态。
    pub fn text(&self, family: &'static str, name: &str, inherited: Style) -> Style {
        let key = (family, name.to_owned());
        if let Some(&delta) = self.text.borrow().get(&key) {
            return inherited.merge(delta);
        }
        let mut result = self.defaults.get(family).copied().unwrap_or_default();
        for n in self.chain(family, name).into_iter().rev() {
            result = result.merge(Style::read(n))
        }
        self.text.borrow_mut().insert(key, result);
        inherited.merge(result)
    }
    /// 识别本地化名称、显示名称及其父级中的文档标题。
    pub fn title(&self, name: &str) -> bool {
        let title = |s: &str| {
            matches!(
                s.replace("_20_", " ")
                    .replace('_', " ")
                    .trim()
                    .to_lowercase()
                    .as_str(),
                "title" | "document title" | "标题"
            )
        };
        title(name)
            || self.chain("paragraph", name).iter().any(|n| {
                title(n.attr(STYLE, "display-name")) || title(n.attr(STYLE, "parent-style-name"))
            })
    }
    /// 显式设置为空的主页面名也会中断继承。
    pub fn master_name(&self, name: &str) -> Option<&'a str> {
        self.chain("paragraph", name)
            .iter()
            .find_map(|n| n.attribute((STYLE, "master-page-name")))
    }
    /// 未指定或找不到主页面时使用第一个声明。
    pub fn master(&self, name: &str) -> Option<Node<'a, 'i>> {
        self.masters
            .get(name)
            .or_else(|| self.masters.first().map(|(_, n)| n))
            .copied()
    }
    /// 明确声明空样式与未声明样式具有不同语义。
    pub fn level(&self, name: &str, depth: usize) -> Option<Level> {
        match self.lists.get(name) {
            None => Some(Level::default()),
            Some(v) if v.is_empty() => None,
            Some(v) => Some(v.get(&depth).copied().unwrap_or_default()),
        }
    }
    /// 工作表的直接隐藏开关与样式可见性共同生效。
    pub fn sheet(&self, n: Node<'_, '_>) -> bool {
        !n.attr(TABLE, "display").eq_ignore_ascii_case("false")
            && self
                .chain("table", n.attr(TABLE, "style-name"))
                .into_iter()
                .find_map(|s| {
                    s.child(STYLE, "table-properties")?
                        .attribute((TABLE, "display"))
                })
                .is_none_or(|s| !s.eq_ignore_ascii_case("false"))
    }
    /// 演示页面的直接声明优先于样式中的隐藏标记。
    pub fn slide(&self, n: Node<'_, '_>) -> bool {
        n.attribute((PRESENT, "visibility"))
            .or_else(|| {
                self.chain("drawing-page", n.attr(DRAW, "style-name"))
                    .into_iter()
                    .find_map(|s| {
                        s.child(STYLE, "drawing-page-properties")?
                            .attribute((PRESENT, "visibility"))
                    })
            })
            .is_none_or(|s| !s.eq_ignore_ascii_case("hidden"))
    }
}
