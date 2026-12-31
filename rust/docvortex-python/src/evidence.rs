//! Python 可编辑的证据使用现有的 SDK 数据结构计算。
use crate::sdk::{decode, err};
use docvortex::{analyzers::pdf as flash, pdf::*, schema::RawBlock};
use pyo3::{exceptions::PyValueError, prelude::*};
use serde::Deserialize;
use serde_json::{json, Value};

/// 按源字形索引传递 tight 框和基线，避免丢失连字的多个来源。
#[pyfunction]
fn spacing(py: Python<'_>, op: &str, input: &str, index: usize) -> PyResult<String> {
    py.detach(|| {
        let (g, protected): (PdfPageTextGeometry, std::collections::HashSet<usize>) =
            decode(input)?;
        let chars = &g.chars;
        let out = match (op, chars.as_slice()) {
            ("join", _) => json!(flash::join_tight_text(chars, Some(&g))),
            ("roles", _) => {
                json!(flash::classify_char_script_roles(chars, &g, &protected).map_err(err)?)
            }
            ("needs", [a, b]) => json!(flash::needs_tight_space(a, b, Some(&g))),
            ("ligature", _) => json!(flash::is_ligature_expansion_space(chars, index, Some(&g))),
            ("generated", [a, b, c]) => json!(flash::is_generated_cjk_space(a, b, c, Some(&g))),
            _ => return Err(PyValueError::new_err("Invalid spacing arguments")),
        };
        Ok(out.to_string())
    })
}

#[derive(Deserialize)]
struct EvidenceInput {
    size: Size,
    rotation: i32,
    geometry: PdfPageTextGeometry,
    vectors: PdfPageVectorGeometry,
    labels: Vec<PdfLinkAnnotation>,
    snapshot: bool,
    angles: Vec<f64>,
    tables: Vec<Box4>,
    excluded: Vec<Box4>,
    lines: bool,
}
/// 只交回应当新建的对象，源几何保留调用方引用。
#[pyfunction]
fn text_evidence(py: Python<'_>, payload: &str) -> PyResult<String> {
    py.detach(|| {
        let input: EvidenceInput = decode(payload)?;
        let page = flash::TextPageGeometry {
            size: input.size,
            rotation: input.rotation,
            geometry: input.geometry,
            drawings: &input.vectors.drawing_lines,
            labels: &input.labels,
            vector: None,
            from_snapshot: input.snapshot,
        };
        let e = flash::prepare_text_from_geometry(
            page,
            flash::TextEvidenceOptions {
                supported_angles: &input.angles,
                table_regions: &input.tables,
                excluded_script_regions: &input.excluded,
                include_lines: input.lines,
                ..Default::default()
            },
        )
        .map_err(err)?;
        Ok(json!([e.styles, e.links, e.scripts, e.lines]).to_string())
    })
}

/// 一次调用物化块内的链接、样式与上下标证据。
#[pyfunction]
fn apply_evidence(py: Python<'_>, blocks: &str, evidence: &str, collect: bool) -> PyResult<String> {
    py.detach(|| {
        let mut blocks: Vec<RawBlock> = decode(blocks)?;
        let mut diagnostics = Vec::new();
        flash::apply_text_evidence(
            &mut blocks,
            &decode(evidence)?,
            collect.then_some(&mut diagnostics),
        )
        .map_err(err)?;
        Ok(json!([blocks, diagnostics]).to_string())
    })
}

/// 页面质量判定与整份 PDF 预测共用同一入口。
#[pyfunction]
fn assess(py: Python<'_>, blocks: &str) -> PyResult<String> {
    py.detach(|| {
        Ok(json!(flash::assess_layout_page(&decode::<Vec<RawBlock>>(blocks)?)).to_string())
    })
}

pyo3::create_exception!(
    _native,
    TableRecoveryError,
    pyo3::exceptions::PyRuntimeError
);
/// 分离页面准备、区域结构恢复、原生文字投影与 OCR 投影。
#[pyfunction]
fn table_evidence(py: Python<'_>, op: &str, data: &str) -> PyResult<String> {
    py.detach(|| {
        let result = match op {
            "prepare" => {
                let (size, vectors): (Size, PdfPageVectorGeometry) = decode(data)?;
                let page = flash::PdfTablePage::from_geometry(size, Default::default(), &vectors);
                json!([page.drawing_lines, page.rectangles])
            }
            "recover" | "native" => {
                let (page, bbox, angle): (flash::PdfTablePage, Box4, i32) = decode(data)?;
                if op == "native" {
                    json!(flash::project_native_table_text(&page, bbox, angle))
                } else {
                    json!(flash::recover_table_region(&page, bbox, angle)
                        .map_err(|e| TableRecoveryError::new_err(e.to_string()))?)
                }
            }
            "ocr" => {
                let (value, size): (Value, [i64; 2]) = decode(data)?;
                json!(flash::project_table_text(&value, size))
            }
            _ => return Err(PyValueError::new_err("Unknown evidence operation")),
        };
        Ok(result.to_string())
    })
}

/// 将公开异常和证据函数注册到私有扩展。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add(
        "TableRecoveryError",
        m.py().get_type::<TableRecoveryError>(),
    )?;
    m.add_function(wrap_pyfunction!(spacing, m)?)?;
    m.add_function(wrap_pyfunction!(text_evidence, m)?)?;
    m.add_function(wrap_pyfunction!(apply_evidence, m)?)?;
    m.add_function(wrap_pyfunction!(assess, m)?)?;
    m.add_function(wrap_pyfunction!(table_evidence, m)?)
}
