//! 静态资源作用域。归档优先且只读，本地访问须经过真实路径检查。
use super::*;
use crate::images;
use docvortex_common::assets::parse_image_data_uri_strict;
use docvortex_schema::{
    LinkPolicy, sanitize_hyperlink_target as sanitize, validate_remote_image_url,
};
use percent_encoding::percent_decode_str;
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use url::Url;

pub(crate) struct Part {
    pub data: Arc<[u8]>,
    pub mime: String,
    pub charset: Option<String>,
}
pub(crate) trait Archive {
    /// 用 MIME 作用域查找资源，缓存键为部件编号。
    fn find(&self, reference: &str, base: &str) -> Option<usize>;
    /// 可选资源损坏时回退，预算错误必须抛出。
    fn part(&mut self, index: usize, reference: &str) -> Result<Option<Part>>;
    /// 诊断包含来源引用，不重复输出同一失败。
    fn report(&mut self, code: &str, reference: &str);
}
#[derive(Hash, PartialEq, Eq)]
enum Key {
    Local(PathBuf),
    Mime(usize),
    Data(String),
}
pub(crate) struct Context<'a> {
    pub source: Option<Url>,
    pub base: String,
    remote: Option<Url>,
    root: Option<PathBuf>,
    local: Option<PathBuf>,
    pub anchors: Anchors,
    pub archive: Option<&'a mut dyn Archive>,
    image_size: usize,
    css_size: usize,
    images: HashMap<Key, Option<String>>,
    styles: HashMap<Key, Option<String>>,
}
/// 仅用于输入解析，解开转义后再执行作用域约束。
pub(crate) fn decode(s: &str) -> String {
    percent_decode_str(s).decode_utf8_lossy().into_owned()
}
/// 解析缺失叶路径的已存在父目录，符号链接和已有路径始终按磁盘实际目标判断。
fn resolve(path: &Path) -> Option<PathBuf> {
    let mut suffix = vec![];
    for parent in path.ancestors() {
        if let Ok(base) = parent.canonicalize() {
            return Some(
                suffix
                    .into_iter()
                    .rev()
                    .fold(base, |p, s: &std::ffi::OsStr| p.join(s)),
            );
        }
        if parent.is_symlink() {
            return None;
        }
        suffix.push(parent.file_name()?);
    }
    None
}
/// 限定为普通相对路径，保留独立查询参数交给链接投影。
fn decoded_path(s: &str) -> Option<String> {
    let raw = s.split(['?', '#']).next()?;
    if raw.starts_with('/') || raw.contains('\\') || Url::parse(s).is_ok() {
        return None;
    }
    let value = decode(raw);
    (!value.is_empty() && !value.contains(['\0', '\\']) && !Path::new(&value).is_absolute())
        .then_some(value)
}
/// 以实际读取的字节数执行预算，禁止先整份读取任意大文件。
fn read(path: &Path, max: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    File::open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut data)?;
    Ok(data)
}
/// 在 URL 中保留用户声明的来源片段和查询，不对远程资源发起请求。
fn identity(url: &Url) -> (String, String, Option<&str>) {
    (
        url[..url::Position::BeforePath].to_lowercase(),
        decode(url.path()),
        url.query(),
    )
}
impl<'a> Context<'a> {
    /// 建立一次转换专有的缓存、预算和本地根；归档不会读取同名本地文件。
    pub fn new(
        context: Option<&HtmlSourceContext>,
        base: Option<&str>,
        archive: Option<&'a mut dyn Archive>,
    ) -> Self {
        let source = context
            .and_then(|v| v.source_uri.as_deref())
            .and_then(|s| Url::parse(s.trim()).ok());
        let base = base.unwrap_or("").trim();
        let remote = Url::parse(base)
            .ok()
            .or_else(|| source.as_ref()?.join(base).ok())
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.host().is_some());
        let root = if archive.is_some() {
            None
        } else {
            context
                .and_then(|v| v.local_resource_root.as_ref())
                .and_then(|p| p.canonicalize().ok())
        };
        let local = root.as_deref().map(|p| {
            decoded_path(base)
                .and_then(|s| resolve(&p.join(s)))
                .and_then(|path| {
                    if base.ends_with('/') {
                        Some(path)
                    } else {
                        path.parent().map(Path::to_owned)
                    }
                })
                .filter(|path| path.starts_with(p))
                .unwrap_or_else(|| p.to_path_buf())
        });
        Self {
            source,
            base: base.into(),
            remote,
            root,
            local,
            archive,
            anchors: Anchors::default(),
            image_size: 0,
            css_size: 0,
            images: HashMap::new(),
            styles: HashMap::new(),
        }
    }
    /// 只有同一文档的有效片段才可指向注册节点。
    pub fn same(&self, href: &str) -> Option<String> {
        let s = sanitize(
            href,
            LinkPolicy {
                allowed_schemes: &["file", "http", "https"],
                allow_fragment: true,
                allow_relative: true,
                allow_root_relative: true,
            },
        )?;
        let fragment = if let Some(fragment) = s.strip_prefix('#')
            && (self.base.is_empty() || self.base.starts_with('#'))
        {
            decode(fragment)
        } else {
            let origin = self.source.as_ref()?;
            let target = origin.join(&self.base).ok()?.join(s).ok()?;
            if identity(origin) != identity(&target) {
                return None;
            }
            decode(target.fragment()?)
        };
        let fragment = fragment.trim();
        (!fragment.is_empty()).then(|| fragment.to_owned())
    }
    /// 只解析规范化之后仍然位于资源根内的路径。
    fn path(&self, s: &str) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        let path = decoded_path(s)?;
        if path.split('/').any(|c| c == "..") {
            return None;
        }
        let target = resolve(&self.local.as_ref()?.join(path))?;
        target.starts_with(root).then_some(target)
    }
    /// 统一计算内联、本地和 MIME 样式表的单份及累计上限。
    fn charge_css(&mut self, len: usize) -> Result<()> {
        let one = limit("html.resources.MAX_HTML_STYLESHEET_BYTES", 5 << 20);
        let all = limit("html.resources.MAX_HTML_STYLESHEET_TOTAL_BYTES", 20 << 20);
        if len > one {
            return Err(too_large(format!(
                "HTML stylesheet exceeds max_html_stylesheet_bytes={one}"
            )));
        }
        if self.css_size + len > all {
            return Err(too_large(format!(
                "HTML stylesheets exceed max_html_stylesheet_total_bytes={all}"
            )));
        }
        self.css_size += len;
        Ok(())
    }
    /// 按声明顺序加载样式和建立选择器索引。
    pub(super) fn stylesheet(&mut self, sources: &[document::StyleSource]) -> Result<Stylesheet> {
        let mut css = Stylesheet::default();
        for source in sources {
            match source {
                document::StyleSource::Inline(text) => {
                    self.charge_css(text.len())?;
                    css.add(text)
                }
                document::StyleSource::Link(href) => {
                    if let Some(text) = self.sheet(href)? {
                        css.add(&text)
                    }
                }
            }
        }
        Ok(css)
    }
    /// 本地或 MIME 的 CSS 以规范化资源身份去重；远程 CSS 不加载。
    fn sheet(&mut self, href: &str) -> Result<Option<String>> {
        let key = if let Some(archive) = &mut self.archive {
            let Some(i) = archive.find(href, &self.base) else {
                archive.report("mhtml_resource_missing", href);
                return Ok(None);
            };
            Key::Mime(i)
        } else {
            let Some(path) = self.path(href).filter(|p| p.is_file()) else {
                return Ok(None);
            };
            Key::Local(path)
        };
        if let Some(value) = self.styles.get(&key) {
            return Ok(value.clone());
        }
        let payload = match &key {
            Key::Mime(i) => {
                let archive = self.archive.as_mut().unwrap();
                archive.part(*i, href)?.and_then(|part| {
                    if part.mime != "text/css" {
                        archive.report("mhtml_resource_invalid", href);
                        return None;
                    }
                    let encoding = part
                        .charset
                        .as_deref()
                        .map(|s| {
                            encoding_rs::Encoding::for_label(s.as_bytes()).unwrap_or_else(|| {
                                archive.report("mhtml_resource_invalid", href);
                                encoding_rs::UTF_8
                            })
                        })
                        .unwrap_or(encoding_rs::UTF_8);
                    Some((part.data, encoding))
                })
            }
            Key::Local(path) => Some((
                Arc::from(read(
                    path,
                    limit("html.resources.MAX_HTML_STYLESHEET_BYTES", 5 << 20),
                )?),
                encoding_rs::UTF_8,
            )),
            Key::Data(_) => unreachable!(),
        };
        let text = if let Some((data, encoding)) = payload {
            self.charge_css(data.len())?;
            Some(encoding.decode_with_bom_removal(&data).0.into_owned())
        } else {
            None
        };
        self.styles.insert(key, text.clone());
        Ok(text)
    }
    /// 单份限制与总量分别计数；相同资源再次引用不会重复收费。
    fn cache_image(
        &mut self,
        key: Key,
        value: Option<String>,
        size: usize,
    ) -> Result<Option<Image>> {
        if value.is_some() {
            let max = limit("html.resources.MAX_HTML_IMAGE_TOTAL_BYTES", 128 << 20);
            self.image_size += size;
            if self.image_size > max {
                return Err(too_large(format!(
                    "HTML images exceed max_html_image_total_bytes={max}"
                )));
            }
        }
        self.images.insert(key, value.clone());
        Ok(value.map(Image::Inline))
    }
    /// 验证内联图片，原始 SVG 必须先经过无外部资源的光栅化。
    fn data_image(&mut self, s: &str) -> Result<Option<Image>> {
        let max = limit("html.resources.MAX_HTML_IMAGE_BYTES", 20 << 20);
        if s.len() > max * 2 {
            return Err(too_large(format!(
                "HTML image exceeds max_html_image_bytes={max}"
            )));
        }
        let key = Key::Data(s.to_owned());
        if let Some(value) = self.images.get(&key) {
            return Ok(value.clone().map(Image::Inline));
        }
        let Ok((bytes, ext)) = parse_image_data_uri_strict(s) else {
            return Ok(None);
        };
        if bytes.len() > max {
            return Err(too_large(format!(
                "HTML image exceeds max_html_image_bytes={max}"
            )));
        }
        let uri = if ext == "svg" {
            images::svg_uri(&bytes, None)
        } else {
            Some(s.into())
        };
        self.cache_image(key, uri, bytes.len())
    }
    /// 从 MIME 或受限目录读取候选图像；无效载荷不进入成功缓存。
    fn loaded(&mut self, key: Key, reference: &str) -> Result<Option<Image>> {
        if let Some(value) = self.images.get(&key) {
            return Ok(value.clone().map(Image::Inline));
        }
        let (label, max, data, svg): (&str, usize, Arc<[u8]>, bool) = match &key {
            Key::Mime(i) => {
                let Some(part) = self.archive.as_mut().unwrap().part(*i, reference)? else {
                    self.images.insert(key, None);
                    return Ok(None);
                };
                (
                    "MHTML",
                    limit("mhtml.resources.MAX_HTML_IMAGE_BYTES", 20 << 20),
                    part.data,
                    false,
                )
            }
            Key::Local(path) => {
                let max = limit("html.resources.MAX_HTML_IMAGE_BYTES", 20 << 20);
                (
                    "HTML",
                    max,
                    read(path, max)?.into(),
                    path.extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("svg")),
                )
            }
            Key::Data(_) => unreachable!(),
        };
        if data.len() > max {
            return Err(too_large(format!(
                "{label} image exceeds max_html_image_bytes={max}"
            )));
        }
        let value = if svg || images::looks_svg(&data) {
            images::svg_uri(&data, None)
        } else {
            images::raster_uri(&data)
        };
        if value.is_none()
            && let Some(archive) = &mut self.archive
        {
            archive.report("mhtml_resource_invalid", reference)
        }
        self.cache_image(key, value, data.len())
    }
}
impl Resources for Context<'_> {
    /// 只对已归档、内嵌或根目录内的图片读取内容，HTTP(S) 仅保留经验证的 URL。
    fn image(&mut self, src: &str) -> Result<Option<Image>> {
        let s = src.trim();
        if s.is_empty() {
            return Ok(None);
        }
        if s.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:")) {
            return self.data_image(s);
        }
        if let Some(archive) = &mut self.archive {
            if let Some(i) = archive.find(s, &self.base) {
                if let Some(image) = self.loaded(Key::Mime(i), s)? {
                    return Ok(Some(image));
                }
            } else {
                archive.report("mhtml_resource_missing", s)
            }
        }
        if let Ok(remote) = validate_remote_image_url(s) {
            return Ok(Some(Image::Remote(remote.into())));
        }
        if let Some(base) = &self.remote
            && let Ok(url) = base.join(s)
            && let Ok(remote) = validate_remote_image_url(url.as_str())
        {
            return Ok(Some(Image::Remote(remote.into())));
        }
        if let Some(path) = self.path(s).filter(|p| p.is_file()) {
            return self.loaded(Key::Local(path), s);
        }
        Ok(None)
    }
    /// 先尝试同文档锚点，再解析显式外部 URL、相对站点地址与受限本地路径。
    fn link(&mut self, href: &str) -> Option<String> {
        let mut s = href.trim();
        let external;
        if s.starts_with("//")
            && let Some(remote) = &self.remote
        {
            external = remote.join(s).ok()?;
            s = external.as_str()
        }
        if let Some(key) = self.same(s)
            && let Some(value) = self.anchors.targets.get(&key)
        {
            return Some(format!("#{value}"));
        }
        let policy = LinkPolicy {
            allow_relative: true,
            allow_fragment: true,
            allow_root_relative: true,
            ..Default::default()
        };
        let s = sanitize(s, policy)?;
        if let Some(fragment) = s.strip_prefix('#') {
            if !self.base.is_empty() {
                let url = Url::parse(&self.base)
                    .ok()
                    .or_else(|| self.source.as_ref()?.join(&self.base).ok());
                let target = if let Some(base) = url {
                    base.join(s).ok()?.to_string()
                } else {
                    format!("{}{}", self.base.split('#').next()?, s)
                };
                return sanitize(&target, policy).map(str::to_owned);
            }
            return self
                .anchors
                .targets
                .get(fragment.trim())
                .map(|a| format!("#{a}"));
        }
        if Url::parse(s).is_ok() {
            return Some(s.to_owned());
        }
        if let Some(base) = &self.remote {
            let absolute = base.join(s).ok()?;
            return sanitize(absolute.as_str(), LinkPolicy::default()).map(str::to_owned);
        }
        let policy = LinkPolicy {
            allow_root_relative: false,
            ..policy
        };
        let path = s.split(['?', '#']).next()?;
        if let Some(root) = &self.root
            && !path.is_empty()
            && !path.starts_with('/')
        {
            let abs = self.path(s)?;
            let relative = abs.strip_prefix(root).ok()?.to_str()?;
            return sanitize(&format!("{relative}{}", &s[path.len()..]), policy).map(str::to_owned);
        }
        sanitize(s, policy).map(str::to_owned)
    }
    /// 只借用本次转换注册的锚点。
    fn anchors(&self) -> &Anchors {
        &self.anchors
    }
}
