//! 页面内容、嵌套 Form、图案、软遮罩、Type3 字形和注释外观共用解码上限。
use super::*;
use lopdf::content::{Content, Operation};
use std::{collections::HashMap, ops::Range};
type Depths = HashMap<usize, usize>;
pub type Cache = HashMap<(usize, usize), bool>;
pub struct Operations {
    bytes: Vec<u8>,
    tokens: Vec<(Operation, Range<usize>)>,
}
impl Operations {
    /// 每条操作使用原始流中的操作数与编码，同时保留解析后的值用于几何判定。
    pub fn iter(&self) -> impl Iterator<Item = (&Operation, &[u8])> {
        self.tokens
            .iter()
            .map(|(op, i)| (op, &self.bytes[i.clone()]))
    }
    /// 嵌套检查共享剩余操作数额度。
    pub fn len(&self) -> usize {
        self.tokens.len()
    }
}
/// 消耗一次操作额度，超出时只放弃矢量分片。
pub fn consume(ops: &mut usize) -> Checked<()> {
    *ops = ops
        .checked_sub(1)
        .ok_or_else(|| Unsupported("content_operation_budget".into()))?;
    Ok(())
}
/// 按操作边界访问内容，允许调用者在首次取得所需证据时终止。
pub fn scan(
    data: &[u8],
    ops: &mut usize,
    mut visit: impl FnMut(Operation, Range<usize>, &mut usize) -> Checked<bool>,
) -> Checked<bool> {
    let mut parser = Content::decode_iter(data);
    let mut start = 0;
    while let Some(item) = parser.next() {
        consume(ops)?;
        let end = data.len() - parser.remaining().len();
        if visit(item?, start..end, ops)? {
            return Ok(true);
        }
        start = end
    }
    if !parser
        .remaining()
        .split(|c| matches!(*c, b'\r' | b'\n'))
        .all(|s| s.trim_ascii_start().starts_with(b"%") || s.trim_ascii().is_empty())
    {
        return unsupported("invalid_content_stream");
    }
    Ok(false)
}
struct Budget {
    decoded: usize,
    encoded: usize,
    count: usize,
    glyph: usize,
    max: usize,
}
/// 嵌套流独立检查其编码长度和解压后长度。
pub fn decode(r: &Document, s: &Stream, max: usize) -> Checked<Vec<u8>> {
    Budget {
        decoded: max,
        encoded: max,
        count: 1,
        glyph: 0,
        max,
    }
    .read(r, s, false)
}
/// 纯过滤链只接受实测支持的 ASCII85 与 Flate 组合，不自动调用其他解压器。
fn decompress(r: &Document, s: &Stream, cap: usize, max: usize) -> Checked<Vec<u8>> {
    let d = &s.dict;
    if let Some(p) = field(r, d, b"DecodeParms")?
        && !matches!(p,Object::Array(v) if v.is_empty())
        && !matches!(p,Object::Dictionary(v) if v.is_empty())
    {
        return Err(Skip("stream_decode_parameters".into()));
    }
    let mut filter = field(r, d, b"Filter")?;
    let mut raw = s.content.as_slice();
    let outer;
    if let Some(Object::Array(filters)) = filter {
        if let [a, b] = filters.as_slice()
            && resolve(r, a)?.as_name().ok() == Some(b"ASCII85Decode".as_slice())
            && resolve(r, b)?.as_name().ok() == Some(b"FlateDecode".as_slice())
        {
            if raw.len() + 4 * raw.iter().filter(|v| **v == b'z').count() > max {
                return Err(limit("ascii85_byte_budget").into());
            }
            outer = Stream::decode_ascii85(raw.trim_ascii_end(), Some(max))?;
            raw = &outer;
            filter = Some(resolve(r, b)?)
        } else if let [v] = filters.as_slice() {
            filter = Some(resolve(r, v)?)
        } else {
            return Err(Skip("multiple_stream_filters".into()));
        }
    }
    match filter {
        None if raw.len() <= cap => Ok(raw.to_vec()),
        None => Err(limit("content_byte_budget").into()),
        Some(Object::Name(n)) if n == b"FlateDecode" => match native::inflate(raw, cap) {
            Ok(bytes) => Ok(bytes),
            Err(e) if e.format.is_some() => Err(limit("content_byte_budget").into()),
            Err(e) => Err(e.into()),
        },
        _ => Err(Skip("unsupported_stream_filter".into())),
    }
}
impl Budget {
    /// 额外计一个流间换行，先扣除预算再分配结果。
    fn read(&mut self, r: &Document, s: &Stream, glyph: bool) -> Checked<Vec<u8>> {
        let n = if glyph {
            &mut self.glyph
        } else {
            &mut self.count
        };
        *n = n
            .checked_sub(1)
            .ok_or_else(|| limit("content_stream_count"))?;
        self.encoded = self
            .encoded
            .checked_sub(s.content.len())
            .ok_or_else(|| limit("content_byte_budget"))?;
        let cap = self
            .decoded
            .checked_sub(1)
            .ok_or_else(|| limit("content_byte_budget"))?;
        let mut decoded = decompress(r, s, cap, self.max)?;
        self.decoded = cap - decoded.len();
        decoded.push(b'\n');
        Ok(decoded)
    }
    /// 检测资源环与深度，复用子树时仍核验累计路径长度。
    fn walk(
        &mut self,
        r: &Document,
        obj: &Object,
        depths: &mut Depths,
        ancestors: &mut Vec<usize>,
        glyph: bool,
    ) -> Checked<usize> {
        let Some(d) = as_dict(obj) else {
            return Err(Skip("invalid_resource_stream".into()));
        };
        let key = std::ptr::from_ref(obj) as usize;
        let kind = if d.has(b"PatternType") {
            "pattern"
        } else {
            "form"
        };
        if ancestors.contains(&key) {
            return Err(Skip(format!("cyclic_{kind}")));
        }
        if ancestors.len() + depths.get(&key).copied().unwrap_or(1) > 16 {
            return Err(Skip(format!("{kind}_depth")));
        }
        if let Some(n) = depths.get(&key) {
            return Ok(*n);
        }
        ancestors.push(key);
        let mut deepest = 0;
        if let Object::Stream(s) = obj {
            self.read(r, s, glyph)?;
        } else if named(r, d, b"Subtype", b"Type3")? {
            for (_, v) in dict(r, d, b"CharProcs")? {
                deepest = deepest.max(self.walk(r, resolve(r, v)?, depths, ancestors, true)?)
            }
        } else {
            return Err(Skip("invalid_resource_stream".into()));
        }
        for child in resources(r, dict(r, d, b"Resources")?, true)? {
            deepest = deepest.max(self.walk(r, child, depths, ancestors, false)?)
        }
        ancestors.pop();
        depths.insert(key, deepest + 1);
        Ok(deepest + 1)
    }
}
/// 只遍历可执行绘图资源，图像的大块压缩像素无需为内容流预检而解压。
fn resources<'a>(r: &'a Document, d: &'a Dictionary, fonts: bool) -> Checked<Vec<&'a Object>> {
    let mut out = vec![];
    for kind in [b"XObject".as_slice(), b"Pattern"] {
        for (_, raw) in dict(r, d, kind)? {
            let obj = resolve(r, raw)?;
            if let Some(sub) = as_dict(obj)
                && (if kind == b"XObject" {
                    named(r, sub, b"Subtype", b"Form")?
                } else {
                    number(r, sub, b"PatternType", 0.)? == 1.
                })
            {
                out.push(obj)
            }
        }
    }
    for (_, raw) in dict(r, d, b"ExtGState")? {
        let Some(gs) = as_dict(resolve(r, raw)?) else {
            continue;
        };
        if let Some(group) = field(r, dict(r, gs, b"SMask")?, b"G")? {
            out.push(group)
        }
        if fonts
            && let Some(Object::Array(items)) = field(r, gs, b"Font")?
            && let Some(v) = items.first()
        {
            let font = resolve(r, v)?;
            if let Some(s) = as_dict(font)
                && named(r, s, b"Subtype", b"Type3")?
            {
                out.push(font)
            }
        }
    }
    if fonts {
        for (_, raw) in dict(r, d, b"Font")? {
            let font = resolve(r, raw)?;
            if let Some(s) = as_dict(font)
                && named(r, s, b"Subtype", b"Type3")?
            {
                out.push(font)
            }
        }
    }
    Ok(out)
}
/// 获取页面正文并核对可达资源及注释的外观流；栅格策略不保留解压正文。
fn streams(c: &Candidate<'_>, retain: bool) -> Checked<Vec<u8>> {
    let (r, d, l) = (c.reader, c.source, c.l);
    let mut budget = Budget {
        decoded: l.stream,
        encoded: l.stream,
        count: l.count,
        glyph: l.glyph,
        max: l.stream,
    };
    let mut bytes = Vec::new();
    let contents = match field(r, d, b"Contents")? {
        None => &[][..],
        Some(Object::Array(v)) => v.as_slice(),
        Some(v) => std::slice::from_ref(v),
    };
    if contents.len() > l.count {
        return Err(limit("content_stream_count").into());
    }
    let items = contents
        .iter()
        .map(|v| Ok(resolve(r, v)?.as_stream()?))
        .collect::<Checked<Vec<_>>>()?;
    if items.iter().map(|s| s.content.len()).sum::<usize>() > l.stream {
        return Err(limit("content_byte_budget").into());
    }
    for s in items {
        let raw = budget.read(r, s, false)?;
        if retain {
            bytes.extend_from_slice(&raw)
        }
    }
    let mut depths = HashMap::new();
    let mut walk = |s: &Object| budget.walk(r, s, &mut depths, &mut vec![], false);
    for obj in resources(r, dict(r, d, b"Resources")?, true)? {
        walk(obj)?;
    }
    if let Some(v) = field(r, d, b"Annots")? {
        let bad = || Skip("invalid_annotation_appearance".into());
        for obj in v
            .as_array()
            .map_err(|_| Skip("invalid_annotations".into()))?
        {
            let a = as_dict(resolve(r, obj)?).ok_or_else(bad)?;
            let ap = dict(r, a, b"AP")?;
            for k in [b"N", b"R", b"D"] {
                match field(r, ap, k)? {
                    None => {}
                    Some(s @ Object::Stream(_)) => {
                        walk(s)?;
                    }
                    Some(Object::Dictionary(state)) => {
                        for (_, v) in state {
                            let obj = resolve(r, v)?;
                            if obj.as_stream().is_err() {
                                return Err(bad());
                            }
                            walk(obj)?;
                        }
                    }
                    _ => return Err(bad()),
                }
            }
        }
    }
    Ok(bytes)
}
/// 搜索会使跨片复用丢失文本归属的 Form，资源继承参与缓存键。
pub fn has_text<'a>(
    r: &'a Document,
    obj: &'a Object,
    inherited: &'a Dictionary,
    max: usize,
    ops: &mut usize,
    cache: &mut Cache,
) -> Checked<bool> {
    struct Scanner<'a> {
        r: &'a Document,
        max: usize,
        stack: Vec<(usize, usize)>,
        cache: &'a mut Cache,
    }
    impl Scanner<'_> {
        /// 本地资源已完整声明时遍历其子树，否则按绘制操作解析继承资源。
        fn visit(
            &mut self,
            obj: &Object,
            inherited: &Dictionary,
            ops: &mut usize,
        ) -> Checked<bool> {
            let r = self.r;
            let stream = obj.as_stream()?;
            let local = field(r, &stream.dict, b"Resources")?.and_then(as_dict);
            let res = local.unwrap_or(inherited);
            let key = (
                std::ptr::from_ref(obj) as usize,
                std::ptr::from_ref(res) as usize,
            );
            if self.stack.contains(&key) || self.stack.len() >= 16 {
                return unsupported("cyclic_or_deep_form");
            }
            if let Some(v) = self.cache.get(&key) {
                return Ok(*v);
            }
            self.stack.push(key);
            let data = decode(r, stream, self.max)?;
            let mut found = scan(&data, ops, |v, _, ops| match v.operator.as_str() {
                "BT" | "Tj" | "TJ" | "'" | "\"" => Ok(true),
                "Do" if local.is_none() => {
                    let k = v.operands.first().ok_or(Structure)?.as_name()?;
                    let child = field(r, dict(r, res, b"XObject")?, k)?.ok_or(Structure)?;
                    if named(r, as_dict(child).ok_or(Structure)?, b"Subtype", b"Form")? {
                        return self.visit(child, res, ops);
                    }
                    Ok(false)
                }
                _ => Ok(false),
            })?;
            if !found && let Some(d) = local {
                for child in resources(r, d, false)? {
                    if self.visit(child, res, ops)? {
                        found = true;
                        break;
                    }
                }
            }
            self.stack.pop();
            self.cache.insert(key, found);
            Ok(found)
        }
    }
    Scanner {
        r,
        max,
        cache,
        stack: vec![],
    }
    .visit(obj, inherited, ops)
}
/// 只忽略完全无外观的透明链接；其他注释必须在渲染路径中保留外观。
fn annotations(r: &Document, d: &Dictionary) -> Checked<()> {
    let Some(raw) = field(r, d, b"Annots")? else {
        return Ok(());
    };
    for v in raw.as_array()? {
        let a = as_dict(resolve(r, v)?).ok_or(Structure)?;
        let border = field(r, a, b"Border")?;
        let zero = matches!(border,Some(Object::Array(b)) if matches!(b.len(),3|4) && b.iter().all(|v|v.as_float_f64().is_ok()) && b[2].as_float_f64().ok()==Some(0.));
        let hidden = match field(r, a, b"BS")? {
            None => zero,
            Some(Object::Dictionary(bs)) => {
                number(r, bs, b"W", 1.)? == 0. && (border.is_none() || zero)
            }
            _ => false,
        };
        if !named(r, a, b"Subtype", b"Link")? || !dict(r, a, b"AP")?.is_empty() || !hidden {
            return unsupported("annotation_appearance");
        }
    }
    Ok(())
}
/// 对渲染路径仅核验流预算，矢量路径额外验证图层、图案、注释和全部页面操作。
pub fn preflight(c: &Candidate<'_>) -> Checked<Option<Operations>> {
    let vector = c.o.native_strategy != NativeStrategy::Raster;
    let bytes = streams(c, vector)?;
    if !vector {
        return Ok(None);
    }
    let r = c.reader;
    if layered(r)? {
        return unsupported("document_layers");
    }
    if c.source.has(b"Group") {
        return unsupported("page_group");
    }
    let res = dict(r, c.source, b"Resources")?;
    let patterns = dict(r, res, b"Pattern")?;
    let mut ops = c.l.ops;
    if !patterns.is_empty() {
        if number(r, c.source, b"Rotate", 0.)? % 360. != 0. {
            return unsupported("rotated_pattern");
        }
        let mut cache = HashMap::new();
        for (_, raw) in patterns {
            let p = resolve(r, raw)?;
            if number(r, as_dict(p).ok_or(Structure)?, b"PatternType", 0.)? == 1.
                && has_text(r, p, res, c.l.stream, &mut ops, &mut cache)?
            {
                return unsupported("text_in_pattern");
            }
        }
    }
    let mut tokens = vec![];
    scan(&bytes, &mut ops, |operation, range, _| {
        tokens.push((operation, range));
        Ok(false)
    })?;
    annotations(r, c.source)?;
    Ok(Some(Operations { bytes, tokens }))
}
