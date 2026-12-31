//! 比较默认与完整模式的分页、合并、文本内容和逐节点的物理引用。
use anyhow::{Result, ensure};
use docvortex::load_bundle;
use docvortex_render::{RenderMode, planner::build_render_plan};
use serde_json::{Value, json};
use std::{fs, path::Path};

/// 遍历全部独立 Bundle，记录每个差异所在页和块位置。
fn main() -> Result<()> {
    let root = Path::new("output/render");
    let manifest: Value = serde_json::from_slice(&fs::read(root.join("manifest.json"))?)?;
    let mut differences = vec![];
    let mut count = 0usize;
    let mut total = 0usize;
    for key in manifest["keys"].as_array().unwrap() {
        let key = key.as_str().unwrap();
        let original = load_bundle(
            Path::new("output/oracle/reference")
                .join(key)
                .join("bundle"),
        )?
        .middle_json;
        let before = original.clone();
        for (mode, name) in [(RenderMode::Default, "default"), (RenderMode::Full, "full")] {
            let expected: Value =
                serde_json::from_slice(&fs::read(root.join(key).join(format!("{name}.plan")))?)?;
            let plan = build_render_plan(&original, mode, true);
            let actual = serde_json::to_value(&plan)?;
            total += plan.iter().map(Vec::len).sum::<usize>();
            count += 1;
            if expected != actual {
                fs::write(
                    root.join(key).join(format!("{name}.rust.plan")),
                    serde_json::to_vec(&actual)?,
                )?;
                for (i, page) in plan.iter().enumerate() {
                    for j in 0..page.len() {
                        if expected[i][j] != actual[i][j] {
                            differences.push(json!([key, name, i, j]))
                        }
                    }
                }
                ensure!(expected.as_array().unwrap().len() == plan.len());
                ensure!(
                    plan.iter()
                        .enumerate()
                        .all(|(i, page)| expected[i].as_array().unwrap().len() == page.len())
                )
            }
        }
        ensure!(original == before)
    }
    let report = json!({"plans":count,"blocks":total,"differences":differences});
    fs::write(
        root.join("plan-report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!(
        "{count} plans {total} blocks {} differences",
        differences.len()
    );
    ensure!(count == 208 && differences.is_empty());
    Ok(())
}
