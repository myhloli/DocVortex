//! 跨阶段仅保留页面证据所需的图框、栏位和字形区间。
use super::*;
/// 对按横坐标切片的相交区域求覆盖面积，避免重复计算重叠的视觉对象。
pub(crate) fn coverage(b: Box4, boxes: &[Box4]) -> f64 {
    let rects = boxes
        .iter()
        .map(|&r| geo::intersection(b, r))
        .filter(|r| geo::nonempty(*r))
        .collect::<Vec<_>>();
    let mut xs = rects.iter().flat_map(|r| [r[0], r[2]]).collect::<Vec<_>>();
    xs.sort_by(f64::total_cmp);
    xs.dedup();
    let mut area = 0.;
    for &[left, right] in xs.array_windows::<2>() {
        let mut spans = rects
            .iter()
            .filter(|r| r[0] <= left && left < r[2])
            .map(|r| [r[1], r[3]])
            .collect::<Vec<_>>();
        spans.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut end = b[1];
        for [top, stop] in spans {
            area += (right - left) * (stop - end.max(top)).max(0.);
            end = end.max(stop);
        }
    }
    area
}

use sha2::{Digest, Sha256};

type Ranges = Vec<[usize; 2]>;
type Visual = (&'static str, Box4);
type Key = (&'static str, Box4, String);
#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct Row {
    pub bbox: Box4,
    pub angle: i32,
    pub glyphs: Ranges,
}
#[derive(Default, Serialize)]
pub(crate) struct Page {
    pub page_size: Size,
    pub source_rows: Vec<Row>,
    pub visual_sources: Vec<Visual>,
    #[serde(skip)]
    pub marginal_visual_keys: Vec<(Visual, Key)>,
    pub columns: BTreeMap<i32, Vec<Size>>,
    pub hard_breaks: Vec<(Ranges, Ranges, Box4)>,
    pub accepted_suppressed_glyphs: Ranges,
    pub visual_tables: Vec<regions::visual::Visual>,
    pub program_controls: Vec<Box4>,
    pub vector_summary: Option<(usize, usize, usize)>,
}
/// 两组有序半开字形区间是否存在共同字符。
pub(crate) fn intersects(a: &[[usize; 2]], b: &[[usize; 2]]) -> bool {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i][1] <= b[j][0] {
            i += 1
        } else if b[j][1] <= a[i][0] {
            j += 1
        } else {
            return true;
        }
    }
    false
}
/// 检查可执行语句；赋值后的第一个符号不能是等号。
pub(crate) fn statement(text: &str) -> bool {
    re!(r"(?i)\b(?:if|for|while|switch)\s*[(\[]|\b(?:int|void|float|double|const|constexpr|template|struct|class)\s+[A-Za-z_*&][^。！？]{0,90}[();{=]|\breturn\b[^.;。]{0,50};|\b\w+(?:\[[^\]]+\])?\s*=[^=;。！][^;。！]{0,84};").is_match(text)
}
/// 仅收集附近另有两条程序语句的控制行，便于区分展示公式与代码。
fn controls(lines: &[&Item], [w, h]: Size) -> Vec<Box4> {
    let headers = lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && re!(
                    r"(?i)^(?:for|if|while|switch)\s*[\[(].*(?:==|\+\+|&&|\|\||;.*;|\]\s*;|\)\s*\{)"
                )
                .is_match(l.text.trim_matches(ucd::is_space))
        })
        .collect::<Vec<_>>();
    if headers.is_empty() {
        return vec![];
    }
    let rows = lines
        .iter()
        .filter(|l| l.angle == 0 && statement(&l.text))
        .map(|l| l.ink())
        .collect::<Vec<_>>();
    headers
        .into_iter()
        .map(|l| l.ink())
        .filter(|b| {
            let mut heights = vec![];
            for &r in &rows {
                if (r[1] - b[1]).abs() <= 0.07 * h && geo::axis_overlap(*b, r, 0, true) >= 0.55 {
                    let y = round(r[1], 1);
                    if !heights.contains(&y) {
                        heights.push(y)
                    }
                }
            }
            heights.len() >= 3
        })
        .map(|[x, y, r, b]| [x / w, y / h, r / w, b / h])
        .collect()
}
/// 仅记录页边扁宽图形的位置，以百分之一页为单位识别重复兄弟页。
fn banner(b: Box4, [w, h]: Size) -> Option<Box4> {
    (w > 0.
        && h > 0.
        && b[2] - b[0] >= 0.45 * w
        && b[3] - b[1] <= 0.11 * h
        && (b[3] <= 0.135 * h || b[1] >= 0.865 * h))
        .then(|| std::array::from_fn(|i| round(b[i] / [w, h][i % 2], 2)))
}
/// 路径签名使用固定版本的元组、布尔值和颜色顺序，避免改变跨文档诊断指纹。
fn identity(paths: &[&PdfPathInfo], b: Box4) -> String {
    let structure = formula::vector::evidence::signature(paths, b);
    let mut ink = paths
        .iter()
        .map(|p| (p.segment_count, p.fill_rgba, p.stroke_visible))
        .collect::<Vec<_>>();
    ink.sort();
    let boolean = |v| if v { "True" } else { "False" };
    let rows = structure
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let p = row.as_array().unwrap();
            let coords = p[3..]
                .iter()
                .map(|v| format!("{:?}", v.as_f64().unwrap()))
                .collect::<Vec<_>>();
            format!(
                "({}, {}, {}, {})",
                p[0],
                boolean(p[1] == true),
                boolean(p[2] == true),
                coords.join(", ")
            )
        })
        .collect::<Vec<_>>();
    let ink = ink
        .iter()
        .map(|(n, c, stroke)| {
            let color = c.map_or_else(
                || "()".to_owned(),
                |[r, g, b, a]| format!("({r}, {g}, {b}, {a})"),
            );
            format!("({n}, {color}, {})", boolean(*stroke))
        })
        .collect::<Vec<_>>();
    hex::encode(Sha256::digest(
        format!("(({}), [{}])", rows.join(", "), ink.join(", ")).as_bytes(),
    ))
}
impl Page {
    /// 表格和图形认领之前保存原始正文行，扩展表单使用独立证据而不重复记录全页统计。
    pub fn capture(s: &Source, expanded: bool) -> Self {
        let mut p = Self {
            page_size: s.size,
            visual_tables: regions::visual::collect(s),
            vector_summary: (!expanded).then_some(s.summary),
            ..Default::default()
        };
        let lines = s
            .lines
            .iter()
            .filter(|l| !annotations::strong(&l.text))
            .collect::<Vec<_>>();
        p.rows(&lines, &[]);
        p
    }
    /// 明确的结构树正文可保留短行，否则要求字形总量与词数均能支撑正文判断。
    pub fn rows(&mut self, lines: &[&Item], explicit: &[[usize; 2]]) {
        self.program_controls = controls(lines, self.page_size);
        let mut body = vec![];
        for &l in lines {
            let Some(b) = geo::clip(Some(l.ink()), self.page_size) else {
                continue;
            };
            if !matches!(l.semantic_type.as_deref(), None | Some("text"))
                || l.caption_start
                || l.formula_candidate_only
            {
                continue;
            }
            let glyphs = tagged::ranges(l.chars.iter().filter_map(tagged::glyph));
            if glyphs.is_empty() {
                continue;
            }
            if !intersects(&glyphs, explicit) {
                if glyphs.iter().map(|[a, b]| b - a).sum::<usize>() < 8 {
                    continue;
                }
                let mut words = l
                    .text
                    .split(|c| !(ucd::is_alpha(c) || matches!(ucd::category(c), "Nl" | "No")))
                    .filter(|word| !word.is_empty());
                let Some(first) = words.next() else { continue };
                if words.next().is_none() && (first.is_ascii() || first.chars().count() < 6) {
                    continue;
                }
            }
            body.push(l);
            self.source_rows.push(Row {
                bbox: geo::rotate(b, self.page_size, l.angle),
                angle: l.angle,
                glyphs,
            });
        }
        for angle in body.iter().map(|l| l.angle).collect::<HashSet<_>>() {
            let lanes = layout::evidence(body.iter().copied(), self.page_size, angle, &[]);
            self.columns.insert(
                angle,
                lanes.lanes.iter().map(|l| [l.left, l.right]).collect(),
            );
        }
    }
    /// 只有相邻的两侧均为已知正文时，才把此处登记为不可跨越的段落边界。
    pub fn boundary(&mut self, left: &Item, right: &Item) {
        if [left, right].iter().all(|l| {
            matches!(l.semantic_type.as_deref(), Some("text") | None)
                && !l.layout_glyph_ranges.is_empty()
        }) {
            self.hard_breaks.push((
                left.layout_glyph_ranges.clone(),
                right.layout_glyph_ranges.clone(),
                geo::union_pair(left.bbox, right.bbox),
            ))
        }
    }
    /// 记录经裁切后仍占整页百分之二以上的源图像。
    pub fn visuals(&mut self, kind: &'static str, boxes: impl IntoIterator<Item = Box4>) {
        let size = self.page_size;
        self.visual_sources.extend(
            boxes
                .into_iter()
                .filter_map(|r| geo::clip(Some(r), size))
                .filter(|&b| geo::area(b) >= 0.02 * size[0] * size[1])
                .map(|b| (kind, b)),
        );
    }
    /// 贴齐页面上下边缘的通栏背景不计入正文插图。
    pub fn vectors(&mut self, boxes: impl IntoIterator<Item = Box4>) {
        let [w, h] = self.page_size;
        self.visuals(
            "矢量图组",
            boxes.into_iter().filter(|b| {
                !(b[0] <= 0.01 * w
                    && b[2] >= 0.99 * w
                    && (b[1] <= 0.01 * h && b[3] <= 0.1 * h || b[1] >= 0.9 * h && b[3] >= 0.99 * h))
            }),
        )
    }
    /// 当页边图案具备独立绘图成员时附加结构和笔墨指纹，题图不参与去重。
    pub fn marginal_vectors(&mut self, paths: &[PdfPathInfo], protected: &[Box4]) {
        for &(kind, b) in &self.visual_sources {
            if kind != "矢量图组" || protected.iter().any(|&r| geo::overlap(b, r, false) >= 0.85)
            {
                continue;
            }
            let Some(pos) = banner(b, self.page_size) else {
                continue;
            };
            let members = paths
                .iter()
                .filter(|p| {
                    p.bbox[3] - p.bbox[1] >= 0.05 * (b[3] - b[1])
                        && geo::area(p.bbox) >= 0.002 * geo::area(b)
                        && geo::overlap(p.bbox, b, false) >= 0.95
                })
                .collect::<Vec<_>>();
            if members.len() >= 2 {
                self.marginal_visual_keys
                    .push(((kind, b), (kind, pos, identity(&members, b))))
            }
        }
    }
    /// 投影的引线框回到原始位图位置，排除文字背景、遮挡的内图与已有标题的图像。
    pub fn rasters(&mut self, s: &Source, images: &[Box4], captions: &[Box4]) {
        let r = &s.raster;
        let boxes = images
            .iter()
            .filter(|&&b| !graphics::raster::background(s, b))
            .map(|&b| {
                r.callouts
                    .iter()
                    .rev()
                    .find(|v| v.1 == b)
                    .map_or(b, |v| v.0)
            })
            .collect::<Vec<_>>();
        let hidden = if r.composites.is_empty() {
            vec![]
        } else {
            graphics::raster::composites::occluded(s, &boxes)
        };
        self.visuals("位图", boxes.into_iter().filter(|b| !hidden.contains(b)));
        let Some(keys) = &r.fingerprints else { return };
        for &(kind, b) in &self.visual_sources {
            if kind != "位图"
                || captions
                    .iter()
                    .chain(r.callouts.iter().map(|v| &v.0))
                    .chain(r.captions.iter().map(|v| &v.0))
                    .any(|&q| geo::overlap(b, q, false) >= 0.85)
            {
                continue;
            }
            if let Some(pos) = banner(b, self.page_size)
                && let Some((_, key)) = keys.iter().rev().find(|(v, k)| *v == b && !k.is_empty())
            {
                self.marginal_visual_keys
                    .push(((kind, b), (kind, pos, key.clone())))
            }
        }
    }
}
pub(crate) mod output;
