//! 行间公式与表格只占用同栏可用空白，先保留原框，再评估对可读性的改善。
use super::*;
impl Page {
    /// 仅用足够长、中心点与目标重合的正文估计栏宽和字号。
    fn column(&self, i: usize) -> Vec<&Item> {
        let [x0, _, x1, _] = self.items[i].original;
        let center = (x0 + x1) / 2.;
        self.items
            .iter()
            .filter(|b| {
                let [left, _, right, _] = b.original;
                b.long
                    && left - EPS <= center
                    && center <= right + EPS
                    && x1.min(right) - x0.max(left) >= 0.5 * (x1 - x0).min(right - left)
            })
            .collect()
    }
    /// 标题和已放置的区域使用实际绘制框，其余区域使用源框。
    fn safe_area(&self, i: usize, left: f64, right: f64) -> Option<Rect> {
        let [_, y0, _, y1] = self.items[i].original;
        let (mut top, mut bottom) = (GAP, self.size[1] - GAP);
        for (j, other) in self.items.iter().enumerate() {
            if i == j {
                continue;
            }
            let [x, y, r, b] = other.draw.unwrap_or(other.original);
            if right.min(r) <= left.max(x) - GAP + EPS {
                continue;
            }
            if b <= y0 + EPS {
                top = top.max(b + GAP)
            } else if y >= y1 - EPS {
                bottom = bottom.min(y - GAP)
            } else {
                return None;
            }
        }
        (bottom > top && right > left).then_some([left, top, right, bottom])
    }
    /// 独立公式以正文中位字号居中，编号单独计算缩放。
    pub(super) fn formulas(&mut self, logs: &mut Diagnostics) {
        let fallback =
            median(self.items.iter().filter(|b| b.long).filter_map(|b| b.body)).unwrap_or(10.5);
        for i in 0..self.items.len() {
            if !self.items[i].display() {
                continue;
            }
            let original = self.items[i].original;
            let [x, y, r, b] = original;
            let column = self.column(i);
            let size = median(column.iter().filter_map(|c| c.body)).unwrap_or(fallback);
            let left = median(column.iter().map(|c| c.original[0])).map_or(x, |v| v.max(0.));
            let right =
                median(column.iter().map(|c| c.original[2])).map_or(r, |v| v.min(self.size[0]));
            let safe = self
                .safe_area(i, left, right)
                .or_else(|| self.safe_area(i, x, r));
            let item = &mut self.items[i];
            let f = &mut item.flows[0];
            let Kind::Display(display, p, loc) = &mut f.kind else {
                unreachable!()
            };
            let [left, top, right, bottom] = safe.unwrap_or_else(|| {
                logs.insert(Diagnostic::new(
                    "pdf_formula_clearance_unavailable",
                    format!("Using original formula box; {loc}"),
                    Some(loc.page),
                ));
                original
            });
            *p = display.fit(right - left, size, Some(bottom - top));
            (f.width, f.height) = (p.width, p.height);
            let start = ((y + b - f.height) / 2.).max(top).min(bottom - f.height);
            let draw = [left, start, right, start + f.height];
            item.draw = Some(draw);
            item.fit = Fit {
                scale: 1.,
                width: f.width,
                height: f.height,
                small: false,
            };
            let (fs, tag) = p.sizes();
            let ts = tag.map_or_else(|| "None".into(), |s| compact_json(&s).unwrap());
            logs.insert(Diagnostic::new("pdf_formula_layout",format!("target_font_size={size:.4}, formula_font_size={fs:.4}, tag_font_size={ts}, original_bbox_pt={}, draw_bbox_pt={}; {loc}",tuple(original),tuple(draw)),Some(loc.page)));
        }
    }
    /// 原框表格字号过小时试排相邻空白区。只接纳有效字号更大的候选。
    pub(super) fn tables(&mut self, ctx: &mut Context<'_>) {
        let regions = || {
            self.items
                .iter()
                .filter(|b| !PAGE_AUXILIARY_BLOCK_TYPES.contains(&b.loc.kind))
                .map(|b| b.original)
        };
        let top = regions().map(|r| r[1]).reduce(f64::min).unwrap_or(0.);
        let bottom = regions().map(|r| r[3]).reduce(f64::max).unwrap_or(0.);
        for i in 0..self.items.len() {
            if !self.items[i].spatial() {
                continue;
            }
            let original = self.items[i].original;
            let mut area = original;
            let mut fit = self.items[i].fit_tables(ctx, original);
            let quality = self.items[i].quality(fit);
            if quality < 8.5 - EPS {
                let col = self.column(i);
                let left = original[0]
                    .min(median(col.iter().map(|b| b.original[0])).unwrap_or(original[0]));
                let right = original[2]
                    .max(median(col.iter().map(|b| b.original[2])).unwrap_or(original[2]));
                let safe = self
                    .safe_area(i, left.max(0.), right.min(self.size[0]))
                    .and_then(|[l, t, r, b]| {
                        let (t, b) = (t.max(top), b.min(bottom));
                        (b > t).then_some([l, t, r, b])
                    });
                let item = &mut self.items[i];
                if let Some(candidate) = safe {
                    if candidate != original {
                        let test = item.fit_tables(ctx, candidate);
                        if item.quality(test) > quality + EPS {
                            area = candidate;
                            fit = test
                        } else {
                            fit = item.fit_tables(ctx, original)
                        }
                    }
                } else {
                    ctx.diagnostics.insert(Diagnostic::new(
                        "pdf_table_clearance_unavailable",
                        format!("Original box retained: {}", tuple(original)),
                        Some(item.loc.page),
                    ));
                }
            }
            let item = &mut self.items[i];
            let y = original[1].max(area[1]).min(area[3] - fit.height);
            let draw = [area[0], y, area[0] + fit.width, y + fit.height];
            item.fit = fit;
            item.draw = Some(draw);
            for f in &item.flows {
                if let Kind::Spatial(t) = &f.kind {
                    let size = t.size() * fit.scale;
                    let source = if t.failed() { "fallback" } else { "html" };
                    let page = Some(item.loc.page);
                    ctx.diagnostics.insert(Diagnostic::new("pdf_table_layout",format!("source={source}, angle={}, font_size={size:.4}, original_bbox_pt={}, draw_bbox_pt={}; {}",t.angle,tuple(original),tuple(draw),t.loc),page));
                    if !t.failed() && size < 6. - EPS {
                        ctx.diagnostics.insert(Diagnostic::new(
                            "pdf_layout_small_text",
                            format!("Structured table retained below 6 pt: {size:.4}; {}", t.loc),
                            page,
                        ));
                    }
                }
            }
        }
    }
}
impl Item {
    /// 给标题、题注等非表格内容预留空间，将剩余高度均分给结构表。
    fn fit_tables(&mut self, ctx: &mut Context<'_>, area: Rect) -> Fit {
        let (w, h) = (area[2] - area[0], area[3] - area[1]);
        let (mut scale, mut fixed) = (1f64, 0f64);
        let n = self
            .flows
            .iter()
            .filter(|f| matches!(f.kind, Kind::Spatial(_)))
            .count();
        for _ in 0..80 {
            fixed = 0.;
            let mut after = 0f64;
            for (i, f) in self.flows.iter_mut().enumerate() {
                if i > 0 {
                    fixed += after.max(f.before)
                }
                if !matches!(f.kind, Kind::Spatial(_)) {
                    f.wrap(w / scale);
                    fixed += f.height
                }
                after = f.after
            }
            if fixed * scale < h * 0.75 {
                break;
            }
            scale *= 0.8;
        }
        let height = (h / scale - fixed).max(EPS) / n as f64;
        for f in &mut self.flows {
            if let Kind::Spatial(t) = &mut f.kind {
                t.fit(ctx, w / scale, height)
            }
        }
        let (width, height) = flow::measure(&mut self.flows, w / scale);
        Fit {
            scale,
            width: width * scale,
            height: height * scale,
            small: false,
        }
    }
    /// 以区域内最小有效表格字号作为可读性指标。
    fn quality(&self, fit: Fit) -> f64 {
        self.flows
            .iter()
            .filter_map(|f| {
                if let Kind::Spatial(t) = &f.kind {
                    Some(if t.failed() {
                        8.5
                    } else {
                        t.size() * fit.scale
                    })
                } else {
                    None
                }
            })
            .reduce(f64::min)
            .unwrap_or(8.5)
    }
}
