//! 直接从路径读取属性，输出包含文档字段、类型、计数、生产者和警告的完整 JSON。
use docvortex::{JsonOptions, extract_metadata};
use std::{env, path::PathBuf};

/// 只读取声明的源属性，应用无需提前解析正文，也无需渲染文件。
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(env::args_os().nth(1).ok_or("usage: metadata FILE")?);
    let result = extract_metadata(&path, Default::default())?;
    let payload = serde_json::json!({
        "metadata":result.metadata.to_dict(JsonOptions::FULL),
        "source_file_suffix":result.source_file_suffix,
        "diagnostics":result.diagnostics,
    });
    println!("{payload}");
    Ok(())
}
