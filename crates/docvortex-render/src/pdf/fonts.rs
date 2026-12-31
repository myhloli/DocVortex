//! 采用和基线相同的 WinAnsi、东亚 CID 字体度量及离线 Unicode 回退字形。
use docvortex_schema::{Result, invalid};
use indexmap::IndexMap;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write,
    sync::LazyLock,
};
use subsetter::GlyphRemapper;

use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

struct Embedded {
    name: &'static str,
    bytes: &'static [u8],
    face: ttf_parser::Face<'static>,
}

impl Embedded {
    /// 只读取编译进 SDK 的字库，生成子集时复用与查字相同的原始数据。
    fn new(name: &'static str, bytes: &'static [u8]) -> Self {
        let face = ttf_parser::Face::parse(bytes, 0).expect("embedded Unicode font");
        Self { name, bytes, face }
    }
    /// 由实际绘制的字形取得真实字宽，缺字时沿用第零号字形的排版宽度。
    fn advance(&self, gid: ttf_parser::GlyphId) -> f64 {
        f64::from(self.face.glyph_hor_advance(gid).unwrap_or_default()) * 1000.
            / f64::from(self.face.units_per_em())
    }
    /// 多码位字素只采用字体能够合成的单一字形，避免拆开连接符或保留半个序列。
    fn shape(&self, text: &str) -> Option<ttf_parser::GlyphId> {
        let first = text.chars().next()?;
        if first.len_utf8() == text.len() {
            return self.face.glyph_index(first);
        }
        if text.encode_utf16().count() > 255 {
            return None;
        }
        let mut input = rustybuzz::UnicodeBuffer::new();
        input.push_str(text);
        input.set_flags(rustybuzz::BufferFlags::REMOVE_DEFAULT_IGNORABLES);
        let face = rustybuzz::Face::from_face(self.face.clone());
        let out = rustybuzz::shape(&face, &[], input);
        let [single] = out.glyph_infos() else {
            return None;
        };
        (single.glyph_id != 0).then_some(ttf_parser::GlyphId(single.glyph_id as u16))
    }
}

static UNICODE: LazyLock<Embedded> = LazyLock::new(|| {
    Embedded::new(
        "DVRSTU+DejaVuSans",
        include_bytes!("../../../../resources/pdf/DejaVuSans.ttf"),
    )
});
static MATH: LazyLock<Embedded> = LazyLock::new(|| {
    Embedded::new(
        "DVRSTU+STIXTwoMath",
        include_bytes!("../../../../resources/pdf/STIXTwoMath-Regular.ttf"),
    )
});
static CJK: LazyLock<Embedded> = LazyLock::new(|| {
    Embedded::new(
        "DVRSTU+DroidSansFallback",
        include_bytes!("../../../../resources/fonts/DroidSansFallbackFull.ttf"),
    )
});
static EMOJI: LazyLock<Embedded> = LazyLock::new(|| {
    Embedded::new(
        "DVRSTU+NotoEmoji-Regular",
        include_bytes!("../../../../resources/pdf/NotoEmoji.ttf"),
    )
});

#[derive(Deserialize)]
struct Metrics {
    name: String,
    ascent: f64,
    descent: f64,
    #[serde(default)]
    win: Vec<u16>,
    #[serde(default)]
    widths: HashMap<char, u16>,
    #[serde(default)]
    descendant: Value,
    #[serde(default)]
    encoding: String,
}
#[derive(Deserialize)]
struct Resources {
    fonts: Vec<Metrics>,
    cannot_start: String,
}
static METRICS: LazyLock<Resources> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../resources/pdf/metrics.json"))
        .expect("embedded font metrics")
});

/// 处理排版禁则，行首不得单独出现部分闭合标点。
pub(super) fn cannot_start(c: char) -> bool {
    METRICS.cannot_start.contains(c)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Font {
    Body,
    Bold,
    Italic,
    BoldItalic,
    Mono,
    MonoBold,
    MonoItalic,
    MonoBoldItalic,
    Han,
    Kana,
    Hangul,
    Unicode,
    Math,
    CjkFallback,
    Emoji,
}
/// 仅接受实际有 CP1252 映射的字符，未分配 C1 编码不作为普通字符。
fn win(c: char) -> Option<u8> {
    match c as u32 {
        160 => Some(32),
        0..=127 | 161..=255 => Some(c as u8),
        _ => {
            static SPECIAL: LazyLock<HashMap<char, u8>> = LazyLock::new(|| {
                (128..160)
                    .filter_map(|n| {
                        let bytes = [n];
                        let decoded = encoding_rs::WINDOWS_1252
                            .decode_without_bom_handling_and_without_replacement(&bytes)?;
                        let c = decoded.chars().next()?;
                        (!c.is_control()).then_some((c, n))
                    })
                    .collect()
            });
            SPECIAL.get(&c).copied()
        }
    }
}
impl Font {
    /// 先按文字范围选择 CID 字体，再按西文样式和可用编码选择回退。
    pub fn select(c: char, base: Self, bold: bool, italic: bool) -> Self {
        use Font::*;
        match c as u32 {
            0x3040..=0x30ff | 0x31f0..=0x31ff | 0xff66..=0xff9d => Kana,
            0x1100..=0x11ff | 0x3130..=0x318f | 0xac00..=0xd7af => Hangul,
            0x2e80..=0x303f
            | 0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xf900..=0xfaff
            | 0xff00..=0xff65
            | 0x20000..=0x2fa1f => Han,
            _ if c == '•' || win(c).is_none() => Unicode,
            _ => match (base == Mono, bold || base == Bold, italic) {
                (true, true, true) => MonoBoldItalic,
                (true, true, false) => MonoBold,
                (true, false, true) => MonoItalic,
                (true, false, false) => Mono,
                (false, true, true) => BoldItalic,
                (false, true, false) => Bold,
                (false, false, true) => Italic,
                (false, false, false) => Body,
            },
        }
    }
    /// 字体资源表与样式在构建时固定，索引不依赖首次出现顺序。
    fn metrics(self) -> &'static Metrics {
        &METRICS.fonts[self.min(Self::Unicode) as usize]
    }
    /// 基本字体和预定义 CID 字体由阅读器提供，其余字库按文档实际用字嵌入。
    fn embedded(self) -> Option<&'static Embedded> {
        match self {
            Self::Unicode => Some(&UNICODE),
            Self::Math => Some(&MATH),
            Self::CjkFallback => Some(&CJK),
            Self::Emoji => Some(&EMOJI),
            _ => None,
        }
    }
    /// 连续的原字形共用一个文本指令，仅在实际补字时切换字体及比例。
    pub fn runs(self, mut text: &str) -> impl Iterator<Item = Run<'_>> {
        std::iter::from_fn(move || {
            if text.is_empty() {
                return None;
            }
            if self == Self::Unicode {
                for (i, cluster) in text.grapheme_indices(true) {
                    if let Some(run) = Run::supplement(cluster) {
                        if i == 0 {
                            text = &text[cluster.len()..];
                            return Some(run);
                        }
                        let (part, rest) = text.split_at(i);
                        text = rest;
                        return Some(Run::regular(self, part));
                    }
                }
            }
            Some(Run::regular(self, std::mem::take(&mut text)))
        })
    }
    /// 图形流使用单一的文档级字体命名。
    pub fn key(self) -> usize {
        self as usize + 1
    }
    /// 返回含有中日韩文字的行是否需要采用逐字符分行。
    pub fn cjk(self) -> bool {
        matches!(self, Self::Han | Self::Kana | Self::Hangul)
    }
    /// 返回每千点字符宽度，回退字体直接查询实际字形水平推进。
    pub(super) fn advance(self, c: char) -> f64 {
        let m = self.metrics();
        if self == Self::Unicode {
            return UNICODE.advance(UNICODE.face.glyph_index(c).unwrap_or_default());
        }
        if self.cjk() {
            return f64::from(m.widths.get(&c).copied().unwrap_or(1000));
        }
        match win(c) {
            Some(b) if b >= 32 => f64::from(m.win[b as usize]),
            _ => 761.,
        }
    }
    /// 计算单字符宽度，保留到最终排版前的浮点精度。
    pub fn width(self, c: char, size: f64) -> f64 {
        self.advance(c) * size * 0.001
    }
    /// 使用同一字体连续测量，不在单个字符后截断小数。
    #[cfg(test)]
    pub fn measure(self, s: &str, size: f64) -> f64 {
        s.chars().map(|c| self.advance(c)).sum::<f64>() * size * 0.001
    }
    /// 返回相对基线的上界和下界，用于链接热区与行内公式。
    pub fn bounds(self, size: f64) -> (f64, f64) {
        let m = self.metrics();
        (m.ascent * size / 1000., m.descent * size / 1000.)
    }
}

#[derive(Clone, Copy)]
struct Glyph {
    id: u16,
    width: f64,
}

pub(super) struct Run<'a> {
    pub font: Font,
    pub text: &'a str,
    pub scale: f64,
    pub offset: f64,
    glyph: Option<Glyph>,
}

impl<'a> Run<'a> {
    /// 原字体覆盖的连续片段无需改变字号或字距。
    fn regular(font: Font, text: &'a str) -> Self {
        Self {
            font,
            text,
            scale: 1.,
            offset: 0.,
            glyph: None,
        }
    }
    /// 只补主字体没有的字形。私用字符语义与源字体关联，不能借用其他字库的同码形状。
    fn supplement(text: &'a str) -> Option<Self> {
        if text.chars().all(|c| UNICODE.face.glyph_index(c).is_some())
            || text
                .chars()
                .any(|c| matches!(c as u32,0xe000..=0xf8ff|0xf0000..=0xffffd|0x100000..=0x10fffd))
        {
            return None;
        }
        let (font, id) = [Font::Math, Font::CjkFallback, Font::Emoji]
            .into_iter()
            .find_map(|f| Some((f, f.embedded()?.shape(text)?)))
            .or_else(|| {
                // 全半角字符无精确字形时只接受单字宽度变体，复制仍保留原始码位。
                let c = text.chars().next()?;
                if c.len_utf8() != text.len() || !('\u{ff00}'..='\u{ffef}').contains(&c) {
                    return None;
                }
                let mut normalized = text.nfkc();
                let variant = normalized.next()?;
                if normalized.next().is_some() {
                    return None;
                }
                Some((Font::Unicode, UNICODE.face.glyph_index(variant)?))
            })?;
        let slot = text.chars().map(|c| Font::Unicode.advance(c)).sum::<f64>();
        if slot == 0. {
            return None;
        }
        // 全角字库常在两侧保留过多空白。限制基点左移到预留字宽的一成，防止读端判断为字形相叠。
        // 多码位连字的预留宽度可能远大于实际轮廓，保留左起点以免空白被读成空格。
        let face = &font.embedded()?.face;
        let bounds = face.glyph_bounding_box(id)?;
        let units = f64::from(face.units_per_em());
        let ink = (f64::from(bounds.x_max) - f64::from(bounds.x_min)) / units;
        let center = (f64::from(bounds.x_max) + f64::from(bounds.x_min)) * 0.5 / units;
        let available = slot / 1000.;
        let right = f64::from(bounds.x_max) / units;
        // 用同一比例缩放到字框内，避免长连字依靠多个码位的宽度占满整行高度。
        let height = (f64::from(bounds.y_max) - f64::from(bounds.y_min)) / units;
        let scale = (available / (ink / 0.9).max(right / 1.05))
            .min(0.9 / height)
            .min(1.);
        let offset = (available * 0.5 - center * scale).clamp(-available * 0.1, 0.);
        // 字形基点可能因居中向左移动，宽度需从实际基点量到预留槽末端，避免复制出多余空格。
        let width = (slot - offset * 1000.) / scale;
        Some(Self {
            font,
            text,
            scale,
            offset,
            glyph: Some(Glyph { id: id.0, width }),
        })
    }
}

#[derive(Default)]
pub(super) struct Fonts {
    used: BTreeSet<Font>,
    cid: BTreeMap<Font, IndexMap<String, Glyph>>,
}
impl Fonts {
    /// 按首次出现顺序分配 CID，复制字串和绘制字形分开存储。
    fn code(&mut self, font: Font, text: &str, glyph: Glyph, target: &mut String) -> Result<()> {
        let cid = self.cid.entry(font).or_default();
        let index = if let Some(i) = cid.get_index_of(text) {
            i
        } else {
            cid.insert_full(text.into(), glyph).0
        };
        let id = u16::try_from(index + 1)
            .map_err(|_| invalid("PDF Unicode font exceeds CID capacity"))?;
        write!(target, "{id:04X}").unwrap();
        Ok(())
    }
    /// 追加不受 PDF 字符串转义影响的十六进制字串，合成字形映回整段原始 UTF-16。
    pub fn encode(&mut self, run: &Run<'_>, target: &mut String) -> Result<()> {
        let font = run.font;
        self.used.insert(font);
        if let Some(glyph) = run.glyph {
            self.code(font, run.text, glyph, target)?;
        } else if font.cjk() {
            for v in run.text.encode_utf16() {
                write!(target, "{v:04X}").unwrap()
            }
        } else if font == Font::Unicode {
            for c in run.text.chars() {
                let id = UNICODE.face.glyph_index(c).unwrap_or_default();
                self.code(
                    font,
                    c.encode_utf8(&mut [0; 4]),
                    Glyph {
                        id: id.0,
                        width: UNICODE.advance(id),
                    },
                    target,
                )?;
            }
        } else {
            for c in run.text.chars() {
                write!(target, "{:02X}", win(c).unwrap_or(63)).unwrap()
            }
        }
        Ok(())
    }
    /// 生成实际使用的基本字体、CID 字体字典与 Unicode 子集。
    pub fn resources(&self, doc: &mut Document) -> Result<ObjectId> {
        let mut result = Dictionary::new();
        for &font in &self.used {
            let data = font.metrics();
            let item = if font.cjk() {
                dictionary! {"Type"=>"Font","Subtype"=>"Type0","BaseFont"=>data.name.as_str(),"Encoding"=>data.encoding.as_str(),"DescendantFonts"=>vec![pdf_value(&data.descendant)]}
            } else if let Some(embedded) = font.embedded() {
                self.fallback(doc, font, embedded)?
            } else {
                dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>data.name.as_str(),"Encoding"=>"WinAnsiEncoding"}
            };
            result.set(format!("F{}", font.key()), doc.add_object(item));
        }
        Ok(doc.add_object(result))
    }
    /// 绘图使用嵌入的真型字库，字形映射与复制用的 UTF-16 映射分别保存。
    fn fallback(&self, doc: &mut Document, font: Font, embedded: &Embedded) -> Result<Dictionary> {
        let base = embedded.name;
        let cid = &self.cid[&font];
        let mut map = GlyphRemapper::new();
        let mut widths = vec![];
        let mut gids = vec![0, 0];
        let mut codes = String::from(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /DV-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
        );
        for (i, (text, glyph)) in cid.iter().enumerate() {
            let id = i + 1;
            if i % 100 == 0 {
                writeln!(codes, "{} beginbfchar", (cid.len() - i).min(100)).unwrap()
            }
            let gid = map.remap(glyph.id);
            gids.extend_from_slice(&gid.to_be_bytes());
            widths.push(Object::Real(glyph.width));
            write!(codes, "<{id:04X}> <").unwrap();
            for u in text.encode_utf16() {
                write!(codes, "{u:04X}").unwrap()
            }
            codes.push_str(">\n");
            if i % 100 == 99 || i + 1 == cid.len() {
                codes.push_str("endbfchar\n")
            }
        }
        codes.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        let raw = subsetter::subset(embedded.bytes, 0, &map).map_err(|e| invalid(e.to_string()))?;
        let font_file = doc.add_object(Stream::new(dictionary! {"Length1"=>raw.len() as i64}, raw));
        let face = &embedded.face;
        let scale = |v: i16| (f64::from(v) * 1000. / f64::from(face.units_per_em())).round() as i64;
        let b = face.global_bounding_box();
        let (bbox, ascent, descent, cap) = if font == Font::Unicode {
            ([-1021, -463, 1794, 1233], 760, -240, 760)
        } else {
            (
                [b.x_min, b.y_min, b.x_max, b.y_max].map(scale),
                scale(face.ascender()),
                scale(face.descender()),
                scale(face.capital_height().unwrap_or(face.ascender())),
            )
        };
        let descriptor=doc.add_object(dictionary!{
            "Type"=>"FontDescriptor","FontName"=>base,"Flags"=>4,
            "FontBBox"=>Object::Array(bbox.into_iter().map(Object::Integer).collect()),
            "ItalicAngle"=>0,"Ascent"=>ascent,"Descent"=>descent,"CapHeight"=>cap,"StemV"=>87,"FontFile2"=>font_file
        });
        let to_unicode = doc.add_object(Stream::new(Dictionary::new(), codes.into_bytes()));
        let gid_map = doc.add_object(Stream::new(Dictionary::new(), gids));
        let descendant=doc.add_object(dictionary!{
            "Type"=>"Font","Subtype"=>"CIDFontType2","BaseFont"=>base,
            "CIDSystemInfo"=>dictionary!{"Registry"=>Object::string_literal("Adobe"),"Ordering"=>Object::string_literal("Identity"),"Supplement"=>0},
            "FontDescriptor"=>descriptor,"W"=>vec![1.into(),Object::Array(widths)],"CIDToGIDMap"=>gid_map
        });
        Ok(
            dictionary! {"Type"=>"Font","Subtype"=>"Type0","BaseFont"=>base,"Encoding"=>"Identity-H","DescendantFonts"=>vec![descendant.into()],"ToUnicode"=>to_unicode},
        )
    }
}
/// 将固定字体资源中的 PDF 名称、字符串、整数和数组提升为对应 PDF 对象。
fn pdf_value(data: &Value) -> Object {
    match data {
        Value::Object(map) => {
            let mut result = Dictionary::new();
            for (k, v) in map {
                result.set(k.as_str(), pdf_value(v))
            }
            Object::Dictionary(result)
        }
        Value::Array(a) => Object::Array(a.iter().map(pdf_value).collect()),
        Value::String(s) if s.starts_with('/') => Object::Name(s.as_bytes()[1..].to_vec()),
        Value::String(s) => Object::string_literal(&s[1..s.len() - 1]),
        Value::Number(n) => Object::Integer(n.as_i64().unwrap()),
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只为明确可绘制的字素补字，私用字符、未分配码位和未知组合保留原文。
    #[test]
    fn missing_clusters() {
        let input = "Ω￥ㄧㄨ￨⭐📚👨‍💻🧑🏽‍💻𝛼\u{f052}α";
        let runs: Vec<_> = Font::Unicode.runs(input).collect();
        assert_eq!(runs.iter().map(|r| r.text).collect::<String>(), input);
        assert_eq!(runs.len(), 11);
        assert_eq!(runs[7].text, "👨‍💻");
        assert_eq!(runs[8].text, "🧑🏽‍💻");
        assert_eq!(runs[9].font, Font::Math);
        assert!(runs.first().unwrap().glyph.is_none() && runs.last().unwrap().glyph.is_none());
        for run in &runs[1..10] {
            let glyph = run.glyph.unwrap();
            assert_ne!(glyph.id, 0);
            let slot = Font::Unicode.measure(run.text, 1.);
            let end = run.offset + glyph.width * run.scale / 1000.;
            assert!((slot - end).abs() < 1e-9);
            let face = &run.font.embedded().unwrap().face;
            let rect = face
                .glyph_bounding_box(ttf_parser::GlyphId(glyph.id))
                .unwrap();
            let unit = run.scale / f64::from(face.units_per_em());
            assert!(run.offset + f64::from(rect.x_min) * unit >= -1e-6);
            assert!(run.offset + f64::from(rect.x_max) * unit <= slot + 1e-6);
            assert!(f64::from(rect.y_max - rect.y_min) * unit <= 0.900001);
        }
        for s in ["\u{f052}", "\u{100193}", "\u{10ffff}", "👨‍\u{0378}"] {
            assert!(Run::supplement(s).is_none());
        }
    }

    /// 文档内同一组合字素复用单个 CID，映射保存完整字串，不拆开 UTF-16 代理对。
    #[test]
    fn joined_glyph_cmap() {
        let mut fonts = Fonts::default();
        let mut raw = String::new();
        for run in Font::Unicode.runs("👨‍💻👨‍💻") {
            fonts.encode(&run, &mut raw).unwrap();
        }
        assert_eq!(raw, "00010001");
        let mut doc = Document::new();
        let resources = fonts.resources(&mut doc).unwrap();
        let root = doc.get_dictionary(resources).unwrap();
        let id = root
            .get(format!("F{}", Font::Emoji.key()).as_bytes())
            .unwrap()
            .as_reference()
            .unwrap();
        let object = doc.get_dictionary(id).unwrap();
        let cmap = object.get(b"ToUnicode").unwrap().as_reference().unwrap();
        let stream = doc.get_object(cmap).unwrap().as_stream().unwrap();
        assert!(
            std::str::from_utf8(&stream.content)
                .unwrap()
                .contains("<0001> <D83DDC68200DD83DDCBB>")
        );
    }
}
