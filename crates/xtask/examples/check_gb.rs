//! 枚举 GB18030 编码空间，对照严格解码器，导出少量标准版本差异。
use anyhow::{Result, ensure};
use encoding_rs::GB18030;
use std::fs;

/// 检查每个有效指针的编码语义，无效指针也必须被拒绝。
fn main() -> Result<()> {
    let data = fs::read("output/gb18030-ref.bin")?;
    ensure!(data.len() == (126 * 190 + 126 * 10 * 126 * 10) * 8);
    let mut table = Vec::new();
    for item in data.as_chunks::<8>().0 {
        let bytes = &item[..if item[2] == 0 { 2 } else { 4 }];
        let expected = char::from_u32(u32::from_le_bytes(item[4..].try_into()?));
        let actual = GB18030
            .decode_without_bom_handling_and_without_replacement(bytes)
            .and_then(|s| s.chars().next());
        let result =
            docvortex_common::encoding::decode_gb18030(bytes).and_then(|s| s.chars().next());
        ensure!(
            result == expected,
            "{} {:?} {:?}",
            hex::encode(bytes),
            result,
            expected
        );
        if actual != expected {
            println!("{}  {:?} -> {:?}", hex::encode(bytes), actual, expected);
            ensure!(expected.is_some() && actual.is_some());
            table.push((bytes.to_vec(), expected.unwrap()));
        }
    }
    println!(
        "{} positions, {} version differences",
        data.len() / 8,
        table.len()
    );
    table.sort_unstable();
    let mut source =
        String::from("// 由 xtask 的 check_gb 对比全部编码位置生成，保留 GB18030 版本差异。\n");
    source.push_str("pub const GB_OVERRIDES:&[(&[u8],char)]=&[\n");
    for (bytes, c) in table {
        source.push_str(&format!("    (&{bytes:?},'\\u{{{:x}}}'),\n", c as u32));
    }
    source.push_str("];\n");
    fs::write("output/gb_overrides.rs", source)?;
    Ok(())
}
