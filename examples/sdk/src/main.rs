//! 独立消费项目，仅直接依赖公开的 docvortex crate。
use docvortex::{
    ParseOptions, PdfDocument, RenderFormat, extract_metadata, load_bundle, parse,
    pdf::{RenderRequest, SessionOptions},
    set_runtime_dir,
};
use std::{env, error::Error, path::PathBuf};

/// 先获取文件属性，再解析一次、保存结果包和导出两个版本，保留已存在文件。
fn main() -> Result<(), Box<dyn Error>> {
    let args = env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    let [runtime, input, destination] = args.as_slice() else {
        return Err("用法 docvortex-example 运行目录 源文档 输出目录".into());
    };
    set_runtime_dir(runtime)?;
    let metadata = extract_metadata(input, Default::default())?;
    if metadata.source_file_suffix.as_deref() == Some("pdf") {
        // 页面索引从零开始。渲染会话按需启动随包安装的工作进程。
        let pdf = PdfDocument::from_path(input)?;
        if pdf.page_count() > 0 {
            let session = pdf.get_render_session(SessionOptions::default())?;
            let pages = session.render(RenderRequest::default())?;
            println!(
                "PDF 共 {} 页，首页预览缩放比例为 {:.3}",
                pdf.page_count(),
                pages[0].scale
            );
        }
    }
    let result = parse(
        input,
        ParseOptions {
            keep_model_json: true,
            ..Default::default()
        },
    )?;
    for warning in &result.diagnostics {
        eprintln!("{} {}", warning.code, warning.message);
    }
    let bundle = destination.join("analysis");
    result.save_bundle(&bundle, false)?;
    result.export(
        destination.join("markdown/report.md"),
        RenderFormat::Markdown,
    )?;
    // 只从已保存的结果继续，可以在下一次运行时省去原文档和解析过程。
    let restored = load_bundle(&bundle)?;
    restored.export(destination.join("html/report.html"), RenderFormat::Html)?;
    println!(
        "已处理 {} 页，输出到 {}",
        restored.middle_json.pages.len(),
        destination.display()
    );
    Ok(())
}
