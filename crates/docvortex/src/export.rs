//! 统一导出入口，先解析全部资源，再事务式写出正文和旁文件。
use super::{
    AssetStore, Diagnostic, DocumentResult, ExportResult, MiddleJson, ParseOptions, RenderFormat,
    RenderOptions, Result, Source, assets, files, parse, render,
};
use std::path::Path;
mod sidecars;
use sidecars::References;
use std::sync::OnceLock;
#[derive(Debug, Clone)]
pub struct RenderArtifact {
    pub content: Vec<u8>,
    pub output_format: RenderFormat,
    pub mime_type: &'static str,
    pub assets: AssetStore,
    pub diagnostics: Vec<Diagnostic>,
}
impl RenderArtifact {
    /// 一次性写出正文和关联文件。未允许覆盖时保留已存在的文件。
    pub fn write(&self, path: impl AsRef<Path>, overwrite: bool) -> Result<ExportResult> {
        files::write_artifact(path.as_ref(), &self.content, &self.assets, overwrite)
    }
}
impl DocumentResult {
    /// 直接从已解析结果派生新格式，不依赖源路径或分析模型。
    pub fn render(
        &self,
        output_format: RenderFormat,
        options: Option<&RenderOptions<'_>>,
    ) -> Result<RenderArtifact> {
        render_artifact(
            &self.middle_json,
            output_format,
            Some(&self.assets),
            options,
        )
    }
    /// 以默认格式选项导出，不覆盖现有文件。
    pub fn export(
        &self,
        path: impl AsRef<Path>,
        output_format: RenderFormat,
    ) -> Result<ExportResult> {
        self.export_with_options(path, output_format, None, false)
    }
    /// 带独立渲染参数和覆盖策略的文件导出。
    pub fn export_with_options(
        &self,
        path: impl AsRef<Path>,
        output_format: RenderFormat,
        options: Option<&RenderOptions<'_>>,
        overwrite: bool,
    ) -> Result<ExportResult> {
        self.render(output_format, options)?.write(path, overwrite)
    }
}
/// 一批导出共用的语义文档和素材快照。外部修改原文档不影响已准备的结果。
pub struct PreparedExport {
    middle: MiddleJson,
    assets: AssetStore,
    references: OnceLock<Result<References>>,
    images: render::WebpCache,
    reserved_names: Vec<String>,
}

impl PreparedExport {
    /// 将内嵌图片物化一次，模型专用的图片不参与正文导出。
    fn new(middle: MiddleJson, assets: AssetStore, compact: bool) -> Result<Self> {
        let (mut middle, mut assets) =
            assets::materialize_owned_images(middle, assets, Default::default())?;
        let mut reserved_names = vec![];
        if compact {
            // 只保留可能与转码结果重名的旁文件名称，避免为了避让未引用素材而持有其原始字节。
            if assets
                .paths()
                .any(|p| p.to_ascii_lowercase().ends_with(".webp"))
            {
                reserved_names = assets
                    .paths()
                    .filter(|path| {
                        path.rsplit_once('.').is_some_and(|(_, ext)| {
                            ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("png")
                        })
                    })
                    .map(str::to_owned)
                    .collect();
            }
            assets = sidecars::compact(&mut middle, &assets)?;
        }
        Ok(Self {
            middle,
            assets,
            references: OnceLock::new(),
            images: Default::default(),
            reserved_names,
        })
    }

    /// 在共享快照上渲染，只有需要转换 WebP 的 LaTeX 文档需要单独改写路径。
    pub fn render(
        &self,
        target: RenderFormat,
        options: Option<&RenderOptions<'_>>,
    ) -> Result<RenderArtifact> {
        if target == RenderFormat::Latex
            && self
                .assets
                .paths()
                .any(|path| path.to_ascii_lowercase().ends_with(".webp"))
        {
            let mut copy = self.middle.clone();
            let resolved = render::latex::prepare_images_with_cache(
                &mut copy,
                self.assets.clone(),
                Some(&self.images),
                &self.reserved_names,
            )?;
            render_resolved(&copy, &resolved, target, options, &OnceLock::new(), None)
        } else {
            render_resolved(
                &self.middle,
                &self.assets,
                target,
                options,
                &self.references,
                Some(&self.images),
            )
        }
    }
}

impl DocumentResult {
    /// 对同一文档使用多组渲染参数时，共享图片物化和语义文档副本。
    pub fn prepare_export(&self) -> Result<PreparedExport> {
        PreparedExport::new(self.middle_json.clone(), self.assets.clone(), true)
    }

    /// 转移正文和图片的所有权，提前释放仅用于再分析的模型，避免复制整份语义文档。
    pub fn into_prepared_export(self) -> Result<PreparedExport> {
        drop(self.model_json);
        PreparedExport::new(self.middle_json, self.assets, true)
    }

    /// 保留分析结果，同时在指定目录中一次性写出多份正文及素材。
    pub fn export_many(
        &self,
        directory: impl AsRef<Path>,
        formats: &[RenderFormat],
        overwrite: bool,
    ) -> Result<Vec<ExportResult>> {
        self.prepare_export()?
            .export_many(directory, formats, overwrite)
    }
}

impl PreparedExport {
    /// 按调用顺序生成一组默认格式，在同一个目录中一次性提交全部正文及所需素材。
    pub fn export_many(
        &self,
        directory: impl AsRef<Path>,
        formats: &[RenderFormat],
        overwrite: bool,
    ) -> Result<Vec<ExportResult>> {
        use crate::schema::invalid;
        use indexmap::IndexMap;
        let root = std::path::absolute(directory)?;
        let mut names = IndexMap::new();
        for &format in formats {
            let name = match format {
                RenderFormat::Markdown => "document.md",
                RenderFormat::Html => "document.html",
                RenderFormat::StructuredContent => "document.json",
                RenderFormat::Latex => "document.tex",
                RenderFormat::Pdf => "document.pdf",
                RenderFormat::Docx => "document.docx",
                RenderFormat::Epub => "document.epub",
            };
            if names.insert(name, format).is_some() {
                return Err(invalid(format!("Duplicate export format: {format}")));
            }
        }
        if names.is_empty() {
            return Err(invalid("At least one export format is required"));
        }
        let outputs = names
            .into_iter()
            .map(|(name, format)| Ok((name, self.render(format, None)?)))
            .collect::<Result<Vec<_>>>()?;
        let mut files: IndexMap<String, &[u8]> = outputs
            .iter()
            .map(|(name, output)| (name.to_string(), output.content.as_slice()))
            .collect();
        let mut results = Vec::with_capacity(outputs.len());
        for (name, output) in &outputs {
            let mut paths = Vec::new();
            for (path, data) in output.assets.iter() {
                if let Some(other) = files.get(path) {
                    if outputs.iter().any(|(name, _)| *name == path) || *other != data {
                        return Err(invalid(format!("Conflicting export path: {path}")));
                    }
                } else {
                    files.insert(path.to_owned(), data);
                }
                paths.push(root.join(path));
            }
            results.push(ExportResult {
                path: root.join(name),
                asset_paths: paths,
            });
        }
        files::commit_export_files(&root, &files, overwrite)?;
        Ok(results)
    }
}

/// 单次导出与批量导出复用同一套格式分派和解析器。
pub fn render_artifact(
    middle: &MiddleJson,
    target: RenderFormat,
    assets: Option<&AssetStore>,
    options: Option<&RenderOptions<'_>>,
) -> Result<RenderArtifact> {
    let mut prepared = PreparedExport::new(
        middle.clone(),
        assets.cloned().unwrap_or_default(),
        !target.packaged()
            && !matches!(options, Some(RenderOptions::Markdown(opts)) if opts.image_renderer.is_some()),
    )?;
    if target == RenderFormat::Latex {
        prepared.assets = render::latex::prepare_images_with_cache(
            &mut prepared.middle,
            prepared.assets,
            None,
            &prepared.reserved_names,
        )?;
    }
    render_resolved(
        &prepared.middle,
        &prepared.assets,
        target,
        options,
        &prepared.references,
        None,
    )
}

/// 使用已准备的只读资源渲染，打包格式优先保留调用方提供的解析回调。
fn render_resolved(
    middle: &MiddleJson,
    resolved: &AssetStore,
    target: RenderFormat,
    options: Option<&RenderOptions<'_>>,
    references: &OnceLock<Result<References>>,
    images: Option<&render::WebpCache>,
) -> Result<RenderArtifact> {
    let with_resolver;
    let resolver = |path: &str| resolved.require(path).map(<[u8]>::to_vec);
    let options = if target.packaged() {
        with_resolver = match options.cloned().unwrap_or_else(|| target.default_options()) {
            RenderOptions::Docx(mut opts) => {
                opts.asset_resolver.get_or_insert(&resolver);
                RenderOptions::Docx(opts)
            }
            RenderOptions::Epub(mut opts) => {
                opts.asset_resolver.get_or_insert(&resolver);
                RenderOptions::Epub(opts)
            }
            RenderOptions::Pdf(mut opts) => {
                opts.asset_resolver.get_or_insert(&resolver);
                RenderOptions::Pdf(opts)
            }
            other => other,
        };
        Some(&with_resolver)
    } else {
        options
    };
    let (output, diagnostics) = render::render_with_diagnostics(middle, target, options, images)?;
    let content = output.into_bytes()?;
    let sidecars = if target.packaged() || resolved.is_empty() {
        AssetStore::new()
    } else {
        references
            .get_or_init(|| References::new(resolved))
            .as_ref()
            .map_err(Clone::clone)?
            .select(resolved, &content)
    };
    Ok(RenderArtifact {
        content,
        output_format: target,
        mime_type: target.mime_type(),
        assets: sidecars,
        diagnostics,
    })
}
#[derive(Clone, Default)]
pub struct ConvertOptions<'a> {
    pub parse: ParseOptions,
    pub output_format: RenderFormat,
    pub options: Option<RenderOptions<'a>>,
    pub overwrite: bool,
}
/// 一步转换。解析错误和写出冲突与分步使用 SDK 的行为一致。
pub fn convert<'a>(
    source: impl Into<Source<'a>>,
    path: impl AsRef<Path>,
    options: ConvertOptions<'_>,
) -> Result<ExportResult> {
    let result = parse(source, options.parse)?;
    result.export_with_options(
        path,
        options.output_format,
        options.options.as_ref(),
        options.overwrite,
    )
}
