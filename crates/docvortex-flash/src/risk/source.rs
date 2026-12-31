//! 版面评分按需读取当前页；几何和可见行仅在需求出现时各读取一次。
use super::*;
use docvortex_pdf::PdfDocument;
use std::cell::OnceCell;
/// 置信度回读接口，缺失的源层不能用空数据代替。
pub(super) trait Evidence {
    /// 路径框由 PDFium 以浮点坐标提供。表头区域另外标明借用端点的线段编号与方向。
    fn vector_region(&self, b: Box4, _rail: Option<(usize, usize)>) -> String {
        tuple(b)
    }
    /// 本页能否回读源文字。
    fn has_lines(&self) -> bool;
    /// 本页能否回读矢量数据。
    fn has_vector(&self) -> bool;
    /// 本页是否具有独立页面尺寸或可从图层取得尺寸。
    fn has_size(&self) -> bool;
    /// 返回可见的完整物理行。
    fn lines(&self) -> Result<&[Line]>;
    /// 获取当前页的真实点尺寸。
    fn size(&self) -> Result<Size>;
    /// 返回尺寸和矢量绘制记录。
    fn vector(&self) -> Result<(Size, &Vectors)>;
}
pub(super) struct Page<'a> {
    doc: &'a PdfDocument,
    index: usize,
    empty: bool,
    lines: OnceCell<Vec<Line>>,
    vector: OnceCell<(Size, Vectors)>,
}
impl<'a> Page<'a> {
    /// 仅保留当前页的延迟读取状态；空几何只在上游证据明确为空时使用。
    pub(super) fn new(doc: &'a PdfDocument, index: usize, empty: bool) -> Self {
        Self {
            doc,
            index,
            empty,
            lines: OnceCell::new(),
            vector: OnceCell::new(),
        }
    }
}
impl Evidence for Page<'_> {
    /// 实际文档可读取源行。
    fn has_lines(&self) -> bool {
        true
    }
    /// 实际文档可读取绘图几何。
    fn has_vector(&self) -> bool {
        true
    }
    /// 实际文档有独立尺寸。
    fn has_size(&self) -> bool {
        true
    }
    /// 首次需要源行才加载页面，复用原始字体、墨迹框和基线。
    fn lines(&self) -> Result<&[Line]> {
        if let Some(lines) = self.lines.get() {
            return Ok(lines);
        }
        let lines = self.doc.get_page_lines(self.index, true)?;
        Ok(self.lines.get_or_init(|| lines))
    }
    /// 单独读尺寸，无需打开图形路径。
    fn size(&self) -> Result<Size> {
        self.doc
            .page_size(self.index)
            .map_err(|e| invalid(e.to_string()))
    }
    /// 以同页的尺寸和绘图几何组成一次读取，错误直接传递给调用方。
    fn vector(&self) -> Result<(Size, &Vectors)> {
        if let Some((size, v)) = self.vector.get() {
            return Ok((*size, v));
        }
        let size = self.size()?;
        let v = if self.empty {
            Vectors::default()
        } else {
            self.doc.get_page_vector_geometry(self.index)?
        };
        Ok((size, &self.vector.get_or_init(|| (size, v)).1))
    }
}
/// 把模型归一化框还原到当前页点坐标。
pub(super) fn absolute([x, y, r, b]: Box4, [w, h]: Size) -> Box4 {
    [x * w, y * h, r * w, b * h]
}
/// 从物理字符优先取得墨迹，缺失时回退到原始框。
pub(super) fn ink(c: &Char) -> Box4 {
    c.tight_bbox.flatten().unwrap_or(c.bbox.0)
}
/// 收集物理行内所有跨度的文字。
pub(super) fn line_text(l: &Line) -> String {
    l.spans.iter().map(|s| s.text.as_str()).collect()
}
/// 仅为正文带内缺少行框的脚注按原字体索引重建行，绝不改动原始模型。
pub(super) fn note_lines(bs: &mut [Block], reader: &dyn Evidence) -> Result<Vec<usize>> {
    let mut updated = vec![];
    for p in bs
        .iter_mut()
        .filter(|p| p.k == "page_footnote" && p.collision() == "text" && p.line_count() == 0)
    {
        let ranges = diagnostics::output::glyphs(p.raw);
        if ranges.is_empty() {
            continue;
        }
        let size = reader.size()?;
        for line in reader.lines()? {
            let chars = line.spans.iter().flat_map(|s| &s.chars).filter(|c| {
                let idx = ranges.partition_point(|r| r[1] <= c.char_idx);
                ranges.get(idx).is_some_and(|r| r[0] <= c.char_idx)
            });
            if let Some(b) = union(chars.map(ink)) {
                p.lines.push(std::array::from_fn(|i| b[i] / size[i % 2]));
            }
        }
        if !p.lines.is_empty() {
            updated.push(p.i)
        }
    }
    Ok(updated)
}
