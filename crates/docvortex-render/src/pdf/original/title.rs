//! 先确定同栏参考段落，再统一同级标题字号，并在邻近内容之间安全调整标题框。
use super::*;

/// 上取整到 0.1 点，抑制浮点误差导致的多进一档。
fn ceil_size(v: f64) -> f64 {
    (v * 10. - 1e-8).ceil() / 10.
}
/// 标题优先参考同栏后续正文，否则采用同栏最近段落。
fn reference(page: &Page, i: usize) -> Option<&Item> {
    let [x0, y0, x1, y1] = page.items[i].original;
    page.items
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            let [a, _, c, _] = b.original;
            b.body.is_some()
                && a - 6. <= x0
                && x0 < c
                && x1.min(c) - x0.max(a) >= 0.5 * (x1 - x0).min(c - a)
        })
        .map(|(j, b)| {
            let [_, y, _, d] = b.original;
            let following = j > i && y >= y0;
            let distance = if following {
                y - y0
            } else {
                ((y + d) - (y0 + y1)).abs()
            };
            (!following, distance, j, b)
        })
        .min_by(|l, r| {
            l.0.cmp(&r.0)
                .then_with(|| l.1.total_cmp(&r.1))
                .then_with(|| l.2.cmp(&r.2))
        })
        .map(|v| v.3)
}
/// 段标题比正文字号高两点，文档标题相对最大段标题和本地正文分别满足层级差。
pub(super) fn plan(pages: &mut [Page]) {
    let fallback = median(
        pages
            .iter()
            .flat_map(|p| p.items.iter().filter_map(|b| b.body)),
    )
    .unwrap_or(10.5);
    let mut groups = BTreeMap::<String, Vec<f64>>::new();
    for page in &mut *pages {
        for i in 0..page.items.len() {
            if page.items[i].title.is_none() {
                continue;
            }
            let (size, right) =
                reference(page, i).map_or((fallback, 0.), |b| (b.body.unwrap(), b.original[2]));
            let title = page.items[i].title.as_mut().unwrap();
            title.reference = size;
            title.right = title.right.max(right).min(page.size[0]);
            groups.entry(title.group.clone()).or_default().push(size)
        }
    }
    let mut chapter: Option<f64> = None;
    let medians = groups
        .into_iter()
        .map(|(name, v)| (name, median(v.into_iter()).unwrap()))
        .collect::<BTreeMap<_, _>>();
    for doc in [false, true] {
        for item in pages.iter_mut().flat_map(|p| &mut p.items) {
            let Some(t) = &mut item.title else { continue };
            if (item.loc.kind == BlockType::DocTitle) != doc {
                continue;
            }
            let diff = if doc { 4. } else { 2. };
            let common = if doc && let Some(value) = chapter {
                value + 2.
            } else {
                medians[&t.group] + diff
            };
            t.common = ceil_size(common);
            t.target = ceil_size(t.common.max(t.reference + diff));
            if !doc {
                chapter = Some(chapter.unwrap_or(0.).max(t.target))
            }
        }
    }
}
/// 判断框的内部是否相交，允许按指定留白扩展检查。
fn overlaps(a: Rect, b: Rect, gap: f64) -> bool {
    a[2].min(b[2]) > a[0].max(b[0]) - gap + EPS && a[3].min(b[3]) > a[1].max(b[1]) - gap + EPS
}
impl Page {
    /// 从最宽的同栏候选开始，逐个检查邻接标题共享的上下安全区。
    fn safe_titles(&self, i: usize) -> Vec<Rect> {
        let title = &self.items[i];
        let [x0, y0, x1, y1] = title.original;
        let right = title.title.as_ref().unwrap().right;
        let others = || {
            self.items
                .iter()
                .enumerate()
                .filter_map(|(j, b)| (i != j).then_some(b))
        };
        let mut edges = vec![right, x1];
        edges.extend(
            others()
                .map(|b| b.original[0] - GAP)
                .filter(|&v| x1 <= v && v <= right),
        );
        edges.sort_by(|x, y| y.total_cmp(x));
        edges.dedup();
        edges
            .into_iter()
            .filter_map(|edge| {
                let (mut top, mut bottom) = (0f64, self.size[1]);
                for b in others() {
                    let [left, y, r, d] = b.original;
                    let other = b.title.as_ref();
                    if edge.min(other.map_or(r, |t| t.right)) <= x0.max(left) - GAP + EPS {
                        continue;
                    }
                    if d <= y0 + EPS {
                        top = top.max(if other.is_some() {
                            (d + y0) / 2. + GAP / 2.
                        } else {
                            d + GAP
                        })
                    } else if y >= y1 - EPS {
                        bottom = bottom.min(if other.is_some() {
                            (y1 + y) / 2. - GAP / 2.
                        } else {
                            y - GAP
                        })
                    } else {
                        return None;
                    }
                }
                (edge > x0 && bottom > top).then_some([x0, top, edge, bottom])
            })
            .collect()
    }
    /// 按源顺序落实标题并保留扩框、冲突、降字号的详细原因。
    pub(super) fn titles(&mut self, logs: &mut Diagnostics) {
        for i in 0..self.items.len() {
            if self.items[i].title.is_none() {
                continue;
            }
            let rect = self.items[i].original;
            let hit = |gap| {
                self.items
                    .iter()
                    .enumerate()
                    .any(|(j, b)| i != j && overlaps(rect, b.original, gap))
            };
            let conflict = hit(0.);
            let near = hit(GAP);
            let areas = if conflict {
                vec![]
            } else {
                self.safe_titles(i)
            };
            let item = &mut self.items[i];
            let unchanged = item.place_title(areas.as_slice(), near);
            let t = item.title.as_ref().unwrap();
            let final_size = t.base * item.fit.scale;
            let draw = item.draw.unwrap();
            let detail = format!(
                "group={}, common_font_size={:.1} pt, body_font_size={:.4} pt, target_font_size={:.1} pt, final_font_size={final_size:.4} pt, original_bbox_pt={}, draw_bbox_pt={}",
                t.group,
                t.common,
                t.reference,
                t.target,
                tuple(rect),
                tuple(draw)
            );
            let mut reasons = vec![];
            if t.target > t.common + EPS {
                reasons.push("local_body_larger")
            }
            if final_size < t.target - EPS {
                reasons.push("insufficient_space")
            }
            if !reasons.is_empty() {
                item.loc.report(
                    logs,
                    "pdf_layout_font_exception",
                    format!("reason={}, {detail}", reasons.join(",")),
                )
            }
            if conflict {
                item.loc
                    .report(logs, "pdf_title_geometry_conflict", &detail)
            } else if !unchanged && areas.is_empty() {
                item.loc
                    .report(logs, "pdf_title_clearance_unavailable", &detail)
            }
            if draw[0] < rect[0] - EPS
                || draw[1] < rect[1] - EPS
                || draw[2] > rect[2] + EPS
                || draw[3] > rect[3] + EPS
            {
                item.loc.report(logs, "pdf_title_layout_expanded", detail)
            }
        }
    }
}
impl Item {
    /// 将目标字号转为等效局部宽度，使用标题实际字形边界测量换行。
    fn title_fit(&mut self, size: f64, width: f64) -> Fit {
        let scale = size / self.title.as_ref().unwrap().base;
        let (w, h) = flow::measure(&mut self.flows, width / scale);
        Fit {
            scale,
            width: w * scale,
            height: h * scale,
            small: size < 6. - EPS,
        }
    }
    /// 最小可读字号仍不足时，按区域自适应缩放。
    fn small(&mut self, r: Rect) -> Fit {
        let t = self.title.as_ref().unwrap();
        self.fit_block(
            r[2] - r[0],
            r[3] - r[1],
            t.target.min(6.) / t.base,
            Some(t.base),
        )
    }
    /// 沿原始纵向起点放置标题，仅在下边界约束需要时向上移动。
    fn set_title(&mut self, r: Rect, fit: Fit) {
        let top = self.original[1].max(r[1]).min(r[3] - fit.height);
        self.draw = Some([r[0], top, r[2], top + fit.height]);
        self.fit = fit;
    }
    /// 保持原框优先，再尝试扩展，最后按十分之一点二分可用字号。
    fn place_title(&mut self, areas: &[Rect], near: bool) -> bool {
        let target = self.title.as_ref().unwrap().target;
        let fit = self.title_fit(target, self.width);
        if fit.fits(self.original) && !near {
            self.fit = fit;
            self.draw = Some(self.original);
            return true;
        }
        let fallback = [self.original];
        let areas = if areas.is_empty() { &fallback } else { areas };
        for &r in areas {
            let fit = self.title_fit(target, r[2] - r[0]);
            if fit.fits(r) {
                self.set_title(r, fit);
                return false;
            }
        }
        let mut best = None;
        for &r in areas {
            let w = r[2] - r[0];
            let (mut low, mut high) = (60, (target * 10. + 1e-8).floor() as i32 - 1);
            if high < low || !self.title_fit(6., w).fits(r) {
                continue;
            }
            while low < high {
                let mid = (low + high + 1) / 2;
                if self.title_fit(mid as f64 / 10., w).fits(r) {
                    low = mid
                } else {
                    high = mid - 1
                }
            }
            if best.is_none_or(|(s, _)| low > s) {
                best = Some((low, r))
            }
        }
        if let Some((size, r)) = best {
            let fit = self.title_fit(size as f64 / 10., r[2] - r[0]);
            self.set_title(r, fit)
        } else {
            let mut rect = areas[0];
            let mut largest = 0.;
            for &area in areas {
                let scale = self.small(area).scale;
                if scale > largest {
                    rect = area;
                    largest = scale
                }
            }
            let fit = self.small(rect);
            self.set_title(rect, fit);
        }
        false
    }
}
