//! 从静态空白版式填入当前文档的 OOXML 主体、内容类型、媒体及关系。
use crate::xml::{Archive, escape};
use docvortex_schema::{Result, invalid};
use indexmap::IndexMap;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt::Write,
    io::{Cursor, Read},
    sync::{Arc, LazyLock},
};

const SHELL: &[u8] = include_bytes!("../../../../resources/docx/blank.docx");
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// 解开只读的空白版式一次，避免不同文档之间共享任何动态数据。
fn template() -> &'static IndexMap<String, Vec<u8>> {
    static PARTS: LazyLock<IndexMap<String, Vec<u8>>> = LazyLock::new(|| {
        let mut zip = zip::ZipArchive::new(Cursor::new(SHELL)).expect("embedded word template");
        let mut parts = IndexMap::new();
        for i in 0..zip.len() {
            let mut part = zip.by_index(i).unwrap();
            let mut data = Vec::with_capacity(part.size() as usize);
            part.read_to_end(&mut data).unwrap();
            parts.insert(part.name().to_owned(), data);
        }
        parts
    });
    &PARTS
}

#[derive(Default)]
pub(super) struct Package {
    links: IndexMap<(bool, String), usize>,
    images: IndexMap<[u8; 32], Media>,
    vectors: Vec<Media>,
    pub pictures: usize,
}
struct Media {
    name: String,
    ext: &'static str,
    bytes: Arc<[u8]>,
    relation: usize,
}
/// 表格内嵌图片和超链接组成一个事务，遇到非法表格时完整回滚。
pub(super) struct Savepoint(usize, usize, usize, usize);

impl Package {
    /// 保存资源表长度，原有的共享媒体和关系不会再次注册。
    pub fn mark(&self) -> Savepoint {
        Savepoint(
            self.links.len(),
            self.images.len(),
            self.vectors.len(),
            self.pictures,
        )
    }
    /// 移除失败子树独有的引用，恢复图号及后续关系顺序。
    pub fn rollback(&mut self, Savepoint(links, images, vectors, pictures): Savepoint) {
        self.links.truncate(links);
        self.images.truncate(images);
        self.vectors.truncate(vectors);
        self.pictures = pictures;
    }
    /// 空白版式已使用 1 到 8，文档关系从 9 开始，外链与包内媒体分开处理。
    pub fn relation(&mut self, target: &str, external: bool) -> usize {
        let id = self.links.len() + 9;
        *self
            .links
            .entry((external, target.to_string()))
            .or_insert(id)
    }
    /// 相同位图只存储一次，原生 SVG 使用独立部件，保留 Word 兼容图。
    pub fn picture(&mut self, bytes: Arc<[u8]>, ext: &'static str) -> usize {
        let key: [u8; 32] = Sha256::digest(&bytes).into();
        let vector = ext == "svg";
        if !vector && let Some(media) = self.images.get(&key) {
            return media.relation;
        }
        let ordinal = if vector {
            self.vectors.len()
        } else {
            self.images.len()
        } + 1;
        let name = format!("media/image{ordinal}.{ext}");
        let relation = self.relation(&name, false);
        let media = Media {
            name,
            ext,
            bytes,
            relation,
        };
        if vector {
            self.vectors.push(media)
        } else {
            self.images.insert(key, media);
        }
        relation
    }
    /// 严格按关系标识符排序部件，便于从归档定位绘图实际引用的资源。
    fn media(&self) -> Vec<&Media> {
        let mut entries: Vec<_> = self.images.values().chain(self.vectors.iter()).collect();
        entries.sort_by_key(|m| m.relation);
        entries
    }
    /// 从空白文档继承样式、主题和编号关系，新增超链接仅使用外部模式。
    fn relationships(&self, base: &str) -> String {
        let mut out = base.strip_suffix("</Relationships>").unwrap().to_owned();
        for ((external, target), id) in &self.links {
            let (rel, mode) = if *external {
                ("hyperlink", r#" TargetMode="External""#)
            } else {
                ("image", "")
            };
            write!(
                out,
                r#"<Relationship Id="rId{id}" Type="{OFFICE}/{rel}" Target="{}"{mode}/>"#,
                escape(target, true)
            )
            .unwrap()
        }
        out.push_str("</Relationships>");
        out
    }
    /// 继承默认 MIME，按扩展名增加位图类型及逐个 SVG 专用覆盖项。
    fn content_types(&self, base: &str) -> String {
        let first = base.find("<Default ").unwrap();
        let mut out = base[..first].to_owned();
        let mut defaults = BTreeMap::new();
        let mut overrides = BTreeMap::new();
        let doc = roxmltree::Document::parse(base).unwrap();
        for tag in doc.root_element().children().filter(|n| n.is_element()) {
            if let Some(ext) = tag.attribute("Extension") {
                defaults.insert(ext, &base[tag.range()]);
            } else {
                overrides.insert(
                    tag.attribute("PartName").unwrap().to_owned(),
                    base[tag.range()].to_owned(),
                );
            }
        }
        for media in self.images.values() {
            let tag = match media.ext {
                "jpg" => r#"<Default Extension="jpg" ContentType="image/jpeg"/>"#,
                "gif" => r#"<Default Extension="gif" ContentType="image/gif"/>"#,
                "bmp" => r#"<Default Extension="bmp" ContentType="image/bmp"/>"#,
                "tiff" => r#"<Default Extension="tiff" ContentType="image/tiff"/>"#,
                "png" => r#"<Default Extension="png" ContentType="image/png"/>"#,
                _ => unreachable!(),
            };
            defaults.insert(media.ext, tag);
        }
        for media in &self.vectors {
            let key = format!("/word/{}", media.name);
            let tag = format!(r#"<Override PartName="{key}" ContentType="image/svg+xml"/>"#);
            overrides.insert(key, tag);
        }
        out.extend(defaults.into_values());
        out.extend(overrides.into_values());
        out.push_str("</Types>");
        out
    }
    /// 在固定节属性之前插入正文，保留空白文档的页面几何与外观。
    pub fn finish(self, body: String) -> Result<Vec<u8>> {
        let mut archive = Archive::new(std::time::SystemTime::now().into());
        for (name, base) in template() {
            let text = || std::str::from_utf8(base).expect("static OOXML");
            match name.as_str() {
                "[Content_Types].xml" => archive.add(name, self.content_types(text()), false)?,
                "word/_rels/document.xml.rels" => {
                    archive.add(name, self.relationships(text()), false)?
                }
                "word/document.xml" => {
                    let (before, after) = text()
                        .split_once("<w:sectPr")
                        .ok_or_else(|| invalid("Invalid embedded Word section"))?;
                    let mut result = String::with_capacity(base.len() + body.len());
                    result.push_str(before);
                    result.push_str(&body);
                    result.push_str("<w:sectPr");
                    result.push_str(after);
                    archive.add(name, result, false)?;
                }
                "docProps/thumbnail.jpeg" => {
                    for media in self.media() {
                        archive.add(&format!("word/{}", media.name), &media.bytes, false)?
                    }
                    archive.add(name, base, false)?
                }
                _ => archive.add(name, base, false)?,
            }
        }
        archive.finish()
    }
}
