//! 表题中的续表标识与已归组题注的前缀判别分开维护。
use crate::{
    content::text::full_to_half,
    unicode::{is_alpha, is_space},
};

/// 只供已归属的表题使用，避免把普通段落提升为表题。
pub fn matches_continuation_caption_prefix(text: &str) -> bool {
    let s = full_to_half(text.trim_matches(is_space)).to_lowercase();
    ["续表", "续上表", "continued", "cont.", "cont’d"]
        .iter()
        .any(|m| {
            s.strip_prefix(m)
                .is_some_and(|r| m.starts_with('续') || !r.starts_with(is_alpha))
        })
}
/// 判定明确的续表后缀和英文括号内联标记。
pub fn is_table_continuation_text(text: &str) -> bool {
    let s = full_to_half(text.trim_matches(is_space)).to_lowercase();
    s.contains("(continued)")
        || [
            "(续)",
            "(续表)",
            "(续上表)",
            "(cont.)",
            "(cont’d)",
            "(…continued)",
            "续表",
        ]
        .iter()
        .any(|m| s.ends_with(m))
        || s.strip_suffix("continued")
            .is_some_and(|r| !r.ends_with(is_alpha))
}
