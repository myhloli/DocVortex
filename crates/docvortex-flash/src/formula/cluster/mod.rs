//! 从字墨连通分量恢复独立展示公式。正文、表格和视觉容器均作为障碍。
use super::*;
use regions::rules::{Rule, axes};
pub(in crate::formula) mod fractions;
type Ids = BTreeSet<usize>;
/// 真实分数线能证明蕴含式或上下重复区间名属于算式，局部解除文字屏障。
fn allowed(rows: &[Row], flags: &[bool], rules: &[Rule], h: f64) -> HashSet<usize> {
    let mut result = HashSet::new();
    if rules.is_empty() {
        return result;
    }
    let bars = rules
        .iter()
        .filter(|d| d.orientation == Orientation::Horizontal)
        .map(|d| d.bbox);
    let mut labels = vec![];
    for r in rows.iter().filter(|r| flags[r.i]) {
        let t = r.line.text.trim_matches(ucd::is_space);
        if let Some(c) = re!(r"(?i)^(?:implies|iff|hence|thus)\s+(\S{1,3}\s*=.+)$").captures(t)
            && !display_prose(&c[1])
            && bars.clone().any(|b| {
                r.b[0] <= b[0]
                    && b[0] < b[2]
                    && b[2] <= r.b[2] + h
                    && r.b[1] < cy(b)
                    && cy(b) < r.b[3]
            })
        {
            result.insert(r.i);
        }
        if let Some(c) = re!(r"(?i)^([A-Za-z]+(?: [A-Za-z]+){0,2}) \[[a-z],\s*[a-z]\]$").captures(t)
        {
            labels.push((r, c.get(1).unwrap().as_str()))
        }
    }
    if !labels.is_empty() {
        for b in bars {
            let aligned = labels.iter().filter(|(r, _)| {
                (r.b[0] - b[0]).abs() <= 0.5 * h && (r.b[2] - b[2]).abs() <= 0.5 * h
            });
            let mut above = aligned
                .clone()
                .filter(|(r, _)| (0.0..=h).contains(&(b[1] - r.b[3])));
            let mut below = aligned.filter(|(r, _)| (0.0..=h).contains(&(r.b[1] - b[3])));
            if let (Some((a, x)), None, Some((b, y)), None) =
                (above.next(), above.next(), below.next(), below.next())
                && x == y
            {
                result.extend([a.i, b.i])
            }
        }
    }
    result
}
/// 数量乘积若位于字距、栏宽和大小写均连续的正文中，按换行文字保留。
fn quantity(r: Row, rows: &[Row], h: f64) -> bool {
    let t = &r.line.text;
    if !t.contains('×')
        || !re!(r"\d\s*×\s*\d").is_match(t)
        || !roles::prose(t, 3)
        || re!(r"[=∑∫√≤≥<>]").is_match(t)
    {
        return false;
    }
    let y = cy(r.b);
    let mut above = None::<Row>;
    let mut below = None::<Row>;
    for &s in rows {
        if s.i == r.i || (s.b[0] - r.b[0]).abs() >= 0.45 * h || (s.b[2] - r.b[2]).abs() >= 0.75 * h
        {
            continue;
        }
        if cy(s.b) < y && above.is_none_or(|a| cy(a.b) < cy(s.b)) {
            above = Some(s)
        }
        if cy(s.b) > y && below.is_none_or(|a| cy(a.b) > cy(s.b)) {
            below = Some(s)
        }
    }
    let (Some(a), Some(b)) = (above, below) else {
        return false;
    };
    let (u, v) = (y - cy(a.b), cy(b.b) - y);
    let end = |s: &str| {
        s.trim_end_matches(ucd::is_space)
            .ends_with(['.', '!', '?', ';', ':'])
    };
    0.75 * h < u.min(v)
        && u.max(v) < 1.75 * h
        && u.max(v) < 1.25 * u.min(v)
        && roles::prose(&a.line.text, 3)
        && roles::prose(&b.line.text, 3)
        && !end(&a.line.text)
        && !end(t)
        && b.line
            .text
            .trim_start_matches(ucd::is_space)
            .starts_with(|c: char| c.is_ascii_lowercase())
}
/// 物理横线需要穿过分量内部，并且上下各有字形支撑。
fn has_bar(b: Box4, rows: &[Row], rules: &[Rule], h: f64) -> bool {
    rules.iter().any(|r| {
        let a = r.bbox;
        r.orientation == Orientation::Horizontal
            && width(a) >= 0.7 * h
            && b[0] <= a[0]
            && a[0] < a[2]
            && a[2] <= b[2] + 0.2 * h
            && b[1] + 0.3 * h < a[1]
            && a[1] < b[3] - 0.3 * h
            && rows.iter().any(|r| r.b[3] <= a[1] + 0.35 * h)
            && rows.iter().any(|r| r.b[1] >= a[1] - 0.35 * h)
    })
}
/// 无分数线时，仅在等号与两个上下重叠的短项同时存在时确认堆叠结构。
fn stacked(rows: &[Row], h: f64) -> bool {
    rows.len() >= 3
        && rows.iter().any(|r| r.line.text.contains('='))
        && rows.iter().any(|a| {
            rows.iter().any(|b| {
                a.i != b.i
                    && a.b[3] - b.b[1] <= 0.35 * h
                    && (0.6 * h..=2. * h).contains(&(cy(b.b) - cy(a.b)))
                    && geo::axis_overlap(a.b, b.b, 0, true) >= 0.7
                    && a.width().max(b.width()) <= 3. * h
            })
        })
}
/// 每个方向复用同一组正文、字高与候选，不在分量扩张后重算版面。
struct Scene<'a, 's> {
    rows: &'a [Row<'s>],
    candidates: &'a [Row<'s>],
    prose: &'a [Row<'s>],
    layout: Option<layout::Layout<'s>>,
    rules: Vec<Rule>,
    h: f64,
    size: Size,
    angle: i32,
}
impl<'s> Scene<'_, 's> {
    /// 查找与正文右缘对齐且中间没有同排文字的唯一右侧编号。
    fn peer(&self, b: Box4, ms: &[Row], used: &Claimed, body: &[Box4]) -> Option<Row<'s>> {
        if body.is_empty() {
            return None;
        }
        let edge = median(body.iter().map(|v| v[2]).collect());
        let mut peers = self.candidates.iter().filter(|r| {
            !used.contains(&r.line.source_index)
                && !ms
                    .iter()
                    .any(|s| s.line.source_index == r.line.source_index)
                && r.b[0] > b[2]
                && (cy(r.b) - cy(b)).abs() <= 0.6 * self.h
                && (r.b[2] - edge).abs() <= 2. * self.h
                && marker(&r.line.text).is_some()
                && !self.prose.iter().any(|p| {
                    p.b[0] >= b[2] && p.b[2] <= r.b[0] && geo::axis_overlap(p.b, r.b, 1, true) > 0.1
                })
        });
        let first = peers.next().copied()?;
        peers.next().is_none().then_some(first)
    }
    /// 先排除单行数量和正文误判，再检查分式结构、邻栏边界和页边位置。
    fn accept(&self, mut ms: Vec<Row<'s>>, original: bool, result: &mut Blocks) -> Result<()> {
        let h = self.h;
        let b = bounds(&ms);
        let single = ms.len() == 1;
        let calculus = ms.iter().any(|r| r.line.text.contains(['∂', '∫', '∑']));
        let numbered = ms.iter().any(|r| marker(&r.line.text).is_some());
        let strong = ms.iter().any(|r| {
            r.line
                .text
                .chars()
                .filter(|&c| ucd::category(c) == "Sm")
                .nth(1)
                .is_some()
        });
        if !numbered
            && (height(b) < 1.35 * h && !(calculus || strong)
                || single && quantity(ms[0], self.rows, h))
        {
            return Ok(());
        }
        let body = self
            .prose
            .iter()
            .filter(|r| {
                r.width() >= 0.35 * self.size[0]
                    && (cy(r.b) - cy(b)).abs() <= 8. * h
                    && geo::axis_overlap(r.b, b, 0, true) > 0.5
            })
            .map(|r| r.b)
            .collect::<Vec<_>>();
        if single
            && (!numbered
                && !calculus
                && height(b) < 1.35 * h
                && !body.is_empty()
                && b[0] <= median(body.iter().map(|v| v[0]).collect()) + 0.5 * h
                || self.prose.iter().any(|p| {
                    geo::axis_overlap(b, p.b, 0, true) >= 0.2
                        && geo::axis_overlap(b, p.b, 1, true) >= 0.2
                        && (cy(b) - cy(p.b)).abs() < 0.7 * h
                }))
        {
            return Ok(());
        }
        let fraction = has_bar(b, &ms, &self.rules, h);
        let typed = ms.iter().any(|r| {
            height(r.b) >= 1.35 * r.line.height(r.line.bbox) && r.line.font_coverage < 0.75
        });
        if !(numbered
            || strong
            || typed
            || fraction
            || ms.iter().any(|r| r.line.ink_bbox.is_some())
            || stacked(&ms, h))
        {
            return Ok(());
        }
        let mut scale = h;
        if fraction && !original {
            let heights = ms
                .iter()
                .filter(|r| r.line.text.trim_matches(ucd::is_space) == "=")
                .map(|r| r.h)
                .collect::<Vec<_>>();
            if !heights.is_empty() {
                scale = scale.max(median(heights))
            }
        }
        if height(b) > 8. * scale || width(b) < 3. * h {
            return Ok(());
        }
        let corridor = self.layout.as_ref().and_then(|v| v.corridor(b));
        if self.prose.iter().any(|p| {
            geo::axis_overlap(b, p.b, 1, true) >= 0.15
                && (cy(b) - cy(p.b)).abs() <= 0.7 * h
                && (gap(b, p.b, 0) <= 3. * h
                    || corridor.is_some_and(|[x, y]| (x..=y).contains(&cx(p.b))))
        }) || margin(b, self.size[usize::from(!matches!(self.angle, 90 | 270))])
        {
            return Ok(());
        }
        if !numbered && let Some(r) = self.peer(b, &ms, &result.1, &body) {
            ms.push(r);
            result.1.insert(r.line.source_index);
        }
        let anchor = ms
            .iter()
            .find(|r| marker(&r.line.text).is_some())
            .unwrap_or(&ms[0])
            .line
            .source_index;
        claim(result, &ms, self.size, self.angle, anchor)
    }
    /// 原始分量保留原生遍历顺序，横线矫正改变成员时才按候选序重排。
    fn process(
        &self,
        tables: &[Box4],
        visuals: &[Box4],
        refine: bool,
        result: &mut Blocks,
    ) -> Result<()> {
        let boxes = self.candidates.iter().map(|r| r.b).collect::<Vec<_>>();
        let ops = self
            .candidates
            .iter()
            .map(|r| operator(&r.line.text))
            .collect::<Vec<_>>();
        let mut pending = (0..boxes.len()).collect::<Vec<_>>();
        let mut groups = vec![];
        while !pending.is_empty() {
            let group = docvortex_core::rule_text::detached_formula_component(
                &boxes, &ops, self.h, &pending,
            );
            let used = group.iter().copied().collect::<Ids>();
            pending.retain(|i| !used.contains(i));
            groups.push(group)
        }
        let initial = groups
            .iter()
            .map(|g| g.iter().copied().collect::<Ids>())
            .collect::<Vec<_>>();
        let lookup = initial
            .iter()
            .enumerate()
            .map(|(i, g)| (g, i))
            .collect::<BTreeMap<_, _>>();
        if refine
            && !groups.is_empty()
            && let Some(layout) = &self.layout
        {
            let corrected = fractions::assemble(self, layout, &initial, tables, visuals);
            groups = corrected
                .into_iter()
                .map(|g| {
                    if let Some(&i) = lookup.get(&g) {
                        groups[i].clone()
                    } else {
                        g.into_iter().collect()
                    }
                })
                .collect();
            groups.sort_by_key(|g| g.iter().min().copied());
        }
        for group in groups {
            let component = group
                .into_iter()
                .filter(|&i| !result.1.contains(&self.candidates[i].line.source_index))
                .collect::<Vec<_>>();
            if !component.iter().any(|&i| ops[i]) {
                continue;
            }
            let ms = component.iter().map(|&i| self.candidates[i]).collect();
            let original = lookup.contains_key(&component.into_iter().collect::<Ids>());
            self.accept(ms, original, result)?;
        }
        Ok(())
    }
}
/// 规则线缺席和显式传入空线集合含义不同，仅后者启用跨组件的分式与等号匹配。
pub(crate) fn recover(
    ls: &[&Item],
    flags: &[bool],
    tables: &[Box4],
    size: Size,
    drawings: Option<&[PdfDrawingLine]>,
    visuals: &[Box4],
) -> Result<Blocks> {
    let mut result = Blocks::default();
    let mut oriented = BTreeMap::<i32, Vec<Row>>::new();
    for (i, l) in ls.iter().enumerate() {
        oriented
            .entry(l.angle)
            .or_default()
            .push(ink_row(i, l, size))
    }
    for (angle, rows) in oriented {
        let h = median(rows.iter().map(|r| r.h).collect());
        let rules = axes(drawings.unwrap_or_default(), size, angle);
        let skip = allowed(&rows, flags, &rules, h);
        let prose = rows
            .iter()
            .copied()
            .filter(|r| flags[r.i] && !skip.contains(&r.i))
            .collect::<Vec<_>>();
        let ids = prose
            .iter()
            .map(|r| r.line.source_index)
            .collect::<Claimed>();
        let layout =
            (angle == 0).then(|| layout::evidence(prose.iter().map(|r| r.line), size, 0, tables));
        let candidates = rows
            .iter()
            .copied()
            .filter(|r| {
                !ids.contains(&r.line.source_index)
                    && r.line.semantic_type.is_none()
                    && !tables.iter().any(|&v| intersects(r.line.bbox, v))
            })
            .collect::<Vec<_>>();
        Scene {
            rows: &rows,
            candidates: &candidates,
            prose: &prose,
            layout,
            rules,
            h,
            size,
            angle,
        }
        .process(tables, visuals, drawings.is_some(), &mut result)?;
    }
    Ok(result)
}
