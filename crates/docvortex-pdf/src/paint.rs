//! 仅当整棵资源树的绘制模式允许时，才可将完全遮挡的文字过滤掉。
use super::unicode::{ObjectReader, entry, name};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::HashSet;

/// 透明组、混合模式、图案和叠印均不能用不透明矩形代替。
fn safe(
    doc: &Document,
    node: &Dictionary,
    seen: &mut HashSet<ObjectId>,
    depth: usize,
) -> Option<()> {
    if depth > 128
        || entry(doc, node, b"Group").is_some_and(|x| x.as_dict().is_ok_and(|d| !d.is_empty()))
    {
        return None;
    }
    let Some(resources) = entry(doc, node, b"Resources") else {
        return Some(());
    };
    let resources = resources.as_dict().ok()?;
    if let Some(pattern) = entry(doc, resources, b"Pattern")
        && !pattern.as_dict().ok()?.is_empty()
    {
        return None;
    }
    if let Some(states) = entry(doc, resources, b"ExtGState") {
        for (_, state) in states.as_dict().ok()?.iter() {
            let st = doc.dereference(state).ok()?.1.as_dict().ok()?;
            if st.has(b"BM") && name(doc, st, b"BM") != b"Normal"
                || st.has(b"SMask") && name(doc, st, b"SMask") != b"None"
            {
                return None;
            }
            for k in [b"ca", b"CA"] {
                if let Some(x) = entry(doc, st, k)
                    && x.as_float_f64().ok()? != 1.
                {
                    return None;
                }
            }
            for k in [b"OP", b"op"] {
                if let Some(x) = entry(doc, st, k)
                    && x.as_bool().ok()?
                {
                    return None;
                }
            }
        }
    }
    if let Some(objs) = entry(doc, resources, b"XObject") {
        for (_, reference) in objs.as_dict().ok()?.iter() {
            let (id, obj) = doc.dereference(reference).ok()?;
            if id.is_some_and(|id| !seen.insert(id)) {
                continue;
            }
            let d = match obj {
                Object::Stream(s) => &s.dict,
                Object::Dictionary(d) => d,
                _ => return None,
            };
            if name(doc, d, b"Subtype") == b"Form" {
                safe(doc, d, seen, depth + 1)?
            }
        }
    }
    Some(())
}
impl ObjectReader {
    /// 解析或判定失败均保留文字，使用快照的不确定标志记录此种情况。
    pub fn safe_paint(&self, index: usize) -> bool {
        self.page_dictionary(index)
            .and_then(|p| safe(&self.doc, &p, &mut HashSet::new(), 0))
            .is_some()
    }
}
impl super::PdfDocument {
    /// 在原件中按页获取字形填色，仅用于已有几何证据支持的颜色判断。
    pub fn page_text_paint(
        &self,
        page: usize,
        indices: &[usize],
    ) -> docvortex_schema::Result<std::collections::HashMap<usize, [u32; 4]>> {
        self.page(page)
            .map_err(super::read_error)?
            .text_paint(indices)
            .map_err(super::read_error)
    }
}
