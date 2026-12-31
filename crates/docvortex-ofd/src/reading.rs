//! 跨页边缘重复判定、栏区排序与文字块投影。归一化框之前保留毫米精度。
use super::{
    assembly::{self, LIST, upright},
    geometry::*,
    scene::Scene,
    table,
    text::Line,
    *,
};
use docvortex_common::{assets::folded_path, content::spans::text_spans, xycut};
use docvortex_core::{geometry::contains, median, ofd_tables::Budget};
use docvortex_formats::RawPages;
use docvortex_schema::{
    BlockType::{self, *},
    RawBlock,
};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

type Signature = (String, i64, i64);
/// 页边签名忽略空白与数字差异，位置量化后仅按不同物理页计数。
fn signature(l: &Line, b: BBox) -> Signature {
    static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
    let raw = l.text.split_whitespace().collect::<String>();
    let [x, y] = relative(l.bbox, b);
    (
        folded_path(&DIGITS.replace_all(&raw, "#")),
        (x * 20.).round_ties_even() as i64,
        (y * 20.).round_ties_even() as i64,
    )
}
/// 文档中每个条目的中心点相对物理框定位。
fn relative(b: BBox, page: BBox) -> Point {
    let p = center(b);
    std::array::from_fn(|i| (p[i] - page[i]) / (page[i + 2] - page[i]).max(1.))
}
struct Document {
    repeated: HashSet<Signature>,
    size: f64,
    title: bool,
    budget: Budget,
}
impl Document {
    /// 先遍历所有未被表格认领的原始文字证据，包括表格中的字号样本。
    fn new(scenes: &[Scene]) -> Self {
        let mut sizes = vec![];
        let mut first = HashMap::new();
        let mut repeated = HashSet::new();
        for s in scenes {
            for l in &s.lines {
                if l.size > 0. {
                    sizes.push(l.size)
                }
                let y = relative(l.bbox, s.physical)[1];
                if y > 0.18 && y < 0.82 {
                    continue;
                }
                let key = signature(l, s.physical);
                if !key.0.is_empty() && *first.entry(key.clone()).or_insert(s.index) != s.index {
                    repeated.insert(key);
                }
            }
        }
        Self {
            repeated,
            size: if sizes.is_empty() { 1. } else { median(sizes) },
            title: false,
            budget: Budget {
                count: 0,
                limit: limit("ofd.table.MAX_TABLE_INTERSECTION_CHECKS", 2_000_000) as i64,
            },
        }
    }
    /// 综合页码格式、内容框外位置和跨页签名识别辅助文字。
    fn auxiliary(&self, l: &Line, s: &Scene) -> Option<BlockType> {
        static NUM: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^(?:\d+|[IVXLCDM]+)$").unwrap());
        let [x, y] = relative(l.bbox, s.physical);
        let text = l.text.trim();
        if (y <= 0.08 || y >= 0.92) && text.chars().count() <= 6 && NUM.is_match(text) {
            return Some(PageNumber);
        }
        let outside = s.content.is_some_and(|b| !contains(b, center(l.bbox)));
        let repeated =
            (y <= 0.08 || y >= 0.92) && self.repeated.contains(&signature(l, s.physical));
        if outside && y <= 0.2 || repeated && y <= 0.08 {
            Some(Header)
        } else if outside && y >= 0.8 || repeated && y >= 0.92 {
            Some(Footer)
        } else if outside && (x <= 0.12 || x >= 0.88) {
            Some(AsideText)
        } else {
            None
        }
    }
    /// 文档大标题只发出一次，其余大字号片段保持段标题。
    fn kind(&mut self, l: &Line, s: &Scene) -> BlockType {
        if let Some(k) = self.auxiliary(l, s) {
            return k;
        }
        let top = (l.bbox[1] - s.physical[1]) / (s.physical[3] - s.physical[1]).max(1.);
        if !self.title && l.size >= 1.8 * self.size && top <= 0.35 {
            self.title = true;
            DocTitle
        } else if l.size >= 1.45 * self.size {
            ParagraphTitle
        } else {
            Text
        }
    }
    /// 先认领表格，保留真实图像占位阻隔，再合行、分栏、合段并恢复来源顺序。
    fn page(&mut self, s: Scene) -> Result<Vec<RawBlock>> {
        let tables = table::recover(&s, &mut self.budget)?;
        let mut used = vec![false; s.lines.len()];
        let mut pictures = vec![false; s.images.len()];
        let mut barriers = vec![];
        for t in &tables {
            for &i in &t.text {
                used[i] = true
            }
            for &i in &t.images {
                pictures[i] = true
            }
            barriers.push(t.bbox);
        }
        barriers.extend(s.images.iter().map(|p| p.bbox));
        let free: Vec<_> = s
            .lines
            .iter()
            .zip(used)
            .filter(|(_, u)| !*u)
            .map(|(l, _)| l.clone())
            .collect();
        let merged = assembly::same_baseline(&free);
        let excluded = merged
            .iter()
            .map(|l| {
                let protected = self.auxiliary(l, &s).is_some() || l.size >= 1.45 * self.size;
                if protected {
                    barriers.push(l.bbox)
                }
                protected
            })
            .collect();
        let (lines, excluded) = assembly::source_adjacent(merged, excluded, &barriers);
        let groups = assembly::groups(&lines, &excluded, &barriers);
        let mut top = vec![];
        let mut bottom = vec![];
        let mut body = vec![];
        let mid = center(s.physical)[1];
        for (i, l) in lines.iter().enumerate() {
            let kind = self.kind(l, &s);
            let b = Block {
                kind,
                bbox: l.bbox,
                order: l.order,
                angle: l.angle,
                source: Some(i),
                lines: vec![l.bbox],
                content: Value::Array(l.spans()),
                image: None,
                boundary: kind == Text
                    && LIST
                        .captures(&l.text)
                        .is_some_and(|v| v.name("article").is_some()),
            };
            if kind == Header || kind == PageNumber && center(l.bbox)[1] < mid {
                top.push(b)
            } else if matches!(kind, Footer | PageNumber) {
                bottom.push(b)
            } else {
                body.push(b)
            }
        }
        for t in tables {
            body.push(Block {
                kind: Table,
                bbox: t.bbox,
                order: t.order,
                content: Value::String(t.html),
                ..Block::visual()
            })
        }
        for (p, used) in s.images.into_iter().zip(pictures) {
            if !used {
                body.push(Block {
                    kind: Image,
                    bbox: p.bbox,
                    order: p.order,
                    image: p.payload,
                    ..Block::visual()
                })
            }
        }
        let by_pos = |a: &Block, b: &Block| {
            a.bbox[1]
                .total_cmp(&b.bbox[1])
                .then(a.bbox[0].total_cmp(&b.bbox[0]))
                .then(a.order.cmp(&b.order))
        };
        top.sort_by(by_pos);
        bottom.sort_by(by_pos);
        let mut body = paragraphs(sort_body(body, s.physical, &groups.parallel), &lines);
        restore(&mut body, &groups.inline);
        Ok(top
            .into_iter()
            .chain(body)
            .chain(bottom)
            .filter_map(|b| b.raw(s.physical))
            .collect())
    }
}
struct Block {
    kind: BlockType,
    bbox: BBox,
    angle: i32,
    order: usize,
    source: Option<usize>,
    content: Value,
    lines: Vec<BBox>,
    image: Option<String>,
    boundary: bool,
}
impl Block {
    /// 独立图表不附加文字的行框、样式和段落分隔。
    fn visual() -> Self {
        Self {
            kind: Image,
            bbox: [0.; 4],
            angle: 0,
            order: 0,
            source: None,
            content: Value::String(String::new()),
            lines: vec![],
            image: None,
            boundary: false,
        }
    }
    /// 输出仅包含公开模型字段和跨页处理所需的条款边界。
    fn raw(self, page: BBox) -> Option<RawBlock> {
        if self.kind == Image && self.image.is_none() {
            return None;
        }
        let bbox = normalize(self.bbox, page)?;
        let mut block =
            json!({"type":self.kind,"content":self.content,"bbox":bbox,"angle":self.angle});
        match self.kind {
            DocTitle => block["level"] = json!(1),
            ParagraphTitle => block["level"] = json!(2),
            _ => {}
        }
        if let Some(image) = self.image {
            block["image_base64"] = Value::String(image)
        }
        if self.boundary {
            block["_paragraph_boundary"] = json!(true)
        }
        let lines = self
            .lines
            .into_iter()
            .filter_map(|b| normalize(b, page))
            .map(|b| json!({"bbox":b}))
            .collect::<Vec<_>>();
        if !lines.is_empty() {
            block["lines"] = Value::Array(lines)
        }
        if let Value::Object(v) = block {
            Some(v)
        } else {
            None
        }
    }
    /// 正文才参与相邻段落判定。
    fn text<'a>(&self, lines: &'a [Line]) -> Option<&'a Line> {
        (self.kind == Text).then(|| &lines[self.source.unwrap()])
    }
}
/// 将当前阅读方向中的区域换算到 XYCut 使用的点坐标。
fn points(b: BBox, p: BBox, a: i32) -> BBox {
    let (w, h) = (p[2] - p[0], p[3] - p[1]);
    let [x, y, r, d] = std::array::from_fn(|i| b[i] - p[i % 2]);
    match a {
        90 => [y, w - r, d, w - x],
        180 => [w - r, h - d, w - x, h - y],
        270 => [h - d, x, h - y, r],
        _ => [x, y, r, d],
    }
    .map(|n| n * 72. / 25.4)
}
/// 并列行先作为一个外框参与分栏，展开时阻止成员被段落合并。
fn sort_body(body: Vec<Block>, page: BBox, groups: &[[usize; 2]]) -> Vec<Block> {
    let positions: HashMap<_, _> = body
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == Text)
        .map(|(i, b)| (b.source.unwrap(), i))
        .collect();
    let mut paired = HashMap::new();
    for [l, r] in groups {
        if let (Some(&a), Some(&b)) = (positions.get(l), positions.get(r))
            && !paired.contains_key(&a)
            && !paired.contains_key(&b)
        {
            paired.insert(a, [a, b]);
            paired.insert(b, [a, b]);
        }
    }
    let mut blocks: Vec<_> = body.into_iter().map(Some).collect();
    let mut sortable = vec![];
    let mut members = vec![];
    for i in 0..blocks.len() {
        let Some(block) = blocks[i].as_ref() else {
            continue;
        };
        let angle = block.angle;
        let group = if let Some(&[a, b]) = paired.get(&i) {
            vec![blocks[a].take().unwrap(), blocks[b].take().unwrap()]
        } else {
            vec![blocks[i].take().unwrap()]
        };
        let bbox = group.iter().map(|b| b.bbox).reduce(union_pair).unwrap();
        sortable.push(Some(points(bbox, page, angle)));
        members.push(group);
    }
    let mut previous = false;
    let mut out = vec![];
    for i in xycut::order(&sortable, Default::default()) {
        let parallel = members[i].len() > 1;
        for mut block in members[i].drain(..) {
            block.boundary |= (parallel || previous) && block.kind == Text;
            out.push(block);
            previous = parallel
        }
    }
    out
}
/// 只对能完整对应到连续单行正文的片段组恢复内部顺序。
fn restore(body: &mut [Block], groups: &[Vec<usize>]) {
    let positions: HashMap<_, _> = body
        .iter()
        .enumerate()
        .filter(|(_, b)| b.kind == Text && b.lines.len() == 1)
        .map(|(i, b)| (b.source.unwrap(), i))
        .collect();
    for group in groups {
        let Some(indices) = group
            .iter()
            .map(|id| positions.get(id).copied())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let start = *indices.iter().min().unwrap();
        let end = *indices.iter().max().unwrap();
        if end - start + 1 == group.len() {
            body[start..=end]
                .sort_by_key(|b| group.iter().position(|id| Some(*id) == b.source).unwrap())
        }
    }
}
/// 仅在 ASCII 单词或成对标点之间插入段内空格。
fn separator(left: &str, right: &str) -> bool {
    left.chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric() || ".,;:!?)]}\"".contains(c))
        && right
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || "([\"".contains(c))
}
/// 邻域正文的右沿和行距共同决定上一行是否足够长，不能跨图表、条款和图层。
fn paragraphs(blocks: Vec<Block>, lines: &[Line]) -> Vec<Block> {
    let bases: Vec<_> = lines.iter().map(Line::baseline).collect();
    let mut into = vec![false; blocks.len()];
    let mut first = 0;
    for (i, block) in blocks.iter().enumerate() {
        let Some(l) = block.text(lines) else {
            first = i;
            continue;
        };
        let size = l.size;
        let current = upright(l.bbox, l.angle);
        let mut edge = current[2];
        let base = bases[block.source.unwrap()];
        let mut local = vec![base];
        for step in [-1isize, 1] {
            for offset in 1..=8 {
                let Some(next) = blocks.get((i as isize + step * offset) as usize) else {
                    break;
                };
                let Some(other) = next.text(lines).filter(|n| l.same_scope(n)) else {
                    break;
                };
                let b = upright(other.bbox, l.angle);
                if (b[1] - current[1]).abs() > 20. * size
                    || b[2].min(current[2]) <= b[0].max(current[0])
                {
                    break;
                }
                if (b[0] - current[0]).abs() <= 3. * size {
                    edge = edge.max(b[2]);
                    local.push(bases[next.source.unwrap()])
                }
            }
        }
        local.sort_by(f64::total_cmp);
        local.dedup();
        let gaps: Vec<_> = local
            .windows(2)
            .map(|p| p[1] - p[0])
            .filter(|&d| d >= 0.5 * size)
            .collect();
        let pitch = if gaps.is_empty() {
            1.5 * size
        } else {
            median(gaps)
        };
        if i > 0
            && let Some(previous) = blocks[i - 1].text(lines).filter(|p| p.same_scope(l))
        {
            let last = upright(previous.bbox, l.angle);
            let delta = base - bases[blocks[i - 1].source.unwrap()];
            let prev_size = lines[blocks[first].source.unwrap()].size;
            into[i] = size.min(prev_size) > 0.
                && size.max(prev_size) <= 1.25 * size.min(prev_size)
                && (0.5 * size..=(1.4 * pitch).min(3. * size)).contains(&delta)
                && (-2.5 * size..=0.8 * size).contains(&(current[0] - last[0]))
                && edge - last[2] <= 1.5 * size
                && last[2].min(current[2]) > last[0].max(current[0])
                && !LIST.is_match(l.text.trim())
                && !block.boundary
                && previous.text.trim().chars().count() > 4
                && l.text.trim().chars().count() > 4;
        }
        if !into[i] {
            first = i
        }
    }
    let mut result = Vec::<Block>::new();
    let mut last = "";
    for (b, join) in blocks.into_iter().zip(into) {
        let current = b.text(lines).map_or("", |l| l.text.as_str());
        if join {
            let prev = result.last_mut().unwrap();
            let spans = prev.content.as_array_mut().unwrap();
            if separator(last, current) {
                spans.extend(text_spans(" ", &[]))
            }
            if let Value::Array(items) = b.content {
                spans.extend(items)
            }
            prev.bbox = union_pair(prev.bbox, b.bbox);
            prev.lines.extend(b.lines);
        } else {
            result.push(b)
        }
        last = current;
    }
    result
}
/// 依次投影所有页面，空页面和真实页号严格保留。
pub(crate) fn project(scenes: Vec<Scene>) -> Result<RawPages> {
    let mut doc = Document::new(&scenes);
    scenes.into_iter().map(|s| doc.page(s)).collect()
}

/// 还原随机测试中的源行、图层与手工基线。只比较实际保留的块字段、行归属和顺序。
#[cfg(test)]
pub(super) fn test_paragraphs(input: &Value) -> Value {
    let mut lines = vec![];
    let mut blocks = vec![];
    for row in input.as_array().unwrap() {
        let (kind, bbox, angle, content, boxes) = serde_json::from_value(row[0].clone()).unwrap();
        let (layer, template) = serde_json::from_value(row[4].clone()).unwrap();
        let base = row[2].as_f64().unwrap();
        let mut line = super::tests::test_line(angle);
        line.bbox = bbox;
        line.size = row[1].as_f64().unwrap();
        line.text = row[3].as_str().unwrap().to_owned();
        line.origins.push(match angle {
            0 => [0., base],
            90 => [-base, 0.],
            270 => [base, 0.],
            _ => unreachable!(),
        });
        assert_eq!(line.baseline(), base);
        line.layer = layer;
        line.template = template;
        blocks.push(Block {
            kind,
            bbox,
            angle,
            content,
            lines: boxes,
            source: Some(lines.len()),
            ..Block::visual()
        });
        lines.push(line);
    }
    Value::Array(
        paragraphs(blocks, &lines)
            .into_iter()
            .map(|b| json!([b.kind, b.bbox, b.angle, b.content, b.lines]))
            .collect(),
    )
}
