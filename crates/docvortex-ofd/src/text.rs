//! 解析文字声明和字符步进。先保留完整源序再丢弃不可见字形，避免错用后续 CGTransform。
use super::{
    fonts::{Fonts, Metrics},
    geometry::*,
    package::{Archive, El, Element},
    resources::{Resources, Style, no, yes},
    scene::Context,
    *,
};
use docvortex_common::geometry::hypot;
use docvortex_core::ofd_text_geometry::glyph_geometries;
use docvortex_schema::InlineStyle;
use std::collections::VecDeque;

const MAX: usize = 2_000_000;
#[derive(Default)]
pub(crate) struct Budget {
    chars: usize,
    bytes: usize,
    mapped: usize,
    tokens: usize,
    deltas: usize,
}
#[derive(Clone, Debug)]
#[cfg_attr(test, derive(serde::Deserialize, serde::Serialize))]
pub(crate) struct Line {
    pub text: String,
    pub bbox: BBox,
    pub origins: Vec<Point>,
    pub first: BBox,
    pub last: BBox,
    pub angle: i32,
    pub size: f64,
    pub order: usize,
    pub layer: String,
    pub template: Option<usize>,
    pub runs: Vec<(String, Vec<InlineStyle>)>,
    pub source: Option<BBox>,
    pub interval: Option<[usize; 3]>,
    pub dy: bool,
}
impl Budget {
    /// 流式跨 XML 子节点处理四位十六进制转义，不完整内容原样保留。
    fn decode(&mut self, n: El<'_>) -> Result<Vec<char>> {
        let mut chars = n
            .descendants()
            .filter(|n| n.is_text())
            .filter_map(|n| n.text())
            .flat_map(str::chars);
        let mut out = vec![];
        while let Some(mut c) = chars.next() {
            if c == '\\' {
                let mut probe = chars.clone();
                let code = (0..4).try_fold(0u32, |value, _| {
                    Some((value << 4) + probe.next()?.to_digit(16)?)
                });
                if let Some(v) = code {
                    c = char::from_u32(v)
                        .ok_or_else(|| parse_error("invalid Unicode scalar in TextCode"))?;
                    chars = probe;
                }
            }
            self.chars += 1;
            if self.chars > MAX {
                return Err(exceeded(format!("max_expanded_glyphs={MAX}")));
            }
            self.bytes += c.len_utf8();
            if self.bytes > 64 << 20 {
                return Err(exceeded("max_expanded_text_bytes=67108864"));
            }
            out.push(c);
        }
        Ok(out)
    }
    /// 只展开实际字符需要的步进。无效的 g 参数退回队列并保持原计费。
    fn delta(&mut self, s: &str, count: usize) -> Result<Vec<f64>> {
        let mut parts = s
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty());
        let mut queue = VecDeque::new();
        let mut out = Vec::with_capacity(count);
        let mut next = |q: &mut VecDeque<_>| -> Result<Option<&str>> {
            if let Some(s) = q.pop_front() {
                return Ok(Some(s));
            }
            let token = parts.next();
            if token.is_some() {
                self.deltas += 1;
                if self.deltas > MAX {
                    return Err(exceeded(format!("max_delta_tokens={MAX}")));
                }
            }
            Ok(token)
        };
        while out.len() < count {
            let Some(v) = next(&mut queue)? else { break };
            if v.eq_ignore_ascii_case("g") {
                let repeat = next(&mut queue)?;
                let value = next(&mut queue)?;
                if let (Some(n), Some(x)) = (
                    repeat.and_then(repetitions),
                    value.and_then(|s| s.parse::<f64>().ok()),
                ) {
                    if x.is_finite() {
                        out.resize(out.len() + n.min(count - out.len()), x)
                    }
                } else {
                    if let Some(v) = value {
                        queue.push_front(v)
                    }
                    if let Some(v) = repeat {
                        queue.push_front(v)
                    }
                }
            } else if let Ok(n) = v.parse::<f64>()
                && n.is_finite()
            {
                out.push(n)
            }
        }
        out.resize(count, out.last().copied().unwrap_or(0.));
        Ok(out)
    }
    /// 映射范围受实际字符数限制，缺失的后续字形沿用该区间最后一个有效编号。
    fn mapping(&mut self, n: El<'_>, count: usize) -> Result<Vec<Option<usize>>> {
        let mut items = vec![];
        for group in n.elements().filter(|n| n.name() == "CGTransform") {
            let (Some(index), Some(len), Some(glyphs)) = (
                group.number("CodePosition"),
                group.attribute("CodeCount").and_then(repetitions),
                group.child("Glyphs"),
            ) else {
                continue;
            };
            let len = len.min(count.saturating_sub(index));
            if len == 0 {
                continue;
            }
            let mut ids = vec![];
            for raw in glyphs.content().split_whitespace() {
                self.tokens += 1;
                if self.tokens > MAX {
                    return Err(exceeded(format!("max_glyph_tokens={MAX}")));
                }
                if let Ok(id) = raw.parse::<usize>() {
                    ids.push(id)
                }
                if ids.len() == len {
                    break;
                }
            }
            if ids.is_empty() {
                continue;
            }
            self.mapped += len;
            if self.mapped > MAX {
                return Err(exceeded(format!("max_expanded_glyphs={MAX}")));
            }
            if items.is_empty() {
                items.resize(count, None)
            }
            for (i, dest) in items[index..index + len].iter_mut().enumerate() {
                *dest = Some(ids[i.min(ids.len() - 1)])
            }
        }
        Ok(items)
    }
}
/// 巨大的重复次数只需与剩余长度比较，负数视为零次。
fn repetitions(value: &str) -> Option<usize> {
    let value = value.trim();
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(if value.starts_with('-') {
        0
    } else {
        digits.parse().unwrap_or(usize::MAX)
    })
}
/// 解析当前节点的可选数值，显式空字符串等同缺失。
fn attr(n: El<'_>, key: &str) -> Option<f64> {
    n.attribute(key)
        .filter(|v| !v.is_empty())
        .map_or(Some(1.), |s| s.trim().parse().ok())
}
/// 文本资源按文档存续，单批几何记录最多包含 256 个字形。
#[derive(Default)]
pub(crate) struct Text<'a> {
    fonts: Fonts<'a>,
    budget: Budget,
}
struct Projection {
    direction: Matrix,
    rotation: Matrix,
    clip: BBox,
}
#[derive(Default)]
struct Visible {
    text: String,
    origins: Vec<Point>,
    bbox: Option<BBox>,
    first: BBox,
    last: BBox,
}
impl Projection {
    /// 对每一批字形计算实际轮廓、间距、字形局部旋转及最终裁剪。
    fn project(
        &self,
        text: &[char],
        origins: &[Point],
        map: &[Option<usize>],
        offset: usize,
        font: &mut Metrics<'_, '_>,
    ) -> Result<Visible> {
        let mut result = Visible::default();
        for start in (0..text.len()).step_by(256) {
            let end = text.len().min(start + 256);
            let mut boxes = Vec::with_capacity(end - start);
            let mut chars = Vec::with_capacity(end - start);
            for i in start..end {
                let [x, y] = origins[i];
                let step = origins.get(i + 1).map_or(0., |p| hypot(x - p[0], y - p[1]));
                let (c, b) = font.glyph(text[i], map.get(offset + i).copied().flatten(), step);
                boxes.push(b);
                chars.push(c);
            }
            let items = glyph_geometries(
                self.direction,
                self.rotation,
                &origins[start..end],
                &boxes,
                self.clip,
            )
            .map_err(parse_error)?;
            for (item, c) in items.into_iter().zip(chars) {
                let Some(glyph) = item else { continue };
                result.text.push(c);
                result.origins.push(glyph.origin);
                if result.bbox.is_none() {
                    result.first = glyph.bbox
                }
                result.last = glyph.bbox;
                result.bbox = Some(
                    result
                        .bbox
                        .map_or(glyph.bbox, |b| union_pair(b, glyph.bbox)),
                );
            }
        }
        Ok(result)
    }
}
impl<'a> Text<'a> {
    /// 将一个 TextObject 分成基于 TextCode 的视觉行，每个片段保留独立字号和绘制顺序。
    pub fn lines(
        &mut self,
        n: El<'_>,
        ctx: &Context,
        res: &Resources<'_>,
        archive: &'a Archive<'_>,
        order: usize,
        style: &Style,
    ) -> Result<Vec<Line>> {
        if style.get("Visible").is_some_and(|s| no(s))
            || style.get("Alpha").is_some_and(|s| s.trim() == "0")
        {
            return Ok(vec![]);
        }
        let Some(b) = rect(n.attr("Boundary")) else {
            return Ok(vec![]);
        };
        let Some(clip) = transform(b, ctx.m).and_then(|bounds| intersect(ctx.clip, bounds)) else {
            return Ok(vec![]);
        };
        let m = compose(compose(ctx.m, translation(b)), matrix(n.attr("CTM")));
        let direction = compose(
            m,
            rotate(n.number("ReadDirection").unwrap_or_default() as f64),
        );
        let projection = Projection {
            direction,
            rotation: rotate(n.number("CharDirection").unwrap_or_default() as f64),
            clip,
        };
        let resource = n.number("Font").and_then(|key| res.fonts.get(&key));
        let (size, hscale) = match (attr(n, "Size"), attr(n, "HScale")) {
            (Some(a), Some(b)) => (a.max(0.1), b.max(0.01)),
            _ => (1., 1.),
        };
        let mut styles = vec![];
        if resource.is_some_and(|f| f.bold)
            || style
                .get("Weight")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .is_some_and(|w| w >= 600)
        {
            styles.push(InlineStyle::Bold)
        }
        if resource.is_some_and(|f| f.italic) || style.get("Italic").is_some_and(|s| yes(s)) {
            styles.push(InlineStyle::Italic)
        }
        let mut codes = vec![];
        let mut count = 0;
        for node in n.elements().filter(|n| n.name() == "TextCode") {
            let text = self.budget.decode(node)?;
            count += text.len();
            codes.push((node, text));
        }
        let map = self.budget.mapping(n, count)?;
        let mut position = 0;
        let (mut x, mut y) = (None, None);
        let mut lines = vec![];
        for (idx, (code, text)) in codes.into_iter().enumerate() {
            if text.is_empty() {
                continue;
            }
            if let Some(v) = code.attribute("X") {
                let Ok(value) = v.trim().parse::<f64>() else {
                    continue;
                };
                x = Some(value)
            }
            if let Some(v) = code.attribute("Y") {
                let Ok(value) = v.trim().parse::<f64>() else {
                    continue;
                };
                y = Some(value)
            }
            let offset = position;
            position += text.len();
            let (Some(x), Some(y)) = (x, y) else { continue };
            let dx = self.budget.delta(code.attr("DeltaX"), text.len() - 1)?;
            let dy = self.budget.delta(code.attr("DeltaY"), text.len() - 1)?;
            let mut origins = Vec::with_capacity(text.len());
            origins.push([x, y]);
            for (i, x) in dx.into_iter().enumerate() {
                let [a, b] = origins[i];
                origins.push([a + x, b + dy[i]])
            }
            let mut font = self.fonts.get(archive, resource, size, hscale)?;
            let visible = projection.project(&text, &origins, &map, offset, &mut font)?;
            let Some(bbox) = visible.bbox.filter(|b| nonempty(*b)) else {
                continue;
            };
            lines.push(Line {
                text: visible.text.clone(),
                bbox,
                origins: visible.origins,
                first: visible.first,
                last: visible.last,
                angle: canonical(angle(direction)),
                size: size * hypot(direction[0], direction[1]),
                order: order + idx,
                layer: ctx.layer.clone(),
                template: ctx.template,
                runs: vec![(visible.text, styles.clone())],
                source: None,
                interval: None,
                dy: dy.iter().any(|&n| n != 0.),
            });
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    /// 重复步长不按声明数量预分配，损坏的标记可以回到原顺序继续读取。
    fn steps() {
        let mut b = Budget::default();
        assert_eq!(
            b.delta("g 99999999999999999999999999 3", 3).unwrap(),
            vec![3.; 3]
        );
        assert_eq!(b.delta("g 1.5 2 3", 4).unwrap(), vec![1.5, 2., 3., 3.]);
        assert_eq!(b.delta("g 2", 2).unwrap(), vec![2., 2.]);
        assert_eq!(b.deltas, 9);
        b.deltas = MAX;
        assert!(b.delta("x", 1).is_err());
    }
    #[test]
    /// 转义可以横跨 XML 节点，未完成的末尾保持原样。
    fn escapes() {
        let doc =
            roxmltree::Document::parse(r"<TextCode>A\4<Part>E0</Part>0\ea</TextCode>").unwrap();
        let mut b = Budget::default();
        assert_eq!(
            b.decode(doc.root_element())
                .unwrap()
                .into_iter()
                .collect::<String>(),
            "A一\\ea"
        );
        assert_eq!((b.chars, b.bytes), (5, 7));
    }
}
