use docvortex::{RenderFormat, embed_html_images, load_bundle, set_runtime_dir};
use std::{
    fs,
    path::{Path, PathBuf},
};
/// 只有已归档的 Bundle 可用。分别保存 HTML 与旁件和独立内嵌的 HTML，检验没有原文件时的两种导出。
fn main() -> Result<(), Box<dyn std::error::Error>> {
    set_runtime_dir(PathBuf::from(std::env::args_os().nth(1).unwrap()))?;
    for label in fs::read_to_string("bundles.txt")?.lines() {
        let d = load_bundle(Path::new("bundles").join(label))?;
        let a = d.render(RenderFormat::Html, None)?;
        a.write(Path::new("html").join(label).join("out.html"), false)?;
        let data = embed_html_images(std::str::from_utf8(&a.content)?, &a.assets)?;
        fs::write(Path::new("single").join(label.to_owned() + ".html"), data)?;
        println!("{} {} asset files", label, a.assets.iter().len());
    }
    Ok(())
}
