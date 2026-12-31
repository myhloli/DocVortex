//! 渲染选项在绑定边界转换一次，图片回调只在 SDK 实际请求时获取 GIL。
use crate::sdk::{decode, diagnostics, err, files};
use docvortex::{self as dv, render::*, AssetStore, DocumentError, MiddleJson};
use pyo3::{
    exceptions::PyValueError,
    prelude::*,
    types::{PyBytes, PyDict},
};
use std::cell::RefCell;

#[derive(serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Options {
    latex_delimiters: Option<LatexDelimitersConfig>,
    mode: RenderMode,
    asset_base_url: String,
    standalone: Option<bool>,
    document_title: Option<String>,
    include_source_map: bool,
    asset_base_path: String,
    title: Option<String>,
    authors: Vec<String>,
    language: Option<String>,
    identifier: Option<String>,
    modified_at: Option<String>,
    layout: PdfLayout,
}

impl Options {
    /// 将已由 Python 检验类型的选项转交同名的 SDK 类型。
    fn bind<'a>(
        self,
        fmt: RenderFormat,
        asset_resolver: Option<&'a AssetResolver<'a>>,
        image_renderer: Option<&'a ImageRenderer<'a>>,
    ) -> PyResult<RenderOptions<'a>> {
        let latex_delimiters = self.latex_delimiters.unwrap_or_default();
        Ok(match fmt {
            RenderFormat::Markdown => RenderOptions::Markdown(MarkdownRenderOptions {
                latex_delimiters,
                mode: self.mode,
                asset_base_url: self.asset_base_url,
                image_renderer,
            }),
            RenderFormat::Html => RenderOptions::Html(HtmlRenderOptions {
                mode: self.mode,
                asset_base_url: self.asset_base_url,
                standalone: self.standalone.unwrap_or(true),
                document_title: self.document_title,
                include_source_map: self.include_source_map,
            }),
            RenderFormat::Latex => RenderOptions::Latex(LatexRenderOptions {
                asset_base_path: self.asset_base_path,
                document_title: self.document_title,
            }),
            RenderFormat::StructuredContent => {
                RenderOptions::StructuredContent(StructuredContentRenderOptions {
                    latex_delimiters,
                    asset_base_url: self.asset_base_url,
                })
            }
            RenderFormat::Docx => RenderOptions::Docx(DocxRenderOptions { asset_resolver }),
            RenderFormat::Pdf => RenderOptions::Pdf(PdfRenderOptions {
                asset_resolver,
                layout: self.layout,
                document_title: self.document_title,
            }),
            RenderFormat::Epub => RenderOptions::Epub(EpubRenderOptions {
                title: self.title,
                authors: self.authors,
                language: self.language.unwrap_or_else(|| "und".into()),
                identifier: self.identifier,
                modified_at: self
                    .modified_at
                    .map(|s| {
                        s.parse()
                            .map_err(|_| PyValueError::new_err("invalid modified_at"))
                    })
                    .transpose()?,
                asset_resolver,
            }),
        })
    }
}

/// 在回调失败时恢复原始 Python 异常，防止通用 SDK 错误吞掉调用方堆栈。
#[pyfunction]
#[pyo3(signature=(middle,format,params,assets,kind,callback))]
fn render_document<'py>(
    py: Python<'py>,
    middle: &str,
    format: &str,
    params: &str,
    assets: Vec<(String, Vec<u8>)>,
    kind: &str,
    callback: Option<Py<PyAny>>,
) -> PyResult<Bound<'py, PyDict>> {
    let fmt: RenderFormat = format.parse().map_err(err)?;
    let options: Options = decode(params)?;
    let (data, extras, notes) = py.detach(move || -> PyResult<_> {
        let failure = RefCell::new(None);
        let failed = |e: PyErr| {
            let message = e.to_string();
            failure.borrow_mut().get_or_insert(e);
            DocumentError::new("python_callback", message, None)
        };
        let resolve = |path: &str| {
            Python::attach(|py| {
                callback
                    .as_ref()
                    .expect("registered resolver")
                    .bind(py)
                    .call1((path,))?
                    .extract::<Vec<u8>>()
            })
            .map_err(failed)
        };
        let image = |block: &dv::schema::Block| {
            Python::attach(|py| {
                callback
                    .as_ref()
                    .expect("registered renderer")
                    .bind(py)
                    .call1((block.to_dict(dv::JsonOptions::FULL).to_string(),))?
                    .extract::<String>()
            })
            .map_err(failed)
        };
        let opts = options.bind(
            fmt,
            callback.as_ref().map(|_| &resolve as &AssetResolver<'_>),
            callback.as_ref().map(|_| &image as &ImageRenderer<'_>),
        )?;
        let result = (|| -> dv::Result<_> {
            if let ("block", RenderOptions::Markdown(md)) = (kind, &opts) {
                let block = serde_json::from_str(middle)?;
                let text = markdown::render_single_block(&block, md)?;
                return Ok((text.into_bytes(), AssetStore::new(), vec![]));
            }
            let middle = MiddleJson::from_json(middle)?;
            if kind == "raw" {
                return Ok((
                    dv::render::render(&middle, fmt, Some(&opts))?.into_bytes()?,
                    AssetStore::new(),
                    vec![],
                ));
            }
            let art = dv::render_artifact(
                &middle,
                fmt,
                Some(&AssetStore::from_files(assets)?),
                Some(&opts),
            )?;
            Ok((art.content, art.assets, art.diagnostics))
        })();
        if let Some(e) = failure.into_inner() {
            return Err(e);
        }
        result.map_err(err)
    })?;
    let out = PyDict::new(py);
    out.set_item("content", PyBytes::new(py, &data))?;
    out.set_item("mime", fmt.mime_type())?;
    out.set_item("assets", files(py, &extras)?)?;
    out.set_item("diagnostics", diagnostics(&notes))?;
    Ok(out)
}

/// 单独渲染图片链接时仍使用通用转义和标题处理。
#[pyfunction]
fn markdown_image(source: &str, alt: &str) -> String {
    markdown::build_markdown_image(source, alt)
}

/// 将公共渲染接口注册进同一扩展。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(render_document, m)?)?;
    m.add_function(wrap_pyfunction!(markdown_image, m)?)?;
    Ok(())
}
