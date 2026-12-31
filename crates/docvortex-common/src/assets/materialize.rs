//! 图片路径由原始页号和视觉父块决定，默认不会读取外部文件。
use super::{AssetStore, parse_image_data_uri_strict, validate_image_payload};
use crate::files::{commit_export_files, resolve_export_target};
use docvortex_schema::{
    Block, BlockContent, BlockType, JsonOptions, MiddleJson, Result, invalid,
    validate_image_sidecar_path,
};
use html5gum::{Token, Tokenizer};
use indexmap::IndexMap;
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::LazyLock,
};

pub type ImageResolver<'a> = dyn FnMut(&Block, usize) -> Result<Option<(Vec<u8>, String)>> + 'a;
pub type AssetResolver<'a> = dyn FnMut(&str) -> Result<Vec<u8>> + 'a;
#[derive(Default)]
pub struct MaterializeOptions<'a> {
    pub image_resolver: Option<&'a mut ImageResolver<'a>>,
    pub asset_resolver: Option<&'a mut AssetResolver<'a>>,
}

#[derive(Debug, Clone)]
pub struct MiddleJsonExportResult {
    pub middle_json: MiddleJson,
    pub json_path: PathBuf,
    pub image_paths: Vec<PathBuf>,
}

/// 以文档顺序遍历所有携带图片载荷的节点。
pub fn iter_image_payloads(block: &Block) -> impl Iterator<Item = &Block> {
    let mut pending = vec![block];
    std::iter::from_fn(move || {
        while let Some(node) = pending.pop() {
            pending.extend(node.children().iter().rev());
            if node.kind.has_payload() {
                return Some(node);
            }
        }
        None
    })
}

/// 返回扩展名，保持原来的长短后缀写法。
fn extension(path: &str) -> &str {
    Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
}

/// 路径判重使用 Unicode 默认大小写折叠，与不区分大小写的解压目标一致。
pub fn folded_path(path: &str) -> String {
    icu_casemap::CaseMapper::new()
        .fold_string(path)
        .into_owned()
}
/// 按内容复用文件名称，出现异内容重名时使用有界的独立冲突编号。
pub fn add_image(
    assets: &mut AssetStore,
    stem: &str,
    extension: &str,
    payload: impl Into<std::sync::Arc<[u8]>>,
    mut occupied: Option<&mut HashSet<String>>,
) -> Result<String> {
    let payload = payload.into();
    for attempt in 0..10_000 {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!("_duplicate_{attempt}")
        };
        let path = validate_image_sidecar_path(&format!("{stem}{suffix}.{extension}"))?;
        let old = assets.get(&path)?;
        if old.is_none()
            && occupied
                .as_ref()
                .is_some_and(|names| names.contains(&folded_path(&path)))
        {
            continue;
        }
        if old.is_none_or(|v| v == payload.as_ref()) {
            assets.add(&path, payload)?;
            if let Some(names) = occupied.as_mut() {
                names.insert(folded_path(&path));
            }
            return Ok(path);
        }
    }
    Err(invalid("Too many conflicting image assets"))
}

#[derive(Clone, Copy)]
struct Owner {
    page: usize,
    kind: BlockType,
    index: Option<usize>,
}
impl Owner {
    /// 图片本身以及主体内部的多张插图共享父块索引和原始页号。
    fn register(
        self,
        assets: &mut AssetStore,
        payload: Vec<u8>,
        ext: &str,
        ordinal: Option<usize>,
    ) -> Result<String> {
        let mut ext = ext.trim_start_matches('.').to_ascii_lowercase();
        if ext.is_empty() {
            ext = "jpg".into();
        }
        if !matches!(
            ext.as_str(),
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "svg"
        ) {
            return Err(invalid(format!("Unsupported image extension: {ext}")));
        }
        validate_image_payload(&payload, &ext)?;
        let index = self
            .index
            .ok_or_else(|| invalid("Image owner must have a block index"))?;
        let mut kind = self.kind.to_string();
        if ordinal.is_some() && self.kind != BlockType::Image {
            kind.push_str("_image");
        }
        let tail = ordinal.map_or_else(String::new, |n| format!("_{n}"));
        let stem = format!("images/page_{}_{kind}_{index}{tail}", self.page);
        add_image(assets, &stem, &ext, payload, None)
    }
}

/// 转义 HTML 正文和双引号属性中的特殊字符。
pub fn escape_html(value: &str, quote: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if quote => out.push_str("&quot;"),
            '\'' if quote => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

/// 通过 HTML5 实体解码器恢复引用值，原有尖括号在此作为字面字符。
pub fn unescape_html(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let escaped = text.replace('<', "&lt;");
    let mut out = String::new();
    for token in Tokenizer::new(escaped.as_str()).flatten() {
        if let Token::String(s) = token {
            out.push_str(&String::from_utf8_lossy(&s));
        }
    }
    out
}

/// 从首次出现的 src 取值。把属性定位与值的匹配分开，避免为长 data URI 逐字节维护捕获状态。
fn sources(content: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)<img\b(?:[^>"']|"[^"]*"|'[^']*')*?\s+src\s*=\s*([^\s>])"#).unwrap()
    });
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\A(?:"[^"]*"|'[^']*'|[^\s>]+)"#).unwrap());
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = PREFIX.captures_at(content, at)?.get(1)?.start();
        // 前缀已确认第一个非空字符。未成对的引号按原来的无引号分支保留。
        let token = TOKEN
            .find(&content[start..])
            .expect("nonempty src")
            .as_str();
        at = start + token.len();
        let quote = token.as_bytes()[0];
        let pad = usize::from(
            token.len() >= 2
                && matches!(quote, b'"' | b'\'')
                && token.as_bytes().last() == Some(&quote),
        );
        Some(start + pad..at - pad)
    })
}

/// 对原始标记中的引用值做局部替换，保留引号、其余属性、大小写与换行。
pub fn rewrite_markup_sources(
    content: &str,
    mut resolver: impl FnMut(&str, usize) -> Result<Option<String>>,
) -> Result<String> {
    let mut out = String::new();
    let mut previous = 0;
    for (i, value) in sources(content).enumerate() {
        let text = &content[value.clone()];
        let decoded;
        let source = if text.contains('&') {
            decoded = unescape_html(text);
            &decoded
        } else {
            text
        };
        if let Some(path) = resolver(source.trim(), i + 1)? {
            out.push_str(&content[previous..value.start]);
            out.push_str(&escape_html(&path, true));
            previous = value.end;
        }
    }
    out.push_str(&content[previous..]);
    Ok(out)
}

/// 一次遍历共享的独占文档副本，保留宿主显式返回空结果的语义。
fn visit(
    block: &mut Block,
    mut owner: Owner,
    assets: &mut AssetStore,
    options: &mut MaterializeOptions<'_>,
) -> Result<()> {
    use BlockType::*;
    if matches!(block.kind, Code | CodeBody | AlgorithmBody) {
        return Ok(());
    }
    if matches!(block.kind, Image | Table | Chart) {
        owner.kind = block.kind;
        owner.index = block.index;
    }
    if block.kind.has_payload() {
        let resolved = if let Some(get) = options.image_resolver.as_mut() {
            get(block, owner.page)?
        } else {
            block
                .image_base64
                .as_deref()
                .map(parse_image_data_uri_strict)
                .transpose()?
        };
        if let Some((payload, ext)) = resolved {
            block.image_path = Some(owner.register(assets, payload, &ext, None)?);
            block.image_base64 = None;
            block.image_url = None;
        } else if options.image_resolver.is_none()
            && let Some(path) = &block.image_path
            && assets.get(path)?.is_some()
        {
            block.image_url = None;
        }
    }
    if matches!(block.kind, ImageBody | TableBody | ChartBody)
        && let BlockContent::Text(text) = &mut block.content
        && text.contains('<')
    {
        static SCHEME: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:").unwrap());
        *text = rewrite_markup_sources(text, |source, ordinal| {
            let (payload, ext) = if source.starts_with("data:") {
                parse_image_data_uri_strict(source)?
            } else if !SCHEME.is_match(source)
                && let Some(get) = options.asset_resolver.as_mut()
            {
                let path =
                    validate_image_sidecar_path(&percent_decode_str(source).decode_utf8_lossy())?;
                (get(&path)?, extension(&path).to_owned())
            } else {
                return Ok(None);
            };
            Ok(Some(owner.register(
                assets,
                payload,
                &ext,
                Some(ordinal),
            )?))
        })?;
    }
    for child in block.children_mut() {
        visit(child, owner, assets, options)?;
    }
    Ok(())
}

/// 分析器已拥有独占文档时无需再次深复制。
pub fn materialize_owned_images(
    mut document: MiddleJson,
    mut assets: AssetStore,
    mut options: MaterializeOptions<'_>,
) -> Result<(MiddleJson, AssetStore)> {
    for page in &mut document.pages {
        for block in &mut page.blocks {
            let owner = Owner {
                page: page.page_idx,
                kind: block.kind,
                index: block.index,
            };
            visit(block, owner, &mut assets, &mut options)?;
        }
    }
    Ok((document, assets))
}

/// 默认只物化 data URI 和已有素材。只有在提供显式回调时才读取新载荷。
pub fn materialize_middle(
    middle: &MiddleJson,
    assets: &AssetStore,
    options: MaterializeOptions<'_>,
) -> Result<(MiddleJson, AssetStore)> {
    materialize_owned_images(middle.clone(), assets.clone(), options)
}

/// 校验物化后的图片引用，仅保留 HTTP(S) 外链，不进行请求。
pub fn validate_materialized_assets(middle: &MiddleJson, assets: &AssetStore) -> Result<()> {
    let mut pending = middle
        .pages
        .iter()
        .flat_map(|p| &p.blocks)
        .collect::<Vec<_>>();
    while let Some(block) = pending.pop() {
        pending.extend(block.children());
        if let Some(path) = &block.image_path {
            validate_image_payload(assets.require(path)?, extension(path))?;
        }
        if !matches!(
            block.kind,
            BlockType::ImageBody | BlockType::TableBody | BlockType::ChartBody
        ) {
            continue;
        }
        let Some(markup) = block.text().filter(|t| t.contains('<')) else {
            continue;
        };
        let mut emitter = html5gum::DefaultEmitter::default();
        emitter.naively_switch_states(true);
        for token in Tokenizer::new_with_emitter(markup, emitter).flatten() {
            let Token::StartTag(tag) = token else {
                continue;
            };
            if &tag.name[..] != b"img" {
                continue;
            }
            let Some(value) = tag.attributes.get(&b"src"[..]) else {
                continue;
            };
            let path = String::from_utf8_lossy(value);
            if path.is_empty()
                || path.split_once(':').is_some_and(|(scheme, _)| {
                    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
                })
            {
                continue;
            }
            let data = assets
                .get(&path)?
                .ok_or_else(|| invalid(format!("Missing materialized HTML image: {path}")))?;
            validate_image_payload(data, extension(&path))?;
        }
    }
    Ok(())
}

/// 显式导出精简 Middle JSON 和新物化图片，保持调用方结果不变。
pub fn export_middle_json(
    middle: &MiddleJson,
    output_dir: &Path,
    json_name: &str,
    overwrite: bool,
) -> Result<MiddleJsonExportResult> {
    let (middle_json, assets) = materialize_middle(middle, &AssetStore::new(), Default::default())?;
    let text = middle_json.to_json(JsonOptions {
        exclude_block_fields: &["image_base64"],
        ..Default::default()
    })?;
    if text.to_ascii_lowercase().contains("data:image/") {
        return Err(invalid(
            "Exported Middle JSON still contains an inline image data URI",
        ));
    }
    let name = validate_image_sidecar_path(json_name)?;
    if assets.get(&name)?.is_some() {
        return Err(invalid(format!(
            "JSON path conflicts with an exported image: {name}"
        )));
    }
    let mut files = assets
        .iter()
        .map(|(name, data)| (name.to_owned(), data))
        .collect::<IndexMap<_, _>>();
    files.insert(name.clone(), text.as_bytes());
    commit_export_files(output_dir, &files, overwrite)?;
    let json_path = resolve_export_target(output_dir, &name)?;
    let mut image_paths = assets
        .paths()
        .map(|s| resolve_export_target(output_dir, s))
        .collect::<Result<Vec<_>>>()?;
    image_paths.sort();
    Ok(MiddleJsonExportResult {
        middle_json,
        json_path,
        image_paths,
    })
}

/// 逐一检查旧式捕获范围、Unicode、缺少引号、相邻标签与错误输入，确保不会错换属性。
#[test]
fn image_source_ranges() {
    let old = Regex::new(
        r#"(?is)<img\b(?:[^>"']|"[^"]*"|'[^']*')*?\s+src\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#,
    )
    .unwrap();
    for prefix in [
        "<img",
        "<IMG ",
        "<img-",
        "<img图",
        "<img0",
        "<img title=' src=\"z\" >'",
        "<ímg",
        "<img\nsrc= >",
        "<img src= ",
        "<img alt=\"字",
    ] {
        for separator in [
            " src=",
            "  sRc =   ",
            "\u{3000}src=\n",
            " data-src=",
            " srcset=",
            "><img src=",
        ] {
            for token in [
                "'a'",
                "x",
                "\"\"",
                "'a\n> b'",
                "'q",
                "字",
                "\"",
                "\"foo&bar\"",
                "",
                ">",
                "a\"b'c",
                "\"<img src='2'>\"",
                "''''",
                "x/>",
            ] {
                for suffix in ["", ">", "/><img src=late>", "<IMG src='x'><img src=2>"] {
                    let html = format!("正文{prefix}{separator}{token}{suffix}");
                    let expected: Vec<_> = old
                        .captures_iter(&html)
                        .map(|m| (1..=3).find_map(|i| m.get(i)).unwrap().range())
                        .collect();
                    assert_eq!(sources(&html).collect::<Vec<_>>(), expected, "{html}");
                }
            }
        }
    }
}
