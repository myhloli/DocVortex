//! 非 ASCII 字符以固定 UCD 分类，连续组行及脚标判定复用原生算法。
use super::*;
use docvortex_common::unicode;
use docvortex_core::text_pipeline::{TextChar, UnicodeProperties, group_text_lines};
/// 在一次文本处理过程中只为不同的非 ASCII 标量读取属性。
pub fn properties<'a>(texts: impl IntoIterator<Item = &'a str>) -> UnicodeProperties {
    let mut props = UnicodeProperties::default();
    for text in texts {
        for c in text.chars().filter(|c| !c.is_ascii()) {
            props.0.entry(c).or_insert_with(|| {
                u8::from(unicode::is_alpha(c) || unicode::is_numeric(c))
                    | u8::from(unicode::is_digit(c)) << 1
                    | u8::from(unicode::category(c) == "Sm") << 2
                    | u8::from(unicode::is_space(c)) << 3
                    | u8::from(unicode::is_printable(c)) << 4
                    | u8::from(unicode::is_decimal(c)) << 5
            });
        }
    }
    props
}
/// 相邻相同值的字体共用连续编号，字框和旋转不允许非有限数值。
pub fn text_records(chars: &[Char]) -> Result<Vec<TextChar>> {
    let mut font_id = 0;
    let mut rows = Vec::with_capacity(chars.len());
    for (i, c) in chars.iter().enumerate() {
        if !c.bbox.iter().all(|v| v.is_finite()) {
            return Err(invalid("invalid text box"));
        }
        if !c.rotation.is_finite() {
            return Err(invalid("invalid text rotation"));
        }
        if i > 0 && chars[i - 1].font != c.font {
            font_id += 1
        }
        rows.push(TextChar {
            bbox: c.bbox.0,
            text: c.text.clone(),
            rotation: c.rotation,
            font_id,
            font_size: Some(c.font.size),
            signature_id: None,
            font_weight: None,
        });
    }
    Ok(rows)
}
/// 按输入顺序保留字形和来源，输出上下标、合并边界和首尾原始字符索引。
pub fn get_lines_from_chars(
    chars: &[Char],
    superscript_height_threshold: f64,
    line_distance_threshold: f64,
) -> Result<Vec<Line>> {
    let records = text_records(chars)?;
    let unicode = properties(chars.iter().map(|c| c.text.as_str()));
    let rows = group_text_lines(
        &records,
        superscript_height_threshold,
        line_distance_threshold,
        &unicode,
    );
    Ok(rows
        .into_iter()
        .map(|line| {
            let rotation = chars[line.spans[0].start].rotation;
            let spans = line
                .spans
                .into_iter()
                .map(|s| {
                    let first = &chars[s.start];
                    let last = &chars[s.end - 1];
                    Span {
                        bbox: s.bbox.into(),
                        text: s.text,
                        font: first.font.clone(),
                        chars: chars[s.start..s.end].to_vec(),
                        char_start_idx: first.char_idx,
                        char_end_idx: last.char_idx,
                        rotation: first.rotation,
                        url: String::new(),
                        superscript: s.superscript,
                        subscript: s.subscript,
                    }
                })
                .collect();
            Line {
                bbox: line.bbox.into(),
                spans,
                rotation,
            }
        })
        .collect())
}
impl PdfTextSnapshot {
    /// 快照行携带扩展几何，不需要重新访问文档。
    pub fn get_lines(&self, height: f64, distance: f64) -> Result<Vec<Line>> {
        get_lines_from_chars(&self.layer.chars(true), height, distance)
    }
}
impl PdfPage<'_> {
    /// 普通页入口沿用精简字符，可见性筛选入口连续复用完整快照。
    pub fn get_lines(&self, visible_only: bool) -> Result<Vec<Line>> {
        if visible_only {
            self.get_text_snapshot(true)?.get_lines(0.7, 0.1)
        } else {
            get_lines_from_chars(&self.get_chars(false)?, 0.7, 0.1)
        }
    }
}
impl PdfDocument {
    /// 返回按原始绘制顺序组合的基础行。
    pub fn get_page_lines(&self, index: usize, visible_only: bool) -> Result<Vec<Line>> {
        self.page(index)
            .map_err(read_error)?
            .get_lines(visible_only)
    }
}
