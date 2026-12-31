//! 每份文档独有字体缓存。只读取包内资源，缺字回退到实际步进和字号。
use super::{geometry::*, package::Archive, resources::Font, *};
use kurbo::{BezPath, Shape};
use std::collections::HashMap;
use ttf_parser::{Face, GlyphId, OutlineBuilder};

#[derive(Default)]
struct Outline(BezPath);
impl OutlineBuilder for Outline {
    /// 保留轮廓的原始字体单位。
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x as f64, y as f64))
    }
    /// 追加直线终点。
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x as f64, y as f64))
    }
    /// 二次曲线用解析极值计算边界。
    fn quad_to(&mut self, x: f32, y: f32, a: f32, b: f32) {
        self.0.quad_to((x as f64, y as f64), (a as f64, b as f64))
    }
    /// 保留 CFF 三次曲线的两个控制点。
    fn curve_to(&mut self, x: f32, y: f32, a: f32, b: f32, c: f32, d: f32) {
        self.0.curve_to(
            (x as f64, y as f64),
            (a as f64, b as f64),
            (c as f64, d as f64),
        )
    }
    /// 结束当前轮廓。
    fn close(&mut self) {
        self.0.close_path()
    }
}
/// CFF 曲线按幂基底求导再代入原多项式，与原版的运算顺序及退化阈值相同。
fn cubic_bounds(q: kurbo::CubicBez) -> kurbo::Rect {
    let c = (q.p1 - q.p0) * 3.;
    let b = (q.p2 - q.p1) * 3. - c;
    let a = q.p3 - q.p0 - c - b;
    let mut rect = kurbo::Rect::from_points(q.p0, q.p3);
    for (u, v, w) in [(3. * a.x, 2. * b.x, c.x), (3. * a.y, 2. * b.y, c.y)] {
        let roots = if u.abs() < 1e-10 {
            if v.abs() < 1e-10 {
                continue;
            }
            [-w / v, f64::NAN]
        } else {
            let d = v * v - 4. * u * w;
            if d < 0. {
                continue;
            }
            let delta = d.sqrt();
            [(-v + delta) / 2. / u, (-v - delta) / 2. / u]
        };
        for t in roots {
            if (0.0..1.).contains(&t) {
                rect = rect.union_pt(q.p0 + (a * t * t * t + b * t * t + c * t));
            }
        }
    }
    rect
}
/// 二次和三次曲线分别在两个轴的导数零点求值，避免排版边界末位漂移。
fn curve_bounds(seg: kurbo::PathSeg) -> kurbo::Rect {
    if let kurbo::PathSeg::Cubic(q) = seg {
        return cubic_bounds(q);
    }
    let kurbo::PathSeg::Quad(q) = seg else {
        return seg.bounding_box();
    };
    let mut rect = kurbo::Rect::from_points(q.p0, q.p2);
    let b = (q.p1 - q.p0) * 2.;
    let a = q.p2 - q.p0 - b;
    for (u, v) in [(a.x, b.x), (a.y, b.y)] {
        if u == 0. {
            continue;
        }
        let t = -v / (2. * u);
        if (0.0..1.).contains(&t) {
            let point = q.p0 + (a * t * t + b * t);
            rect = rect.union_pt(point);
        }
    }
    rect
}
/// OFD 子集字体有时未按表名排序，统一使用经边界校验的原始表记录。
fn raw_table<'a>(face: &Face<'a>, tag: &[u8; 4]) -> Option<&'a [u8]> {
    let raw = face.raw_face();
    let rec = raw
        .table_records
        .into_iter()
        .find(|t| t.tag == ttf_parser::Tag::from_bytes(tag))?;
    let offset = rec.offset as usize;
    raw.data
        .get(offset..offset.checked_add(rec.length as usize)?)
}
/// 复合字形由组件矩阵定位，不能再给合成结果叠加简单字形的左边距。
fn composite(face: &Face<'_>, id: GlyphId) -> Option<bool> {
    let tables = face.tables();
    let loca = ttf_parser::loca::Table::parse(
        tables.maxp.number_of_glyphs,
        tables.head.index_to_location_format,
        raw_table(face, b"loca")?,
    )?;
    let glyph = raw_table(face, b"glyf")?.get(loca.glyph_range(id)?)?;
    Some(i16::from_be_bytes(glyph.get(..2)?.try_into().ok()?) < 0)
}
struct Loaded<'a> {
    face: Face<'a>,
    bounds: HashMap<GlyphId, BBox>,
    reverse: Option<HashMap<GlyphId, char>>,
}
impl Loaded<'_> {
    /// 依次更新同一码点的映射，每个字形仅保留首个反查结果。
    fn reverse(&mut self, id: GlyphId) -> Option<char> {
        let map = self.reverse.get_or_insert_with(|| {
            let mut table = indexmap::IndexMap::new();
            if let Some(cmap) = self.face.tables().cmap {
                for sub in cmap.subtables {
                    sub.codepoints(|value| {
                        if let Some(ch) = char::from_u32(value)
                            && let Some(g) = sub.glyph_index(value)
                        {
                            table.insert(ch, g);
                        }
                    })
                }
            }
            let mut reverse = HashMap::new();
            for (c, g) in table {
                reverse.entry(g).or_insert(c);
            }
            reverse
        });
        map.get(&id).copied()
    }
    /// 计算可见轮廓边界，限制缓存数量，水平偏移与字体的左边距保持一致。
    fn outline(&mut self, id: GlyphId) -> Option<BBox> {
        if let Some(&v) = self.bounds.get(&id) {
            return Some(v);
        }
        let mut outline = Outline::default();
        self.face.outline_glyph(id, &mut outline)?;
        if outline.0.is_empty() {
            return None;
        }
        let rect = outline
            .0
            .segments()
            .map(curve_bounds)
            .reduce(|a, b| a.union(b))?;
        let shift = if let Some(glyf) = self.face.tables().glyf
            && composite(&self.face, id) != Some(true)
        {
            self.face
                .glyph_hor_side_bearing(id)
                .zip(glyf.bbox(id))
                .map_or(0., |(l, b)| f64::from(l) - f64::from(b.x_min))
        } else {
            0.
        };
        let value = [rect.x0 + shift, rect.y0, rect.x1 + shift, rect.y1];
        if self.bounds.len() < 1024 {
            self.bounds.insert(id, value);
        }
        Some(value)
    }
}
#[derive(Default)]
pub(crate) struct Fonts<'a>(HashMap<String, Option<Loaded<'a>>>);
pub(crate) struct Metrics<'a, 'b> {
    loaded: Option<&'b mut Loaded<'a>>,
    size: f64,
    hscale: f64,
}
impl<'a> Fonts<'a> {
    /// 从包内一次性按需借入字体，缺失或非法的字体也记录结果以避免重复开销。
    pub fn get<'b>(
        &'b mut self,
        archive: &'a Archive<'_>,
        font: Option<&Font>,
        size: f64,
        hscale: f64,
    ) -> Result<Metrics<'a, 'b>> {
        let loaded = if let Some(key) = font.and_then(|f| f.part.as_ref()) {
            if !self.0.contains_key(key) {
                let face = archive
                    .asset(key, false)?
                    .filter(|data| data.len() <= 32 << 20)
                    .and_then(|data| Face::parse(data, 0).ok())
                    // 固定版仅接受标准 54 字节 head 或额外两个空字节。非零尾部时回退到声明步进。
                    .filter(|face| {
                        matches!(
                            raw_table(face, b"head").and_then(|data| data.get(54..)),
                            Some([] | [0, 0])
                        )
                    });
                if face.is_none() {
                    log::warn!("OFD_FONT_UNAVAILABLE: part={key:?}")
                }
                self.0.insert(
                    key.clone(),
                    face.map(|face| Loaded {
                        face,
                        bounds: HashMap::new(),
                        reverse: None,
                    }),
                );
            }
            self.0.get_mut(key).and_then(Option::as_mut)
        } else {
            None
        };
        Ok(Metrics {
            loaded,
            size,
            hscale,
        })
    }
}
impl Metrics<'_, '_> {
    /// 仅占位符 ¤ 允许以显式字形恢复码点。未命中字形和字形有宽无墨分别回退。
    pub fn glyph(&mut self, c: char, id: Option<usize>, advance: f64) -> (char, BBox) {
        let (size, h) = (self.size, self.hscale);
        // 相等时保留首个操作数，避免宽度 -0.0 被标准 max 归一为 +0.0。
        let width = |w: f64| if w < 0.2 * size { 0.2 * size } else { w };
        if let Some(font) = self.loaded.as_mut() {
            let gid = id
                .filter(|&g| g < font.face.number_of_glyphs() as usize)
                .map(|g| GlyphId(g as u16));
            let c = if c == '¤' {
                gid.and_then(|g| font.reverse(g)).unwrap_or(c)
            } else {
                c
            };
            let glyph = gid.or_else(|| {
                font.face
                    .tables()
                    .cmap?
                    .subtables
                    .into_iter()
                    .filter_map(|sub| sub.glyph_index(c as u32))
                    .last()
            });
            if let Some(g) = glyph {
                let em = font.face.units_per_em();
                let scale = size / f64::from(em);
                if let Some([x, y, r, b]) = font.outline(g) {
                    let result = [x * scale * h, -b * scale, r * scale * h, -y * scale];
                    if nonempty(result) {
                        return (c, result);
                    }
                }
                let w = if advance > 0. {
                    advance
                } else {
                    f64::from(font.face.glyph_hor_advance(g).unwrap_or(em)) * scale * h
                };
                return (c, [0., -0.85 * size, width(w), 0.2 * size]);
            }
        }
        let w = if advance > 0. {
            advance
        } else {
            width(0.5 * size * h)
        };
        (c, [0., -0.85 * size, w, 0.2 * size])
    }
}

/// 在独立字形缓存内重放一套原始测量，复合和空白字形必须按每次请求重新缩放。
#[cfg(test)]
pub(super) fn measure_test_font(
    data: &[u8],
    requests: &[&serde_json::Value],
) -> Vec<serde_json::Value> {
    let mut loaded = Loaded {
        face: Face::parse(data, 0).unwrap(),
        bounds: HashMap::new(),
        reverse: None,
    };
    let mut boxes = Vec::new();
    for request in requests {
        let (_, id, c, size, hscale, hint): (String, Option<i64>, String, u64, u64, u64) =
            serde_json::from_value(request["inputs"].clone()).unwrap();
        let mut metrics = Metrics {
            loaded: Some(&mut loaded),
            size: f64::from_bits(size),
            hscale: f64::from_bits(hscale),
        };
        let (_, bbox) = metrics.glyph(
            c.chars().next().unwrap_or('\0'),
            id.and_then(|i| usize::try_from(i).ok()),
            f64::from_bits(hint),
        );
        boxes.push(serde_json::json!(bbox.map(f64::to_bits)));
    }
    assert_eq!(loaded.bounds.len(), 2);
    boxes
}
