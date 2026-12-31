//! Python 仅持有协议对象、文件路径和回调，解析和写盘均使用独立 SDK。
use docvortex as dv;
use dv::{
    AssetStore, Diagnostic, DocumentError, DocumentResult, JsonOptions, MiddleJson, ModelJson,
    Source,
};
use pyo3::{
    exceptions::PyValueError,
    prelude::*,
    types::{PyBytes, PyDict},
};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

pyo3::create_exception!(_native, SdkError, PyValueError);

/// 保留错误种类、可编程参数与格式定位，交给 Python 还原为原公开异常。
pub fn err(e: DocumentError) -> PyErr {
    let location = e
        .docx
        .map(|d| (d.page_idx, d.block_index, d.block_type.to_string()));
    SdkError::new_err((
        format!("{:?}", e.kind),
        e.code,
        e.message,
        e.param,
        e.format.map(|f| format!("{f:?}")),
        location,
    ))
}

/// 绑定专用参数的反序列化错误不冒充业务错误。
pub fn decode<T: serde::de::DeserializeOwned>(s: &str) -> PyResult<T> {
    serde_json::from_str(s).map_err(|e| PyValueError::new_err(e.to_string()))
}

type Files = Vec<(String, Vec<u8>)>;
type Written = (PathBuf, Vec<PathBuf>);

/// 保留素材顺序，并在同一次跨语言调用中让同内容的别名共享 bytes。
pub fn files<'py>(py: Python<'py>, assets: &AssetStore) -> PyResult<Bound<'py, PyDict>> {
    let result = PyDict::new(py);
    let mut shared = HashMap::new();
    for (path, data, hash) in assets.entries() {
        let bytes = shared.entry(hash).or_insert_with(|| PyBytes::new(py, data));
        result.set_item(path, &*bytes)?;
    }
    Ok(result)
}

/// 输出带完整模型的语义文档；仅对需要回读的嵌套字段执行 SDK 的 Bundle 规范化。
fn document<'py>(py: Python<'py>, doc: DocumentResult) -> PyResult<Bound<'py, PyDict>> {
    let result = PyDict::new(py);
    result.set_item(
        "middle",
        dv::bundle::serializable_middle(&doc.middle_json).to_string(),
    )?;
    result.set_item(
        "model",
        doc.model_json
            .map(|v| v.to_json(JsonOptions::FULL))
            .transpose()
            .map_err(err)?,
    )?;
    result.set_item("assets", files(py, &doc.assets)?)?;
    result.set_item("diagnostics", diagnostics(&doc.diagnostics))?;
    Ok(result)
}

/// Python 元组保留原有的可选页码，避免序列化诊断时丢弃空值。
pub fn diagnostics(items: &[Diagnostic]) -> Vec<(&str, &str, Option<usize>)> {
    items
        .iter()
        .map(|v| (v.code.as_str(), v.message.as_str(), v.page_index))
        .collect()
}

/// 绑定在加载时显式选择 wheel 内的运行目录，避免依赖当前工作目录。
#[pyfunction]
fn install_runtime(path: PathBuf) -> PyResult<()> {
    dv::set_runtime_dir(path)?;
    Ok(())
}

enum Input {
    Path(PathBuf),
    Bytes(Vec<u8>),
}
impl Input {
    /// 只在工作线程中构造 Source，绝不跨线程传递借用的 PDFium 句柄。
    fn open(self) -> Source<'static> {
        match self {
            Self::Path(p) => p.into(),
            Self::Bytes(b) => b.into(),
        }
    }
}

/// 将路径和内存输入区分开，避免将 bytes 文件内容解释为文件系统路径。
fn source(value: &Bound<'_, PyAny>) -> PyResult<Input> {
    if let Ok(data) = value.cast::<PyBytes>() {
        Ok(Input::Bytes(data.as_bytes().to_vec()))
    } else {
        Ok(Input::Path(value.extract()?))
    }
}

/// 内容判型直接复用内嵌的 Rust Magika 及格式探测逻辑。
#[pyfunction]
#[pyo3(signature=(input, filename=None))]
fn detect(py: Python<'_>, input: &Bound<'_, PyAny>, filename: Option<PathBuf>) -> PyResult<String> {
    let input = source(input)?;
    py.detach(move || match input {
        Input::Path(path) => dv::detection::guess_suffix_by_path(path),
        Input::Bytes(bytes) => dv::detection::guess_suffix_by_bytes(&bytes, filename.as_deref()),
    })
    .map_err(err)
}

#[derive(Deserialize)]
struct Options {
    file_suffix: Option<String>,
    source_context: Option<dv::HtmlSourceContext>,
    page_range: String,
    parse_mode: String,
    pdf_structure: String,
    keep_model_json: bool,
}

/// 解析期间释放 GIL，源数据和选项由 Rust 持有，返回时再建立宿主对象。
#[pyfunction]
fn read_document<'py>(
    py: Python<'py>,
    stage: &str,
    input: &Bound<'_, PyAny>,
    options: &str,
) -> PyResult<Bound<'py, PyDict>> {
    let src = source(input)?;
    let o: Options = decode(options)?;
    let opts = dv::ParseOptions {
        file_suffix: o.file_suffix,
        source_context: o.source_context,
        page_range: o.page_range,
        parse_mode: o.parse_mode,
        pdf_structure: o.pdf_structure,
        keep_model_json: o.keep_model_json,
    };
    let out = PyDict::new(py);
    match stage {
        "metadata" => {
            let data = py
                .detach(move || dv::extract_metadata(src.open(), opts.metadata_options()))
                .map_err(err)?;
            out.set_item(
                "metadata",
                data.metadata.to_dict(JsonOptions::FULL).to_string(),
            )?;
            out.set_item("diagnostics", diagnostics(&data.diagnostics))?;
            out.set_item("suffix", data.source_file_suffix)?;
        }
        "analyze" => {
            let data = py
                .detach(move || dv::analyze(src.open(), opts))
                .map_err(err)?;
            out.set_item(
                "model",
                data.model_json.to_json(JsonOptions::FULL).map_err(err)?,
            )?;
            out.set_item("diagnostics", diagnostics(&data.diagnostics))?;
            out.set_item("elapsed", data.elapsed_seconds)?;
            out.set_item("assets", files(py, &data.assets)?)?;
        }
        "parse" => {
            return document(
                py,
                py.detach(move || dv::parse(src.open(), opts))
                    .map_err(err)?,
            )
        }
        _ => return Err(PyValueError::new_err("unknown SDK stage")),
    }
    Ok(out)
}

/// 将 Python 可编辑的原始模型交给同一个后处理器，无需重新读取文档。
#[pyfunction]
fn postprocess<'py>(
    py: Python<'py>,
    model: &str,
    assets: Files,
    notes: &str,
    keep: bool,
) -> PyResult<Bound<'py, PyDict>> {
    let diagnostics = decode(notes)?;
    let doc = py
        .detach(move || {
            let analysis = dv::AnalysisResult {
                model_json: ModelJson::from_json(model)?,
                assets: AssetStore::from_files(assets)?,
                diagnostics,
                elapsed_seconds: 0.,
            };
            dv::postprocess_document(
                analysis,
                dv::PostprocessOptions {
                    assets: None,
                    keep_model_json: keep,
                },
            )
        })
        .map_err(err)?;
    document(py, doc)
}

/// 保留只做语义转换的低层入口，不在此阶段物化图片。
#[pyfunction]
fn to_middle(py: Python<'_>, model: &str) -> PyResult<String> {
    py.detach(|| {
        let middle = dv::postprocess::model_json_to_middle_json(&ModelJson::from_json(model)?)?;
        Ok(dv::bundle::serializable_middle(&middle).to_string())
    })
    .map_err(err)
}

/// 读取并校验包含共享素材的 2.1 或原有 2.0 结果包。
#[pyfunction]
fn load_bundle<'py>(py: Python<'py>, path: PathBuf) -> PyResult<Bound<'py, PyDict>> {
    document(py, py.detach(|| dv::load_bundle(path)).map_err(err)?)
}

/// 结果包写入由 SDK 统一预检，调用方可显式选择旧版清单。
#[pyfunction]
#[pyo3(signature=(path,overwrite,legacy,middle,assets,notes,model))]
#[allow(clippy::too_many_arguments)] // 保持私有扩展的调用次序与各独立的二进制参数。
fn save_bundle(
    py: Python<'_>,
    path: PathBuf,
    overwrite: bool,
    legacy: bool,
    middle: &str,
    assets: Files,
    notes: &str,
    model: Option<&str>,
) -> PyResult<Written> {
    let diagnostics = decode(notes)?;
    let out = py
        .detach(move || {
            let doc = DocumentResult {
                middle_json: MiddleJson::from_json(middle)?,
                assets: AssetStore::from_files(assets)?,
                diagnostics,
                model_json: model.map(ModelJson::from_json).transpose()?,
            };
            if legacy {
                dv::bundle::save_bundle_v2_0(&doc, path, overwrite)
            } else {
                dv::save_bundle(&doc, path, overwrite)
            }
        })
        .map_err(err)?;
    Ok((out.path, out.asset_paths))
}

/// 原子写入正文和旁文件，避免在宿主层重复实现冲突和回滚策略。
#[pyfunction]
fn write_artifact(
    py: Python<'_>,
    path: PathBuf,
    overwrite: bool,
    data: &[u8],
    assets: Files,
) -> PyResult<Written> {
    let out = py
        .detach(move || {
            dv::files::write_artifact(&path, data, &AssetStore::from_files(assets)?, overwrite)
        })
        .map_err(err)?;
    Ok((out.path, out.asset_paths))
}

/// 注册与 Python 类型适配层一一配套的 SDK 接口。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("SdkError", m.py().get_type::<SdkError>())?;
    m.add("VERSION", dv::VERSION)?;
    m.add_function(wrap_pyfunction!(install_runtime, m)?)?;
    m.add_function(wrap_pyfunction!(detect, m)?)?;
    m.add_function(wrap_pyfunction!(read_document, m)?)?;
    m.add_function(wrap_pyfunction!(postprocess, m)?)?;
    m.add_function(wrap_pyfunction!(to_middle, m)?)?;
    m.add_function(wrap_pyfunction!(save_bundle, m)?)?;
    m.add_function(wrap_pyfunction!(load_bundle, m)?)?;
    m.add_function(wrap_pyfunction!(write_artifact, m)?)?;
    m.add_function(wrap_pyfunction!(embed_images, m)?)?;
    m.add_function(wrap_pyfunction!(materialize, m)?)?;
    Ok(())
}

/// 只用已传入的图片生成可移植的 HTML。
#[pyfunction]
fn embed_images(py: Python<'_>, html: &str, assets: Files) -> PyResult<String> {
    py.detach(move || dv::embed_html_images(html, &AssetStore::from_files(assets)?))
        .map_err(err)
}

/// 转发按页图片和路径回调，Python 异常优先于临时生成的 SDK 诊断。
#[pyfunction]
#[pyo3(signature=(middle,assets,check,image=None,asset=None))]
fn materialize<'py>(
    py: Python<'py>,
    middle: &str,
    assets: Files,
    check: bool,
    image: Option<Py<PyAny>>,
    asset: Option<Py<PyAny>>,
) -> PyResult<Option<(String, Bound<'py, PyDict>)>> {
    use dv::assets::{AssetResolver, ImageResolver, MaterializeOptions};
    let middle = MiddleJson::from_json(middle).map_err(err)?;
    let assets = AssetStore::from_files(assets).map_err(err)?;
    if check {
        dv::assets::validate_materialized_assets(&middle, &assets).map_err(err)?;
        return Ok(None);
    }
    let failure = std::cell::RefCell::new(None);
    let failed = |e: PyErr| {
        let message = e.to_string();
        failure.borrow_mut().get_or_insert(e);
        DocumentError::new("python_callback", message, None)
    };
    let mut resolve_image = |block: &dv::schema::Block, page: usize| {
        image
            .as_ref()
            .expect("image resolver")
            .bind(py)
            .call1((block.to_dict(JsonOptions::FULL).to_string(), page))
            .and_then(|v| v.extract())
            .map_err(failed)
    };
    let mut resolve = |path: &str| {
        asset
            .as_ref()
            .expect("asset resolver")
            .bind(py)
            .call1((path,))
            .and_then(|v| v.extract())
            .map_err(failed)
    };
    let result = dv::assets::materialize_owned_images(
        middle,
        assets,
        MaterializeOptions {
            image_resolver: image
                .as_ref()
                .map(|_| &mut resolve_image as &mut ImageResolver<'_>),
            asset_resolver: asset
                .as_ref()
                .map(|_| &mut resolve as &mut AssetResolver<'_>),
        },
    );
    if let Some(e) = failure.into_inner() {
        return Err(e);
    }
    let (middle, assets) = result.map_err(err)?;
    Ok(Some((
        dv::bundle::serializable_middle(&middle).to_string(),
        files(py, &assets)?,
    )))
}
