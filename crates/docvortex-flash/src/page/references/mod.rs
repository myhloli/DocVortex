//! 辨认编号制、作者年份制和跨页续条。文献范围采用转正前的位置，不凭年份孤立判断。
use super::*;
use unicode_normalization::UnicodeNormalization;
mod continued;
mod group;
pub(crate) use group::{entries, front};
/// 取归属判断使用的原始横坐标中点。
fn cx(b: Box4) -> f64 {
    geo::center(b)[0]
}
/// 取归属判断使用的原始纵坐标中点。
fn cy(b: Box4) -> f64 {
    geo::center(b)[1]
}
/// 计算水平行的实际字号，兼容处于修正状态的行。
fn em(l: &Item) -> f64 {
    l.height(l.bbox)
}
/// 归一化十进制数字，不要求文档使用西文数字。
fn decimal(t: &str) -> i64 {
    t.chars().fold(0, |x, c| {
        10 * x + i64::from(ucd::decimal_value(c).unwrap_or(0))
    })
}
/// 数字后方必须有可区分的非数字边界，避免把卷号的小数部分误作引用起点。
fn number(t: &str) -> Option<(i64, bool, &str)> {
    let captures = re!(r"^\s*(?:[\[［](\d{1,4})[\]］]|(\d{1,3})[.])").captures(t)?;
    let rest = &t[captures.get(0)?.end()..];
    let tail = rest.trim_start_matches(ucd::is_space);
    let tail = if tail.chars().next().is_some_and(|c| !ucd::is_decimal(c)) {
        tail
    } else if tail.len() != rest.len() {
        let pos = rest[..rest.len() - tail.len()]
            .char_indices()
            .next_back()?
            .0;
        &rest[pos..]
    } else {
        return None;
    };
    Some((
        decimal(captures.get(1).or_else(|| captures.get(2))?.as_str()),
        captures.get(1).is_some(),
        tail,
    ))
}
/// 页边行不进入文献编号的正文统计。
fn marginal(l: &Item) -> bool {
    matches!(
        l.semantic_type.as_deref(),
        Some("header" | "footer" | "page_number")
    )
}
/// 只把明确章节或结构判定为标题的行当作文献终止线。
fn title(l: &Item) -> bool {
    l.semantic_type.as_deref() == Some("paragraph_title")
        && (l.structural_title || l.explicit_section_title)
}
/// 判断附录边界，中文和英文的标志均在文献模块中共用。
fn appendix(l: &Item) -> bool {
    re!(r"(?i)^\s*(?:appendix\b|附录)").is_match(&l.text)
}
/// 当前栏到下一栏的起点之间，用明确的附录、独立标题或另一语言摘要的前置题名推断下界。
fn ending(p: &Prepared, left: f64, right: f64, top: f64, h: f64) -> f64 {
    let [w, height] = p.size;
    let abstracts = p
        .lines
        .iter()
        .filter(|l| {
            re!(r"(?i)^\s*(?:abstract|摘要)\s*[:：]").is_match(&l.text.nfkc().collect::<String>())
        })
        .map(|l| l.bbox[1])
        .collect::<Vec<_>>();
    p.lines
        .iter()
        .filter(|l| l.bbox[1] > top)
        .filter(|l| {
            let b = l.bbox;
            if (left..right).contains(&b[0])
                && (appendix(l)
                    || title(l)
                        && number(&l.text).is_none()
                        && p.lines
                            .iter()
                            .filter(|s| {
                                (left..right).contains(&s.bbox[0])
                                    && s.bbox[1] < b[1]
                                    && geo::axis_overlap(s.bbox, b, 0, true) >= 0.2
                            })
                            .all(|s| b[1] - s.bbox[3] >= 0.6 * h))
            {
                return true;
            }
            b[2] - b[0] >= 0.6 * w
                && (cx(b) - w * 0.5).abs() <= 0.05 * w
                && abstracts
                    .iter()
                    .any(|y| (2. * h..=20. * h).contains(&(y - b[3])))
                && l.text
                    .nfkc()
                    .filter(char::is_ascii_alphabetic)
                    .take(20)
                    .count()
                    == 20
                && number(&l.text).is_none()
        })
        .map(|l| l.bbox[1])
        .min_by(f64::total_cmp)
        .unwrap_or(0.94 * height)
}
/// 左缘聚类后按连续编号验证；有显式标题或上一页已建立上下文时允许更短的序列。
fn numbered(p: &mut Prepared, active: bool) -> Vec<Box4> {
    let mut candidates = p
        .lines
        .iter()
        .filter(|l| l.angle == 0 && !marginal(l))
        .filter_map(|l| number(&l.text).map(|(n, b, _)| (l, n, b)))
        .collect::<Vec<_>>();
    candidates.sort_by(|a, b| a.0.bbox[0].total_cmp(&b.0.bbox[0]));
    let mut groups = Vec::<Vec<(&Item, i64, bool)>>::new();
    for entry in candidates {
        if let Some(g) = groups.last_mut()
            && (entry.0.bbox[0] - median(g.iter().map(|v| v.0.bbox[0]).collect())).abs()
                <= 0.8 * em(entry.0)
        {
            g.push(entry)
        } else {
            groups.push(vec![entry])
        }
    }
    let minimum = if active { 2 } else { 3 };
    groups.retain_mut(|g| {
        g.sort_by(|a, b| a.0.bbox[1].total_cmp(&b.0.bbox[1]));
        if let [(first, _, true)] = g.as_slice()
            && p.lines.iter().any(|l| {
                reference_heading(&l.text)
                    && l.bbox[3] <= first.bbox[1]
                    && geo::axis_overlap(l.bbox, first.bbox, 0, true) >= 0.5
            })
        {
            return true;
        }
        g.len() >= minimum
            && g.windows(2)
                .filter(|pair| pair[1].1 == pair[0].1 + 1)
                .count()
                >= minimum - 1
            && (active || g.iter().all(|item| item.2))
    });
    if groups.is_empty() {
        return vec![];
    }
    p.bracketed = groups.iter().flatten().filter(|v| v.2).count() * 4
        >= groups.iter().map(Vec::len).sum::<usize>() * 3;
    groups.sort_by(|a, b| a[0].0.bbox[0].total_cmp(&b[0].0.bbox[0]));
    let mut regions = vec![];
    for (i, g) in groups.iter().enumerate() {
        let h = median(g.iter().map(|v| em(v.0)).collect());
        let x = median(g.iter().map(|v| v.0.bbox[0]).collect());
        let right = groups.get(i + 1).map_or(p.size[0], |g| {
            g.iter()
                .map(|v| v.0.bbox[0])
                .min_by(f64::total_cmp)
                .unwrap()
        });
        let mut top = g[0].0.bbox[1];
        if active || i > 0 {
            let floor = p
                .lines
                .iter()
                .filter(|l| (x - h..right - h).contains(&l.bbox[0]) && reference_heading(&l.text))
                .map(|l| l.bbox[3])
                .max_by(f64::total_cmp)
                .unwrap_or(0.);
            for l in &p.lines {
                let b = l.bbox;
                if (x - h..x + 3. * h).contains(&b[0])
                    && b[2] < right
                    && (floor..top).contains(&b[1])
                    && !marginal(l)
                    && !l.structural_title
                    && !l.explicit_section_title
                    && !reference_heading(&l.text)
                    && (0.85..=1.15).contains(&(em(l) / h))
                {
                    top = b[1]
                }
            }
        }
        regions.push([
            x - h,
            top - 0.2 * h,
            right - h,
            ending(p, x - h, right - h, top, h),
        ])
    }
    regions
}
/// 栏走廊按从左到右去重，保持图表与正文之间的屏障。
fn corridors<'a>(p: &Prepared, lines: impl IntoIterator<Item = &'a Item>) -> Vec<Size> {
    let boxes = p.fixed.iter().map(graphics::bbox).collect::<Vec<_>>();
    let layout = layout::evidence(lines, p.size, 0, &boxes);
    let mut result = layout
        .lanes
        .iter()
        .filter_map(|l| layout.corridor([l.left, 0., l.right, 1.]))
        .collect::<Vec<_>>();
    result.sort_by(|a, b| a.partial_cmp(b).unwrap());
    result.dedup();
    result
}
/// 无标题页须同时具有重复作者、出版年份和足够多的悬挂缩进，避免误认独立日期。
fn standalone(p: &Prepared) -> Vec<Box4> {
    let lines = p
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0 && !marginal(l) && l.semantic_type.as_deref() != Some("page_footnote")
        })
        .collect::<Vec<_>>();
    if lines.len() < 15 {
        return vec![];
    }
    let mut result = vec![];
    for [left, right] in corridors(p, lines.iter().copied()) {
        let rows = lines
            .iter()
            .copied()
            .filter(|l| (left..right).contains(&cx(l.bbox)))
            .collect::<Vec<_>>();
        if rows.len() < 15 {
            continue;
        }
        let h = median(rows.iter().map(|l| em(l)).collect());
        let b = union(rows.iter().map(|l| l.bbox)).unwrap();
        let starts = rows
            .iter()
            .filter(|l| {
                (l.bbox[0] - b[0]).abs() <= 0.4 * h
                    && l.text.matches(',').count() >= 2
                    && re!(r"^[A-Z][^,]+,\s*[A-Z]").is_match(&l.text)
            })
            .count();
        let indent = rows
            .iter()
            .filter(|l| l.bbox[0] - b[0] > 0.5 * h && l.bbox[0] - b[0] < 2. * h)
            .count();
        if indent * 3 >= rows.len()
            && (starts >= 4
                && rows
                    .iter()
                    .filter(|l| re!(r"\b(?:19|20)\d{2}[a-z]?[.]").is_match(&l.text))
                    .count()
                    >= 4
                || starts >= 3
                    && rows
                        .iter()
                        .filter(|l| re!(r"\((?:19|20)\d{2}[a-z]?\)[.]").is_match(&l.text))
                        .count()
                        >= 4)
        {
            result.push([left, b[1] - 0.2 * h, right, b[3] + 0.2 * h])
        }
    }
    result
}
/// 已经成为参考文献的原行必须从脚注分组中移除，空组不再继续传播。
fn unclaim(groups: &mut Vec<BTreeSet<i64>>, ids: &HashSet<i64>) {
    groups.retain_mut(|g| {
        g.retain(|i| !ids.contains(i));
        !g.is_empty()
    })
}
/// 按页面阅读顺序推进文献区间，上一页末条未完成时需检查下一页首行字体与缩进。
pub(crate) fn mark(pages: &mut [Prepared]) {
    let (mut active, mut numeric) = (false, false);
    for n in 0..pages.len() {
        let (prior, rest) = pages.split_at_mut(n);
        let p = &mut rest[0];
        let h = p.size[1];
        let headings = p
            .lines
            .iter()
            .filter(|l| reference_heading(&l.text))
            .map(|l| l.source_index)
            .collect::<HashSet<_>>();
        let numbered = numbered(p, numeric || !headings.is_empty());
        if let Some(last) = numbered.last() {
            active = last[3] == 0.94 * h;
            numeric = active;
            p.numbered = true;
            p.references.extend(numbered);
            for l in &mut p.lines {
                if headings.contains(&l.source_index) {
                    l.semantic_type = Some("paragraph_title".into());
                    l.structural_title = true
                }
            }
            if !headings.is_empty() {
                unclaim(&mut p.groups, &headings)
            }
            continue;
        }
        if numeric {
            active = false
        }
        numeric = false;
        if !active && headings.is_empty() {
            p.references.extend(standalone(p));
            continue;
        }
        let mut lanes = corridors(p, &p.lines);
        let mut inherited = active && !p.reference_heading;
        let mut tail = if inherited {
            prior.last().and_then(continued::tail)
        } else {
            None
        };
        if inherited && lanes.is_empty() {
            lanes.push([0., p.size[0]])
        }
        for [left, right] in lanes {
            let mut members = p
                .lines
                .iter()
                .filter(|l| (left..right).contains(&cx(l.bbox)))
                .collect::<Vec<_>>();
            members.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
            if active && inherited {
                let bottom = continued::bottom(&members, p, left, right, tail.take());
                if let Some(y) = bottom {
                    p.references.push([left, 0.055 * h, right, y])
                }
                active = bottom == Some(0.94 * h);
                if !members.iter().any(|l| headings.contains(&l.source_index)) {
                    continue;
                }
                active = false
            }
            let mut top = active.then_some(0.055 * h);
            for l in members {
                let heading = headings.contains(&l.source_index);
                if !heading && !(active && (appendix(l) || title(l))) {
                    continue;
                }
                if let Some(y) = top
                    && l.bbox[1] > y
                {
                    p.references.push([left, y, right, l.bbox[1]])
                }
                top = heading.then_some(l.bbox[3]);
                active = heading;
                if heading {
                    inherited = false
                }
            }
            if let Some(y) = top
                && y < 0.94 * h
            {
                p.references.push([left, y, right, 0.94 * h])
            }
        }
    }
}
