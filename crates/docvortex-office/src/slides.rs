//! PPT 和 PPTX 共用的组内编号、形状排列和页面图形面积。
use docvortex_common::xycut;
use docvortex_schema::BBox;
use serde_json::{Value, json};
/// 以块组为单位调整阅读顺序，形状内各段、各级列表保持原有顺序。
pub(crate) fn arrange(mut groups: Vec<(Option<BBox>, Vec<Value>)>) -> Vec<Value> {
    groups.retain(|(_, v)| !v.is_empty());
    let boxes: Vec<_> = groups.iter().map(|v| v.0).collect();
    let order = xycut::order(
        &boxes,
        xycut::Config {
            beta: 2.,
            ..Default::default()
        },
    );
    let mut output = vec![];
    for i in order {
        output.append(&mut groups[i].1)
    }
    output
}
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Bullet {
    pub level: usize,
    pub ordered: bool,
    pub start: Option<i64>,
    pub explicit: bool,
}
#[derive(Default)]
pub(crate) struct Lists {
    path: Vec<(usize, bool, i64)>,
}
impl Lists {
    /// 按直接文本项统计下一序号，格式切换或显式跳号才另起列表。
    pub fn push(&mut self, page: &mut Vec<Value>, bullet: Bullet, spans: Vec<Value>, legacy: bool) {
        let Bullet {
            level,
            ordered,
            start,
            explicit,
        } = bullet;
        let level = level.min(63);
        self.path.truncate(level + 1);
        if let Some(&(_, old, next)) = self.path.get(level)
            && (old != ordered || ordered && explicit && start.is_some_and(|n| n != next))
        {
            self.path.pop();
        }
        let mut items = page;
        for depth in 0..=level {
            if self.path.len() <= depth {
                let mut group = json!({"type":"list","attribute":if ordered{"ordered"}else{"unordered"},"ilevel":depth,"content":[]});
                let first = start.filter(|_| ordered && (depth == level || legacy));
                if let Some(n) = first {
                    group["start"] = json!(n)
                }
                self.path.push((items.len(), ordered, first.unwrap_or(1)));
                items.push(group)
            }
            items = items[self.path[depth].0]["content"].as_array_mut().unwrap();
        }
        if !spans.is_empty() {
            items.push(json!({"type":"text","content":spans}));
            self.path[level].2 = self.path[level].2.saturating_add(1)
        }
    }
}
/// 对相交的文字区域计算并集，不允许一片重叠区域被反复扣除。
pub(crate) fn union_area(boxes: &[BBox]) -> f64 {
    let mut xs: Vec<_> = boxes.iter().flat_map(|b| [b[0], b[2]]).collect();
    xs.sort_unstable_by(f64::total_cmp);
    xs.dedup();
    let mut area = 0.;
    for pair in xs.windows(2) {
        let mut ys = boxes
            .iter()
            .filter(|b| b[0] < pair[1] && b[2] > pair[0])
            .map(|b| (b[1], b[3]))
            .collect::<Vec<_>>();
        ys.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut top = 0.;
        let mut bottom = f64::NEG_INFINITY;
        let mut height = 0.;
        for (y, b) in ys {
            if y <= bottom {
                bottom = bottom.max(b)
            } else {
                height += (bottom - top).max(0.);
                top = y;
                bottom = b
            }
        }
        area += (pair[1] - pair[0]) * (height + (bottom - top).max(0.))
    }
    area
}
