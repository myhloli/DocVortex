//! 后处理在模型的独立副本上运算，保留临时行级证据，最后一次性验证页面。
use crate::content::spans::inline_span_plain_text;
use docvortex_schema::{BBox, VISUAL_RELATION_IGNORED_TYPES};
use serde_json::Value;

/// 从松散块读取类型标识。
pub(crate) fn kind(b: &Value) -> &str {
    b["type"].as_str().unwrap_or_default()
}
/// 缺省索引按页首处理，保持稳定排序。
pub(crate) fn index(b: &Value) -> usize {
    b["index"].as_u64().unwrap_or(0) as usize
}
/// 读取任意数组，表格正文和空内容视为无子项。
pub(crate) fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
/// 移除私有字段，避免改变其余字段相对顺序。
pub(crate) fn remove(b: &mut Value, key: &str) -> Option<Value> {
    b.as_object_mut()?.shift_remove(key)
}
/// 转成计算框，遇到布尔值、非数字或错误长度即放弃本次几何推断。
pub(crate) fn raw_bbox(v: &Value) -> Option<BBox> {
    let [a, b, c, d] = arr(v) else { return None };
    Some([a.as_f64()?, b.as_f64()?, c.as_f64()?, d.as_f64()?])
}
/// 只有四个坐标均不大于一时才转换到同一千分位空间。
pub(super) fn scale_bbox(b: BBox) -> BBox {
    if b.iter().all(|&v| v <= 1.) {
        b.map(|v| v * 1000.)
    } else {
        b
    }
}
/// 读取视觉关联的位置副本，不修改原坐标。
pub(super) fn bbox(b: &Value) -> BBox {
    raw_bbox(&b["bbox"]).map(scale_bbox).unwrap_or_default()
}
/// 从普通字符串或结构化行内节点取得可见文本。
pub(crate) fn text(b: &Value) -> String {
    let c = &b["content"];
    match c.as_str() {
        Some(v) => v.into(),
        None => inline_span_plain_text(arr(c)),
    }
}
/// 判定页眉、页脚等不构成视觉或段落边界的辅助块。
pub(crate) fn ignored(b: &Value) -> bool {
    VISUAL_RELATION_IGNORED_TYPES
        .iter()
        .any(|v| v.as_str() == kind(b))
}
/// 递归访问块及子项，供删除私有元数据等无状态操作使用。
pub(crate) fn visit(b: &mut Value, action: fn(&mut Value)) {
    action(b);
    if let Some(children) = b.get_mut("content").and_then(Value::as_array_mut) {
        for child in children.iter_mut().filter(|v| v.is_object()) {
            visit(child, action)
        }
    }
}
