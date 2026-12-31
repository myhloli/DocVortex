//! 本地文件转换和可复用结果包命令。标准输出只写结果，诊断与日志单独走标准错误。
#![forbid(unsafe_code)]
use clap::{
    Args, Parser, Subcommand,
    builder::{OsStringValueParser, TypedValueParser},
};
use docvortex::{
    DocumentResult, ParseOptions, RenderFormat, RenderMode, RenderOptions, Result, bundle,
    load_bundle, parse,
    render::{HtmlRenderOptions, MarkdownRenderOptions, PdfLayout, PdfRenderOptions},
    schema::invalid,
};
use log::LevelFilter;
use std::{ffi::OsString, path::PathBuf};

// CLI 保持原有六个日志等级。critical 仅保留命令自身必须报告的失败。
const LEVELS: [(&str, LevelFilter); 6] = [
    ("trace", LevelFilter::Trace),
    ("debug", LevelFilter::Debug),
    ("info", LevelFilter::Info),
    ("warning", LevelFilter::Warn),
    ("error", LevelFilter::Error),
    ("critical", LevelFilter::Off),
];

/// 未设置和显式留空的日志环境变量都使用默认等级，命令行选项始终优先。
fn log_level_env() -> Option<&'static str> {
    const NAME: &str = "DOCVORTEX_LOG_LEVEL";
    (!std::env::var_os(NAME).is_some_and(|s| s.is_empty())).then_some(NAME)
}

/// 空输出路径与原入口的 Path("") 一样指向当前目录，由文件预检报告目录冲突。
fn output_parser() -> impl TypedValueParser<Value = PathBuf> {
    OsStringValueParser::new().map(|v| {
        if v.is_empty() {
            PathBuf::from(".")
        } else {
            v.into()
        }
    })
}

#[derive(Parser)]
#[command(
    name = "docvortex-rs",
    version,
    args_override_self = true,
    about = "DocVortex document parsing and conversion. For PDF OCR, use MinerU."
)]
struct Cli {
    #[arg(
        long,
        default_value = "info",
        env = log_level_env(),
        help = format!("Log level for stderr ({}). Place before the command.", LEVELS.map(|v| v.0).join(", "))
    )]
    log_level: String,
    #[command(subcommand)]
    cmd: Command,
}
struct Stderr;
impl log::Log for Stderr {
    /// 将第三方库的常规追踪保留给显式调试模式。
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= log::max_level()
            && (m.target().starts_with("docvortex")
                || log::max_level() >= LevelFilter::Debug
                || m.level() <= log::Level::Warn)
    }
    /// 输出带等级的单条日志，不影响标准输出的文件路径。
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!("{} {}", r.level(), r.args())
        }
    }
    /// 标准错误逐条写出，无内部缓存。
    fn flush(&self) {}
}
#[derive(Subcommand)]
enum Command {
    #[command(about = "Classify a PDF as txt or ocr without running inference")]
    Classify { source: PathBuf },
    #[command(about = "Parse the source and export one format")]
    Convert {
        #[command(flatten)]
        input: Input,
        #[command(flatten)]
        output: Output,
    },
    #[command(about = "Save a self-contained analysis bundle")]
    Bundle {
        #[command(flatten)]
        input: Input,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        overwrite: bool,
        #[arg(long, help = "Omit the optional raw model")]
        without_model: bool,
        #[arg(
            long,
            help = "Write Bundle 2.0 with a separate file for every asset path"
        )]
        legacy_bundle: bool,
    },
    #[command(about = "Export an existing bundle without the original file")]
    Export {
        bundle: PathBuf,
        #[command(flatten)]
        output: Output,
    },
}
// 原 CLI 将 PDF 列在结构化输出之前，帮助和错误消息保持相同顺序。
const FORMATS: &[&str] = &[
    "markdown",
    "html",
    "latex",
    "docx",
    "epub",
    "pdf",
    "structured_content",
];
const PARSE_MODES: &[&str] = &["auto", "txt", "ocr"];
const STRUCTURES: &[&str] = &["auto", "off"];
const LAYOUTS: &[&str] = &["auto", "original", "reflow"];

#[derive(Args)]
struct Input {
    source: PathBuf,
    #[arg(
        long = "pages",
        allow_hyphen_values = true,
        default_value = "",
        help = "PDF page selection, for example 1-5, r1, all"
    )]
    page_range: String,
    #[arg(
        long,
        default_value = "auto",
        help = format!("Native PDF text extraction mode ({}). OCR requires MinerU.", PARSE_MODES.join(", "))
    )]
    parse_mode: String,
    #[arg(
        long,
        default_value = "auto",
        help = format!("Use authored PDF structure when available ({})", STRUCTURES.join(", "))
    )]
    pdf_structure: String,
}
impl Input {
    /// 转换与保存包使用同一组来源解析选项。
    fn options(&self, keep_model_json: bool) -> ParseOptions {
        ParseOptions {
            page_range: self.page_range.clone(),
            parse_mode: self.parse_mode.clone(),
            pdf_structure: self.pdf_structure.clone(),
            keep_model_json,
            ..Default::default()
        }
    }
}
#[derive(Args)]
struct Output {
    #[arg(short, long, allow_hyphen_values = true, value_parser = output_parser())]
    output: PathBuf,
    #[arg(long, default_value = "markdown", help = format!("Output format ({})", FORMATS.join(", ")))]
    format: String,
    #[arg(long, value_delimiter = ',', conflicts_with_all = ["format", "full", "fragment", "source_map", "pdf_layout"],
          help = "Export comma-separated formats with default options into the output directory")]
    formats: Vec<String>,
    #[arg(long, default_value = "auto", help = format!("PDF layout ({})", LAYOUTS.join(", ")))]
    pdf_layout: String,
    #[arg(long)]
    overwrite: bool,
    #[arg(long, help = "Preserve physical pages in Markdown and HTML")]
    full: bool,
    #[arg(long, help = "Include physical source references in HTML")]
    source_map: bool,
    #[arg(long, help = "Only emit the HTML article")]
    fragment: bool,
}
impl Output {
    /// 先验证输出参数，再按需解析一次原件或读取一个结果包。
    fn write(self, load: impl FnOnce() -> Result<DocumentResult>) -> Result<String> {
        if self.formats.is_empty() {
            let (format, options) = self.resolve()?;
            let result = load()?
                .into_prepared_export()?
                .render(format, options.as_ref())?
                .write(self.output, self.overwrite)?;
            return Ok(result.path.display().to_string());
        }
        let formats = self
            .formats
            .iter()
            .map(|s| s.parse())
            .collect::<Result<Vec<RenderFormat>>>()?;
        let results =
            load()?
                .into_prepared_export()?
                .export_many(self.output, &formats, self.overwrite)?;
        Ok(results
            .iter()
            .map(|r| r.path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n"))
    }

    /// 在读取源内容前检查格式选项，避免昂贵分析之后才发现参数冲突。
    fn resolve(&self) -> Result<(RenderFormat, Option<RenderOptions<'static>>)> {
        let format = self.format.parse::<RenderFormat>()?;
        if format != RenderFormat::Pdf && self.pdf_layout != "auto" {
            return Err(invalid("--pdf-layout requires --format pdf"));
        }
        if format != RenderFormat::Html && (self.fragment || self.source_map) {
            return Err(invalid("--fragment and --source-map require --format html"));
        }
        if !matches!(format, RenderFormat::Html | RenderFormat::Markdown) && self.full {
            return Err(invalid("--full requires --format html or markdown"));
        }
        let mode = if self.full {
            RenderMode::Full
        } else {
            RenderMode::Default
        };
        let options = match format {
            RenderFormat::Pdf => Some(RenderOptions::Pdf(PdfRenderOptions {
                layout: match self.pdf_layout.as_str() {
                    "original" => PdfLayout::Original,
                    "reflow" => PdfLayout::Reflow,
                    _ => PdfLayout::Auto,
                },
                ..Default::default()
            })),
            RenderFormat::Html => Some(RenderOptions::Html(HtmlRenderOptions {
                mode,
                include_source_map: self.source_map,
                standalone: !self.fragment,
                ..Default::default()
            })),
            RenderFormat::Markdown => Some(RenderOptions::Markdown(MarkdownRenderOptions {
                mode,
                ..Default::default()
            })),
            _ => None,
        };
        Ok((format, options))
    }
}
/// 命令行仅组装 SDK 参数，不复制解析、导出或资源管理逻辑。
fn execute(command: Command) -> Result<String> {
    let result = match command {
        Command::Classify { source } => {
            return docvortex::PdfDocument::from_path(source)?
                .classify()
                .map(str::to_owned)
                .map_err(|e| invalid(e.to_string()));
        }
        Command::Convert { input, output } => {
            let options = input.options(false);
            return output.write(|| parse(input.source, options));
        }
        Command::Bundle {
            input,
            output,
            overwrite,
            without_model,
            legacy_bundle,
        } => {
            let options = input.options(!without_model);
            let doc = parse(input.source, options)?;
            if legacy_bundle {
                bundle::save_bundle_v2_0(&doc, output, overwrite)
            } else {
                doc.save_bundle(output, overwrite)
            }
        }
        Command::Export { bundle, output } => {
            let root =
                if bundle.file_name().is_some_and(|s| s == "manifest.json") && bundle.is_file() {
                    bundle.parent().unwrap()
                } else {
                    &bundle
                };
            return output.write(|| load_bundle(root));
        }
    }?;
    Ok(result.path.display().to_string())
}
/// 参数名、无效值和允许值的顺序与原版 CLI 一致。
fn invalid_choice(name: &str, value: &str, choices: &[&str]) -> String {
    format!(
        "Invalid value for '{name}': '{value}' is not one of '{}'.",
        choices.join("', '")
    )
}

/// 由 clap 解析重复选项后，只验证最后一次给出的值，且在读文档前返回参数错误。
fn validate_choices(cli: &Cli) -> std::result::Result<LevelFilter, String> {
    let level = LEVELS
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&cli.log_level))
        .map(|(_, level)| level)
        .ok_or_else(|| invalid_choice("--log-level", &cli.log_level, &LEVELS.map(|v| v.0)))?;
    let (input, output) = match &cli.cmd {
        Command::Classify { .. } => return Ok(level),
        Command::Bundle { input, .. } => (Some(input), None),
        Command::Convert { input, output } => (Some(input), Some(output)),
        Command::Export { output, .. } => (None, Some(output)),
    };
    // 仅接受公开列出的选项，不将扩展名别名当作格式。
    let check = |option: &str, value: &str, choices: &[&str]| {
        if choices.contains(&value) {
            Ok(())
        } else {
            Err(invalid_choice(option, value, choices))
        }
    };
    if let Some(input) = input {
        check("--parse-mode", &input.parse_mode, PARSE_MODES)?;
        check("--pdf-structure", &input.pdf_structure, STRUCTURES)?;
    }
    if let Some(output) = output {
        check("--format", &output.format, FORMATS)?;
        for (i, format) in output.formats.iter().enumerate() {
            check("--formats", format, FORMATS)?;
            if output.formats[..i].contains(format) {
                return Err(format!("Duplicate export format: {format}"));
            }
        }
        check("--pdf-layout", &output.pdf_layout, LAYOUTS)?;
    }
    Ok(level)
}

// log 的过滤等级由整个进程共享。串行切换 CLI 的等级，防止多个入口交错恢复。
static CLI_LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
struct RestoreLogLevel(LevelFilter);

impl Drop for RestoreLogLevel {
    /// 正常返回、提前报错或展开栈时均恢复宿主原有等级。
    fn drop(&mut self) {
        log::set_max_level(self.0);
    }
}

/// 解析失败时使用命令行参数错误码，业务或文件错误返回一。
pub fn run(args: Vec<OsString>) -> u8 {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            let code = err.exit_code() as u8;
            let _ = err.print();
            return code;
        }
    };
    let level = match validate_choices(&cli) {
        Ok(level) => level,
        Err(message) => {
            eprintln!("Error: {message}");
            return 2;
        }
    };
    let _lock = CLI_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = RestoreLogLevel(log::max_level());
    let _ = log::set_logger(&Stderr);
    log::set_max_level(level);
    let source = match &cli.cmd {
        Command::Convert { input, .. } | Command::Bundle { input, .. } => Some(&input.source),
        Command::Classify { source } => Some(source),
        _ => None,
    };
    if let Some(src) = source
        && !src.is_file()
    {
        eprintln!(
            "Error: Invalid value for 'SOURCE': File '{}' {}.",
            src.display(),
            if src.is_dir() {
                "is a directory"
            } else {
                "does not exist"
            }
        );
        return 2;
    }
    log::debug!("Starting DocVortex {}", docvortex::VERSION);
    match execute(cli.cmd) {
        Ok(result) => {
            println!("{result}");
            0
        }
        Err(e) => {
            eprintln!("Error: {e}");
            1
        }
    }
}

/// CLI 按原版顺序列出格式，枚举集合须和 SDK 双向一致且无重复。
#[test]
fn output_formats_match_sdk() {
    assert_eq!(FORMATS.len(), RenderFormat::ALL.len());
    for format in RenderFormat::ALL {
        assert!(FORMATS.contains(&format.as_str()));
    }
}
