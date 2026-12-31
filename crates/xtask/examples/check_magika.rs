use docvortex_common::language::{identify_bytes, identify_path};
use std::path::Path;
/// 对冻结文件同时检查磁盘判型和内存判型，供参照版本比对。
fn main() -> anyhow::Result<()> {
    for arg in std::env::args().skip(1) {
        let p = Path::new(&arg);
        let memory = identify_bytes(&std::fs::read(p)?)?;
        let file = identify_path(p)?;
        println!(
            "{}\t{memory}\t{file}",
            p.file_name().unwrap().to_string_lossy()
        );
    }
    Ok(())
}
