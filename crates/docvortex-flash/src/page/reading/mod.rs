//! 把完整图表、面板、行内小图和单行片段映射成临时投影，排序后还原为物理成员。
use super::*;
use assembly::merge::{depth, width};
use docvortex_common::xycut;
use indexmap::IndexMap;
pub(crate) mod order;
mod panels;
type Groups = Vec<Vec<usize>>;
/// 顶边优先，左边次之，完全相同时保留原始次序。
fn yx(a: Box4, b: Box4) -> std::cmp::Ordering {
    a[1].total_cmp(&b[1]).then_with(|| a[0].total_cmp(&b[0]))
}
struct Body<'a> {
    bs: &'a [Assembled],
    ids: Vec<usize>,
    used: BTreeSet<usize>,
}
struct Projection {
    b: Box4,
    ids: Vec<usize>,
    single: bool,
}
impl Body<'_> {
    /// 返回尚未进入组合的正文成员。
    fn available(&self) -> impl Iterator<Item = usize> + '_ {
        self.ids.iter().copied().filter(|i| !self.used.contains(i))
    }
    /// 对同一轮判定一起占用成员，不改变行检测顺序。
    fn add(&mut self, groups: &mut Groups, more: Groups) {
        self.used.extend(more.iter().flatten().copied());
        groups.extend(more)
    }
    /// 图表和已经证实的面板组整体参与栏切分，独立单栏小图允许使用正文栏的宽度。
    fn regions(&mut self, mut groups: Groups, size: Size) -> Vec<Projection> {
        panels::numbered(self, &mut groups);
        self.add(&mut groups, panels::headings(self));
        self.add(&mut groups, panels::steps(self));
        self.add(&mut groups, panels::cards(self));
        let bs = self.bs;
        let layout = layout::evidence(
            self.ids
                .iter()
                .map(|&i| &bs[i])
                .filter(|v| v.kind() == "text" && v.members.len() >= 3)
                .flat_map(|v| &v.members),
            size,
            0,
            &[],
        );
        groups
            .into_iter()
            .map(|ids| {
                let mut b = self.bounds(&ids);
                if let [lane] = &layout.lanes[..]
                    && lane.left <= b[0]
                    && b[0] < b[2]
                    && b[2] <= lane.right
                    && !self.ids.iter().any(|&i| {
                        !ids.contains(&i)
                            && matches!(
                                bs[i].kind(),
                                "text" | "paragraph_title" | "image" | "table" | "code"
                            )
                            && geo::axis_overlap(bs[i].bbox(), b, 1, true) >= 0.1
                    })
                {
                    b[0] = lane.left;
                    b[2] = lane.right;
                }
                Projection {
                    b,
                    ids,
                    single: false,
                }
            })
            .collect()
    }
    /// 非空成员取各自真实物理框的并集。
    fn bounds(&self, ids: &[usize]) -> Box4 {
        union(ids.iter().map(|&i| self.bs[i].bbox())).unwrap()
    }
    /// 按图片原始行号查找文字。每个段落只能被第一条匹配的行内图占用。
    fn inline(&mut self, size: Size) -> Vec<Projection> {
        let bs = self.bs;
        let mut images = BTreeMap::<i64, Vec<usize>>::new();
        for i in self.available() {
            if bs[i].kind() == "image"
                && let Some(k) = bs[i].value["_inline_visual_row_id"].as_i64()
            {
                images.entry(k).or_default().push(i)
            }
        }
        let mut out = vec![];
        for (k, mut ids) in images {
            let n = ids.len();
            ids.extend(self.available().filter(|&i| {
                bs[i].kind() == "text" && bs[i].array("_visual_row_ids").iter().any(|v| *v == k)
            }));
            if n == ids.len() {
                continue;
            }
            self.used.extend(ids.iter().copied());
            let key = |i: usize| {
                let v = &bs[i];
                let b = if v.kind() == "text" {
                    v.local_rows().next()
                } else {
                    None
                }
                .unwrap_or_else(|| geo::rotate(v.bbox(), size, v.direction()));
                (b[0], b[1], v.kind() != "image")
            };
            ids.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap());
            out.push(Projection {
                b: self.bounds(&ids),
                ids,
                single: false,
            });
        }
        out
    }
    /// 普通单行文字按同一局部方向的横坐标排序。独立元素仍先于临时组合进入投影器。
    fn project(mut self, groups: Groups, size: Size) -> Vec<Projection> {
        let mut virtuals = self.regions(groups, size);
        virtuals.extend(self.inline(size));
        let mut rows = IndexMap::<i64, Vec<usize>>::new();
        for i in self.available() {
            if let Some(k) = self.bs[i].value["_single_run_row_id"].as_i64() {
                rows.entry(k).or_default().push(i)
            }
        }
        for mut ids in rows.into_values().filter(|v| v.len() > 1) {
            self.used.extend(ids.iter().copied());
            let angle = self.bs[ids[0]].direction();
            let key = |i: usize| geo::rotate(self.bs[i].bbox(), size, angle);
            ids.sort_by(|&i, &j| key(i)[..2].partial_cmp(&key(j)[..2]).unwrap());
            virtuals.push(Projection {
                b: self.bounds(&ids),
                ids,
                single: false,
            });
        }
        self.available()
            .map(|i| Projection {
                b: self.bs[i].bbox(),
                ids: vec![i],
                single: true,
            })
            .chain(virtuals)
            .collect()
    }
}
/// 行首编号独占一行时，只有存在横向紧邻且跨栏判定会改变的公式对才改用拆分宽度中位数。
fn root_width(bs: &[Assembled], groups: &[Projection]) -> Option<f64> {
    let mut widths = vec![];
    let mut math = vec![];
    for g in groups {
        if g.single {
            let v = &bs[g.ids[0]];
            if v.kind() == "equation" {
                math.push(g.b)
            }
            if v.members.len() > 1 && v.members[0].numbered_run_in_start && v.angle() == 0 {
                widths.push(width(v.members[0].bbox));
                widths.push(width(union(v.members[1..].iter().map(|l| l.bbox)).unwrap()));
                continue;
            }
        }
        widths.push(width(g.b));
    }
    if widths.len() == groups.len() {
        return None;
    }
    let m = median(widths);
    let low = xycut::DEFAULT_BETA * median(groups.iter().map(|g| width(g.b)).collect());
    let high = xycut::DEFAULT_BETA * m;
    math.iter()
        .any(|&b| {
            (low..high).contains(&width(b))
                && math.iter().any(|&a| {
                    (0.0..=depth(a).min(depth(b))).contains(&(b[0] - a[2]))
                        && geo::axis_overlap(a, b, 1, true) >= 0.75
                })
        })
        .then_some(m)
}
/// 先排除页边，随后让图表组合与正文同时接受投影切分，最后修正局部倒序。
pub(crate) fn sort(bs: &mut [Assembled], size: Size, regions: Groups) -> Vec<usize> {
    let (top, body, bottom) = order::split(bs, size);
    let ids = body.iter().copied().collect::<BTreeSet<_>>();
    let mut groups = vec![];
    let mut used = BTreeSet::new();
    for mut r in regions {
        r.retain(|i| ids.contains(i));
        if r.len() < 2 || r.iter().any(|i| used.contains(i)) {
            continue;
        }
        for &i in &r {
            used.insert(i);
            bs[i].value["_visual_annotation_region_member"] = json!(true)
        }
        groups.push(r);
    }
    let projected = Body {
        bs,
        ids: body,
        used,
    }
    .project(groups, size);
    let boxes = projected.iter().map(|g| Some(g.b)).collect::<Vec<_>>();
    let config = xycut::Config {
        root_median_width: root_width(bs, &projected),
        ..Default::default()
    };
    let mut out = xycut::order(&boxes, config)
        .into_iter()
        .flat_map(|i| projected[i].ids.iter().copied())
        .collect::<Vec<_>>();
    order::stabilize(bs, size, &mut out);
    formula::peers::markers(bs, &mut out);
    let mut result = order::marginal(bs, size, top);
    result.extend(out);
    result.extend(order::marginal(bs, size, bottom));
    result
}

mod amend;
pub(super) use amend::finish;

/// 不经过最终分栏，单独核对带正文屏障的编号面板分组结果。
#[cfg(feature = "validation")]
pub(crate) fn observed_panels(bs: &[Assembled], mut groups: Groups) -> Groups {
    let body = Body {
        bs,
        ids: (0..bs.len()).collect(),
        used: BTreeSet::new(),
    };
    panels::numbered(&body, &mut groups);
    groups
}

/// 原版直接调用会附带先前占用的块编号，面板识别不再处理这些对象。
#[cfg(feature = "validation")]
pub(crate) fn observed_headings(bs: &[Assembled], used: BTreeSet<usize>) -> Groups {
    let body = Body {
        bs,
        ids: (0..bs.len()).collect(),
        used,
    };
    panels::headings(&body)
}
