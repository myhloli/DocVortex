//! 标签页只将未声明为工件的可见对象纳入证据。结构树和残余两种表示会共享同一个源字形。
use super::*;
use crate::{diagnostics::Page, source::Snapshot};
use docvortex_pdf::PdfPageObjects;
impl TaggedAnalysis<'_> {
    /// 统计结构声明的正文字形数，用于空页二次复核。
    pub(crate) fn body_glyph_count(&self, n: usize) -> usize {
        self.layout_body_glyphs
            .get(&n)
            .into_iter()
            .flatten()
            .map(|[a, b]| b - a)
            .sum()
    }
    /// 只有先前确实移除过结构成员时，残余页才另需一份完整的源页证据。
    fn subtracted(&self, n: usize) -> bool {
        self.trusted_order
            && self.pages[n]
                .objects
                .iter()
                .any(|o| o.artifact || self.claimed[n].contains(&o.index))
    }
    /// 路径若有结构归属却没有图件承接，需要单独检查。
    fn unseen(&self, n: usize) -> HashSet<usize> {
        if !self.trusted_order {
            return HashSet::new();
        }
        let rendered = self.blocks[n]
            .iter()
            .flat_map(|v| array(&v[KEY]["members"]))
            .filter_map(Value::as_u64)
            .map(|id| id as usize)
            .collect::<HashSet<_>>();
        self.pages[n]
            .objects
            .iter()
            .filter(|o| {
                !o.artifact && self.claimed[n].contains(&o.index) && !rendered.contains(&o.index)
            })
            .filter_map(|o| o.path_index)
            .collect()
    }
    /// 从原始可见页面重建正文行，去掉工件的字形、图像和表格轨道，保留整页向量计数。
    fn source(&self, n: usize) -> Result<Source> {
        let p = &self.pages[n];
        let page = self
            .document
            .page(p.page_index)
            .map_err(|e| invalid(e.to_string()))?;
        let raw = page.get_snapshot(true)?;
        let size = raw.page_size;
        let vector = raw.vector_geometry();
        let summary = (
            vector.drawing_lines.len(),
            vector
                .path_infos
                .iter()
                .filter(|v| v.fill_visible || v.stroke_visible)
                .count(),
            vector.path_infos.len(),
        );
        let artifacts = p.objects.iter().filter(|o| o.artifact).collect::<Vec<_>>();
        let indices = artifacts
            .iter()
            .flat_map(|o| o.raw_indices.iter().copied())
            .collect::<HashSet<_>>();
        let paths = artifacts
            .iter()
            .filter_map(|o| o.path_index)
            .collect::<HashSet<_>>();
        let rules = artifacts
            .iter()
            .filter(|o| o.kind == 2)
            .filter_map(|o| o.bbox)
            .collect::<Vec<_>>();
        let art_images = artifacts
            .iter()
            .filter(|o| o.kind == 3)
            .filter_map(|o| o.bbox)
            .collect::<Vec<_>>();
        let mut geometry = raw.text_geometry();
        geometry
            .chars
            .retain(|c| !char_ids(c).iter().any(|i| indices.contains(i)));
        let chars = lines::direction::filter(&geometry.chars, raw.rotation).into_owned();
        let lines = lines::build(&chars, size, raw.rotation, &[0., 90., 270.], true)?;
        let images = page
            .get_page_objects()?
            .image_infos
            .into_iter()
            .filter(|v| !art_images.contains(&v.bbox))
            .collect();
        let drawings = vector
            .drawing_lines
            .iter()
            .filter_map(|v| {
                let b = geo::normalize(Some(v.bbox), true)?;
                if rules
                    .iter()
                    .any(|r| r[0] <= b[0] && r[1] <= b[1] && r[2] >= b[2] && r[3] >= b[3])
                {
                    return None;
                }
                Some(source::axis(b, v.width, v.orientation))
            })
            .collect();
        let snap = Snapshot {
            geometry,
            paths: vector
                .path_infos
                .iter()
                .filter(|v| !paths.contains(&v.source_index))
                .cloned()
                .collect(),
            drawings: vector.drawing_lines.clone(),
            trusted: vec![],
            objects: PdfPageObjects {
                image_infos: images,
                ..Default::default()
            },
            owned: true,
        };
        Ok(Source {
            roles: Default::default(),
            size,
            page_index: n,
            snap,
            chars,
            lines,
            drawings,
            summary,
            raster: Default::default(),
            images: vec![],
            styles: vec![],
            links: vec![],
            spaces: vec![],
            reference_header: false,
        })
    }
    /// 用结构中的正文身份补齐短行；记录可见图件以及被声明为文字或表格的图形区域。
    fn full(&self, n: usize) -> Result<Page> {
        let mut s = self.source(n)?;
        let mut ev = Page {
            page_size: s.size,
            vector_summary: Some(s.summary),
            visual_tables: regions::visual::collect(&s),
            ..Default::default()
        };
        let explicit = self
            .layout_body_glyphs
            .get(&n)
            .map_or(&[][..], Vec::as_slice);
        let rows = s
            .lines
            .iter()
            .filter(|l| !annotations::strong(&l.text))
            .collect::<Vec<_>>();
        ev.rows(&rows, explicit);
        let prose = s.lines.len() >= 3
            && s.lines
                .iter()
                .map(|l| l.text.trim_matches(ucd::is_space).chars().count())
                .sum::<usize>()
                >= 60;
        let images = s
            .snap
            .objects
            .image_infos
            .iter()
            .filter(|v| !source::raster::backdrop(&s, v, &[]))
            .collect::<Vec<_>>();
        let boxes = images
            .iter()
            .filter(|v| !prose || !v.smooth_background)
            .map(|v| v.bbox)
            .collect::<Vec<_>>();
        let margins = self.pages.len() >= 3;
        if margins {
            s.raster.fingerprints = Some(
                images
                    .iter()
                    .filter_map(|v| Some((v.bbox, v.fingerprint.clone()?)))
                    .collect(),
            );
        }
        s.raster.composites = images
            .into_iter()
            .filter(|v| !v.occluded_inner_bboxes.is_empty())
            .cloned()
            .collect();
        ev.rasters(&s, &boxes, &[]);
        let unseen = self.unseen(n);
        if !unseen.is_empty() {
            s.snap.paths.retain(|v| unseen.contains(&v.source_index));
            s.drawings = s
                .snap
                .drawings
                .iter()
                .filter_map(|v| {
                    let b = geo::normalize(Some(v.bbox), true)?;
                    s.snap
                        .paths
                        .iter()
                        .any(|v| {
                            let r = v.bbox;
                            r[0] <= b[0] && b[2] <= r[2] && r[1] <= b[1] && b[3] <= r[3]
                        })
                        .then(|| source::axis(b, v.width, v.orientation))
                })
                .collect();
            let strong = graphics::strong(&mut s);
            if !strong.is_empty() {
                let tables = regions::numeric_boxes(&s);
                ev.vectors(strong.into_iter().filter(|&b| {
                    !tables.iter().any(|&t| {
                        geo::overlap(b, t, true) >= 0.5 && geo::area(b) >= 0.25 * geo::area(t)
                    })
                }));
                if margins {
                    ev.marginal_vectors(&s.snap.paths, &[])
                }
            }
        }
        Ok(ev)
    }
    /// 合并未标记内容的段界和图面，避免同一表格或程序控制行重复计分。
    pub(crate) fn evidence(&self, residual: Vec<Page>) -> Result<Vec<Page>> {
        let mut pages = vec![];
        let mut rest = residual.into_iter();
        for n in 0..self.pages.len() {
            let mut ev = match rest.next() {
                None => self.full(n)?,
                Some(other) if !self.subtracted(n) => other,
                Some(mut other) => {
                    let mut ev = self.full(n)?;
                    ev.hard_breaks.append(&mut other.hard_breaks);
                    ev.visual_sources.append(&mut other.visual_sources);
                    for (v, key) in other.marginal_visual_keys {
                        if let Some(prior) = ev.marginal_visual_keys.iter_mut().find(|p| p.0 == v) {
                            prior.1 = key
                        } else {
                            ev.marginal_visual_keys.push((v, key))
                        }
                    }
                    for v in other.visual_tables {
                        if !ev.visual_tables.contains(&v) {
                            ev.visual_tables.push(v)
                        }
                    }
                    for v in other.program_controls {
                        if !ev.program_controls.contains(&v) {
                            ev.program_controls.push(v)
                        }
                    }
                    ev
                }
            };
            ev.accepted_suppressed_glyphs = self
                .suppressed_layout_glyphs
                .get(&n)
                .cloned()
                .unwrap_or_default();
            pages.push(ev)
        }
        Ok(pages)
    }
}
