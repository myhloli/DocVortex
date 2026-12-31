//! 按评分稳定归并已确认候选，将带框表格、填充区域和后续的无框表格合成唯一的页面序列。
use super::*;
use bands::Edge;
use docvortex_core::table_merge as engine;
pub(crate) type Owners = BTreeMap<i64, Vec<(Box4, bool)>>;
#[derive(Default)]
pub(super) struct Audit {
    #[cfg(feature = "validation")]
    pub log: Option<serde_json::Value>,
}
impl Audit {
    /// 普通构建不序列化临时结构。验收构建只在显式请求时记录。
    #[inline]
    pub(super) fn put(&mut self, key: &str, data: &impl Serialize) {
        #[cfg(feature = "validation")]
        if let Some(obj) = &mut self.log {
            obj[key] = serde_json::json!(data)
        }
        #[cfg(not(feature = "validation"))]
        let _ = (key, data);
    }
    #[cfg(feature = "validation")]
    /// 按方向追加候选，保留空页和不同书写方向的先后。
    pub(super) fn push(&mut self, key: &str, items: impl Iterator<Item = serde_json::Value>) {
        if let Some(obj) = &mut self.log {
            obj[key].as_array_mut().unwrap().extend(items)
        }
    }
}
impl From<Candidate> for engine::Candidate {
    /// 只向几何合并器提交规则候选的基础字段；已确认的特殊网格不经过此处。
    fn from(c: Candidate) -> Self {
        Self {
            bbox: c.bbox,
            local: c.local_bbox,
            angle: c.angle,
            core: c.core_bbox,
            score: c.score,
            members: engine::Members::plain(c.line_indices.into_iter().collect()),
            annotations: c
                .annotations
                .into_iter()
                .map(|a| engine::Annotation {
                    kind: a.kind,
                    bbox: a.bbox,
                    members: a.line_indices.into_iter().collect(),
                    rows: a.line_bboxes.into_iter().collect(),
                })
                .collect(),
        }
    }
}
impl From<engine::Candidate> for Candidate {
    /// 完成共享网格合并后再展开所有成员，分离注释与核心归属。
    fn from(c: engine::Candidate) -> Self {
        Self {
            bbox: c.bbox,
            local_bbox: c.local,
            angle: c.angle,
            core_bbox: c.core,
            score: c.score,
            line_indices: c.members.values().collect(),
            annotations: c
                .annotations
                .into_iter()
                .map(|a| Annotation {
                    kind: a.kind,
                    bbox: a.bbox,
                    line_indices: a.members.into_iter().collect(),
                    line_bboxes: a.rows.into_iter().collect(),
                })
                .collect(),
            ..Default::default()
        }
    }
}
/// 跨方向汇总候选之前，按同方向的网格轨道扩张，保持分数相同时的原生成次序。
fn build(
    v: &View,
    s: &Source,
    excluded: &[Box4],
    filled: &[Candidate],
    tiled_at: usize,
    edges: &mut Vec<Edge>,
    audit: &mut Audit,
) -> Vec<engine::Candidate> {
    let local = excluded
        .iter()
        .chain(filled.iter().map(|c| &c.bbox))
        .map(|&b| {
            let d = 2.5 * v.em;
            expand(
                geo::rotate(b, v.size, v.angle),
                if filled[tiled_at..].iter().any(|c| c.bbox == b) {
                    d.min(0.01 * s.size[0])
                } else {
                    d
                },
            )
        })
        .collect::<Vec<_>>();
    let mut all = local.clone();
    all.extend(
        s.snap
            .objects
            .form_bboxes
            .iter()
            .map(|&b| geo::rotate(b, v.size, v.angle)),
    );
    let mut drafts = bands::drafts(v, s, &local, edges);
    let groups = rules::grids(&v.axes, v.em);
    let closed = closed::build(s, v, &all, excluded, &groups);
    #[cfg(feature = "validation")]
    if audit.log.is_some() {
        audit.push(
            "captions",
            std::iter::once(serde_json::json!([
                v.angle,
                v.captions
                    .iter()
                    .map(|f| f.line.source_index)
                    .collect::<Vec<_>>()
            ])),
        );
        audit.push("drafts", drafts.iter().map(bands::Draft::project));
        audit.push("closed", closed.iter().map(|c| serde_json::json!(c)));
    }
    #[cfg(not(feature = "validation"))]
    let _ = audit;
    let mut out = vec![];
    prose::filter(s, &mut drafts, &closed);
    if !drafts.is_empty() {
        let grids = groups
            .iter()
            .filter_map(|g| union(g.iter().map(|r| r.bbox)))
            .filter(|&b| !local.iter().any(|&p| geo::overlap(b, p, true) >= 0.5))
            .collect::<Vec<_>>();
        let rows = v
            .rows
            .iter()
            .map(|r| {
                (
                    r.center,
                    r.fragments
                        .iter()
                        .map(|f| (f.line.source_index, f.b))
                        .collect(),
                )
            })
            .collect();
        let mut grid = engine::GridContext::new(grids, rows, v.size, v.angle, v.em);
        for d in &drafts {
            #[cfg(feature = "validation")]
            if audit.log.is_some() {
                audit.push("kept", std::iter::once(d.project()))
            }
            let mut c = d.materialize(v).into();
            if let Some(g) = &mut grid {
                g.expand(&mut c)
            }
            out.push(c)
        }
    }
    #[cfg(feature = "validation")]
    if audit.log.is_some() {
        audit.push("kept", closed.iter().map(|c| serde_json::json!(c)))
    }
    out.extend(closed.into_iter().map(engine::Candidate::from));
    out
}
/// 汇集嵌套填充、背景瓷砖和横竖线三类表格。重复区域优先保留底纹网格。
pub(super) fn rules_and_fills(
    s: &Source,
    excluded: &[Box4],
    edges: &mut BTreeMap<i32, Vec<Edge>>,
    audit: &mut Audit,
) -> Vec<Candidate> {
    let mut base = nested(&s.snap.paths, s.size, excluded);
    let tiled = tiled(s, excluded);
    audit.put("nested", &base);
    audit.put("tiled", &tiled);
    base.retain(|c| {
        !tiled
            .iter()
            .any(|r| geo::overlap(c.bbox, r.bbox, true) >= 0.9)
    });
    let start = base.len();
    base.extend(tiled);
    let mut candidates = vec![];
    for angle in s.lines.iter().map(|l| l.angle).collect::<BTreeSet<_>>() {
        let v = View::new(s, angle);
        candidates.extend(build(
            &v,
            s,
            excluded,
            &base,
            start,
            edges.entry(angle).or_default(),
            audit,
        ))
    }
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut merger = engine::Merger::default();
    for c in candidates {
        merger.push(c)
    }
    let merged = merger
        .finish()
        .into_iter()
        .map(Candidate::from)
        .collect::<Vec<_>>();
    audit.put("merged", &merged);
    let filled = base.iter().map(|c| c.bbox).collect::<Vec<_>>();
    base.extend(
        merged
            .into_iter()
            .filter(|c| !filled.iter().any(|&b| geo::overlap(c.bbox, b, true) >= 0.2)),
    );
    base
}
/// 文档内未指定题名归属字典的表格判断仍与公开布局走相同的检测路径。
pub(crate) fn detect(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    find(s, excluded, &[], None, &mut Audit::default())
}
/// 汇总整页候选，保留各类打分、网格和标注，仅在最后按原始页面位置排序。
pub(super) fn find(
    s: &Source,
    excluded: &[Box4],
    graphics: &[Box4],
    owners: Option<&mut Owners>,
    audit: &mut Audit,
) -> Vec<Candidate> {
    let mut edges = BTreeMap::new();
    let mut base = rules_and_fills(s, excluded, &mut edges, audit);
    let shaded = shaded::detect(s, excluded);
    audit.put("shaded", &shaded);
    base.extend(shaded);
    let mut recovered = open::detect(s, excluded);
    audit.put("open", &recovered);
    open::reconcile(&mut base, &mut recovered);
    let mut newer = numeric::years(s, excluded);
    audit.put("year", &newer);
    let mut numeric = numeric::aligned(s, excluded);
    audit.put("numeric", &numeric);
    numeric.retain(|n| {
        !base.iter().chain(&recovered).any(|c| {
            geo::overlap(c.core(), n.bbox, true) >= 0.9
                && width(c.bbox) >= 0.95 * width(n.bbox)
                && height(c.bbox) >= 0.85 * height(n.bbox)
        })
    });
    let metrics = numeric::metrics(s, excluded);
    audit.put("metric", &metrics);
    newer.extend(metrics);
    newer.extend(numeric);
    numeric::replace(&mut base, &mut recovered, newer);
    base.extend(recovered);
    let avoid = excluded
        .iter()
        .copied()
        .chain(base.iter().map(Candidate::core))
        .collect::<Vec<_>>();
    let short = captioned::short(s, excluded, audit);
    audit.put("short", &short);
    base.extend(short);
    let blank = captioned::bounded_pairs(s, excluded, true);
    audit.put("blank", &blank);
    base.extend(blank);
    let unruled = numeric::unruled(s, &avoid);
    audit.put("unruled", &unruled);
    base.extend(unruled);
    let mixed = mixed::detect(s, &avoid);
    audit.put("mixed", &mixed);
    base.extend(mixed);
    let paired = captioned::bounded_pairs(s, &avoid, false);
    audit.put("pair", &paired);
    base.extend(paired);
    let clipped = captioned::clipped(s, &avoid)
        .into_iter()
        .collect::<Vec<_>>();
    audit.put("clipped", &clipped);
    base.extend(clipped);
    let mut base = join::groups(s, base);
    audit.put("joined", &base);
    for c in &mut base {
        join::trim(s, c)
    }
    let o = &s.snap.objects;
    let obstacles = s
        .images
        .iter()
        .chain(&o.form_bboxes)
        .chain(&o.signature_bboxes)
        .copied()
        .collect::<Vec<_>>();
    let occupied = obstacles
        .iter()
        .copied()
        .chain(base.iter().map(Candidate::core))
        .collect::<Vec<_>>();
    let mut fixed = excluded
        .iter()
        .copied()
        .filter(|b| !graphics.contains(b))
        .chain(occupied.iter().copied())
        .collect::<Vec<_>>();
    let stripes = stripes::detect(s, &fixed, graphics);
    audit.put("stripes", &stripes);
    fixed.extend(stripes.iter().map(|c| c.bbox));
    let avoid = excluded
        .iter()
        .copied()
        .chain(occupied)
        .chain(stripes.iter().map(|c| c.bbox))
        .collect::<Vec<_>>();
    base.extend(stripes);
    let labels = stripes::labels(s, &avoid);
    audit.put("labels", &labels);
    base.extend(labels);
    let separate = independent::detect(s, &fixed, graphics);
    audit.put("independent", &separate);
    base.extend(separate);
    let avoid = excluded
        .iter()
        .copied()
        .chain(obstacles)
        .collect::<Vec<_>>();
    let period = periods::detect(s, &avoid, &base);
    audit.put("period", &period);
    base.extend(period);
    binding::continuations(s, &mut base);
    binding::short(s, &mut base);
    base.sort_by(Candidate::order);
    if let Some(entries) = owners {
        binding::rules(s, &base, edges, entries)
    }
    base
}
