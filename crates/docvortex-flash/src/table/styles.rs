//! 单元文字的行内样式恢复。角色与字体回到原字上判断，最终仅对已通过结构验收的内容加标记。
use super::*;
use crate::inline::{detection, roles};
use ScriptRole::Body;
use docvortex_common::assets::escape_html;
use engine::Native;

type Font = (bool, bool);
type Sources<'a> = HashMap<usize, &'a Char>;

/// 识别完整斜体标记及具有词界的 Ital 缩写，排除 Digital 等普通单词。
fn italic(name: &str) -> bool {
    static LONG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("(?i)italic|oblique|slant").unwrap());
    static SHORT: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)ital").unwrap());
    LONG.is_match(name)
        || SHORT.find_iter(name).any(|m| {
            let prev = name.as_bytes()[..m.start()].last();
            let next = name.as_bytes().get(m.end());
            !next.is_some_and(u8::is_ascii_lowercase)
                && (!prev.is_some_and(u8::is_ascii_alphabetic)
                    || prev.is_some_and(u8::is_ascii_lowercase) && m.as_str() == "Ital")
        })
}
/// 字体斜体标志不全时使用字体名，粗体沿用正文判据。
pub(crate) fn font(c: &Char) -> Font {
    (
        detection::bold(c),
        c.font.flags & 64 != 0 || italic(&c.font.name),
    )
}

#[derive(Default)]
struct Contrast {
    significant: bool,
    breaks: HashMap<usize, usize>,
    predecessors: HashMap<usize, usize>,
}
impl Contrast {
    /// 在连续的单一风格行之间记录换行，整格样式和零散英文字重不作为内部强调。
    fn new(input: &[&Glyph], h: f64, styles: &HashMap<usize, Font>) -> Self {
        let mut this = Self::default();
        if input.is_empty() {
            return this;
        }
        let Some(layout) = cell::layout(input, h, None) else {
            return this;
        };
        let mut qualified = HashSet::new();
        let mut cjk = HashSet::new();
        let mut uniform_bold = false;
        let mut previous = None;
        for (i, row) in layout.rows.iter().enumerate() {
            let mut counts = HashMap::new();
            let mut run = None;
            let mut n = 0;
            for &index in row {
                let g = &layout.g[index];
                let s = styles.get(&g.source_index).copied();
                let count = g.text.chars().filter(|&c| alnum(c)).count();
                if count != 0 {
                    *counts.entry(s).or_insert(0) += count
                }
                if s != run {
                    n = 0;
                    run = s
                }
                n += count;
                if let Some(style) = s {
                    if g.text.chars().any(han) {
                        cjk.insert(style);
                    }
                    if n >= 2 {
                        qualified.insert(style);
                    }
                }
            }
            let current = if counts.len() == 1 {
                counts.into_iter().find_map(|(s, n)| s.filter(|_| n >= 2))
            } else {
                None
            };
            if current == Some((true, false)) {
                uniform_bold = true
            }
            if previous.is_some() && current.is_some() && previous != current {
                for &j in &layout.rows[i - 1] {
                    this.predecessors.insert(layout.g[j].source_index, i);
                }
                for &j in row {
                    this.breaks.insert(layout.g[j].source_index, i);
                }
            }
            previous = current;
        }
        this.significant = qualified.len() >= 2
            && (cjk.is_empty()
                || cjk.iter().any(|s| s.0)
                || uniform_bold
                || qualified != HashSet::from([(false, false), (true, false)]));
        this
    }
    /// 合成的空白必须连接同一对物理行才转换为换行。
    fn separates(&self, prev: Option<usize>, next: Option<usize>) -> bool {
        let row = prev.and_then(|v| self.predecessors.get(&v));
        row.is_some() && row == next.and_then(|v| self.breaks.get(&v))
    }
}
/// 取单元中的原字。局部独立分行将同一视觉行拆开时，后续排版使用新行号。
fn glyphs(cell: &Cell, by_id: &HashMap<usize, &Glyph>, h: f64) -> Vec<Glyph> {
    let mut items = cell
        .source_char_indices
        .iter()
        .filter_map(|i| by_id.get(i).copied())
        .collect::<Vec<_>>();
    items.sort_by(|a, b| {
        a.visual_row
            .cmp(&b.visual_row)
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
            .then_with(|| a.bbox[1].total_cmp(&b.bbox[1]))
            .then(a.glyph_id.cmp(&b.glyph_id))
    });
    if items.len() >= 2
        && cell::direction(&items) == Some(0)
        && let Some(local) = cell::layout(&items, h, Some(cell.bbox))
        && local
            .rows
            .windows(2)
            .any(|p| local.g[p[0][0]].visual_row == local.g[p[1][0]].visual_row)
    {
        let mut out = Vec::with_capacity(items.len());
        for (i, row) in local.rows.iter().enumerate() {
            for &j in row {
                let mut g = local.g[j].clone();
                g.visual_row = i;
                out.push(g)
            }
        }
        return out;
    }
    items.into_iter().cloned().collect()
}
/// 以表格和单元的相对方向重建物理行；只有多行单元需要排版统计和重叠合并。
fn visual_lines(glyphs: &[&Glyph], map: &Sources, size: Size, mut angle: i32) -> Result<Vec<Item>> {
    let Some(direction) = cell::direction(glyphs) else {
        return Ok(vec![]);
    };
    let mut groups: BTreeMap<usize, Vec<&Glyph>> = BTreeMap::new();
    if direction == 0 {
        for &g in glyphs {
            groups.entry(g.visual_row).or_default().push(g)
        }
    } else if let Some(local) = cell::layout(glyphs, 1., None) {
        angle = (angle + direction).rem_euclid(360);
        for (i, row) in local.rows.iter().enumerate() {
            groups.insert(i, row.iter().map(|&j| glyphs[j]).collect());
        }
    }
    let mut lines = Vec::new();
    for (i, row) in groups {
        let chars = row
            .iter()
            .filter_map(|g| map.get(&g.source_index).copied())
            .cloned()
            .collect::<Vec<_>>();
        let Some(b) = chars
            .iter()
            .filter_map(|c| geo::normalize(Some(c.bbox.0), false))
            .reduce(geo::union_pair)
        else {
            continue;
        };
        let mut line = Item::new(
            row.iter().map(|g| g.text.as_str()).collect(),
            b,
            angle,
            i as i64,
            chars,
        );
        line.visual_row_id = Some(i);
        lines.push(line)
    }
    if lines.len() > 1 {
        for line in &mut lines {
            line.fill(size)?
        }
    }
    lines::merge::inline(lines, size, &[])
}
/// 排除单元上下边框，与两侧格线无关的短横线才可用作分式证据。
fn fraction_rules(r: Region, result: &Native) -> Vec<Box4> {
    let tolerance = 0.75_f64.max(0.12 * result.text.median_glyph_height);
    r.page
        .drawing_lines
        .iter()
        .filter_map(|rule| {
            if rule.orientation != Orientation::Horizontal {
                return None;
            }
            let b = r.local(rule.bbox, 0.)?;
            let y = (b[1] + b[3]) / 2.;
            if result.cells.iter().any(|c| {
                let a = c.bbox;
                let overlap = b[2].min(a[2]) - b[0].max(a[0]);
                (y - a[1]).abs().min((y - a[3]).abs()) <= tolerance.max(rule.width)
                    && overlap > 0.
                    && overlap / width(b).min(width(a)).max(1e-6) >= 0.5
            }) {
                return None;
            }
            Some(geo::rotate(
                geo::normalize(Some(rule.bbox), false)?,
                r.page.page_size,
                r.angle,
            ))
        })
        .collect()
}
/// 合并单元内脚标证据。单个词首的偏移和同一原字互相冲突的分类均按正文保留。
fn scripts(
    r: Region,
    glyphs: &[&Glyph],
    map: &Sources,
    rules: &[Box4],
) -> Result<HashMap<usize, ScriptRole>> {
    let mut result = HashMap::new();
    let size = r.page.page_size;
    let g = &r.page.geometry;
    let lines = visual_lines(glyphs, map, size, r.angle)?;
    if lines.is_empty() {
        return Ok(result);
    }
    let fractions = roles::fraction_members(
        size,
        g,
        glyphs
            .iter()
            .filter_map(|v| map.get(&v.source_index).copied()),
        rules,
        r.angle,
    )?;
    for line in lines {
        let chars = detection::ordered(&line);
        let mut roles = roles::cell_roles(&line, &chars, g, size, &fractions)?;
        let is_word = |c: &Char| !c.text.is_empty() && c.text.chars().all(ucd::is_alpha);
        let mut start = 0;
        while start < chars.len() {
            if !is_word(&chars[start]) {
                start += 1;
                continue;
            }
            let mut end = start + 1;
            while end < chars.len() && is_word(&chars[end]) {
                end += 1
            }
            if end - start >= 2 && roles[start + 1..end].iter().all(|&v| v == Body) {
                roles[start] = Body
            }
            start = end;
        }
        for (c, v) in chars.iter().zip(roles) {
            if v != Body {
                result
                    .entry(c.char_idx)
                    .and_modify(|old| {
                        if *old != v {
                            *old = Body
                        }
                    })
                    .or_insert(v);
            }
        }
    }
    result.retain(|_, v| *v != Body);
    Ok(result)
}
/// 同行中被过滤的一个来源空格，按实际净空决定保留或抑制，仅使用同字体同基线的证据。
fn spaces(items: &[Glyph], map: &Sources, g: &PdfPageTextGeometry) -> HashMap<usize, bool> {
    let mut result = HashMap::new();
    let loose = |c: &Char| geo::normalize(Some(c.loose_bbox.flatten().unwrap_or(c.bbox.0)), false);
    for pair in items.windows(2) {
        let (a, b) = (pair[0].source_index, pair[1].source_index);
        if pair[0].visual_row != pair[1].visual_row || a.checked_add(2) != Some(b) {
            continue;
        }
        let (Some(l), Some(s), Some(r)) = (map.get(&a), map.get(&(a + 1)), map.get(&b)) else {
            continue;
        };
        if s.text != " " || l.font != r.font {
            continue;
        }
        let (Some(u), Some(v), Some(x), Some(y)) = (
            loose(l),
            loose(r),
            g.origins.get(&a).copied().or(l.origin),
            g.origins.get(&b).copied().or(r.origin),
        ) else {
            continue;
        };
        let em = height(u).min(height(v));
        if em <= 0. || (x[1] - y[1]).abs() > 0.1 * em {
            continue;
        }
        let gap = v[0] - u[2];
        if gap >= 0.14 * em {
            result.insert(b, true);
        } else if s.is_generated == Some(false)
            && let Some(blank) = loose(s)
            && width(blank) >= 0.12 * em
            && (blank[0] - u[2]).abs() <= 0.1 * em
            && gap >= -0.15 * em
            && gap <= 0.055 * em
            && v[0] < blank[0] + 0.25 * width(blank)
        {
            result.insert(b, false);
        }
    }
    result
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
struct Style {
    role: ScriptRole,
    font: Font,
}

#[derive(Default)]
struct Buffer {
    html: String,
    active: Style,
    text: String,
}
impl Buffer {
    /// 每段先转义正文，再按脚标、粗体、斜体的外到内顺序生成标签。
    fn flush(&mut self) {
        if self.text.is_empty() {
            return;
        }
        let mut s = escape_html(&self.text, false);
        self.text.clear();
        let (bold, italic) = self.active.font;
        if italic {
            s = format!("<i>{s}</i>")
        }
        if bold {
            s = format!("<b>{s}</b>")
        }
        match self.active.role {
            Body => self.html.push_str(&s),
            ScriptRole::Sup => self.html.push_str(&format!("<sup>{s}</sup>")),
            ScriptRole::Sub => self.html.push_str(&format!("<sub>{s}</sub>")),
        }
    }
}

struct Formatting {
    items: Vec<Glyph>,
    roles: HashMap<usize, ScriptRole>,
    contrast: Contrast,
}
struct Renderer<'a> {
    sources: Sources<'a>,
    styles: HashMap<usize, Font>,
    boundaries: HashSet<(usize, usize)>,
    geometry: &'a PdfPageTextGeometry,
    h: f64,
    preserve_font: bool,
    printed: bool,
}
impl Renderer<'_> {
    /// 直接沿用结构层的字符源序列。内容无法无损对应时禁止根据错误位置写入样式。
    fn render_cell(&self, cell: &Cell, f: &Formatting) -> String {
        let items = &f.items;
        let glyphs = items.iter().collect::<Vec<_>>();
        let Some(parts) = cell::parts(&glyphs, self.h, Some(cell.bbox)) else {
            return escape_html(&cell.content, false);
        };
        if parts.iter().map(|p| p.0.as_str()).collect::<String>() != cell.content {
            return escape_html(&cell.content, false);
        }
        let source_spacing = if self.printed {
            spaces(items, &self.sources, self.geometry)
        } else {
            HashMap::new()
        };
        let styled = self.preserve_font || f.contrast.significant;
        let style = |v: usize| Style {
            role: f.roles.get(&v).copied().unwrap_or_default(),
            font: if styled {
                self.styles.get(&v).copied().unwrap_or_default()
            } else {
                (false, false)
            },
        };
        let mut out = Buffer::default();
        let mut previous = None;
        for (i, (text, id)) in parts.iter().enumerate() {
            if text.is_empty() {
                continue;
            }
            if id.is_none()
                && (styled || !source_spacing.is_empty())
                && text.chars().all(ucd::is_space)
            {
                let next = parts[i + 1..]
                    .iter()
                    .filter(|v| !v.0.is_empty())
                    .find_map(|p| p.1);
                let br = styled && f.contrast.separates(previous, next);
                if !br
                    && parts
                        .get(i + 1)
                        .and_then(|v| v.1)
                        .is_some_and(|v| source_spacing.contains_key(&v))
                {
                    continue;
                }
                if styled {
                    if !br && next.is_some_and(|v| style(v) == out.active) {
                        out.text.push_str(text)
                    } else {
                        out.flush();
                        out.active = Style::default();
                        out.html.push_str(if br { "<br>" } else { text })
                    }
                    previous = None;
                    continue;
                }
            }
            let mut text = text.as_str();
            if self.printed
                && let Some(c) = id.and_then(|v| self.sources.get(&v))
                && matches!(c.text.as_str(), "−" | "–" | "—" | "’" | "‘" | "“" | "”")
            {
                text = &c.text
            }
            let next = id.map_or(
                Style {
                    role: Body,
                    font: out.active.font,
                },
                style,
            );
            if let (Some(a), Some(b)) = (previous, *id)
                && source_spacing.get(&b).copied().unwrap_or_else(|| {
                    next.role == Body
                        && out.active.role == Body
                        && self.boundaries.contains(&(a, b))
                })
            {
                if styled && out.active != next {
                    out.flush();
                    out.html.push(' ')
                } else {
                    out.text.push(' ')
                }
            }
            if next != out.active {
                out.flush();
                out.active = next
            }
            out.text.push_str(text);
            previous = *id;
        }
        out.flush();
        out.html
    }
}
/// 词界依赖全表原字顺序，排版角色依赖单元内部的物理行。两套顺序仅通过原字索引连接。
pub(super) fn render(
    r: Region,
    result: &Native,
    preserve_font: bool,
    printed: bool,
) -> Result<String> {
    let g = &r.page.geometry;
    if g.tight_bboxes.is_empty() || g.origins.is_empty() {
        return Ok(result.html.clone());
    }
    let mut sources = HashMap::new();
    for c in &g.chars {
        sources.entry(c.char_idx).or_insert(c);
    }
    let by_id = result
        .text
        .glyphs
        .iter()
        .map(|g| (g.source_index, g))
        .collect::<HashMap<_, _>>();
    let mut chars = by_id
        .keys()
        .filter_map(|i| sources.get(i).copied())
        .cloned()
        .collect::<Vec<_>>();
    chars.sort_by_key(|c| c.char_idx);
    let boundaries = spacing::boundaries(&chars, Some(g))
        .0
        .into_iter()
        .filter(|&i| i > 0 && i < chars.len())
        .map(|i| (chars[i - 1].char_idx, chars[i].char_idx))
        .collect::<HashSet<_>>();
    let styles = chars.iter().map(|c| (c.char_idx, font(c))).collect();
    let h = result.text.median_glyph_height;
    let renderer = Renderer {
        sources,
        styles,
        boundaries,
        geometry: g,
        h,
        preserve_font,
        printed,
    };
    let rules = fraction_rules(r, result);
    let mut cells = HashMap::new();
    let mut changed = printed || preserve_font;
    for cell in &result.cells {
        let items = glyphs(cell, &by_id, h);
        let glyphs = items.iter().collect::<Vec<_>>();
        let roles = scripts(r, &glyphs, &renderer.sources, &rules)?;
        let contrast = Contrast::new(&glyphs, h, &renderer.styles);
        changed |= !roles.is_empty()
            || contrast.significant
            || items.windows(2).any(|p| {
                p[0].visual_row == p[1].visual_row
                    && renderer
                        .boundaries
                        .contains(&(p[0].source_index, p[1].source_index))
            });
        cells.insert(
            (cell.row, cell.col),
            Formatting {
                items,
                roles,
                contrast,
            },
        );
    }
    if !changed {
        return Ok(result.html.clone());
    }
    Ok(grid::html(result.rows, &result.cells, |c| {
        renderer.render_cell(c, &cells[&(c.row, c.col)])
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    /// 同时覆盖缩写左右词界、驼峰、字体子集及完整斜体名称。
    fn italic_font_boundaries() {
        for s in [
            "Ital",
            "XYZAAB+MyFontItal",
            "My-ITAL-1",
            "Oblique",
            "Slanted",
            "ItalicMT",
        ] {
            assert!(italic(s), "{s}")
        }
        for s in ["Digital", "Hospital", "Italo", "Capital", "ABITAL"] {
            assert!(!italic(s), "{s}")
        }
    }
}
