//! 按同一次采样计算文字与字体证据。页内的首个触发优先，未触发时保留最有判别力的页。
use super::*;
use std::collections::BTreeSet;

#[derive(Debug, Serialize, Default)]
pub struct TextQuality {
    pub total_chars: usize,
    pub abnormal_ratio: f64,
    pub null_char_count: usize,
    pub replacement_char_count: usize,
    pub control_char_count: usize,
    pub private_use_char_count: usize,
}
#[derive(Debug, Serialize, Default)]
pub struct UnicodeMapError {
    pub total_chars: usize,
    pub unicode_map_error_count: usize,
    pub unicode_map_error_ratio: f64,
}
#[derive(Debug, Serialize, Default)]
pub struct CidUsage {
    pub triggered: bool,
    pub page_index: Option<usize>,
    pub font_names: Vec<String>,
    pub cid_font_char_count: usize,
    pub total_chars: usize,
    pub cid_font_usage_ratio: f64,
}
#[derive(Debug, Serialize, Default)]
pub struct LatinUsage {
    pub triggered: bool,
    pub page_index: Option<usize>,
    pub font_names: Vec<String>,
    pub font_char_count: usize,
    pub cjk_char_count: usize,
    pub total_chars: usize,
    pub font_usage_ratio: f64,
    pub font_cjk_ratio: f64,
}
#[derive(Debug, Serialize, Default)]
pub struct U72xx {
    pub cjk_chars: usize,
    pub u72xx_count: usize,
    pub u72xx_cjk_ratio: f64,
}
#[derive(Debug, Serialize, Default)]
pub struct CrossScript {
    pub triggered: bool,
    pub total_chars: usize,
    pub cjk_chars: usize,
    pub suspicious_chars: usize,
    pub suspicious_ratio: f64,
    pub script_counts: IndexMap<&'static str, usize>,
    pub top_scripts: Vec<(&'static str, usize)>,
    pub dense_script_count: usize,
}
#[derive(Debug, Serialize, Default)]
pub struct AsciiPunctuation {
    pub triggered: bool,
    pub page_index: Option<usize>,
    pub cleaned_text_chars: usize,
    pub ascii_punct_count: usize,
    pub ascii_punct_ratio: f64,
    pub ascii_punct_run_chars: usize,
    pub punct_run_ratio: f64,
}
#[derive(Debug, Serialize, Default)]
pub struct ClassificationSignals {
    pub text_quality: TextQuality,
    pub unicode_map_error: UnicodeMapError,
    pub cid: CidUsage,
    pub latin: LatinUsage,
    pub u72xx_text: U72xx,
    pub cross_script_text: CrossScript,
    pub sampled_ascii_punct: AsciiPunctuation,
}
/// 空样本的比例为零，保留大于一的 CID 比率以反映实际内容流。
fn ratio(n: usize, total: usize) -> f64 {
    if total == 0 {
        0.
    } else {
        n as f64 / total as f64
    }
}
/// 文字异常和字符映射错误均以 PDFium 原始字符数为分母。
fn quality(samples: &[TextSample]) -> (TextQuality, UnicodeMapError) {
    let mut q = TextQuality::default();
    let mut errors = 0;
    for s in samples {
        q.total_chars += s.char_count;
        q.null_char_count += s.null_char_count;
        q.replacement_char_count += s.replacement_char_count;
        q.control_char_count += s.control_char_count;
        q.private_use_char_count += s.private_use_char_count;
        errors += s.unicode_map_error_count;
    }
    q.abnormal_ratio = ratio(
        q.null_char_count
            + q.replacement_char_count
            + q.control_char_count
            + q.private_use_char_count,
        q.total_chars,
    );
    let total_chars = q.total_chars;
    (
        q,
        UnicodeMapError {
            total_chars,
            unicode_map_error_count: errors,
            unicode_map_error_ratio: ratio(errors, total_chars),
        },
    )
}
/// 只统计页面实绘的缺失 ToUnicode 字形，区分同名字体和未调用的资源。
fn cid(samples: &[TextSample], fonts: &FontSignals) -> CidUsage {
    let mut best = CidUsage::default();
    for s in samples {
        if s.char_count == 0 {
            continue;
        }
        let Some(u) = fonts.cid_without_to_unicode_usage.get(&s.page_index) else {
            continue;
        };
        let count = u.cid_font_char_count;
        let usage = ratio(count, s.char_count);
        let triggered = count >= 30 && usage >= 0.01;
        if triggered || (usage, count) > (best.cid_font_usage_ratio, best.cid_font_char_count) {
            best = CidUsage {
                triggered,
                page_index: Some(s.page_index),
                font_names: u.font_names.iter().cloned().collect(),
                cid_font_char_count: count,
                total_chars: s.char_count,
                cid_font_usage_ratio: usage,
            };
            if triggered {
                break;
            }
        }
    }
    best
}
/// 拉丁字体异常使用去掉自动生成空格和换行后的计数，按字体名称稳定遍历。
fn latin(samples: &[TextSample], fonts: &FontSignals) -> LatinUsage {
    let mut best = LatinUsage::default();
    let candidates = &fonts.latin_charset_with_to_unicode;
    if !candidates.triggered {
        return best;
    }
    for s in samples {
        let total_chars = s.non_generated_char_count;
        if total_chars == 0 {
            continue;
        }
        let Some(names) = candidates.page_fonts.get(&s.page_index) else {
            continue;
        };
        for key in names
            .iter()
            .map(|name| normalize(name))
            .filter(|s| !s.is_empty())
            .collect::<BTreeSet<_>>()
        {
            let n = s
                .font_non_generated_char_counts
                .get(key)
                .copied()
                .unwrap_or(0);
            if n == 0 {
                continue;
            }
            let c = s
                .font_non_generated_cjk_char_counts
                .get(key)
                .copied()
                .unwrap_or(0);
            let usage = ratio(n, total_chars);
            let cjk = ratio(c, n);
            let triggered = n >= 30 && usage >= 0.01 && cjk >= 0.8;
            if triggered
                || (cjk, usage, n)
                    > (
                        best.font_cjk_ratio,
                        best.font_usage_ratio,
                        best.font_char_count,
                    )
            {
                best = LatinUsage {
                    triggered,
                    page_index: Some(s.page_index),
                    font_names: vec![key.to_owned()],
                    font_char_count: n,
                    cjk_char_count: c,
                    total_chars,
                    font_usage_ratio: usage,
                    font_cjk_ratio: cjk,
                };
                if triggered {
                    return best;
                }
            }
        }
    }
    best
}
const SCRIPTS: &[(u32, u32, &str)] = &[
    (0x0370, 0x03ff, "Greek"),
    (0x0400, 0x052f, "Cyrillic"),
    (0x0600, 0x06ff, "Arabic"),
    (0x0700, 0x074f, "Syriac"),
    (0x0750, 0x077f, "Arabic Supplement"),
    (0x0780, 0x07bf, "Thaana"),
    (0x07c0, 0x07ff, "NKo"),
    (0x0800, 0x083f, "Samaritan"),
    (0x0840, 0x085f, "Mandaic"),
    (0x0860, 0x086f, "Syriac Supplement"),
    (0x0870, 0x089f, "Arabic Extended-B"),
    (0x0900, 0x097f, "Devanagari"),
    (0x0c80, 0x0cff, "Kannada"),
    (0x0e00, 0x0e7f, "Thai"),
    (0x1000, 0x109f, "Myanmar"),
    (0x1100, 0x11ff, "Hangul Jamo"),
    (0x1200, 0x137f, "Ethiopic"),
    (0x13a0, 0x13ff, "Cherokee"),
    (0x1400, 0x167f, "Canadian Syllabics"),
    (0x1800, 0x18af, "Mongolian"),
    (0x1a20, 0x1aaf, "Tai Tham"),
    (0x2c00, 0x2c5f, "Glagolitic"),
    (0xa000, 0xa48f, "Yi"),
];
/// 累加至少四个字符且包含不同符号的标点串，将页尾也视为分隔。
fn punct_runs(text: &str) -> usize {
    let (mut count, mut run, mut first, mut mixed) = (0, 0, 0u8, false);
    for b in text.bytes().chain([0]) {
        if b.is_ascii_punctuation() {
            if run == 0 {
                first = b
            }
            mixed |= b != first;
            run += 1;
        } else if run != 0 {
            if run >= 4 && mixed {
                count += run
            }
            run = 0;
            mixed = false;
        }
    }
    count
}
impl ClassificationSignals {
    /// 基于缓存样本给出完整证据，供批处理诊断和独立差分。
    pub fn from_samples(samples: &[TextSample], fonts: &FontSignals) -> Self {
        let (text_quality, unicode_map_error) = quality(samples);
        Self::assemble(samples, fonts, text_quality, unicode_map_error)
    }
    /// 多脚本异常按全部页累计，连续标点则保留页边界。
    fn assemble(
        samples: &[TextSample],
        fonts: &FontSignals,
        text_quality: TextQuality,
        unicode_map_error: UnicodeMapError,
    ) -> Self {
        let mut cross = CrossScript::default();
        let mut u = U72xx::default();
        let mut best = AsciiPunctuation::default();
        for sample in samples {
            let mut n = 0;
            let mut punct = 0;
            for c in sample.cleaned_text.chars() {
                n += 1;
                let code = c as u32;
                if c.is_ascii() {
                    punct += usize::from(c.is_ascii_punctuation());
                    continue;
                }
                if is_cjk(code) {
                    cross.cjk_chars += 1;
                    if (0x4e00..=0x9fff).contains(&code) {
                        u.cjk_chars += 1;
                        if (0x7280..=0x72df).contains(&code)
                            && !"犀犁犄犊犒犟犬犯状犷犹狂狄狈狐狗狙狞".contains(c)
                        {
                            u.u72xx_count += 1
                        }
                    }
                } else if let Some(&(lo, _, name)) =
                    SCRIPTS.get(SCRIPTS.partition_point(|&(_, hi, _)| hi < code))
                    && lo <= code
                {
                    cross.suspicious_chars += 1;
                    *cross.script_counts.entry(name).or_default() += 1;
                }
            }
            cross.total_chars += n;
            if !best.triggered {
                let runs = punct_runs(&sample.cleaned_text);
                let p = ratio(punct, n);
                let r = ratio(runs, n);
                let triggered = n >= 100 && p >= 0.25 && r >= 0.10;
                if triggered
                    || (r, p, n)
                        > (
                            best.punct_run_ratio,
                            best.ascii_punct_ratio,
                            best.cleaned_text_chars,
                        )
                {
                    best = AsciiPunctuation {
                        triggered,
                        page_index: Some(sample.page_index),
                        cleaned_text_chars: n,
                        ascii_punct_count: punct,
                        ascii_punct_ratio: p,
                        ascii_punct_run_chars: runs,
                        punct_run_ratio: r,
                    }
                }
            }
        }
        u.u72xx_cjk_ratio = ratio(u.u72xx_count, u.cjk_chars);
        cross.suspicious_ratio = ratio(cross.suspicious_chars, cross.total_chars);
        cross.dense_script_count = cross.script_counts.values().filter(|&&n| n >= 5).count();
        cross.top_scripts = cross.script_counts.iter().map(|(&k, &n)| (k, n)).collect();
        cross
            .top_scripts
            .sort_by_key(|&(k, n)| (std::cmp::Reverse(n), k));
        cross.top_scripts.truncate(5);
        cross.triggered = cross.total_chars >= 300
            && cross.cjk_chars >= 100
            && cross.suspicious_chars >= 120
            && cross.suspicious_ratio >= 0.18
            && cross.dense_script_count >= 3;
        Self {
            text_quality,
            unicode_map_error,
            cid: cid(samples, fonts),
            latin: latin(samples, fonts),
            u72xx_text: u,
            cross_script_text: cross,
            sampled_ascii_punct: best,
        }
    }
    /// 内容流、字体声明和字符分布任一达到阈值时保守要求 OCR。
    fn garbled(&self) -> bool {
        self.cid.triggered
            || self.latin.triggered
            || (self.text_quality.total_chars >= 300 && self.text_quality.abnormal_ratio >= 0.03)
            || (self.u72xx_text.u72xx_count >= 30 && self.u72xx_text.u72xx_cjk_ratio >= 0.026)
            || self.cross_script_text.triggered
            || self.sampled_ascii_punct.triggered
    }
}
/// 先用轻量文本证据决定是否需要读取字体，内容流无法可靠计数时返回 OCR。
fn classify_samples(
    samples: &[TextSample],
    fonts: impl FnOnce() -> Option<FontSignals>,
) -> &'static str {
    if samples.is_empty()
        || samples
            .iter()
            .map(|s| s.cleaned_text.chars().count())
            .sum::<usize>()
            < samples.len() * CHARS_THRESHOLD
    {
        return "ocr";
    }
    let (q, e) = quality(samples);
    if e.unicode_map_error_ratio >= 0.04 {
        return "ocr";
    }
    let Some(fonts) = fonts() else { return "ocr" };
    if ClassificationSignals::assemble(samples, &fonts, q, e).garbled()
        || samples.iter().any(|s| s.image_backed_ocr)
    {
        "ocr"
    } else {
        "txt"
    }
}
impl PdfDocument {
    /// 显式判别原生文字可用性，不启动推理，也不在普通取字路径隐式执行。
    pub fn classify(&self) -> PdfResult<&'static str> {
        if let Some(&cached) = self.classification.get() {
            return Ok(cached);
        }
        let kind = match self.classify_inner() {
            Ok(v) => v,
            Err(e @ (PdfError::Runtime(_) | PdfError::Font(_) | PdfError::Kernel(_))) => {
                return Err(e);
            }
            Err(_) => "ocr",
        };
        let _ = self.classification.set(kind);
        Ok(kind)
    }
    /// 极端宽高比不再读取字体或大图像，避免不必要的页面分配。
    fn classify_inner(&self) -> PdfResult<&'static str> {
        let ids = get_sample_page_indices(self.page_count(), MAX_SAMPLE_PAGES);
        if ids.is_empty() || self.extreme_page(&ids)?.is_some() {
            return Ok("ocr");
        }
        let samples = self.classification_samples(&ids)?;
        Ok(classify_samples(&samples, || self.font_signals(&ids)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// 构造指定数量的干净拉丁文本，避免测试依赖本机字体库。
    fn text(n: usize) -> TextSample {
        TextSample {
            char_count: n,
            cleaned_text: "a".repeat(n),
            non_generated_char_count: n,
            ..Default::default()
        }
    }
    /// 直接验证临界值和提前返回，低文本与损坏映射不应加载任何字体。
    #[test]
    fn early_and_abnormal() {
        let no_fonts = || panic!("字体分析不应被调用");
        let fonts = || Some(FontSignals::default());
        assert_eq!(classify_samples(&[text(49)], no_fonts), "ocr");
        assert_eq!(classify_samples(&[text(0), text(100)], fonts), "txt");
        let mut s = text(300);
        s.unicode_map_error_count = 12;
        assert_eq!(classify_samples(&[s.clone()], no_fonts), "ocr");
        s.unicode_map_error_count = 11;
        s.private_use_char_count = 8;
        assert_eq!(classify_samples(&[s.clone()], fonts), "txt");
        s.control_char_count = 1;
        assert_eq!(classify_samples(&[s], fonts), "ocr");
        assert_eq!(classify_samples(&[text(300)], || None), "ocr");
    }
    /// 重复单种标点不记做混杂噪声，尾部与行中的混合串都要计入。
    #[test]
    fn runs_and_scripts() {
        assert_eq!(punct_runs("....!!中文;;;;;abc#%/!"), 10);
        let make = |v: String| TextSample {
            cleaned_text: v,
            ..text(300)
        };
        let check = |s| classify_samples(&[make(s)], || Some(FontSignals::default()));
        assert_eq!(
            check(format!(
                "{}{}{}",
                "A".repeat(75),
                "_".repeat(15),
                "!?".repeat(5)
            )),
            "ocr"
        );
        assert_eq!(
            check(format!("{}{}", "A".repeat(75), "_".repeat(25))),
            "txt"
        );
        for (ch, want) in [("狗", "txt"), ("犂", "ocr")] {
            assert_eq!(
                check(format!("{}{}", "文".repeat(270), ch.repeat(30))),
                want
            )
        }
        assert_eq!(
            check(format!("{}{}", "文".repeat(180), "αЖก".repeat(40))),
            "ocr"
        );
        assert_eq!(
            check(format!("{}{}", "文".repeat(180), "αЖ".repeat(60))),
            "txt"
        );
    }
    /// 未引用的 CID 资源、非生成字符和单一字体占比分别验证。
    #[test]
    fn usage_thresholds() {
        let mut fonts = FontSignals::default();
        let mut s = text(3000);
        fonts.cid_without_to_unicode_usage.insert(
            0,
            FontUsage {
                font_names: ["A".to_owned()].into_iter().collect(),
                cid_font_char_count: 30,
            },
        );
        assert!(cid(std::slice::from_ref(&s), &fonts).triggered);
        s.char_count += 1;
        assert!(!cid(std::slice::from_ref(&s), &fonts).triggered);
        fonts.latin_charset_with_to_unicode.triggered = true;
        fonts
            .latin_charset_with_to_unicode
            .page_fonts
            .insert(0, ["/ABCDEF+Test".to_owned()].into_iter().collect());
        s.font_non_generated_char_counts.insert("Test".into(), 30);
        for (n, want) in [(23, false), (24, true)] {
            s.font_non_generated_cjk_char_counts
                .insert("Test".into(), n);
            assert_eq!(latin(std::slice::from_ref(&s), &fonts).triggered, want)
        }
    }
}
