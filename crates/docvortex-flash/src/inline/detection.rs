//! 从字形、字体、装饰线和 PDF 链接注释生成紧凑字符坐标上的证据。
use super::*;
use docvortex_core::inline_styles as kernel;
/// 按原字编号恢复逻辑顺序，已标出内部脚标的重排结果保留当前顺序。
pub(crate) fn ordered(line: &Item) -> Cow<'_, [Char]> {
    if line.interior_scripts.is_empty()
        && line.chars.windows(2).any(|p| p[0].char_idx > p[1].char_idx)
    {
        let mut chars = line.chars.clone();
        chars.sort_by_key(|c| c.char_idx);
        Cow::Owned(chars)
    } else {
        Cow::Borrowed(&line.chars)
    }
}
/// 将 PDF 控制符、无宽字符和连字映射到匹配用的紧凑文本。
pub(crate) fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\x02' => out.push('-'),
            '\x00'..='\x1f'
            | '\x7f'..='\u{9f}'
            | '\u{200b}'
            | '\u{2060}'
            | '\u{feff}'
            | '\u{ad}' => {}
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' => out.push_str("ft"),
            'ﬆ' => out.push_str("st"),
            _ if ucd::is_space(c) => {}
            _ => out.push(c),
        }
    }
    out
}
/// 以字体声明、有效字重和去除子集前缀的族名共同判断粗体。
pub(crate) fn bold(c: &Char) -> bool {
    let f = &c.font;
    bold_metadata(&f.name, f.flags, Some(f.weight as f64))
}
/// 字体签名只有族名和标志时，使用同一粗体准入规则。
pub(crate) fn bold_metadata(raw: &str, flags: i32, weight: Option<f64>) -> bool {
    static BOLD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)bold|demi|black|heavy|(?:^|[-_,])(?:bd|bi)(?:mt)?$|gbi$|(?:^|[-_,])w[6-9]$",
        )
        .unwrap()
    });
    let b = raw.as_bytes();
    let name = if b.get(6) == Some(&b'+') && b[..6].iter().all(u8::is_ascii_uppercase) {
        &raw[7..]
    } else {
        raw
    };
    flags & (1 << 18) != 0 || weight.is_some_and(|w| w >= 600.) || BOLD.is_match(name)
}
/// 将字体属性和有效横线送入共享样式内核，保留正文、列表和分式保护。
pub(crate) fn styles(lines: &[Item], drawings: &[PdfDrawingLine]) -> Result<Vec<PdfTextStyleLine>> {
    let mut chars = Vec::new();
    let mut rows = vec![];
    for l in lines.iter().filter(|l| l.angle % 360 == 0) {
        let Some(bbox) = geo::normalize(Some(l.bbox), true) else {
            continue;
        };
        let start = chars.len();
        for c in ordered(l).iter() {
            let fragment = normalize(&c.text);
            let marker = !fragment.is_empty()
                && fragment
                    .chars()
                    .all(|v| "•◦‣⁃▪▫●○■□∙·▶▷►▸▹\u{f0b7}".contains(v));
            chars.push(kernel::Character {
                bbox: geo::normalize(Some(c.bbox.0), true).unwrap_or_default(),
                tight: geo::normalize(c.tight_bbox.flatten(), true),
                index: chars.len(),
                fragment,
                visible: lines::printable(&c.text),
                space: !c.text.is_empty() && c.text.chars().all(ucd::is_space),
                marker,
                bold: bold(c),
            });
        }
        rows.push(kernel::Line {
            bbox,
            source: l.source_index,
            members: (start..chars.len()).collect(),
        })
    }
    let draws = drawings
        .iter()
        .filter(|d| d.orientation == Orientation::Horizontal)
        .filter_map(|d| {
            Some(kernel::Drawing {
                bbox: geo::normalize(Some(d.bbox), true)?,
                width: d.width,
            })
        })
        .collect::<Vec<_>>();
    let payload = kernel::detect(
        &chars,
        rows,
        &draws,
        [1.8, 0.2, 0.2, 0.2, 0.55, 0.5, 0.15, 0.8],
        2,
    )
    .ok_or_else(|| invalid("native inline style geometry exceeds supported range"))?;
    Ok(payload
        .into_iter()
        .map(|(bbox, text, ranges, source_index)| {
            let style_ranges = ranges
                .into_iter()
                .map(|(start, end, mask)| {
                    let styles = [
                        (1, Style::Bold),
                        (2, Style::Underline),
                        (4, Style::Strikethrough),
                    ]
                    .into_iter()
                    .filter_map(|(bit, style)| (mask & bit != 0).then_some(style))
                    .collect();
                    PdfTextStyleRange { start, end, styles }
                })
                .collect();
            PdfTextStyleLine {
                bbox,
                text,
                style_ranges,
                source_index,
            }
        })
        .collect())
}
/// 以字符中心或至少一半的面积落入注释为准，多个不同目标重合时保持原文。
fn target<'a>(bbox: Box4, links: &[&'a PdfLinkAnnotation]) -> Option<&'a str> {
    let mut matched = None;
    for l in links {
        if l.bboxes.iter().any(|&b| {
            geo::contains(b, geo::center(bbox))
                || geo::area(geo::intersection(bbox, b)) / geo::area(bbox).max(0.01) >= 0.5
        }) {
            if matched.is_some_and(|s| s != l.target.as_str()) {
                return None;
            }
            matched = Some(l.target.as_str())
        }
    }
    matched
}
/// 合并相邻同目标区间；跨越换行的链接仍由后续的正文投影消歧。
pub(crate) fn links(lines: &[Item], annotations: &[PdfLinkAnnotation]) -> Vec<PdfTextLinkLine> {
    if annotations.is_empty() {
        return vec![];
    }
    let mut result = vec![];
    for line in lines.iter().filter(|l| l.angle % 90 == 0) {
        let Some(bbox) = geo::normalize(Some(line.bbox), true) else {
            continue;
        };
        let near = annotations
            .iter()
            .filter(|a| a.bboxes.iter().any(|&r| lines::merge::intersects(bbox, r)))
            .collect::<Vec<_>>();
        if near.is_empty() {
            continue;
        }
        let mut text = String::new();
        let mut ranges = Vec::<PdfTextLinkRange>::new();
        let mut start = 0;
        for c in ordered(line).iter() {
            let fragment = normalize(&c.text);
            if fragment.is_empty() {
                continue;
            }
            let end = start + fragment.chars().count();
            if let Some(t) = geo::normalize(Some(c.bbox.0), true).and_then(|b| target(b, &near)) {
                if let Some(prev) = ranges
                    .last_mut()
                    .filter(|r| r.target == t && r.end == start)
                {
                    prev.end = end
                } else {
                    ranges.push(PdfTextLinkRange {
                        start,
                        end,
                        target: t.to_string(),
                    })
                }
            }
            text.push_str(&fragment);
            start = end;
        }
        if !ranges.is_empty() {
            result.push(PdfTextLinkLine {
                bbox,
                text,
                link_ranges: ranges,
                source_index: line.source_index,
            })
        }
    }
    result.sort_by(|a, b| {
        a.source_index
            .cmp(&b.source_index)
            .then_with(|| a.bbox[1].total_cmp(&b.bbox[1]))
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
    });
    result
}
