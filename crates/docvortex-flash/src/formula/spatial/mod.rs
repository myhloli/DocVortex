//! 按栏恢复公式。先处理已校准的独立行，再以右缘锚点生长，正文保留原有结构。
use super::*;
use unicode_normalization::UnicodeNormalization;
mod anchors;
mod components;
mod profile;
#[derive(Clone, Copy)]
struct Anchor<'a> {
    row: Row<'a>,
    detached: bool,
    repeated: bool,
}
struct Lane<'a> {
    rows: Vec<Row<'a>>,
    left: f64,
    right: f64,
    w: f64,
    h: f64,
    font: Option<&'a lines::Signature>,
    scale: f64,
    edge_scale: f64,
}
/// 分量扩张复用原始 Rust 几何内核，候选顺序和来源号决定去重次序。
fn grow<'a>(members: &mut Vec<Row<'a>>, candidates: &[Row<'a>], tables: &[Box4]) {
    let all = members
        .iter()
        .chain(candidates)
        .copied()
        .collect::<Vec<_>>();
    let records = all
        .iter()
        .map(|r| {
            (
                r.b,
                r.line.bbox,
                r.h,
                i64::from(r.line.angle),
                r.line.source_index,
            )
        })
        .collect::<Vec<_>>();
    members.extend(
        docvortex_core::rule_text::grow_formula_component(&records, members.len(), tables)
            .into_iter()
            .map(|i| all[i]),
    );
}
/// 明确编号允许主体跨过常用栏宽，但首个运算符之前不能是完整正文。
fn wide(anchor: Row, r: Row, w: f64) -> bool {
    if !anchor.line.style_scale_repaired
        || marker(&anchor.line.text).is_none()
        || r.width() <= 0.75 * w
        || r.width() > 0.95 * w
        || !operator(&r.line.text)
        || han(&roles::residue(&r.line.text)) >= 4
    {
        return false;
    }
    let text = r.line.text.nfkc().collect::<String>();
    !prose_prefix(text.split(|c| OPERATORS.contains(c)).next().unwrap_or(""))
}
/// 不同位置的锚点应采用不同垂直容差，脱离正文时允许只有中心相邻。
fn seed(a: Row, b: Row, loose: bool) -> bool {
    let diff = (cy(a.b) - cy(b.b)).abs();
    let h = a.h.max(b.h);
    if loose {
        a.b[3].min(b.b[3]) > a.b[1].max(b.b[1]) || diff <= h
    } else {
        geo::axis_overlap(a.b, b.b, 1, true) >= 0.3 || diff <= 0.6 * h
    }
}
/// 首轮产生的独立块与回退段落分别保留，最后才从其余行中扣除已认领来源。
pub(crate) struct First {
    pub result: Blocks,
    pub paragraphs: Vec<Item>,
    context: HashSet<usize>,
}
/// 每个方向的表格、横线、页高和裁图证据只计算一次，栏内共享使用。
struct Page<'a> {
    ls: &'a [Item],
    size: Size,
    angle: i32,
    ph: f64,
    bars: Vec<Box4>,
    tables: &'a [Box4],
    crops: Option<&'a ink::Crops>,
}
impl Lane<'_> {
    /// 独立紧簇不做空间重排，按原始字符清理并保存行紧框。
    fn standalone(&mut self, p: &Page, result: &mut Blocks) -> Result<()> {
        for &r in &self.rows {
            if !self.single(r) {
                continue;
            }
            let ms = self.expand(r, &result.1, p.tables);
            claim(result, &ms, p.size, p.angle, r.line.source_index)?
        }
        self.rows
            .retain(|r| !result.1.contains(&r.line.source_index));
        for &r in &self.rows {
            if !self.isolated(r) || margin(r.b, p.ph) {
                continue;
            }
            let content = docvortex_core::text_pipeline::clean_pdf_text(&r.line.text, false, false);
            let content = content.trim_matches(ucd::is_space);
            if content.is_empty() {
                continue;
            }
            let l = r.line;
            let mut v = json!({"type":"equation","bbox":l.bbox,"angle":p.angle,"content":content,"_formula_members":[l.source_index]});
            if let Some(b) = l.tight_output(p.size) {
                v["_tight_output_bbox"] = json!(b)
            }
            result.0.push(v);
            result.1.insert(l.source_index);
        }
        self.rows
            .retain(|r| !result.1.contains(&r.line.source_index));
        self.scales();
        Ok(())
    }
    /// 每个锚点只在相邻锚点之间收集片段。含正文前缀且没有独立横线的聚类退回段落。
    fn analyze(&self, p: &Page, state: &mut First) -> Result<()> {
        if self.rows.len() < 2 {
            return Ok(());
        }
        let anchors = self.anchors();
        let outer = bounds(&self.rows);
        for (i, &a) in anchors.iter().enumerate() {
            let r = a.row;
            if state.result.1.contains(&r.line.source_index) || r.line.reference_start.is_some() {
                continue;
            }
            let mut band = [outer[1], outer[3]];
            if i > 0 {
                band[0] = band[0].max((cy(anchors[i - 1].row.b) + cy(r.b)) / 2.)
            }
            if let Some(next) = anchors.get(i + 1) {
                band[1] = band[1].min((cy(r.b) + cy(next.row.b)) / 2.)
            }
            let ms = self.component(a, band, &state.result.1, p.tables);
            let fraction = self.fraction(&ms, &p.bars);
            let (prose, fragmented) = self.prose(&ms);
            if prose && !fraction {
                state.context.extend(ms.iter().map(|s| s.i));
                if fragmented {
                    state
                        .paragraphs
                        .push(paragraph(&pairs(&ms), p.size, self.h)?);
                    state
                        .result
                        .1
                        .extend(ms.iter().map(|s| s.line.source_index));
                }
                continue;
            }
            if ms.len() < 2
                || ms.len() == 2
                    && geo::axis_overlap(ms[0].b, ms[1].b, 1, true) < 0.2
                    && !ms.iter().any(|&s| s.i != r.i && wide(r, s, self.w))
            {
                continue;
            }
            let b = bounds(&ms);
            if margin(b, p.ph)
                || ms
                    .iter()
                    .all(|s| re!(r"^[㐀-鿿\s]+$").is_match(&s.line.text))
                    && !p.bars.iter().any(|&v| intersects(v, b))
            {
                continue;
            }
            let Some(mut v) = block(&pairs(&ms), p.size, p.angle, r.line.source_index, true)?
            else {
                continue;
            };
            if let Some(crops) = p.crops {
                components::tighten(&mut v, &ms, r, crops)
            }
            let tight = output(&v);
            if p.angle == 0
                && height(tight) > 3. * self.h
                && !fraction
                && components::encloses(p.ls, &ms, tight, self.h)
            {
                continue;
            }
            state.result.0.push(v);
            state
                .result
                .1
                .extend(ms.iter().map(|s| s.line.source_index));
        }
        Ok(())
    }
}
/// 同排编号优先，再按各方向的正文栏恢复单行与跨行公式。
pub(crate) fn analyze(
    ls: &mut [Item],
    tables: &[Box4],
    size: Size,
    drawings: &[PdfDrawingLine],
    crops: Option<&ink::Crops>,
) -> Result<First> {
    let mut state = First {
        result: fragments::split(ls, tables, size)?,
        paragraphs: vec![],
        context: HashSet::new(),
    };
    for (angle, mut rows) in lines::oriented(ls, size) {
        rows.retain(|r| !state.result.1.contains(&r.line.source_index));
        if rows.len() < 2 {
            continue;
        }
        let h = median(rows.iter().map(|r| r.h).collect());
        let k = usize::from(matches!(angle, 90 | 270));
        let bars = regions::rules::axes(drawings, size, angle)
            .into_iter()
            .filter_map(|r| (r.orientation == Orientation::Horizontal).then_some(r.bbox))
            .collect();
        let page = Page {
            ls,
            size,
            angle,
            ph: size[1 - k],
            bars,
            tables,
            crops,
        };
        for source in lines::lanes::infer(&rows, size[k], h, true) {
            if source.span {
                continue;
            }
            let mut lane = Lane::new(source, h);
            lane.standalone(&page, &mut state.result)?;
            lane.analyze(&page, &mut state)?;
        }
    }
    for &i in &state.context {
        ls[i].paragraph_formula_context = true
    }
    Ok(state)
}

/// 回放已分栏的局部判据，使用与整页检测完全相同的正文和标点编号判断。
#[cfg(feature = "validation")]
pub(crate) fn local_evidence<'a>(
    lane: lines::lanes::Lane<'a>,
    members: &[Row<'a>],
    em: f64,
    anchor: bool,
) -> bool {
    if anchor {
        let r = members[0];
        lane.rows.iter().any(|s| {
            s.line.source_index != r.line.source_index
                && trailing(&s.line.text)
                    .is_some_and(|(prefix, _)| profile::punctuated(prefix, r.b, s.b, em))
        })
    } else {
        Lane::new(lane, em).prose(members).0
    }
}
