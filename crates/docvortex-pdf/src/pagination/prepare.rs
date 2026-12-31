//! 每页单图、矢量、栅格三个策略，读取异常、拒绝与资源错误有不同的传播范围。
use super::*;
use grid::Planned;

impl Candidate<'_> {
    /// 只为实际拆出的页面记录映射；单页保留分析计划供调用方判断未拆分原因。
    fn finish(
        &self,
        strategy: PageStrategy,
        part: Planned,
        cuts: &[f64],
        scale: Option<f64>,
        fallback: Option<String>,
    ) -> Checked<PreparedLongPagePdf> {
        let mut out = PreparedLongPagePdf::new(self.identity);
        if part.plan.page_count() > 1 {
            out.status = LongPageStatus::Prepared;
            out.pdf_bytes = part.payload.ok_or(Structure)?;
            out.page_mappings = cuts
                .windows(2)
                .enumerate()
                .map(|(i, p)| PagePaginationMapping {
                    output_page_index: i,
                    source_page_index: self.index,
                    slice_index: i,
                    source_y_range_pt: [p[0], p[1]],
                    strategy,
                })
                .collect()
        } else {
            out.reason = Some("no_safe_partition".into())
        }
        out.strategy = Some(strategy);
        out.plan = Some(part.plan);
        out.source_image_bytes = part.source;
        out.source_page_size_pt = Some(self.size);
        out.render_scale = scale;
        out.protected_ranges = part.protected;
        out.vector_fallback_reason = fallback;
        Ok(out)
    }
    /// 提取独占页面的图像，留白图的坐标范围只覆盖其实际绘制区域。
    fn embedded(&self) -> Checked<Option<PreparedLongPagePdf>> {
        let r = self.reader;
        if self.o.native_strategy == NativeStrategy::Raster
            || layered(r)?
            || dict(r, dict(r, self.source, b"Resources")?, b"XObject")?.is_empty()
        {
            return Ok(None);
        }
        let direct = match native::extract_page(r, self.source, self.o.pagination, self.letterboxed)
        {
            Ok(Some(d)) => d,
            Ok(None) => return Ok(None),
            Err(e) if e.message == "Malformed single-image PDF input" => return Err(Structure),
            Err(e) => return Err(e.into()),
        };
        #[cfg(feature = "validation")]
        if self.l.broken {
            return Err(invalid("'planner_bug'").into());
        }
        let plan = direct.rendered.plan;
        let height = self.size[1];
        let cuts = if self.letterboxed {
            if plan.page_count() <= 1 {
                return Ok(None);
            }
            let [a, _, _, d, e, f] = direct.matrix;
            let frame = vector::rect(r, self.source, b"MediaBox")?;
            let angle = number(r, self.source, b"Rotate", 0.)? as i32;
            let [y0, y1] = [[e, f], [e + a, f + d]]
                .map(|point| docvortex_core::extraction::point(point, frame, angle)[1]);
            let (top, bottom) = (y0.min(y1).max(0.), y0.max(y1).min(height));
            plan.cuts
                .iter()
                .map(|v| top + (bottom - top) * *v as f64 / plan.height_px as f64)
                .collect()
        } else {
            grid::points(&plan, height, plan.height_px as f64 / height)
        };
        self.finish(
            PageStrategy::ExtractImage,
            Planned {
                plan,
                source: Some(direct.image),
                payload: Some(direct.rendered.pdf_bytes),
                protected: vec![],
            },
            &cuts,
            None,
            None,
        )
        .map(Some)
    }
    /// 先尝试表单原始接缝；自检拒绝时以相同操作流重新做像素规划。
    fn try_vector(&self, operations: &budget::Operations) -> Checked<PreparedLongPagePdf> {
        let mut seams = false;
        let mut attempt = || {
            let Some(cuts) = vector::seams(self, operations)? else {
                return Ok(None);
            };
            seams = true;
            let Some(plan) = grid::stitched(self, &cuts)? else {
                return Ok(None);
            };
            let payload = vector::build(self, &cuts, operations)?;
            verify::check(self, &payload, &cuts, true)?;
            let scale = plan.options.dpi.get() / 72.;
            self.finish(
                PageStrategy::VectorSplit,
                Planned {
                    plan,
                    source: None,
                    payload: Some(payload),
                    protected: vec![],
                },
                &cuts,
                Some(scale),
                None,
            )
            .map(Some)
        };
        match attempt() {
            Ok(Some(v)) => return Ok(v),
            Ok(None) | Err(Unsupported(_)) => {}
            Err(e) => return Err(e),
        }
        let o = self.o.pagination;
        let g = Grid::page(
            self.render_size,
            o,
            self.o.render_max_width.min(768),
            Some(self.budget()),
        )?;
        let opt = ImagePaginationOptions {
            encoding: Encoding::Lossless,
            ..o
        }
        .at_scale(g.scale, if seams { o.dpi.get() / 72. } else { g.scale })?;
        let mut part = grid::analyze(self, g, opt, Some(grid::VECTOR))?;
        let cuts = grid::points(&part.plan, self.size[1], g.scale);
        if part.plan.page_count() > 1 {
            let payload = vector::build(self, &cuts, operations)?;
            verify::check(self, &payload, &cuts, false)?;
            part.payload = Some(payload);
        }
        self.finish(PageStrategy::VectorSplit, part, &cuts, Some(g.scale), None)
    }
    /// 整页超限时改用低分辨率分析，并直接按切点绘制每个输出页。
    fn raster(&self, fallback: Option<String>) -> Checked<PreparedLongPagePdf> {
        let o = self.o.pagination;
        let g = Grid::page(self.render_size, o, self.o.render_max_width, None)?;
        let budget = self.budget();
        let (part, cuts, scale) = if g.w * g.h > budget {
            let grid = Grid::page(
                self.render_size,
                o,
                self.o.render_max_width.min(768),
                Some(budget),
            )?;
            let cap = (budget / g.w).max(1);
            let opt = ImagePaginationOptions {
                max_page_height_px: Some(o.max_page_height_px.unwrap_or(cap).min(cap)),
                ..o
            }
            .at_scale(grid.scale, g.scale)?;
            let mut part = grid::analyze(self, grid, opt, Some(grid::RASTER))?;
            let cuts = grid::points(&part.plan, self.size[1], grid.scale);
            if part.plan.page_count() > 1 {
                part.payload = Some(writer::raster(self, g, &cuts, part.plan.pixel_encoding)?)
            }
            (part, cuts, grid.scale)
        } else {
            let part = grid::analyze(
                self,
                g,
                ImagePaginationOptions {
                    dpi: (g.scale * 72.).into(),
                    ..o
                },
                None,
            )?;
            let cuts = grid::points(&part.plan, self.size[1], g.scale);
            (part, cuts, g.scale)
        };
        self.finish(PageStrategy::RenderPage, part, &cuts, Some(scale), fallback)
    }
    /// 仅不支持的矢量特性允许切换至光栅路径；预算、内部错误继续上抛。
    pub(super) fn prepare(&self) -> Checked<PreparedLongPagePdf> {
        if let Some(found) = self.embedded()? {
            return Ok(found);
        }
        let mut base = PreparedLongPagePdf::new(self.identity);
        base.source_page_size_pt = Some(self.render_size);
        if self.letterboxed {
            return Ok(base.skip("not_long"));
        }
        let strict = self.o.native_strategy == NativeStrategy::Vector;
        let fallback = match budget::preflight(self) {
            Ok(None) => None,
            Ok(Some(operations)) => match self.try_vector(&operations) {
                Ok(found) => return Ok(found),
                Err(Unsupported(reason) | Skip(reason)) => Some(reason),
                Err(e) => return Err(e),
            },
            Err(Unsupported(reason)) => Some(reason),
            Err(Skip(reason)) => {
                base.vector_fallback_reason = Some(reason);
                return Ok(base.skip(if strict {
                    "vector_split_unsupported"
                } else {
                    "content_preflight_unsupported"
                }));
            }
            Err(e) => return Err(e),
        };
        if strict {
            base.source_page_size_pt = Some(self.size);
            base.vector_fallback_reason = fallback;
            return Ok(base.skip("vector_split_unsupported"));
        }
        self.raster(fallback)
    }
}
