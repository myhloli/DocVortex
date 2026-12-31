//! 先由 PDFium 识别页框和加密状态，再按实际访问的源对象做严格结构检查。
use super::*;
use crate::unicode::ObjectReader;
const BAD: &str = "Malformed long-page PDF input";
pub const UNREADABLE: &str = "unreadable_pdf_structure";
/// 将字典和流字典统一作为资源视图。
pub fn as_dict(obj: &Object) -> Option<&Dictionary> {
    match obj {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}
/// 对正在访问的字典执行严格检查，不影响与分页无关的可恢复元数据。
pub fn strict(d: &Dictionary) -> Checked<&Dictionary> {
    if d.had_duplicate_keys() {
        Err(Structure)
    } else {
        Ok(d)
    }
}
/// 失效的间接引用不是空值，必须保留原件。
pub fn resolve<'a>(r: &'a Document, v: &'a Object) -> Checked<&'a Object> {
    let v = r.dereference(v)?.1;
    if let Some(d) = as_dict(v) {
        strict(d)?;
    }
    Ok(v)
}
/// 查找可选字段，将显式空值按缺失处理。
pub fn field<'a>(r: &'a Document, d: &'a Dictionary, k: &[u8]) -> Checked<Option<&'a Object>> {
    match d.get(k) {
        Ok(obj) => match resolve(r, obj)? {
            Object::Null => Ok(None),
            v => Ok(Some(v)),
        },
        Err(_) => Ok(None),
    }
}
/// 可选资源缺失或非字典时使用空字典，间接引用错误必须上抛。
pub fn dict<'a>(r: &'a Document, d: &'a Dictionary, k: &[u8]) -> Checked<&'a Dictionary> {
    static EMPTY: std::sync::LazyLock<Dictionary> = std::sync::LazyLock::new(Dictionary::new);
    Ok(field(r, d, k)?.and_then(as_dict).unwrap_or(&EMPTY))
}
/// 保留数字精度，缺失时采用 PDF 的字段默认值。
pub fn number(r: &Document, d: &Dictionary, k: &[u8], default: f64) -> Checked<f64> {
    Ok(match field(r, d, k)? {
        Some(x) => x.as_float_f64()?,
        None => default,
    })
}
/// 名字只匹配原始字节。
pub fn named(r: &Document, d: &Dictionary, k: &[u8], name: &[u8]) -> Checked<bool> {
    Ok(field(r, d, k)?.and_then(|v| v.as_name().ok()) == Some(name))
}
/// 可选内容组存在非默认关闭条件时，须保留原页的图层可见性。
pub fn layered(r: &Document) -> Checked<bool> {
    let Some(p) = field(r, r.catalog()?, b"OCProperties")? else {
        return Ok(false);
    };
    let Some(prop) = as_dict(p) else {
        return Ok(true);
    };
    let Some(default) = field(r, prop, b"D")?.and_then(as_dict) else {
        return Ok(true);
    };
    if let Some(o) = field(r, default, b"BaseState")?
        && o.as_name().ok() != Some(b"ON".as_slice())
    {
        return Ok(true);
    }
    for key in [b"OFF".as_slice(), b"RBGroups", b"AS"] {
        if let Some(o) = field(r, default, key)?
            && !o.as_array().is_ok_and(Vec::is_empty)
        {
            return Ok(true);
        }
    }
    let Some(groups) = field(r, prop, b"OCGs")? else {
        return Ok(false);
    };
    let Ok(groups) = groups.as_array() else {
        return Ok(true);
    };
    for v in groups {
        let Some(group) = as_dict(resolve(r, v)?) else {
            return Ok(true);
        };
        let usage = dict(r, group, b"Usage")?;
        if named(r, dict(r, usage, b"View")?, b"ViewState", b"OFF")?
            || named(r, dict(r, usage, b"Print")?, b"PrintState", b"OFF")?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
/// 预检只核对文件尾与交叉引用入口，引用对象本身按需严格检查。
fn check_xref(data: &[u8], r: &Document) -> Checked<()> {
    let tail = &data[data.len().saturating_sub(4096)..];
    let end = tail
        .windows(5)
        .rposition(|v| v == b"%%EOF")
        .ok_or(Structure)?;
    let start = tail[..end]
        .windows(9)
        .rposition(|v| v == b"startxref")
        .ok_or(Structure)?;
    let off = std::str::from_utf8(&tail[start + 9..end])
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .ok_or(Structure)?;
    let rest = data.get(off..).ok_or(Structure)?;
    if r.xref_recovery.is_some()
        || !(rest.starts_with(b"xref") || rest.first().is_some_and(u8::is_ascii_digit))
    {
        return Err(Structure);
    }
    Ok(())
}
pub struct PageInput {
    pub source: Dictionary,
    pub size: Size,
    pub long: bool,
    pub letterboxed: bool,
}
/// 检查根、继承页框和候选图像，先处理文档级禁用条件。
fn candidates(
    doc: &PdfDocument,
    reader: &ObjectReader,
    sizes: &[Size],
    o: LongPageOptions,
) -> Checked<std::result::Result<Vec<PageInput>, &'static str>> {
    let r = &reader.doc;
    check_xref(doc.bytes(), r)?;
    if r.is_encrypted() || r.trailer.has(b"Encrypt") {
        return Ok(Err("encrypted_pdf"));
    }
    let root = strict(r.catalog()?)?;
    for k in [b"AcroForm".as_slice(), b"Perms"] {
        if field(r, root, k)?.is_some() {
            return Ok(Err("document_layers_or_forms"));
        }
    }
    if reader.page_ids.len() != sizes.len() || sizes.is_empty() {
        return Err(Structure);
    }
    let mut pages = vec![];
    let mut unit = false;
    for (i, &size) in sizes.iter().enumerate() {
        let source = reader.page_dictionary(i).ok_or(Structure)?;
        strict(&source)?;
        let fold = number(r, &source, b"DocVortexFoldPanel", 0.)? == 1.;
        let long = !fold && size[1] > size[0] * o.pagination.target_aspect_ratio.get() * 1.5;
        let other = number(r, &source, b"UserUnit", 1.)? != 1.;
        unit |= long && other;
        let mut letterboxed = false;
        if !long && !fold && !other && o.native_strategy != NativeStrategy::Raster {
            let objects = dict(r, dict(r, &source, b"Resources")?, b"XObject")?;
            if objects.len() == 1 {
                let obj = resolve(r, objects.iter().next().unwrap().1)?;
                if let Some(d) = as_dict(obj)
                    && named(r, d, b"Subtype", b"Image")?
                {
                    letterboxed = native::long_image(
                        r,
                        d,
                        number(r, &source, b"Rotate", 0.)? as i32,
                        &o.pagination,
                    )
                }
            }
        }
        pages.push(PageInput {
            source,
            size,
            long,
            letterboxed,
        });
    }
    if !pages.iter().any(|p| p.long || p.letterboxed) {
        return Ok(Err("not_long"));
    }
    if unit {
        return Ok(Err("unsupported_user_unit"));
    }
    for page in pages.iter().filter(|v| v.long) {
        dict(r, &page.source, b"Resources")?;
    }
    Ok(Ok(pages))
}
/// 将可恢复的对象结构错误与 PDFium 也无法打开的文件区分开。
fn check(
    data: &[u8],
    o: LongPageOptions,
    l: Limits,
    probe: bool,
) -> Result<Option<PreparedLongPagePdf>> {
    o.pagination.validate()?;
    if o.render_max_width < 64 {
        return Err(invalid(
            "render_max_width must be an integer of at least 64",
        ));
    }
    let offset = data[..data.len().min(1029)]
        .windows(5)
        .position(|v| v == b"%PDF-")
        .ok_or_else(|| invalid("Expected PDF bytes"))?;
    let mut base = PreparedLongPagePdf::new(&digest(data));
    if o.pagination.mode == PaginationMode::None {
        return Ok(Some(base.skip("disabled")));
    }
    let doc = match PdfDocument::open(data) {
        Ok(v) => v,
        Err(PdfError::Open(4)) => return Ok(Some(base.skip("encrypted_pdf"))),
        Err(e @ PdfError::Runtime(_) | e @ PdfError::Font(_)) => return Err(read_error(e)),
        Err(_) => return Err(invalid(BAD)),
    };
    let count = doc.page_count();
    let sizes: Vec<Size> = (0..count)
        .map(|i| doc.inner.render_size(i))
        .collect::<PdfResult<_>>()
        .map_err(|_| invalid(BAD))?;
    if sizes.iter().flatten().any(|v| !v.is_finite() || *v <= 0.) {
        return Err(invalid("Invalid PDF page dimensions"));
    }
    base.source_page_count = Some(count);
    base.output_page_count = Some(count);
    if count == 1 {
        base.source_page_size_pt = Some(sizes[0])
    }
    if doc.inner.is_encrypted().map_err(read_error)? {
        return Ok(Some(base.skip("encrypted_pdf")));
    }
    if data.len() > l.file {
        if sizes
            .iter()
            .any(|s| s[1] > s[0] * o.pagination.target_aspect_ratio.get() * 1.5)
        {
            return Err(limit("PDF input exceeds adaptation byte budget"));
        }
        return Ok(Some(base.skip("not_long")));
    }
    if count == 0 {
        return Err(invalid(BAD));
    }
    if offset > 0 {
        return Ok(Some(base.skip(UNREADABLE)));
    }
    let Some(reader) = doc.reader() else {
        return Ok(Some(base.skip(UNREADABLE)));
    };
    let result = match candidates(&doc, reader, &sizes, o) {
        Ok(Err(reason)) => return Ok(Some(base.skip(reason))),
        Ok(Ok(_)) if probe => return Ok(None),
        Ok(Ok(pages)) => assemble(&doc, &reader.doc, &pages, &base, o, l),
        Err(e) => Err(e),
    };
    match result {
        Ok(v) => Ok(Some(v)),
        Err(Structure) => Ok(Some(base.skip(UNREADABLE))),
        Err(Failure(e)) => Err(e),
        Err(Unsupported(reason) | Skip(reason)) => Err(invalid(reason)),
    }
}
/// 仅最终确认透传时复制原始输入，避免切片阶段同时保留两份完整原件。
pub fn run(
    data: &[u8],
    o: LongPageOptions,
    l: Limits,
    probe: bool,
) -> Result<Option<PreparedLongPagePdf>> {
    let mut result = check(data, o, l, probe)?;
    if let Some(p) = result.as_mut()
        && p.status == LongPageStatus::NotApplicable
    {
        p.pdf_bytes = data.to_vec()
    }
    Ok(result)
}
