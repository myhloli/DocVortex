//! 最终块和页面证据的独立核对。保留原始物理坐标，诊断之前不抹除字形身份。
use super::*;
use docvortex_schema::{Diagnostic, RawBlock};
use serde_json::Value;
use std::collections::BTreeSet;
pub(crate) const TEXT: &str = "pdf_layout_text_ownership";
pub(crate) const VISUAL: &str = "pdf_layout_missing_visual";
pub(crate) const READING: &str = "pdf_layout_reading_boundary";
pub(crate) const TABLE: &str = "pdf_layout_visual_role_conflict";
/// 按原版的一位小数输出点坐标，诊断文本同时属于公共协议。
fn region([x, y, r, b]: Box4) -> String {
    format!("({x:0.1}, {y:0.1}, {r:0.1}, {b:0.1}) pt")
}
/// 手工结构子节点和普通分析块共用半开区间，不重复计算同一父子关系中的成员。
fn collect(v: &RawBlock, ranges: &mut Ranges) {
    if let Some(r) = v.get("_layout_glyph_ranges").and_then(Value::as_array) {
        ranges.extend(
            r.iter()
                .filter_map(|v| Some([v[0].as_u64()? as usize, v[1].as_u64()? as usize])),
        );
    }
    if let Some(children) = v.get("content").and_then(Value::as_array) {
        for child in children
            .iter()
            .filter_map(Value::as_object)
            .filter(|v| v.contains_key("bbox"))
        {
            collect(child, ranges)
        }
    }
}
/// 合并所有子节点传递而来的成员。
pub(crate) fn glyphs(v: &RawBlock) -> Ranges {
    let mut r = vec![];
    collect(v, &mut r);
    lines::combined(r, [])
}
/// 对外返回前移除全部证据私有字段；不影响行内片段。
pub(crate) fn discard(v: &mut RawBlock) {
    v.remove("_layout_glyph_ranges");
    v.remove("_tagged_line_boxes");
    if let Some(children) = v.get_mut("content").and_then(Value::as_array_mut) {
        for child in children
            .iter_mut()
            .filter_map(Value::as_object_mut)
            .filter(|v| v.contains_key("bbox"))
        {
            discard(child)
        }
    }
}
struct Output<'a> {
    b: Box4,
    k: &'a str,
    members: Ranges,
    angle: i32,
    visual: bool,
}
impl<'a> Output<'a> {
    /// 将千分坐标还原为页内点坐标，表格仅在保留图面时计入可见覆盖。
    fn read(v: &'a RawBlock, [w, h]: Size) -> Option<Self> {
        let [x, y, r, b] = assembly::bounds(v.get("bbox")?)?;
        let k = v.get("type")?.as_str()?;
        let visual = matches!(k, "image" | "chart" | "equation" | "image_block")
            || k == "table"
                && v.get("image_base64")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
        Some(Self {
            b: [x * w, y * h, r * w, b * h],
            k,
            angle: v.get("angle").and_then(Value::as_i64).unwrap_or(0) as i32,
            members: glyphs(v),
            visual,
        })
    }
}
/// 仅承认横向覆盖六成且归属唯一的栏目。
fn lane(b: Box4, columns: &[Size]) -> Option<usize> {
    let mut matches = columns
        .iter()
        .enumerate()
        .filter(|(_, c)| b[2].min(c[1]) - b[0].max(c[0]) >= 0.6 * (b[2] - b[0]));
    let i = matches.next()?.0;
    matches.next().is_none().then_some(i)
}
/// 两行字高相近并且在阅读方向上相邻。
fn adjacent(a: Box4, b: Box4) -> bool {
    let h = (a[3] - a[1]).max(b[3] - b[1]);
    (0.35 * h..=2.5 * h).contains(&(geo::center(b)[1] - geo::center(a)[1]))
        && geo::axis_overlap(a, b, 0, true) >= 0.4
}
/// 在合法的页面内遍历真实字形身份，不把相邻区间的空隙算入成员。
fn indices(ranges: &[[usize; 2]]) -> impl Iterator<Item = usize> + '_ {
    ranges.iter().flat_map(|&[l, r]| l..r)
}
impl Page {
    /// 同一物理字形被两个不嵌套的块重复使用或未被接收时，复核同栏内连续源行。
    fn text_conflict(&self, blocks: &[Output]) -> Option<String> {
        if self.source_rows.is_empty() {
            return None;
        }
        let mut owners = HashMap::<usize, Vec<usize>>::new();
        let mut duplicate = HashSet::new();
        for (j, p) in blocks.iter().enumerate() {
            for id in indices(&p.members) {
                let prior = owners.entry(id).or_default();
                if prior.iter().any(|&i| {
                    geo::overlap(blocks[i].b, p.b, false) < 0.99
                        && geo::overlap(p.b, blocks[i].b, false) < 0.99
                }) {
                    duplicate.insert(id);
                }
                prior.push(j);
            }
        }
        let suppressed = indices(&self.accepted_suppressed_glyphs).collect::<HashSet<_>>();
        let mut lanes = indexmap::IndexMap::<(i32, Option<usize>), Vec<&Row>>::new();
        for r in &self.source_rows {
            let col = self.columns.get(&r.angle).and_then(|cs| lane(r.bbox, cs));
            lanes.entry((r.angle, col)).or_default().push(r);
        }
        for ((angle, col), mut rows) in lanes {
            rows.sort_by(|a, b| {
                a.bbox[1]
                    .total_cmp(&b.bbox[1])
                    .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
            });
            let mut previous = None::<(Box4, usize, usize)>;
            for row in rows {
                let n = row.glyphs.iter().map(|[a, b]| b - a).sum::<usize>();
                let bad = indices(&row.glyphs)
                    .filter(|i| {
                        duplicate.contains(i) || !owners.contains_key(i) && !suppressed.contains(i)
                    })
                    .count();
                if blocks.is_empty() && bad > 0 {
                    let pos = region(geo::inverse(row.bbox, self.page_size, angle));
                    return Some(format!(
                        "可见正文源行 {bad}/{n} 个字形无归属，页面未输出内容，区域 {pos}"
                    ));
                }
                if bad * 2 <= n {
                    previous = None;
                    continue;
                }
                if let Some((b, count, total)) = previous
                    && (col.is_some() || self.columns.get(&angle).is_none_or(|v| v.len() < 2))
                    && adjacent(b, row.bbox)
                {
                    let pos = region(geo::inverse(
                        geo::union_pair(b, row.bbox),
                        self.page_size,
                        angle,
                    ));
                    return Some(format!(
                        "两条连续正文源行的异常字形为 {count}/{total}、{bad}/{n}，区域 {pos}"
                    ));
                }
                previous = Some((row.bbox, bad, n));
            }
        }
        None
    }
    /// 诊断普通缺图和大面积缺图。矢量大图允许同一区域的表结构单独承接。
    fn visual_conflict(&self, blocks: &[Output], major: bool) -> Option<String> {
        let page = self.page_size[0] * self.page_size[1];
        if page <= 0. {
            return None;
        }
        let covers = blocks
            .iter()
            .filter(|v| v.visual)
            .map(|v| v.b)
            .collect::<Vec<_>>();
        let mut all = covers.clone();
        if major {
            all.extend(blocks.iter().filter(|v| v.k == "table").map(|v| v.b))
        }
        for &(kind, b) in &self.visual_sources {
            let area = geo::area(b);
            let ratio = area / page;
            if area <= 0. || major && ratio > 0.85 {
                continue;
            }
            let covered = coverage(
                b,
                if major && kind == "矢量图组" {
                    &all
                } else {
                    &covers
                },
            ) / area;
            if covered >= 0.5 {
                continue;
            }
            let detail = format!(
                "占整页 {:0.1}%，图面覆盖 {:0.1}%",
                ratio * 100.,
                covered * 100.
            );
            let pos = region(b);
            if !major {
                return Some(format!("{kind}框{detail}，区域 {pos}"));
            }
            if ratio * (1. - covered) >= 0.15 {
                return Some(format!("大面积{kind}缺失（{detail}），区域 {pos}"));
            }
        }
        None
    }
    /// 高度重叠的图片不得掩盖证据充分、却没有表格容器的规则网格。
    fn table_conflict(&self, blocks: &[Output]) -> Option<String> {
        let images = blocks
            .iter()
            .filter(|v| matches!(v.k, "image" | "chart" | "image_block"))
            .map(|v| v.b)
            .collect::<Vec<_>>();
        if images.is_empty() {
            return None;
        }
        let tables = blocks
            .iter()
            .filter(|v| v.k == "table")
            .map(|v| v.b)
            .collect::<Vec<_>>();
        for v in &self.visual_tables {
            let area = geo::area(v.bbox);
            if coverage(v.bbox, &images) >= 0.9 * area && coverage(v.bbox, &tables) < 0.75 * area {
                return Some(format!(
                    "原生表区的{}支持 {} 行及至少 {} 列，图件覆盖表区且缺少对应表格容器，区域 {}",
                    v.support,
                    v.rows,
                    v.columns,
                    region(v.bbox)
                ));
            }
        }
        None
    }
    /// 分栏中的正文行需确有三条不同基线，排除图表、标题和页边遮挡产生的伪栏。
    fn support(
        &self,
        angle: i32,
        columns: &[Size],
        local: &[(&Output, Box4)],
        cuts: &[f64],
    ) -> HashSet<usize> {
        let obstacles = local
            .iter()
            .filter(|(p, _)| {
                p.visual
                    || matches!(
                        p.k,
                        "table" | "doc_title" | "paragraph_title" | "header" | "footer" | "caption"
                    )
            })
            .map(|v| v.1)
            .collect::<Vec<_>>();
        let mut bands = HashMap::<usize, [BTreeSet<i64>; 2]>::new();
        for row in self.source_rows.iter().filter(|r| r.angle == angle) {
            if obstacles
                .iter()
                .any(|&b| geo::overlap(row.bbox, b, false) >= 0.6)
            {
                continue;
            }
            if let Some(k) = lane(row.bbox, columns) {
                let y = geo::center(row.bbox)[1];
                bands.entry(cuts.partition_point(|&v| v <= y)).or_default()[k]
                    .insert((round(y, 1) * 10.).round() as i64);
            }
        }
        bands
            .into_iter()
            .filter_map(|(i, [a, b])| {
                (a.len() >= 3 && b.len() >= 3 && a.first().max(b.first()) <= a.last().min(b.last()))
                    .then_some(i)
            })
            .collect()
    }
    /// 硬段界要求左右双方都有相同原字来源；双栏回跳则必须位于无跨栏块的同一正文带中。
    fn reading_conflict(&self, blocks: &[Output]) -> Option<String> {
        for (before, after, b) in &self.hard_breaks {
            if blocks.iter().any(|p| {
                p.k == "text" && intersects(before, &p.members) && intersects(after, &p.members)
            }) {
                return Some(format!(
                    "最终正文块跨过两条源行之间的硬段界，区域 {}",
                    region(*b)
                ));
            }
        }
        for (&angle, columns) in &self.columns {
            if columns.len() != 2 || columns[0][1] >= columns[1][0] {
                continue;
            }
            let local = blocks
                .iter()
                .map(|p| (p, geo::rotate(p.b, self.page_size, angle)))
                .collect::<Vec<_>>();
            let mut cuts = local
                .iter()
                .filter(|(v, b)| {
                    matches!(
                        v.k,
                        "doc_title"
                            | "paragraph_title"
                            | "image"
                            | "chart"
                            | "table"
                            | "equation"
                            | "text"
                    ) && columns
                        .iter()
                        .all(|&[l, r]| b[2].min(r) - b[0].max(l) >= 0.25 * (r - l))
                })
                .map(|(_, b)| geo::center(*b)[1])
                .collect::<Vec<_>>();
            cuts.sort_by(f64::total_cmp);
            let supported = self.support(angle, columns, &local, &cuts);
            let mut bands = indexmap::IndexMap::<usize, Vec<(usize, Box4)>>::new();
            for (p, b) in local {
                if p.k != "text" || p.angle != angle {
                    continue;
                }
                let Some(k) = lane(b, columns) else { continue };
                let band = cuts.partition_point(|&y| y <= geo::center(b)[1]);
                if !supported.contains(&band) {
                    continue;
                }
                let switches = bands.entry(band).or_default();
                if switches.last().is_none_or(|v| v.0 != k) {
                    switches.push((k, b))
                }
            }
            for seq in bands.values() {
                for &[(k, a), (_, b), (_, c)] in seq.array_windows::<3>() {
                    if a[3].max(b[3]) <= c[1] {
                        continue;
                    }
                    let side = geo::union_pair(a, c);
                    if geo::axis_overlap(side, b, 1, true) > 0. {
                        let names = if k == 0 {
                            "左→右→左"
                        } else {
                            "右→左→右"
                        };
                        let pos = region(geo::inverse(
                            geo::union_pair(side, b),
                            self.page_size,
                            angle,
                        ));
                        return Some(format!("同一双栏正文带的输出顺序为 {names}，区域 {pos}"));
                    }
                }
            }
        }
        None
    }
    /// 诊断按固定先后保留每类的第一处冲突，严重缺图原因另送布局评分。
    pub(crate) fn diagnose(
        &self,
        blocks: &[RawBlock],
        n: usize,
    ) -> (Vec<Diagnostic>, Option<String>) {
        let out = blocks
            .iter()
            .filter_map(|v| Output::read(v, self.page_size))
            .collect::<Vec<_>>();
        let issues = [
            (TEXT, self.text_conflict(&out)),
            (VISUAL, self.visual_conflict(&out, false)),
            (READING, self.reading_conflict(&out)),
            (TABLE, self.table_conflict(&out)),
        ];
        let diagnostics = issues
            .into_iter()
            .filter_map(|(code, msg)| Some(Diagnostic::new(code, msg?, Some(n))))
            .collect();
        (diagnostics, self.visual_conflict(&out, true))
    }
}
/// 同一页的重复图案只计一次。达到三页的边缘背景不作为缺图报告。
pub(crate) fn suppress(pages: &mut [Page]) {
    if pages.len() < 3 {
        return;
    }
    let key = |k: &Key| {
        (
            k.0,
            k.1.map(|v| if v == 0. { 0 } else { v.to_bits() }),
            k.2.clone(),
        )
    };
    let mut seen = HashMap::new();
    for p in &*pages {
        let unique = p
            .marginal_visual_keys
            .iter()
            .map(|v| key(&v.1))
            .collect::<HashSet<_>>();
        for k in unique {
            *seen.entry(k).or_insert(0usize) += 1
        }
    }
    for p in pages {
        p.visual_sources.retain(|v| {
            p.marginal_visual_keys
                .iter()
                .rev()
                .find(|(k, _)| k == v)
                .is_none_or(|(_, k)| seen[&key(k)] < 3)
        });
    }
}
