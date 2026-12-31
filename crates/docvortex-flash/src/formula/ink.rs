//! 对分段式的条件行和括号保存物理来源，缩小裁图时不改变文字内容。
use super::*;
pub(crate) type Branches = BTreeMap<i64, (i64, i64, String)>;
pub(crate) type Crops = BTreeMap<i64, (String, Box4, bool)>;

/// 对齐条件词时，从最靠近条件的左括号向外寻找本基线唯一的逗号和分支尾。
pub(crate) fn piecewise(rows: &[&Item]) -> Option<Branches> {
    let mut result = Branches::new();
    let horizontal = rows.iter().copied().filter(|l| l.angle == 0);
    for word in horizontal.clone() {
        let text = word.text.trim_matches(ucd::is_space);
        if text.chars().count() > 48
            || !re!(r"(?i)^(?:otherwise|else|if|for|where)(?:[.,]?|\s+.{1,42})$").is_match(text)
        {
            continue;
        }
        let Some([x, y]) = word
            .chars
            .iter()
            .find(|c| !c.text.trim_matches(ucd::is_space).is_empty())
            .and_then(|c| c.origin)
        else {
            continue;
        };
        let em = word.height(word.bbox);
        let peers = horizontal
            .clone()
            .filter_map(|l| {
                let d = (cy(l.bbox) - cy(word.bbox)).abs();
                (d > 0.7 * em
                    && d <= 4. * em
                    && (l.bbox[0] - x).abs() <= 0.5 * em
                    && re!(r"^(?:if|for|where|else|otherwise)\b")
                        .is_match(l.text.trim_matches(ucd::is_space)))
                .then_some(cy(l.bbox))
            })
            .collect::<Vec<_>>();
        if peers.is_empty() {
            continue;
        }
        let before = horizontal.clone().filter(|l| l.bbox[0] < x);
        let mut braces = vec![];
        let mut commas = vec![];
        for l in before {
            for c in &l.chars {
                if c.text == ","
                    && let Some([a, b]) = c.origin
                    && a < x
                    && (b - y).abs() <= 0.15 * em
                {
                    commas.push((l, a))
                }
                let Some(b) = c.tight_bbox.flatten() else {
                    continue;
                };
                if height(b) < 1.8 * em
                    || b[2] >= x
                    || !(b[1]..=b[3]).contains(&y)
                    || !peers.iter().any(|v| (b[1]..=b[3]).contains(v))
                {
                    continue;
                }
                if matches!(c.text.as_str(), "{" | "(" | "[" | "⎨" | "⎧")
                    || height(b) >= (2.2 * em).max(2. * width(b))
                        && horizontal.clone().any(|lhs| {
                            lhs.text.trim_end_matches(ucd::is_space).ends_with('=')
                                && (0.0..=1.5 * em).contains(&(b[0] - lhs.bbox[2]))
                                && (b[1]..=b[3]).contains(&cy(lhs.bbox))
                        })
                {
                    braces.push((l, b[2]))
                }
            }
        }
        braces.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (brace, left) in braces {
            let mut endings = commas.iter().filter(|(_, v)| *v >= left);
            let Some(&(branch, end)) = endings.next() else {
                continue;
            };
            if endings.next().is_some() {
                continue;
            }
            let tail = branch
                .chars
                .iter()
                .filter(|c| {
                    c.origin.is_some_and(|[a, b]| {
                        (b - y).abs() <= 0.15 * em && (left..=end).contains(&a)
                    })
                })
                .map(|c| c.text.as_str())
                .collect::<String>();
            let tail = tail.trim_matches(ucd::is_space);
            if tail.chars().count() >= 2 {
                result.insert(
                    word.source_index,
                    (brace.source_index, branch.source_index, tail.into()),
                );
                break;
            }
        }
    }
    (!result.is_empty()).then_some(result)
}
/// 只有发现宽松字框过大的分隔符时才保存逐行的原文和完整墨迹范围。
pub(crate) fn crops(rows: &[&Item]) -> Option<Crops> {
    let horizontal = rows.iter().copied().filter(|l| l.angle == 0);
    let inflated = horizontal
        .clone()
        .filter(|l| {
            l.text.contains(['(', ')', '[', ']', '{', '}'])
                && l.chars.iter().any(|c| {
                    if c.is_generated == Some(true)
                        || !matches!(c.text.as_str(), "(" | ")" | "[" | "]" | "{" | "}")
                    {
                        return false;
                    }
                    let loose =
                        geo::normalize(Some(c.loose_bbox.flatten().unwrap_or(c.bbox.0)), false);
                    tight(c)
                        .zip(loose)
                        .is_some_and(|(a, b)| 2. * height(a) <= height(b))
                })
        })
        .map(|l| l.source_index)
        .collect::<HashSet<_>>();
    if inflated.is_empty() {
        return None;
    }
    Some(
        horizontal
            .filter_map(|l| {
                let boxes = l
                    .chars
                    .iter()
                    .filter(|c| {
                        c.is_generated != Some(true)
                            && !c.text.trim_matches(ucd::is_space).is_empty()
                    })
                    .map(tight)
                    .collect::<Option<Vec<_>>>()?;
                Some((
                    l.source_index,
                    (
                        l.text.clone(),
                        union(boxes)?,
                        inflated.contains(&l.source_index),
                    ),
                ))
            })
            .collect(),
    )
}
/// 大型括号被映射为空白或控制码时，仍保留有效文字对象绘制的高墨迹框。
pub(crate) fn unmapped(chars: &[Char]) -> Vec<Box4> {
    chars
        .iter()
        .filter_map(|c| {
            if lines::printable(&c.text)
                || c.text_object_id.is_none()
                || matches!(c.text_render_mode, Some(3 | 7))
            {
                return None;
            }
            let size = c.font.size;
            let b = tight(c)?;
            (size > 0. && width(b) > 0.05 * size && height(b) > 1.5 * size).then_some(b)
        })
        .collect()
}
/// 未映射符号必须只邻接一个公式且位于它的垂直字带内，同时扩大内容框和裁剪框。
pub(crate) fn attach(blocks: &mut [Value], ink: &[Box4]) {
    for &b in ink {
        let mut matches = blocks.iter().enumerate().filter_map(|(i, v)| {
            let a = bbox(v);
            (v["type"] == "equation"
                && matches!(v["angle"].as_i64().unwrap_or(0), 0 | 180)
                && geo::axis_overlap(b, a, 1, true) >= 0.8
                && distance(b, a) <= 0.25 * height(b)
                && b[1] >= a[1] - 2.
                && b[3] <= a[3] + 2.)
                .then_some(i)
        });
        let (Some(i), None) = (matches.next(), matches.next()) else {
            continue;
        };
        let v = &mut blocks[i];
        v["bbox"] = json!(geo::union_pair(bbox(v), b));
        if !v["_tight_output_bbox"].is_null() {
            v["_tight_output_bbox"] = json!(geo::union_pair(output(v), b))
        }
    }
}
