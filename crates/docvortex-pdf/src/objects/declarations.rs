//! 解析资源声明树，按每次调用的序号匹配实际 Form，避免误用同名资源和复用对象。
use super::*;
use crate::unicode::{ObjectReader, entry, name};
use docvortex_core::{extraction::multiply, form_events::form_state_program};
use lopdf::{Dictionary, Document, Object, ObjectId, content::Content};
use std::collections::HashSet;
pub(super) struct Declaration {
    pub bounds: Box4,
    pub matrix: Matrix,
    pub watermark: bool,
}
pub(super) type Declarations = HashMap<Vec<usize>, Declaration>;
enum Op {
    Save,
    Restore,
    Transform(Matrix),
    Draw(Vec<u8>),
}
const MAX_STREAM: usize = 128 * 1024 * 1024;
/// 数值必须齐全且有限，非法的声明不用于收窄 PDFium 实测边界。
pub(crate) fn numbers<const N: usize>(a: &[Object]) -> Option<[f64; N]> {
    if a.len() != N {
        return None;
    }
    let mut v = [0.; N];
    for (dst, src) in v.iter_mut().zip(a) {
        *dst = src.as_float_f64().ok()?;
        if !dst.is_finite() {
            return None;
        }
    }
    Some(v)
}
/// 常见内容流复用原生图形状态程序，转义名称及复杂流交给通用 PDF 解析器处理。
fn operations(data: &[u8]) -> Option<Vec<Op>> {
    if let Some(events) = form_state_program(data)
        && let Some(ops) = events
            .into_iter()
            .map(|(k, v, interval)| {
                Some(match k {
                    0 => Op::Save,
                    1 => Op::Restore,
                    2 => Op::Transform(v.try_into().ok()?),
                    3 => {
                        let (a, b) = interval?;
                        let name = data.get(a..b)?.strip_prefix(b"/")?;
                        if name.contains(&b'#') {
                            return None;
                        }
                        Op::Draw(name.to_vec())
                    }
                    _ => return None,
                })
            })
            .collect::<Option<Vec<_>>>()
    {
        return Some(ops);
    }
    let mut items = vec![];
    for op in Content::decode_strict(data).ok()?.operations {
        items.push(match op.operator.as_str() {
            "q" => Op::Save,
            "Q" => Op::Restore,
            "cm" => Op::Transform(numbers(&op.operands)?),
            "Do" => Op::Draw(op.operands.first()?.as_name().ok()?.to_vec()),
            _ => continue,
        });
    }
    Some(items)
}
/// 只有 PDF 自身的 PieceInfo 明确标注水印才视为声明水印。
fn watermark(doc: &Document, d: &Dictionary) -> Option<bool> {
    let piece = entry(doc, d, b"PieceInfo")?.as_dict().ok()?;
    let spec = entry(doc, piece, b"ADBE_CompoundType")?.as_dict().ok()?;
    Some(name(doc, spec, b"Private") == b"Watermark")
}
#[derive(Default)]
struct Resources {
    cache: HashMap<ObjectId, Arc<[Op]>>,
    active: HashSet<ObjectId>,
    output: Declarations,
}
impl Resources {
    /// 每层独立维护 q/Q 栈和 Form 序号，循环引用、缺失资源或非法矩阵放弃整棵声明树。
    fn walk(
        &mut self,
        doc: &Document,
        program: &[Op],
        resources: Option<&Dictionary>,
        mut matrix: Matrix,
        path: &mut Vec<usize>,
    ) -> Option<()> {
        if path.len() >= MAX_DEPTH {
            return Some(());
        }
        let mut stack = vec![];
        let mut index = 0;
        for op in program {
            match op {
                Op::Save => stack.push(matrix),
                Op::Restore => matrix = stack.pop()?,
                Op::Transform(m) => matrix = multiply(*m, matrix),
                Op::Draw(key) => {
                    let objects = entry(doc, resources?, b"XObject")?.as_dict().ok()?;
                    let (id, object) = doc.dereference(objects.get(key).ok()?).ok()?;
                    let stream = object.as_stream().ok()?;
                    let d = &stream.dict;
                    if name(doc, d, b"Subtype") != b"Form" {
                        continue;
                    }
                    let id = id?;
                    if !self.active.insert(id) || self.output.len() >= 4_000_000 {
                        return None;
                    }
                    let base = match entry(doc, d, b"Matrix") {
                        Some(v) => numbers(v.as_array().ok()?)?,
                        None => IDENTITY,
                    };
                    let combined = multiply(base, matrix);
                    if !combined.iter().all(|v| v.is_finite()) {
                        return None;
                    }
                    let bounds = numbers(entry(doc, d, b"BBox")?.as_array().ok()?)?;
                    path.push(index);
                    index += 1;
                    self.output.insert(
                        path.clone(),
                        Declaration {
                            bounds,
                            matrix: combined,
                            watermark: watermark(doc, d).unwrap_or_default(),
                        },
                    );
                    if path.len() < MAX_DEPTH {
                        let nested = match entry(doc, d, b"Resources") {
                            Some(v) => Some(v.as_dict().ok()?),
                            None => resources,
                        };
                        let prog = match self.cache.entry(id) {
                            std::collections::hash_map::Entry::Occupied(v) => v.get().clone(),
                            std::collections::hash_map::Entry::Vacant(v) => v
                                .insert(
                                    operations(
                                        &stream.get_plain_content_with_limit(MAX_STREAM).ok()?,
                                    )?
                                    .into(),
                                )
                                .clone(),
                        };
                        self.walk(doc, &prog, nested, combined, path)?;
                    }
                    self.active.remove(&id);
                    path.pop();
                }
            }
        }
        Some(())
    }
}
/// 只有完整读取执行树及媒体框后，才提供可核验的声明证据。
pub(super) fn read(
    reader: &ObjectReader,
    index: usize,
    g: PageGeometry,
) -> Option<(Declarations, Box4)> {
    let page = reader.page_dictionary(index)?;
    let doc = &reader.doc;
    let media = numbers(entry(doc, &page, b"MediaBox")?.as_array().ok()?)?;
    let data = doc
        .get_page_content_with_limit(*reader.page_ids.get(index)?, MAX_STREAM)
        .ok()?;
    let resources = entry(doc, &page, b"Resources").and_then(|v| v.as_dict().ok());
    let mut state = Resources::default();
    state.walk(doc, &operations(&data)?, resources, IDENTITY, &mut vec![])?;
    Some((state.output, mapped(media, IDENTITY, g)))
}
