//! 输出真实阈值内核的完整组件统计，供离线行关系审阅，不进入Python运行接口。

/// 读取规范RGB并保存分析坐标，避免用候选切点反推标题或文字行证据。
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use docvortex_core::image_partition::{analysis_image, visit_foreground_rows, RunComponents};
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        return Err("usage: inspect_image_components rgb_file width height".into());
    }
    let rgb = std::fs::read(&args[1])?;
    let width: usize = args[2].parse()?;
    let height: usize = args[3].parse()?;
    let (analysis, aw, ah, divisor) = analysis_image(&rgb, width, height, 8_000_000)?;
    let mut scanner = RunComponents::new(aw, 8_000_000, 250_000)?;
    visit_foreground_rows(&analysis, aw, ah, (aw / 32).clamp(4, 24), 8, |_, row| {
        scanner.push(row)
    })?;
    let components: Vec<[usize; 5]> = scanner
        .finish()
        .iter()
        .map(|item| [item.x0, item.y0, item.x1, item.y1, item.pixels])
        .collect();
    println!(
        "{{\"analysis_size\":[{aw},{ah}],\"divisor\":{divisor},\"components\":{components:?}}}"
    );
    Ok(())
}
