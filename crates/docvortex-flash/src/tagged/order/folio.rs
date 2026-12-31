//! 页码识别要求原件前后页各有唯一对应数字，不能仅凭当前页上的短数字行决定。
use super::*;
type Folio = (i32, Box4);
/// 仅接受边缘的短 ASCII 数字，避免将章节号升级为页码。
fn number(text: &str, b: Box4) -> Option<Folio> {
    let s = text.trim_matches(is_space);
    if (1..=5).contains(&s.len())
        && s.bytes().all(|c| c.is_ascii_digit())
        && (b[1] > 0.9 || b[3] < 0.1)
    {
        Some((s.parse().ok()?, b))
    } else {
        None
    }
}
/// 拒绝已归属图表、旋转或缺少位置的块。
fn candidate(b: &Value) -> Option<Folio> {
    if !matches!(string(&b["type"]), "text" | "page_number")
        || truth(&b["angle"])
        || !parent(b).is_empty()
    {
        return None;
    }
    number(&plain(b), bbox(&b["bbox"])?)
}
/// 相邻页不在选区时从原文档查询可见文字，并用真实墨迹紧框复核页码位置。
fn adjacent(doc: Option<&PdfDocument>, i: usize) -> Vec<Folio> {
    let Some(doc) = doc.filter(|d| i < d.page_count()) else {
        return vec![];
    };
    let Ok(size) = doc.page_size(i) else {
        return vec![];
    };
    if size[0].min(size[1]) <= 0. {
        return vec![];
    }
    let Ok(lines) = doc.get_page_lines(i, true) else {
        return vec![];
    };
    let norm = |v: Box4| std::array::from_fn(|k| v[k] / size[k % 2]);
    lines
        .iter()
        .filter_map(|line| {
            if line.rotation != 0. {
                return None;
            }
            let b = norm(line.bbox.0);
            let (n, _) = number(
                &line
                    .spans
                    .iter()
                    .map(|s| s.text.as_str())
                    .collect::<String>(),
                b,
            )?;
            let ink = line
                .spans
                .iter()
                .flat_map(|v| &v.chars)
                .filter(|c| visible(c))
                .filter_map(|c| c.tight_bbox.flatten())
                .reduce(geo::union_pair);
            Some((n, ink.map_or(b, norm)))
        })
        .collect()
}
/// 相邻页缓存只在实际存在边缘候选时建立。
pub(super) struct Neighbors<'a> {
    selected: &'a [Blocks],
    positions: &'a HashMap<usize, usize>,
    document: Option<&'a PdfDocument>,
    index: usize,
    data: OnceCell<[Vec<Folio>; 2]>,
}
impl<'a> Neighbors<'a> {
    /// 首尾页缺相邻证据时不提升，选页内部优先沿用当前模型中的页码。
    pub(super) fn new(
        selected: &'a [Blocks],
        positions: &'a HashMap<usize, usize>,
        document: Option<&'a PdfDocument>,
        index: usize,
    ) -> Self {
        Self {
            selected,
            positions,
            document,
            index,
            data: OnceCell::new(),
        }
    }
    /// 两侧页码各匹配一个递增值，并且左边界、上下边界都在限定容差内。
    fn confirmed(&self, folio: Folio) -> bool {
        let items = self.data.get_or_init(|| {
            [self.index.checked_sub(1), self.index.checked_add(1)].map(|i| {
                let Some(i) = i else { return vec![] };
                self.positions.get(&i).map_or_else(
                    || adjacent(self.document, i),
                    |&p| self.selected[p].iter().filter_map(candidate).collect(),
                )
            })
        });
        let (v, b) = folio;
        items.iter().zip([-1, 1]).all(|(row, d)| {
            row.iter()
                .filter(|(n, a)| {
                    *n == v + d
                        && (a[0] - b[0]).abs() <= 0.025
                        && (a[1] - b[1]).abs().max((a[3] - b[3]).abs()) <= 0.005
                })
                .count()
                == 1
        })
    }
    /// 首块实际是底部页码时移至末尾，原本位于正确边缘时只更新类别。
    pub(super) fn normalize(&self, blocks: &mut [Value]) -> Option<&'static str> {
        let front = blocks.first()?;
        let a = rect(front);
        if blocks.len() >= 2
            && truth(&front[KEY])
            && a[1] > 0.9
            && let Some(f) = candidate(front)
            && blocks[1..]
                .iter()
                .all(|b| bbox(&b["bbox"]).is_some_and(|b| b[3] <= a[1] || b[1] >= 0.9))
            && self.confirmed(f)
        {
            blocks[0]["type"] = "page_number".into();
            blocks.rotate_left(1);
            return Some("front_folio_relocate");
        }
        let mut promoted = false;
        for (i, top) in [(0, true), (blocks.len() - 1, false)] {
            let v = &mut blocks[i];
            if v["type"] == "text"
                && truth(&v[KEY])
                && let Some(f) = candidate(v)
                && (if top { f.1[3] < 0.1 } else { f.1[1] > 0.9 })
                && self.confirmed(f)
            {
                v["type"] = "page_number".into();
                promoted = true
            }
        }
        promoted.then_some("edge_folio_type")
    }
    /// 排除落在正文前面的底部页码对插入的干扰，要求几何顺序完整保持作者其他段落的先后。
    pub(super) fn blocked(&self, b: &mut Blocks, size: Size) -> bool {
        if b.len() < 5
            || b[0]["type"] != "text"
            || truth(&b[0][KEY])
            || array(&b[0]["lines"]).len() < 2
            || b.iter().any(|v| !truth(&v["bbox"]) || truth(&v["angle"]))
        {
            return false;
        }
        let mut body = (0..b.len())
            .filter(|&i| truth(&b[i][KEY]))
            .collect::<Vec<_>>();
        if body.len() < 4 || b[body[1]]["type"] != "paragraph_title" {
            return false;
        }
        let id = body[0];
        let Some(f) = candidate(&b[id]) else {
            return false;
        };
        if f.1[1] <= 0.9 {
            return false;
        }
        let notes = (0..b.len())
            .filter(|&i| !truth(&b[i][KEY]) && b[i]["type"] == "page_footnote")
            .collect::<Vec<_>>();
        let [l, t, r, d] = rect(&b[0]);
        if body.len() + notes.len() + 1 != b.len()
            || d - t < 0.035
            || body[1..]
                .iter()
                .filter(|&&i| rect(&b[i])[3] < t - 0.007)
                .count()
                < 3
        {
            return false;
        }
        body[0] = 0;
        for &i in &body {
            let [x, _, right, bot] = rect(&b[i]);
            if !matches!(string(&b[i]["type"]), "text" | "paragraph_title")
                || (x - l).abs() > 0.035
                || bot >= f.1[1]
                || b[i]["type"] == "text" && right.min(r) - x.max(l) < 0.4
            {
                return false;
            }
        }
        if !self.confirmed(f) {
            return false;
        }
        let order = sort(b, size);
        let set = body.iter().collect::<HashSet<_>>();
        let mut sorted = order
            .iter()
            .filter(|i| set.contains(i))
            .copied()
            .collect::<Vec<_>>();
        if sorted.iter().filter(|&&i| i != 0).ne(&body[1..]) {
            return false;
        }
        sorted.extend(notes);
        sorted.push(id);
        if order != sorted
            || order
                .windows(2)
                .any(|p| rect(&b[p[0]])[3] > rect(&b[p[1]])[1])
        {
            return false;
        }
        b[id]["type"] = "page_number".into();
        reorder(b, &order);
        true
    }
}
