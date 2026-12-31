//! PDF 与 Office 共享的旧式符号字体。映射表来源和许可见 dev/office_vocabulary.py、licenses。
use std::{collections::HashMap, sync::LazyLock};
static MAP: LazyLock<HashMap<String, HashMap<String, String>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../resources/office/symbol-fonts.json"))
        .expect("Office 符号映射")
});
/// 对齐 v0.11.2 原生层的 PDF 子集前缀和字重、样式后缀规则。
pub fn symbol_font_info(font_name: &str) -> (String, bool) {
    let mut name = font_name.trim();
    if name.as_bytes().get(6) == Some(&b'+')
        && name.as_bytes()[..6].iter().all(u8::is_ascii_uppercase)
    {
        name = name[7..].trim();
    }
    if let Some((base, suffix)) = name.rsplit_once([',', '-'])
        && [
            "regular",
            "bold",
            "italic",
            "oblique",
            "bolditalic",
            "boldoblique",
            "medium",
            "roman",
        ]
        .iter()
        .any(|style| suffix.trim().eq_ignore_ascii_case(style))
    {
        name = base.trim();
    }
    let normalized = name.replace([' ', '-'], "").to_lowercase();
    let canonical = [
        "symbol",
        "symbolmt",
        "symbolps",
        "standardsymbolsl",
        "standardsymbolsps",
    ]
    .contains(&normalized.as_str());
    (normalized, canonical)
}
/// 仅在 Symbol 系列中解释微软私用区槽位，避免替换自定义字体的合法字符。
pub fn canonical_symbol(font: &str, code: u32) -> Option<char> {
    if !(0xf020..=0xf0ff).contains(&code) || !symbol_font_info(font).1 {
        return None;
    }
    MAP.get("symbol")?
        .get(&(code & 255).to_string())?
        .chars()
        .next()
}
/// 显式符号字体按字节槽解码，旧式 DOC 还可接受有效的普通 BMP 字符。
pub fn office_symbol(font: &str, code: u32, unicode: bool) -> Option<char> {
    let (name, canonical) = symbol_font_info(font);
    let key = if canonical { "symbol" } else { &name };
    if let Some(table) = MAP.get(key).filter(|_| key != "mammoth") {
        let start = if matches!(key, "symbol" | "mtextra") {
            0xf020
        } else {
            0xf000
        };
        let slot = if (start..=0xf0ff).contains(&code) {
            code & 255
        } else {
            code
        };
        return table.get(&slot.to_string())?.chars().next();
    }
    if !unicode
        || font.trim().is_empty()
        || key == "opensymbol"
        || !(32..=65535).contains(&code)
        || code == 0xfffd
    {
        return None;
    }
    char::from_u32(code).filter(|&v| !crate::unicode::category(v).starts_with('C'))
}
/// 表格转换沿用原版的字体槽位表，未命中时交给统一解码器。
pub fn table_symbol(font: &str, code: u32) -> Option<char> {
    let map = MAP.get("mammoth")?;
    map.get(&format!("{font}/{code}"))
        .or_else(|| map.get(&format!("{font}/{}", code & 255)))
        .and_then(|s| s.chars().next())
        .or_else(|| office_symbol(font, code, false))
}
