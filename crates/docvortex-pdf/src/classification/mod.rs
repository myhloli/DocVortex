//! PDF 分类依据未经字形恢复的 PDFium 原始文字、图像绘制差和字体资源，不改变正文提取的 Unicode 决策。
use super::*;
use docvortex_core::{
    classification_visuals as visual,
    extraction::{apply_matrix, mapped_box, visual_box},
    geometry as geo, text_classification,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct TextSample {
    pub page_index: usize,
    pub text: String,
    pub cleaned_text: String,
    pub char_count: usize,
    pub null_char_count: usize,
    pub replacement_char_count: usize,
    pub control_char_count: usize,
    pub private_use_char_count: usize,
    pub unicode_map_error_count: usize,
    pub font_name_counts: IndexMap<String, usize>,
    pub non_generated_char_count: usize,
    pub font_non_generated_char_counts: IndexMap<String, usize>,
    pub font_non_generated_cjk_char_counts: IndexMap<String, usize>,
    pub image_coverage_ratio: f64,
    pub image_backed_ocr: bool,
    pub image_text_chars: usize,
    pub painted_image_text_chars: usize,
    pub pixel_probe_performed: bool,
}
pub const MAX_SAMPLE_PAGES: usize = 10;
const CHARS_THRESHOLD: usize = 50;
const CJK: &[(u32, u32)] = &[
    (0x3400, 0x4dbf),
    (0x4e00, 0x9fff),
    (0xf900, 0xfaff),
    (0x20000, 0x2ebef),
];
/// 含首尾均匀采样，舍入到最近偶数页号，零页或零预算返回空列表。
pub fn get_sample_page_indices(count: usize, max_pages: usize) -> Vec<usize> {
    let n = count.min(max_pages);
    if n < 2 || n == count {
        return (0..n).collect();
    }
    (0..n)
        .map(|i| ((i as f64 * (count - 1) as f64) / (n - 1) as f64).round_ties_even() as usize)
        .collect()
}
/// 只移除形如六个大写字母加加号的子集前缀。
fn normalize(s: &str) -> &str {
    let name = s.trim().trim_start_matches('/');
    let b = name.as_bytes();
    if b.get(6) == Some(&b'+') && b[..6].iter().all(u8::is_ascii_uppercase) {
        &name[7..]
    } else {
        name
    }
}
/// 字体解码忽略不合法的 UTF-8 字节，保留合法的替换字符。
fn font_name(bytes: &[u8]) -> String {
    let value = bytes.utf8_chunks().map(|c| c.valid()).collect::<String>();
    normalize(&value).to_owned()
}
/// 使用父矩阵映射图像外框，再与有效裁剪和页面真实边界求交。
fn rectangles(page: &PdfPage<'_>) -> PdfResult<Vec<Box4>> {
    let bounds = page.geometry.bbox.into();
    Ok(page
        .inner
        .image_nodes(15)?
        .into_iter()
        .filter_map(|n| {
            let mut b = mapped_box(n.bounds()?, |p| apply_matrix(p, n.parent));
            if let Some(c) = n.clip {
                b = geo::intersection(b, c)
            }
            b = geo::intersection(b, bounds);
            geo::nonempty(b).then_some(b)
        })
        .collect())
}
impl PdfDocument {
    /// 先从页树检查极端长宽比，不打开文本页。
    pub fn extreme_page(&self, indices: &[usize]) -> PdfResult<Option<(usize, f64)>> {
        for &i in indices {
            let [w, h] = self.inner.render_size(i)?;
            if w > 0. && h > 0. {
                let ratio = (w / h).max(h / w);
                if ratio > 10. {
                    return Ok(Some((i, ratio)));
                }
            }
        }
        Ok(None)
    }
    /// 每个抽样页只加载一次，文本字符统计和图像差分共用同一页。
    pub fn classification_samples(&self, indices: &[usize]) -> PdfResult<Vec<TextSample>> {
        indices
            .iter()
            .map(|&i| self.page(i)?.classification_sample())
            .collect()
    }
}
impl PdfPage<'_> {
    /// 汇总各字体在全部、非生成、非生成 CJK 三类字符中的出现顺序及计数。
    fn classification_sample(&self) -> PdfResult<TextSample> {
        let (text, (records, fonts)) = self.inner.classification_text()?;
        let counts = text_classification::count(
            &records,
            fonts.len(),
            CJK,
            &[9, 10, 13].into(),
            (0xe000, 0xf8ff),
        );
        let names: Vec<_> = fonts.iter().map(|b| font_name(b)).collect();
        let by_name = |field: usize| {
            let mut out = IndexMap::new();
            let mut order: Vec<_> = (0..names.len()).collect();
            order.sort_by_key(|&i| counts.font_first[i][field]);
            for i in order {
                let (a, b, c) = counts.fonts[i];
                let n = [a, b, c][field];
                if n > 0 && !names[i].is_empty() {
                    *out.entry(names[i].clone()).or_insert(0) += n
                }
            }
            out
        };
        let cleaned_text = text
            .chars()
            .filter(|&c| !visual::python_space(c as u32))
            .collect();
        let mut sample = TextSample {
            text,
            cleaned_text,
            page_index: self.index,
            char_count: records.len(),
            null_char_count: counts.null,
            replacement_char_count: counts.replacement,
            control_char_count: counts.control,
            private_use_char_count: counts.private,
            unicode_map_error_count: counts.map_error,
            non_generated_char_count: counts.non_generated,
            font_name_counts: by_name(0),
            font_non_generated_char_counts: by_name(1),
            font_non_generated_cjk_char_counts: by_name(2),
            ..Default::default()
        };
        sample.image_evidence(self)?;
        Ok(sample)
    }
}
impl TextSample {
    /// 仅在文字大半位于图像之上时执行实际绘制差分，以区分原生文字和不可见 OCR 层。
    fn image_evidence(&mut self, page: &PdfPage<'_>) -> PdfResult<()> {
        let mut boxes = rectangles(page)?;
        let g = page.geometry;
        let frame = g.bbox.into();
        let area = geo::area(frame);
        if area > 0. {
            self.image_coverage_ratio = (visual::union_area(&boxes) / area).min(1.)
        }
        let n = self.cleaned_text.chars().count();
        if boxes.is_empty() || n < CHARS_THRESHOLD {
            return Ok(());
        }
        for b in &mut boxes {
            *b = visual_box(*b, frame, g.rotation)
        }
        let candidates = page.inner.image_text_candidates(&boxes, 0.8)?;
        self.image_text_chars = candidates.boxes.len();
        let min = CHARS_THRESHOLD.max(n.div_ceil(2));
        if self.image_text_chars < min {
            return Ok(());
        }
        if candidates.paints {
            let scale = 1.5f64.min(1024. / g.width.max(g.height));
            let (diff, w, h) = page.inner.text_paint_difference(scale)?;
            let [pw, ph] = page.size();
            self.pixel_probe_performed = true;
            self.painted_image_text_chars =
                visual::painted_count(&diff, w, h, &candidates.boxes, pw, ph);
        }
        self.image_backed_ocr = self.image_text_chars - self.painted_image_text_chars >= min;
        Ok(())
    }
}
mod fonts;
pub use fonts::{FontResources, FontSignals, FontUsage};
/// 原分类使用固定区段而非可随系统变化的字符类别。
fn is_cjk(code: u32) -> bool {
    CJK.iter().any(|&(a, b)| (a..=b).contains(&code))
}
mod signals;
pub use signals::*;
