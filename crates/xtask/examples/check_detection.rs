//! 同一来源按路径、字节及带伪装文件名三种形式对照原版，单列 iWork 索引差异。
use anyhow::{Result, ensure};
use docvortex_formats::{
    detection::{guess_suffix_by_bytes, guess_suffix_by_path},
    iwa,
    package::Package,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

/// 字符串和错误都按原始形式逐项比较。
fn compare(
    result: docvortex_schema::Result<String>,
    expected: &Value,
    path: &Path,
    alias: &Value,
    issues: &mut Vec<Value>,
) {
    let actual = match result {
        Ok(s) => json!(s),
        Err(e) => json!(e),
    };
    if &actual != expected {
        issues.push(json!({"path":path,"alias":alias,"expected":expected,"actual":actual}));
    }
}

/// 所有测试输入来自独立参照产生的固定清单，不能只比较成功的样本。
fn main() -> Result<()> {
    if let Some(path) = std::env::args_os().nth(1) {
        // 在新进程里只做一次路径判型，允许父进程独立记录峰值内存。
        println!("{}", guess_suffix_by_path(path)?);
        return Ok(());
    }
    let out = Path::new("output/detection");
    let rows: Vec<Value> = serde_json::from_slice(&fs::read(out.join("reference.json"))?)?;
    let mut issues = vec![];
    let mut index_issues = vec![];
    let mut count = 0usize;
    let mut index_count = 0;
    for row in &rows {
        let path = Path::new(row["path"].as_str().unwrap());
        let bytes = fs::read(path)?;
        compare(
            guess_suffix_by_path(path),
            &row["by_path"],
            path,
            &json!("path"),
            &mut issues,
        );
        count += 1;
        for (i, name) in row["names"].as_array().unwrap().iter().enumerate() {
            compare(
                guess_suffix_by_bytes(&bytes, name.as_str().map(Path::new)),
                &row["expected"][i],
                path,
                name,
                &mut issues,
            );
            count += 1;
        }
        if matches!(
            row["expected"][0].as_str(),
            Some("pages" | "numbers" | "key")
        ) {
            let expected: Value = serde_json::from_slice(&fs::read(out.join(format!(
                "{}.json",
                path.file_name().unwrap().to_string_lossy()
            )))?)?;
            let actual = iwa::read_index(&Package::open(&bytes)?, false)?;
            index_count += 1;
            if expected != actual {
                index_issues.push(path.to_owned());
            }
        }
    }
    let report = json!({"cases":rows.len(),"calls":count,"iwa_indices":index_count,"differences":issues,"iwa_differences":index_issues});
    fs::write(out.join("report.json"), serde_json::to_vec_pretty(&report)?)?;
    println!(
        "{count} calls, {} differences, {index_count} iWork indices, {} differences",
        issues.len(),
        index_issues.len()
    );
    ensure!(issues.is_empty() && index_issues.is_empty() && rows.len() >= 138);
    Ok(())
}
