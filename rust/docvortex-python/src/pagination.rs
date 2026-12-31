//! 分页计划的元数据走 JSON，原始图片和派生 PDF 单独传输。
use crate::sdk::{decode, err};
use docvortex::{self as dv, image_pagination as image, pdf_pagination as pdf};
use pyo3::prelude::*;
use serde_json::json;
type Prepared = (Vec<u8>, String, Option<Vec<u8>>);

/// 普通图、重放计划、PDF 原图和长页共用同一返回边界。
#[pyfunction]
fn paginate(py: Python<'_>, op: &str, data: &[u8], options: &str) -> PyResult<Option<Prepared>> {
    py.detach(||{
        let result=match op{
            "prepare"|"replay"=>{
                let out=if op=="prepare"{
                    image::prepare_image_pdf(data,decode(options)?)
                }else{
                    image::replay_image_pdf(data,&image::ImagePaginationPlan::from_json(options).map_err(err)?)
                }.map_err(err)?;
                (out.pdf_bytes,out.plan.to_json().map_err(err)?,None)
            },
            "single"=>{
                let out=image::prepare_single_image_pdf(data,decode(options)?).map_err(err)?;
                let metadata=json!({"status":out.status,"source_pdf_sha256":out.source_pdf_sha256,
                    "plan":out.plan.map(|p|p.to_dict()).transpose().map_err(err)?,
                    "source_image_sha256":out.source_image_sha256,"source_matrix":out.source_matrix,"reason":out.reason});
                (out.pdf_bytes,metadata.to_string(),out.source_image_bytes)
            },
            "preflight"|"long"=>{
                let opts=decode(options)?;
                let out=if op=="preflight"{
                    let Some(out)=pdf::preflight_long_page_pdf(data,opts).map_err(err)? else{return Ok(None)};
                    out
                }else{pdf::prepare_long_page_pdf(data,opts).map_err(err)?};
                let mut metadata=json!(out);
                if let Some(plan)=&out.plan{metadata["plan"]=plan.to_dict().map_err(err)?;}
                (out.pdf_bytes,metadata.to_string(),out.source_image_bytes)
            },
            _=>return Err(err(dv::schema::invalid("Unknown pagination operation")))
        };
        Ok(Some(result))
    })
}

type Raster = (usize, usize, Vec<u8>);
/// 返回完整单图的原生像素，不在 Python 端重新解码 PDF。
#[pyfunction]
fn single_rgb(
    py: Python<'_>,
    data: &[u8],
    width: usize,
    pixels: usize,
) -> PyResult<Option<Raster>> {
    py.detach(|| image::read_single_image_rgb(data, width, pixels))
        .map(|v| v.map(|rgb| (rgb.width(), rgb.height(), rgb.into_pixels())))
        .map_err(err)
}

/// 注册分页和单图提取入口。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(paginate, m)?)?;
    m.add_function(wrap_pyfunction!(single_rgb, m)?)
}
