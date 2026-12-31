//! 对本地规范 RGB 文件输出有界组件证据，不属于 Python 运行时接口。

/// 从命令参数读取独立像素文件，复用真实规划实现输出可绘图的诊断。
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if !(4..=5).contains(&args.len()) {
        return Err("usage: inspect_image_partition rgb_file width height [mask_output]".into());
    }
    let data = std::fs::read(&args[1])?;
    let width: usize = args[2].parse()?;
    let height: usize = args[3].parse()?;
    let result = docvortex_core::image_partition::plan_rgb(
        &data,
        width,
        height,
        2f64.sqrt(),
        8_000_000,
        20_000,
        2_000_000,
        1000,
    )?;
    println!(
        "{{\"cuts\":{:?},\"analysis_size\":{:?},\"components\":{},\"largest_components\":{:?},\"picture_regions\":{:?},\"heading_relations\":{:?},\"table_boundaries\":{:?}}}",
        result.cuts,
        result.analysis_size,
        result.component_count,
        result.largest_components,
        result.picture_regions,
        result.heading_relations,
        result.table_boundaries
    );
    if let Some(path) = args.get(4) {
        use std::io::Write;
        let (analysis, width, height, _) =
            docvortex_core::image_partition::analysis_image(&data, width, height, 8_000_000)?;
        let mut output = std::io::BufWriter::new(std::fs::File::create(path)?);
        docvortex_core::image_partition::visit_foreground_rows(
            &analysis,
            width,
            height,
            (width / 32).clamp(4, 24),
            8,
            |_, row| {
                // 调试图按原始mask逐行写出，只用于检查阈值证据，不返回生产调用方。
                output
                    .write_all(&row.iter().map(|value| value * 255).collect::<Vec<_>>())
                    .map_err(|error| error.to_string())
            },
        )?;
    }
    Ok(())
}
