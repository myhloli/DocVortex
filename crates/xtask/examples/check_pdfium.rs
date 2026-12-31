//! 与开发参照比对同一批文件的所有页。无需 Python 或网络。
use docvortex_pdfium::{PdfDocument, initialize_pdfium_runtime};
use sha2::{Digest, Sha256};
use std::path::Path;

/// 汇总真实字符码点、松紧字框、路径与图片数量及每页整幅渲染像素。
fn main() -> anyhow::Result<()> {
    for arg in std::env::args().skip(1) {
        let path = Path::new(&arg);
        let document = PdfDocument::open(std::fs::read(path)?)?;
        for i in 0..document.page_count() {
            let page = document.page(i)?;
            let snap = page.text_snapshot()?;
            let mut chars = Sha256::new();
            let mut boxes = Sha256::new();
            for row in &snap.records {
                chars.update(row.0.to_le_bytes());
                for (a, b, c, d) in [row.2, row.3].into_iter().flatten() {
                    for coord in [a, b, c, d] {
                        boxes.update(coord.to_le_bytes());
                    }
                }
            }
            let rgb = page.render(0.5)?;
            println!(
                "{}\t{i}\t{}\t{}\t{}\t{}\t{}\t{}\t{}x{}\t{}",
                path.file_name().unwrap().to_string_lossy(),
                snap.records.len(),
                hex::encode(chars.finalize()),
                hex::encode(boxes.finalize()),
                page.objects(2)?.len(),
                page.objects(3)?.len(),
                page.geometry.rotation,
                rgb.width,
                rgb.height,
                hex::encode(Sha256::digest(rgb.data))
            );
        }
    }
    eprintln!("{:?}", initialize_pdfium_runtime()?);
    Ok(())
}
