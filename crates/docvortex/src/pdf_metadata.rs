//! PDF 属性优先读取 PDFium 的 Info，缺失项再查 Catalog 和 XMP。
use crate::{DocumentProperties, PageCountKind, PdfDocument};
use docvortex_common::properties::{property_date, property_text, property_values};
use lopdf::{Document, decode_text_string};
use roxmltree::Node;

const DC: &str = "http://purl.org/dc/elements/1.1/";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const PDF: &str = "http://ns.adobe.com/pdf/1.3/";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

/// 读取 RDF 标量、Bag、Seq、Alt 或压缩属性，语言替代值优先 x-default。
fn values(root: Node<'_, '_>, ns: &str, key: &str) -> Vec<String> {
    for n in root.descendants().filter(Node::is_element) {
        if let Some(s) = n.attribute((ns, key)) {
            return property_values([s]);
        }
        if !n.has_tag_name((ns, key)) {
            continue;
        }
        let items: Vec<_> = n
            .descendants()
            .filter(|e| e.has_tag_name((RDF, "li")))
            .collect();
        if items.is_empty() {
            return property_values(n.text());
        }
        if n.children().any(|e| e.has_tag_name((RDF, "Alt"))) {
            let preferred = items
                .iter()
                .find(|e| {
                    e.attribute(("http://www.w3.org/XML/1998/namespace", "lang"))
                        == Some("x-default")
                })
                .unwrap_or(&items[0]);
            return property_values(preferred.text());
        }
        return property_values(items.iter().filter_map(Node::text));
    }
    vec![]
}
/// 惰性读取 XMP 的原始声明日期，跳过无效候选并留下警告。
fn xmp_date(root: Node<'_, '_>, key: &str, warnings: &mut Vec<String>) -> Option<String> {
    root.descendants()
        .filter(Node::is_element)
        .filter_map(|e| {
            if e.has_tag_name((XMP, key)) {
                e.text()
            } else {
                e.attribute((XMP, key))
            }
        })
        .find_map(|s| property_date(s, warnings))
}
/// 原 XMP 读取器的错误偏移按字符从零开始。保留未闭合 XML 的真实末尾位置。
fn xml_warning(xml: &str, err: roxmltree::Error) -> String {
    let detail = match err {
        roxmltree::Error::UnclosedRootNode | roxmltree::Error::NoRootNode => {
            let line = xml.bytes().filter(|&c| c == b'\n').count() + 1;
            let column = xml.rsplit('\n').next().unwrap_or_default().chars().count();
            format!("no element found: line {line}, column {column}")
        }
        _ => err.to_string(),
    };
    format!("XML in XmpInformation was invalid: {detail}")
}
/// 在对象层读取文档语言和 XMP 包，XML 不加载外部实体。
fn supplement(
    data: &[u8],
    props: &mut DocumentProperties,
    warnings: &mut Vec<String>,
) -> std::result::Result<(), String> {
    let pdf = Document::load_mem(data).map_err(|_| "PDF object reader unavailable".to_owned())?;
    let catalog = pdf.catalog().map_err(|e| e.to_string())?;
    if let Ok(lang) = catalog.get_deref(b"Lang", &pdf)
        && let Ok(value) = decode_text_string(lang)
    {
        props.languages = property_values([value.as_str()])
    }
    let Ok(metadata) = catalog.get_deref(b"Metadata", &pdf) else {
        return Ok(());
    };
    let stream = metadata.as_stream().map_err(|e| e.to_string())?;
    let bytes = stream
        .get_plain_content_with_limit(16 * 1024 * 1024)
        .map_err(|e| e.to_string())?;
    let xml = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
    let tree = roxmltree::Document::parse(xml).map_err(|e| xml_warning(xml, e))?;
    let root = tree.root_element();
    for (field, ns, key) in [
        (&mut props.title, DC, "title"),
        (&mut props.subject, DC, "subject"),
        (&mut props.description, DC, "description"),
        (&mut props.publisher, DC, "publisher"),
        (&mut props.creator_application, XMP, "CreatorTool"),
        (&mut props.producer_application, PDF, "Producer"),
    ] {
        if field.is_none() {
            *field = values(root, ns, key).into_iter().next()
        }
    }
    for (field, ns, key) in [
        (&mut props.authors, DC, "creator"),
        (&mut props.keywords, PDF, "Keywords"),
        (&mut props.languages, DC, "language"),
        (&mut props.identifiers, DC, "identifier"),
    ] {
        if field.is_empty() {
            *field = values(root, ns, key)
        }
    }
    if props.keywords.is_empty() {
        props.keywords = values(root, DC, "subject")
    }
    if props.created_at.is_none() {
        props.created_at = xmp_date(root, "CreateDate", warnings)
    }
    if props.modified_at.is_none() {
        props.modified_at = xmp_date(root, "ModifyDate", warnings)
    }
    Ok(())
}
/// 读取源文件属性，Info 和 XMP 失败均不会丢失物理页数。
pub fn read_pdf_properties(doc: &PdfDocument) -> (DocumentProperties, Vec<String>) {
    let mut p = DocumentProperties {
        page_count: Some(doc.page_count()),
        page_count_kind: Some(PageCountKind::Physical),
        ..Default::default()
    };
    let mut warnings = vec![];
    let info = |name| {
        doc.metadata_field(name)
            .map(|value| value.as_deref().and_then(property_text))
    };
    let result = (|| -> docvortex_pdfium::PdfResult<()> {
        p.title = info("Title")?;
        p.authors = info("Author")?.into_iter().collect();
        p.subject = info("Subject")?;
        p.keywords = info("Keywords")?.into_iter().collect();
        p.created_at = info("CreationDate")?.and_then(|s| property_date(&s, &mut warnings));
        p.modified_at = info("ModDate")?.and_then(|s| property_date(&s, &mut warnings));
        p.creator_application = info("Creator")?;
        p.producer_application = info("Producer")?;
        Ok(())
    })();
    if let Err(e) = result {
        warnings.push(format!("PDF Info: {e}"))
    }
    if let Err(e) = supplement(doc.bytes(), &mut p, &mut warnings) {
        warnings.push(format!("PDF XMP: {e}"))
    }
    (p, warnings)
}
