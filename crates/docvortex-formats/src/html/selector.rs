//! 基于可见文字、页面结构和相邻候选的静态正文选择。
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Default)]
struct Metrics {
    chars: usize,
    links: usize,
    paragraph: usize,
    headings: usize,
    semantic: usize,
    noise: usize,
}
impl std::ops::AddAssign for Metrics {
    /// 把子树贡献合入父节点，文字只计一次。
    fn add_assign(&mut self, rhs: Self) {
        self.chars += rhs.chars;
        self.links += rhs.links;
        self.paragraph += rhs.paragraph;
        self.headings += rhs.headings;
        self.semantic += rhs.semantic;
        self.noise += rhs.noise;
    }
}
impl Metrics {
    /// 与固定版保持相同的篇幅或图文对象阈值。
    fn enough(self) -> bool {
        self.chars >= 200 || self.semantic >= 2
    }
    /// 结合段落、标题、语义图文、链接和重复短项确定候选分数。
    fn score(self, n: &MarkupNode, penalty: usize) -> f64 {
        let words = tokens(n);
        let bonus = if words.iter().any(|s| {
            matches!(
                s.as_str(),
                "article" | "body" | "content" | "entry" | "main" | "post" | "story" | "text"
            )
        }) {
            200
        } else {
            0
        };
        let cost = if negative(&words) { 240.0 } else { 0. };
        let density = self.links as f64 / self.chars.max(1) as f64;
        (self.chars + self.paragraph + self.headings * 40 + self.semantic * 120 + bonus) as f64
            - self.links as f64 * (1. + density)
            - (self.noise * 120 + penalty * 80) as f64
            - cost
    }
}
/// 规范化节点身份词。顺序无关，重复标签不重复计权。
fn tokens(n: &MarkupNode) -> Vec<String> {
    let mut out = vec![];
    for value in [n.attr("id"), n.attr("class")].into_iter().flatten() {
        out.extend(
            value
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase),
        );
    }
    out.sort_unstable();
    out.dedup();
    out
}
/// 判断类名是否明确指向边栏、分享、推广等低权重区域。
fn negative(words: &[String]) -> bool {
    words.iter().any(|s| {
        matches!(
            s.as_str(),
            "advert"
                | "banner"
                | "comment"
                | "cookie"
                | "footer"
                | "menu"
                | "nav"
                | "newsletter"
                | "related"
                | "share"
                | "sidebar"
                | "social"
                | "widget"
        )
    })
}
/// 统计能承载非文本主体信息的节点。
fn semantic(tag: &str) -> bool {
    matches!(tag, "figure" | "img" | "math" | "pre" | "svg" | "table")
}
/// 判断直接删除的模板元素。
fn noise(tag: &str) -> bool {
    matches!(tag, "footer" | "form" | "nav")
}
/// 以 Unicode 标量计量规整空白后的文字长度。
fn length(s: &str) -> usize {
    let mut size = 0;
    for word in s.split_whitespace() {
        size += usize::from(size > 0) + word.chars().count()
    }
    size
}
/// 将正文可见性和超链接状态自顶向下传递，再自底向上汇总。
fn collect(tree: &Markup, root: NodeId, css: &Stylesheet) -> Vec<Metrics> {
    let mut output = vec![Metrics::default(); tree.node_count()];
    let mut order = vec![];
    let mut pending = vec![(root, Style::default(), false)];
    while let Some((i, parent, linked)) = pending.pop() {
        let n = &tree[i];
        let style = css.resolve(n, parent);
        if style.subtree_hidden {
            continue;
        }
        let tag = name(n);
        let inside = linked || tag == "a";
        let mut count = 0;
        for &child in &n.children {
            let c = &tree[child];
            if c.is_element() {
                pending.push((child, style, inside))
            } else if !style.visibility_hidden && c.name == "#text" {
                count += length(&c.value)
            }
        }
        output[i] = Metrics {
            chars: count,
            links: if inside { count } else { 0 },
            paragraph: if matches!(tag, "dd" | "dt" | "li" | "p" | "pre") {
                count
            } else {
                0
            },
            headings: usize::from(matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")),
            semantic: semantic(tag) as usize,
            noise: usize::from(noise(tag) || negative(&tokens(n))),
        };
        order.push(i)
    }
    for i in order.into_iter().rev() {
        if i != root
            && let Some(parent) = tree[i].parent
        {
            let metrics = output[i];
            output[parent] += metrics;
        }
    }
    output
}
/// 只统计一次各兄弟组和子树长度，避免对深层嵌套反复抽取文本。
fn penalties(tree: &Markup, root: NodeId) -> Vec<usize> {
    let mut sizes = vec![0; tree.node_count()];
    let mut values = vec![0; tree.node_count()];
    for i in tree.elements(root).collect::<Vec<_>>().into_iter().rev() {
        let mut groups = HashMap::new();
        let mut size = 0;
        let mut penalty = 0;
        for &j in &tree[i].children {
            let n = &tree[j];
            let count = if n.is_element() {
                penalty += values[j];
                if (1..=160).contains(&sizes[j]) {
                    let slot = groups.entry((name(n), tokens(n))).or_insert(0);
                    *slot += 1;
                    penalty += usize::from(*slot > 2);
                }
                sizes[j]
            } else {
                length(&n.value)
            };
            if count > 0 {
                size = (size + usize::from(size > 0) + count).min(161)
            }
        }
        sizes[i] = size;
        values[i] = penalty
    }
    values
}
/// 匹配单个角色或微数据商品属性。
fn has_token(n: &MarkupNode, key: &str, token: &str) -> bool {
    n.attr(key)
        .is_some_and(|v| v.split_whitespace().any(|x| x.eq_ignore_ascii_case(token)))
}
#[derive(Clone, Copy)]
struct Candidate {
    id: NodeId,
    score: f64,
    explicit: bool,
}
/// 对论坛、卡片等重复的长内容兄弟组整体保留，不截取其中一项。
fn repeated(tree: &Markup, list: &[Candidate], metrics: &[Metrics]) -> HashSet<NodeId> {
    let mut output = HashSet::new();
    let parents: HashSet<_> = list.iter().filter_map(|v| tree[v.id].parent).collect();
    for parent in parents {
        let mut first: HashMap<(bool, String), NodeId> = HashMap::new();
        for i in tree
            .child_elements(parent)
            .filter(|&i| metrics[i].chars >= 100)
        {
            let tags = tokens(&tree[i]).into_iter().filter(|s| {
                matches!(
                    s.as_str(),
                    "article" | "content" | "entry" | "post" | "section"
                )
            });
            for key in
                std::iter::once((true, name(&tree[i]).to_owned())).chain(tags.map(|s| (false, s)))
            {
                if let Some(other) = first.insert(key, i) {
                    output.insert(i);
                    output.insert(other);
                }
            }
        }
    }
    output
}
/// 嵌套且文字量接近的容器指代同一片正文，不能当作独立竞争者。
fn equivalent(tree: &Markup, a: NodeId, b: NodeId, metrics: &[Metrics]) -> bool {
    let (x, y) = (metrics[a].chars, metrics[b].chars);
    x.min(y) * 5 >= x.max(y).max(1) * 4
        && (tree.ancestors(a).any(|i| i == b) || tree.ancestors(b).any(|i| i == a))
}
/// 显式正文优先，按同分时的文档顺序决定，低置信候选整体回退到 body。
pub(super) fn select(tree: &Markup, body: NodeId, css: &Stylesheet) -> (Markup, NodeId) {
    let metrics = collect(tree, body, css);
    let penalties = penalties(tree, body);
    let mut candidates = vec![];
    for i in tree.elements(body).filter(|&i| i != body) {
        let n = &tree[i];
        let explicit = matches!(name(n), "main" | "article")
            || has_token(n, "role", "main")
            || has_token(n, "itemprop", "articlebody");
        if !explicit && (!matches!(name(n), "div" | "section") || !metrics[i].enough()) {
            continue;
        }
        let score = metrics[i].score(n, penalties[i]);
        if score > 0. {
            candidates.push(Candidate {
                id: i,
                score,
                explicit,
            })
        }
    }
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    let repeated = repeated(tree, &candidates, &metrics);
    for c in &candidates {
        if repeated.contains(&c.id) {
            continue;
        }
        if !c.explicit
            && let Some(other) = candidates
                .iter()
                .find(|x| x.id != c.id && !equivalent(tree, c.id, x.id, &metrics))
            && c.score < 1.25 * other.score
        {
            continue;
        }
        if !metrics[c.id].enough()
            || (metrics[body].chars >= 200 && metrics[c.id].chars * 7 < metrics[body].chars)
        {
            continue;
        }
        let mut doc = Markup::empty();
        let mut parent = ROOT;
        for a in tree
            .ancestors(c.id)
            .take_while(|&p| p != body)
            .chain(std::iter::once(body))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let tag = if tree[a].name.contains(':') {
                "div"
            } else {
                &tree[a].name
            };
            parent = doc.append_element(parent, tag);
            doc[parent].attrs.clone_from(&tree[a].attrs);
        }
        let copied = doc.import(parent, tree, c.id);
        prune(&mut doc, copied);
        let root = doc[ROOT].children[0];
        let final_metrics = collect(&doc, root, css)[root];
        if final_metrics.enough()
            && (metrics[body].chars < 200 || final_metrics.chars * 7 >= metrics[body].chars)
            && (metrics[c.id].semantic == 0 || final_metrics.semantic > 0)
        {
            return (doc, root);
        }
    }
    let mut doc = Markup::empty();
    let root = doc.import(ROOT, tree, body);
    (doc, root)
}
/// 识别由驼峰和非字母数字边界分隔的评论区词。
fn comment(n: &MarkupNode) -> bool {
    static CAMEL: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new("([a-z0-9])([A-Z])").unwrap());
    [n.attr("id"), n.attr("class")]
        .into_iter()
        .flatten()
        .any(|s| {
            CAMEL
                .replace_all(s, "$1 $2")
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w.eq_ignore_ascii_case("comment") || w.eq_ignore_ascii_case("comments"))
        })
}
/// 批量删除低价值元素，保留后续文字并拼接相邻文本节点。
pub(super) fn remove(tree: &mut Markup, ids: &HashSet<NodeId>) {
    let parents: HashSet<_> = ids.iter().filter_map(|&i| tree[i].parent).collect();
    for parent in parents {
        let mut retained: Vec<NodeId> = vec![];
        for child in std::mem::take(&mut tree[parent].children) {
            if ids.contains(&child) {
                tree[child].parent = None
            } else if tree[child].name == "#text"
                && let Some(&last) = retained.last()
                && tree[last].name == "#text"
            {
                let text = std::mem::take(&mut tree[child].value);
                tree[last].value.push_str(&text);
                tree[child].parent = None
            } else {
                retained.push(child)
            }
        }
        tree[parent].children = retained;
    }
}
#[derive(Default, Copy, Clone)]
struct Soft {
    chars: usize,
    segments: usize,
    links: usize,
    link_count: usize,
    semantic: usize,
}
impl Soft {
    /// 按非空文本之间的一个空格计量修剪密度。
    fn total(self) -> usize {
        self.chars + self.segments.saturating_sub(1)
    }
}
/// 单一文章才剪评论；其他低权重元素需同时结合链接密度和内部图文数。
fn prune(tree: &mut Markup, root: NodeId) {
    let mut articles = HashSet::new();
    let mut comments = HashSet::new();
    for i in tree.elements(root) {
        if comment(&tree[i]) {
            comments.insert(i);
            continue;
        }
        if (name(&tree[i]) == "article" || has_token(&tree[i], "itemprop", "articlebody"))
            && !tree
                .ancestors(i)
                .take_while(|&x| x != tree[root].parent.unwrap_or(ROOT))
                .any(|x| comments.contains(&x) || articles.contains(&x))
            && length(&tree.text(i, " ", false)) >= 200
        {
            articles.insert(i);
        }
    }
    if articles.len() == 1 {
        comments.remove(&root);
        remove(tree, &comments)
    }
    let mut metrics = vec![Soft::default(); tree.node_count()];
    let mut removals = HashSet::new();
    for i in tree.elements(root).collect::<Vec<_>>().into_iter().rev() {
        let n = &tree[i];
        let tag = name(n);
        let own = semantic(tag) as usize;
        let mut s = Soft {
            semantic: own,
            ..Default::default()
        };
        for &child in &n.children {
            if tree[child].is_element() {
                let m = metrics[child];
                s.chars += m.chars;
                s.segments += m.segments;
                s.links += m.links;
                s.link_count += m.link_count;
                s.semantic += m.semantic;
                if name(&tree[child]) == "a" && m.total() > 0 {
                    s.links += m.total();
                    s.link_count += 1
                }
            } else {
                let count = length(&tree[child].value);
                s.chars += count;
                s.segments += usize::from(count > 0)
            }
        }
        let links = s.links + s.link_count.saturating_sub(1);
        if i != root
            && (noise(tag)
                || (negative(&tokens(n))
                    && s.semantic == own
                    && (s.total() < 200 || links * 2 > s.total())))
        {
            removals.insert(i);
        }
        metrics[i] = s;
    }
    remove(tree, &removals);
}
