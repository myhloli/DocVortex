//! PDF 原生模型编排。结构取证与自动分类共用同一分析对象，预测结束释放全部源页引用。
use super::*;
use diagnostics::output;
use docvortex_pdf::{PdfDocument, structure::STRUCTURE_EXTENSION};
use docvortex_schema::{Diagnostic, Extensions, RawBlock};
use tagged::TaggedAnalysis;

#[derive(Default)]
pub(crate) struct Prediction {
    pub pages: Vec<Vec<RawBlock>>,
    pub evidence: Vec<diagnostics::Page>,
    pub diagnostics: Vec<Diagnostic>,
    pub extensions: Extensions,
    pub major: Vec<Option<String>>,
}
impl Prediction {
    /// 只让未被可信结构声明的内容进入几何分析；无残余时直接使用结构块构建页面。
    pub(crate) fn collect(
        doc: &PdfDocument,
        count: usize,
        mut tagged: Option<&mut TaggedAnalysis>,
        layout: bool,
        repair: Option<&mut repair::Context<'_>>,
    ) -> Result<Self> {
        let mut native = if tagged.as_ref().is_some_and(|v| !v.needs_residual()) {
            page::Native {
                blocks: vec![vec![]; count],
                evidence: vec![],
            }
        } else {
            page::native(
                doc,
                count,
                tagged.as_deref(),
                layout,
                repair,
                &mut page::Audit::default(),
            )?
        };
        let mut result = Self::default();
        if let Some(t) = tagged.take() {
            native.blocks = t.assemble(native.blocks)?;
            if layout {
                native.evidence = t.evidence(native.evidence)?
            }
            result.diagnostics.clone_from(&t.diagnostics);
            result
                .extensions
                .insert(STRUCTURE_EXTENSION.into(), t.extension());
        }
        result.pages = native.blocks;
        if layout {
            if native.evidence.len() != count {
                return Err(invalid("Layout evidence page count mismatch"));
            }
            output::suppress(&mut native.evidence);
            result.evidence = native.evidence;
        }
        Ok(result)
    }
    /// 先用完整的段落成员和原始图件位置判定逐页冲突。
    pub(crate) fn diagnose(&mut self) {
        for (n, (p, blocks)) in self.evidence.iter().zip(&self.pages).enumerate() {
            let (issues, major) = p.diagnose(blocks, n);
            self.diagnostics.extend(issues);
            self.major.push(major);
        }
    }
    /// 在正文归一化之后，仅为没有已知归属诊断的大量可见文字空页重读绘制记录。
    pub(crate) fn normalize(
        &mut self,
        doc: &PdfDocument,
        tagged: Option<&TaggedAnalysis>,
    ) -> Result<()> {
        docvortex_common::content::normalize_pdf_model_text(&mut self.pages);
        if self.evidence.is_empty() {
            return Ok(());
        }
        let ownership = self
            .diagnostics
            .iter()
            .filter(|d| d.code == output::TEXT)
            .filter_map(|d| d.page_index)
            .collect::<HashSet<_>>();
        for (n, blocks) in self.pages.iter().enumerate() {
            if !blocks.is_empty()
                || ownership.contains(&n)
                || tagged.is_some_and(|v| v.body_glyph_count(n) < 50)
            {
                continue;
            }
            if doc.page_char_count(n).map_err(|e| invalid(e.to_string()))? < 50 {
                continue;
            }
            let count = doc
                .page(n)
                .map_err(|e| invalid(e.to_string()))?
                .count_unoccluded_drawn_chars()?;
            if count >= 50 {
                self.diagnostics.push(Diagnostic::new(
                    output::TEXT,
                    format!("页面含 {count} 个绘制原生字符但未产出任何版面块"),
                    Some(n),
                ))
            }
        }
        Ok(())
    }
    /// 版面评分完成后清除临时成员；普通路径不分配布局证据。
    pub(crate) fn discard(&mut self) {
        if !self.evidence.is_empty() {
            for v in self.pages.iter_mut().flatten() {
                output::discard(v)
            }
        }
    }
}

/// 使用已经在自动分类前取得的标签计划，选页时在原件分析结构，在选页副本上做普通版面分析。
pub fn predict_prepared(
    doc: &PdfDocument,
    mut tag: Option<TaggedAnalysis<'_>>,
) -> Result<NativePrediction> {
    let source = tag.as_ref().map_or(doc, |t| t.source_document());
    let mut result = Prediction::collect(source, doc.page_count(), tag.as_mut(), false, None)?;
    result.normalize(doc, tag.as_ref())?;
    Ok(NativePrediction {
        pages: result.pages,
        diagnostics: result.diagnostics,
        extensions: result.extensions,
    })
}
/// 不带可选评分的分析结果，供 SDK 在视觉资源物化之前消费。
pub struct NativePrediction {
    pub pages: Vec<Vec<RawBlock>>,
    pub diagnostics: Vec<Diagnostic>,
    pub extensions: Extensions,
}

/// 原生 PDF 分析器，保存最近一次预测的诊断、结构扩展和可选的逐页评估。
#[derive(Default)]
pub struct PdfModel {
    pub diagnostics: Vec<Diagnostic>,
    pub layout_page_confidences: Vec<f64>,
    pub layout_page_assessments: Vec<PageLayoutAssessment>,
    pub extensions: Extensions,
}
/// 标签优先策略默认开启；昂贵的布局评估与用户提供的逐行修复器按需启用。
pub struct PdfPredictOptions<'a> {
    pub pdf_structure: &'a str,
    pub collect_layout_diagnostics: bool,
    pub unicode_error_line_repairer: Option<&'a mut UnicodeErrorLineRepairer<'a>>,
}
impl Default for PdfPredictOptions<'_> {
    /// 默认保留文档标签树，普通预测不采集临时布局证据。
    fn default() -> Self {
        Self {
            pdf_structure: "auto",
            collect_layout_diagnostics: false,
            unicode_error_line_repairer: None,
        }
    }
}
impl PdfModel {
    /// 从原生文档读取模型，页面资源和回调借用均在返回前释放。
    pub fn predict(
        &mut self,
        doc: &PdfDocument,
        options: PdfPredictOptions<'_>,
    ) -> Result<Vec<Vec<RawBlock>>> {
        self.predict_indexed(doc, options, None)
    }
    /// 选页后标签的逻辑归属要回到原始页索引，空映射表示整本文档。
    pub(crate) fn predict_indexed(
        &mut self,
        doc: &PdfDocument,
        options: PdfPredictOptions<'_>,
        ids: Option<&[usize]>,
    ) -> Result<Vec<Vec<RawBlock>>> {
        if !matches!(options.pdf_structure, "auto" | "off") {
            return Err(docvortex_schema::DocumentError::request(
                "pdf_structure_invalid",
                "pdf_structure must be auto or off",
                Some("pdf_structure"),
            ));
        }
        *self = Self::default();
        let layout = options.collect_layout_diagnostics;
        let mut tag = if options.pdf_structure == "auto" {
            tagged::prepare_tagged_analysis(doc, ids, layout)?
        } else {
            None
        };
        let mut repair = options
            .unicode_error_line_repairer
            .map(|callback| repair::Context { next: 0, callback });
        let mut result = Prediction::collect(
            doc,
            ids.map_or(doc.page_count(), <[usize]>::len),
            tag.as_mut(),
            layout,
            repair.as_mut(),
        )?;
        result.diagnose();
        result.normalize(doc, tag.as_ref())?;
        if layout {
            self.layout_page_assessments = risk::assessments(doc, &result)?;
            self.layout_page_confidences = self
                .layout_page_assessments
                .iter()
                .map(|v| v.confidence)
                .collect();
            result.discard();
        }
        self.diagnostics = result.diagnostics;
        self.extensions = result.extensions;
        Ok(result.pages)
    }
}
