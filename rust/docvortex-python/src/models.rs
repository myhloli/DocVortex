//! 原生分析器、页面布局与可视化接口。
use crate::sdk::{decode, err};
use docvortex::{
    self as dv,
    analyzers::native::*,
    pdf::{
        self,
        images::{PageImageData, RenderedPage},
    },
    schema::RawBlock,
};
use pyo3::prelude::*;
use serde_json::{json, Value};
type Pages = Vec<Vec<RawBlock>>;

/// 模型调用直接传入二进制流，不附加上层的自动判型和元数据补全。
#[pyfunction]
fn predict(py: Python<'_>, fmt: &str, data: &[u8], context: &str) -> PyResult<String> {
    let context: Option<dv::HtmlSourceContext> = decode(context)?;
    py.detach(move || -> dv::Result<_> {
        let mut ofd = OfdModel::default();
        let pages = match fmt {
            "csv" | "tsv" => dv::formats::csv::convert_csv(data, fmt == "tsv")?,
            "html" => HtmlModel.predict(data, context.as_ref())?,
            "epub" => EpubModel.predict(data)?,
            "ofd" => ofd.predict(data)?,
            "doc" => DocModel.predict(data)?,
            "docx" => DocxModel.predict(data)?,
            "ppt" => PptModel.predict(data)?,
            "pptx" => PptxModel.predict(data)?,
            "xls" => XlsModel.predict(data)?,
            "xlsx" => XlsxModel.predict(data)?,
            "odt" => OdtModel.predict(data)?,
            "ods" => OdsModel.predict(data)?,
            "odp" => OdpModel.predict(data)?,
            "rtf" => RtfModel.predict(data)?,
            _ => return Err(dv::schema::invalid("Unknown native model")),
        };
        Ok(json!([pages, ofd.diagnostics]).to_string())
    })
    .map_err(err)
}

/// 原始 PDF 的展示几何与诊断保持同一次读取的原页号。
#[pyfunction]
fn layout_extract(
    count: usize,
    read: &Bound<'_, PyAny>,
    indices: Option<Vec<usize>>,
) -> PyResult<String> {
    let layout = dv::layout::geometry_from_sizes(count, indices.as_deref(), |index| {
        read.call1((index,))
            .and_then(|v| v.extract())
            .map_err(|e| e.to_string())
    });
    Ok(json!(layout).to_string())
}

/// 扩展字段只在 SDK 验证成功后写回。
#[pyfunction]
fn layout_edit(op: &str, data: &str, other: &str, indices: Option<Vec<usize>>) -> PyResult<String> {
    let ids = indices.as_deref();
    let out = match op {
        "read" => json!(dv::layout::read_layout_geometry(
            &dv::MiddleJson::from_json(data).map_err(err)?
        )
        .map_err(err)?),
        "merge" => json!(
            dv::layout::merge_layout_extensions(&decode(data)?, &decode(other)?, ids)
                .map_err(err)?
        ),
        "remap" => dv::layout::remap_layout_geometry(&decode(data)?, ids).map_err(err)?,
        "rotate" => {
            let mut extension: Value = decode(data)?;
            dv::layout::attach_layout_image_rotations(
                &mut extension,
                &decode::<Pages>(other)?,
                ids,
            )
            .map_err(err)?;
            extension
        }
        _ => {
            return Err(pyo3::exceptions::PyValueError::new_err(
                "Unknown layout operation",
            ))
        }
    };
    Ok(out.to_string())
}

/// 在独立数据中提取标注框，避免改写语义页。
#[pyfunction]
fn layout_regions(pages: &str) -> PyResult<String> {
    let pages: Vec<dv::PageInfo> = decode(pages)?;
    Ok(json!(dv::visualization::collect_layout_regions(&pages).map_err(err)?).to_string())
}

/// 以原生内容流叠加布局标注，输出独立 PDF。
#[pyfunction]
fn layout_pdf(
    py: Python<'_>,
    data: &[u8],
    pages: &str,
    indices: Option<Vec<usize>>,
) -> PyResult<Vec<u8>> {
    let pages: Vec<dv::PageInfo> = decode(pages)?;
    py.detach(|| dv::visualization::render_layout_pdf(data, &pages, indices.as_deref()))
        .map_err(err)
}

/// 在 Rust 选出需要裁剪的块后，逐页借助回调读取像素，避免整窗口的 RGB 副本。
#[pyfunction]
fn visuals(py: Python<'_>, model: &str, load: &Bound<'_, PyAny>, start: usize) -> PyResult<String> {
    let mut model: Pages = decode(model)?;
    for (offset, page) in model.iter_mut().enumerate() {
        let specs = pdf::visuals::prepare_page_visual_blocks(page);
        if specs.is_empty() {
            continue;
        }
        let data: Option<(usize, usize, Vec<u8>)> = load.call1((offset,))?.extract()?;
        let image = RenderedPage {
            scale: 1.0,
            data: match data {
                Some((w, h, bytes)) => {
                    PageImageData::Pixels(dv::image::ImageArray::new(w, h, 3, bytes).map_err(err)?)
                }
                None => PageImageData::Base64(String::new()),
            },
        };
        let index = start
            .checked_add(offset)
            .ok_or_else(|| pyo3::exceptions::PyOverflowError::new_err("Page index out of range"))?;
        py.detach(|| pdf::visuals::attach_prepared_visual_page(page, &specs, &image, index))
            .map_err(err)?;
    }
    Ok(json!(model).to_string())
}

/// 注册分析模型与布局相关的公共入口。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    macro_rules! add {($($name:ident),*)=>{$(m.add_function(wrap_pyfunction!($name,m)?)?;)*}}
    add!(
        predict,
        layout_extract,
        layout_edit,
        layout_regions,
        layout_pdf,
        visuals
    );
    Ok(())
}
