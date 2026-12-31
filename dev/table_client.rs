mod regions;
use docvortex::{PdfDocument, pdf::Box4, set_runtime_dir};
use regions::inspect_regions;
use std::{env, fs, path::PathBuf};
/// 在独立的公开 SDK 消费项目中记录调用次序、页面和区域。本程序只使用 docvortex 与标准库。
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    set_runtime_dir(PathBuf::from(args.next().unwrap()))?;
    let source = PathBuf::from(args.next().unwrap());
    let pdf = PdfDocument::from_path(&source)?;
    let lines = fs::read_to_string("tasks.txt")?;
    for line in lines.lines() {
        let mut row = line.split_ascii_whitespace();
        let pi: usize = row.next().unwrap().parse()?;
        let mut tasks = Vec::<(Box4, i32)>::new();
        while let Some(angle) = row.next() {
            let mut bbox = [0.0; 4];
            for part in &mut bbox {
                *part = row.next().unwrap().parse()?;
            }
            tasks.push((bbox, angle.parse()?));
        }
        let samples = inspect_regions(&pdf, pi, &tasks)?;
        assert_eq!(tasks.len(), samples.len());
        let prepared = pdf.page(pi)?;
        let [w, h] = prepared.size();
        println!("page\t{pi}\t{w}\t{h}\t{}", samples.len());
        for (idx, region) in samples.into_iter().enumerate() {
            let base = format!("p{pi}-r{idx}");
            fs::write(format!("{base}.png"), region.preview.data)?;
            match region.table {
                Err(e) => println!("error\t{pi}\t{idx}\t{e}"),
                Ok(None) => println!("none\t{pi}\t{idx}"),
                Ok(Some(table)) => {
                    println!(
                        "table\t{pi}\t{idx}\t{}\t{}\t{}",
                        table.source,
                        table.confidence,
                        table.diagnostics.len()
                    );
                    fs::write(format!("{base}.html"), table.html)?;
                    fs::write(format!("{base}.txt"), table.diagnostics.join("\n"))?;
                }
            }
        }
    }
    assert!(inspect_regions(&pdf, 0, &[])?.is_empty());
    assert!(inspect_regions(&pdf, 0, &[([0.1, 0.4, 0.2, 0.2], 0)]).is_err());
    assert!(inspect_regions(&pdf, 0, &[([f64::NAN, 0.0, 1.0, 1.0], 0)]).is_err());
    assert!(inspect_regions(&pdf, pdf.page_count(), &[([0.0, 0.0, 1.0, 1.0], 0)]).is_err());
    Ok(())
}
