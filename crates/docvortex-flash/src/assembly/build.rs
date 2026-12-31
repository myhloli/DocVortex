//! 按方向推断栏带，把各层段界、脚注和公式遮挡合成为有来源的初始块。
use super::*;
#[derive(Default)]
pub(crate) struct Options<'a> {
    pub tables: &'a [Box4],
    pub drawings: &'a [PdfDrawingLine],
    pub equations: &'a [Box4],
    pub groups: &'a [Sources],
    pub index: Option<usize>,
    pub visuals: &'a [Box4],
    pub layout: Option<&'a mut diagnostics::Page>,
}
/// 仅当整词证据支持时才保留换行处的硬连字符。
fn component_text(members: &[&Item]) -> String {
    if members[0].semantic_type.as_deref() == Some("doc_title") {
        return members
            .iter()
            .map(|l| clean_pdf_text(&l.text, false, true))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
    }
    let mut parts = vec![members[0].text.clone()];
    for w in members.windows(2) {
        let (p, q) = (w[0], w[1]);
        if !p.attested_hyphen_tails.is_empty()
            && let Some(m) = re!(r"^[A-Za-z]+\b").find(q.text.trim_start())
            && p.attested_hyphen_tails
                .contains(&m.as_str().to_ascii_lowercase())
        {
            parts.last_mut().unwrap().push_str(q.text.trim_start());
        } else {
            parts.push(q.text.clone());
        }
    }
    join(parts)
}
/// 参考文献的编号行只有比上一行更靠左且行距合理时才独立成段。
fn reference(ls: &[Item], a: Slot, b: Slot) -> bool {
    let h = a.h.max(b.h);
    b.b[0] <= a.b[0] - (0.6 * a.h.min(b.h)).max(5.)
        && (-0.75 * h..=1.5 * h).contains(&a.gap(b, ls))
        && pattern!(REFERENCE).is_match(ls[b.i].text.trim())
}
impl Band<'_> {
    /// 段落预分组优先于行距规则；局部栏仅对同一连续区间内的相邻行有效。
    fn connect(
        &self,
        a: Slot,
        b: Slot,
        e: &Environment,
        br: &Breaks,
        split: &HashMap<usize, usize>,
    ) -> bool {
        let (p, q) = (self.line(a), self.line(b));
        if p.paragraph_group.is_some() || q.paragraph_group.is_some() {
            return p.paragraph_group == q.paragraph_group;
        }
        if br.rule.contains(&q.source_index) || p.semantic_type != q.semantic_type {
            return false;
        }
        if p.semantic_type.is_some() {
            return self
                .lane
                .connects(a.row(self.ls), b.row(self.ls), self.gap, e.tables, e.axes);
        }
        if q.style_scale_repaired
            && q.split_from_row
            && q.visual_row_id
                .is_some_and(|i| split.get(&i).is_some_and(|&n| n >= 2))
            || br.structured.contains(&q.source_index)
            || reference(self.ls, a, b)
        {
            return false;
        }
        let (first, second) = (
            br.hanging.get(&p.source_index),
            br.hanging.get(&q.source_index),
        );
        if !hyphen(&p.text) && (first.is_some() || second.is_some()) {
            return first == second;
        }
        let lane = br
            .local
            .get(q)
            .filter(|l| br.local.get(p).is_some_and(|m| std::ptr::eq(*l, m)))
            .unwrap_or(self.lane);
        Band { lane, ..*self }.continues(a, b, e)
    }
    /// 将内部行、紧框、字形样式和各层保护标记一并传给后续块级合并。
    fn component(&self, rows: &[Slot], br: &Breaks, e: &Environment) -> Option<Assembled> {
        let members = rows.iter().map(|&r| self.line(r)).collect::<Vec<_>>();
        let first = members[0];
        let source = first.source_index;
        let lane = br
            .local
            .get(first)
            .filter(|l| {
                members
                    .iter()
                    .all(|m| br.local.get(m).is_some_and(|n| std::ptr::eq(*l, n)))
            })
            .unwrap_or(self.lane);
        let text = component_text(&members);
        if text.is_empty() {
            return None;
        }
        let mut changed = false;
        let tight = members
            .iter()
            .map(|l| {
                let b = l.tight_output(e.size);
                changed |= b.is_some();
                geo::rotate(b.unwrap_or(l.bbox), e.size, e.angle)
            })
            .collect::<Vec<_>>();
        let fonts = members
            .iter()
            .filter(|l| l.font_coverage >= 0.5)
            .filter_map(|l| l.font_signature.as_ref())
            .collect::<BTreeSet<_>>();
        let group = first
            .paragraph_group
            .filter(|&n| n != 0)
            .or_else(|| br.hanging.get(&source).copied());
        let mut value = json!({
            "type":first.semantic_type.as_deref().unwrap_or("text"),"bbox":union(members.iter().map(|l|l.bbox)),
            "angle":e.angle,"content":text,"_reference_group":first.paragraph_group,
            "_local_line_bboxes":rows.iter().map(|r|r.b).collect::<Vec<_>>(),
            "_local_output_line_bboxes":tight,"_output_bbox_repaired":changed,
            "_line_heights":rows.iter().map(|r|r.h).collect::<Vec<_>>(),"_font_signatures":fonts,
            "_paragraph_formula_context":members.iter().any(|l|l.paragraph_formula_context),
            "_lane_interval":[lane.left,lane.right],"_lane_is_span":lane.span,
            "_hard_break_before":br.structured.contains(&source),"_protected_hard_break_before":br.protected.contains(&source),
            "_explicit_break_before":br.explicit.contains(&source),"_rule_break_before":br.rule.contains(&source),"_hanging_indent_group":group
        });
        membership(&mut value, &members);
        let members = members.into_iter().cloned().collect::<Vec<_>>();
        value["_leading_emphasis_start"] = json!(style::emphasized(&members));
        Some(Assembled { value, members })
    }
    /// 记录保护段界后再检查公式遮挡；后者仅用于本次组段。
    fn append(
        &self,
        e: &Environment,
        split: &HashMap<usize, usize>,
        equations: &[Box4],
        layout: Option<&mut diagnostics::Page>,
        blocks: &mut Vec<Assembled>,
    ) {
        let mut br = self.boundaries(e);
        if let Some(page) = layout {
            for (a, b) in self.pairs() {
                if br.protected.contains(&self.line(b).source_index) {
                    page.boundary(self.line(a), self.line(b));
                }
            }
        }
        for &r in &self.lane.rows {
            let l = self.line(r);
            if br.structured.contains(&l.source_index)
                && re!(r"^\s*[（(]\d+[）)]\s*[\u3400-\u9fff]").is_match(&l.text)
            {
                br.hanging.remove(&l.source_index);
            }
        }
        let mut start = 0;
        for (i, (a, b)) in self.pairs().enumerate() {
            let q = self.line(b);
            if self.connect(a, b, e, &br, split) {
                if q.paragraph_formula_context
                    && e.angle == 0
                    && equations.iter().any(|&v| {
                        b.b[2] <= v[0]
                            && geo::axis_overlap(b.b, v, 1, true) >= 0.7
                            && geo::overlap(v, geo::union_pair(a.b, b.b), false) >= 0.5
                    })
                {
                    br.protected.insert(q.source_index);
                    br.structured.insert(q.source_index);
                } else {
                    continue;
                }
            }
            blocks.extend(self.component(&self.lane.rows[start..i + 1], &br, e));
            start = i + 1;
        }
        blocks.extend(self.component(&self.lane.rows[start..], &br, e));
    }
}
/// 执行方向分流与初始组装，不重复构造已认领的脚注。
pub(super) fn components(ls: &[Item], size: Size, opts: &mut Options) -> Result<Vec<Assembled>> {
    let (mut blocks, used) = footnotes::grouped(ls, opts.groups, size);
    for (angle, mut rows) in lines::oriented(ls, size) {
        rows.retain(|r| !used.contains(&r.line.source_index));
        if rows.is_empty() {
            continue;
        }
        rows.sort_by(|a, b| a.cmp(b));
        let h = median(rows.iter().map(|r| r.h).collect());
        let i = usize::from(matches!(angle, 90 | 270));
        let lanes = lines::lanes::infer(&rows, size[i], h, true);
        let slots = rows.iter().copied().map(Slot::from).collect::<Vec<_>>();
        let mut split = HashMap::new();
        for r in &rows {
            if r.line.split_from_row
                && let Some(id) = r.line.visual_row_id
            {
                *split.entry(id).or_default() += 1;
            }
        }
        let e = Environment {
            size,
            angle,
            tables: opts.tables,
            axes: &regions::rules::axes(opts.drawings, size, angle),
            visuals: &opts
                .visuals
                .iter()
                .map(|&b| geo::rotate(b, size, angle))
                .collect::<Vec<_>>(),
            page_height: size[1 - i],
            page_index: opts.index,
            bullets: &bullets(ls, &slots),
        };
        for mut lane in lanes.into_iter().map(Lane::from) {
            if lane.rows.is_empty() {
                continue;
            }
            let (gap, mad) = lane.gaps(ls)?;
            Band {
                ls,
                lane: &lane,
                gap,
                mad,
            }
            .append(
                &e,
                &split,
                opts.equations,
                opts.layout.as_deref_mut(),
                &mut blocks,
            );
        }
    }
    Ok(blocks)
}
