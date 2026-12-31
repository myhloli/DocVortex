//! 检测多条独立记录被候选压成一条正文行的情况。
use super::*;
type Values = BTreeMap<usize, String>;
/// 直接比较任意长度的十进制序号，省略前导零且不受机器整数位宽限制。
fn consecutive(keys: &Values, end: &Values) -> bool {
    if keys.len() < 4 {
        return false;
    }
    let mut prev = vec![];
    for (i, key) in keys {
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        if !digits(key) || !end.get(i).is_some_and(|s| digits(s)) {
            return false;
        }
        let k = key.trim_start_matches('0');
        let current = if k.is_empty() {
            b"0".as_slice()
        } else {
            k.as_bytes()
        };
        if !prev.is_empty() {
            let mut carry = true;
            for v in prev.iter_mut().rev() {
                if *v == b'9' {
                    *v = b'0'
                } else {
                    *v += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                prev.insert(0, b'1')
            }
            if prev != current {
                return false;
            }
        }
        prev = current.to_vec()
    }
    true
}
/// 不同标签若在两列或更多列中同步出现不同的数字，则不能按一个换行单元合并。
fn sync(labels: &[(usize, &str)], cols: &BTreeMap<usize, Values>, label: usize) -> bool {
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A[+−-]?(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?\z").unwrap());
    let mut measures = vec![];
    for (_, values) in cols.range(label + 1..) {
        let nums = values
            .iter()
            .filter(|(_, s)| NUMBER.is_match(s))
            .map(|(&row, s)| (row, s.as_str()))
            .collect::<BTreeMap<_, _>>();
        if nums.len() < 2
            || nums.len() == 2 && NUMBER.is_match(&nums.values().copied().collect::<String>())
        {
            continue;
        }
        measures.push(nums)
    }
    if measures.len() < 2 {
        return false;
    }
    for (i, &(row, text)) in labels.iter().enumerate() {
        let mut seen = HashSet::new();
        for m in &measures {
            let Some(&n) = m.get(&row) else { continue };
            for &(k, other) in &labels[i + 1..] {
                if text != other && m.get(&k).is_some_and(|&v| v != n) && !seen.insert(k) {
                    return true;
                }
            }
        }
    }
    false
}
/// 整格方向可以确定，按基线拆分后仍可能有歧义。仅在失败时再判断方向，保留原错误类型及文案。
fn baseline(group: &[&Glyph], height: f64) -> Result<String> {
    let parts = cell::parts(group, height, None).ok_or_else(|| {
        invalid(match cell::direction(group) {
            None => "ambiguous cell writing direction",
            Some(0) => "invalid cell glyph geometry",
            Some(_) => "invalid table glyph geometry",
        })
    })?;
    let text: String = parts.into_iter().map(|part| part.0).collect();
    Ok(text.trim_matches(ucd::is_space).to_owned())
}

/// 从每个非合并正文格重建视觉基线，核对连续编号和同步变化的数值列。
pub(super) fn reason(c: &Candidate, t: &Text) -> Result<Option<&'static str>> {
    if t.rows.len() <= c.rows || !matches!(c.source.as_str(), "vector_grid" | "sparse_multiline") {
        return Ok(None);
    }
    let index = t
        .glyphs
        .iter()
        .map(|g| (g.source_index, g))
        .collect::<HashMap<_, _>>();
    let mut body = BTreeMap::<usize, BTreeMap<usize, Values>>::new();
    for v in &c.cells {
        if v.row == 0 || v.rowspan != 1 || v.colspan != 1 {
            continue;
        }
        let mut rows = BTreeMap::<usize, Vec<&Glyph>>::new();
        for id in &v.source_char_indices {
            let g = *index.get(id).ok_or_else(|| invalid(id.to_string()))?;
            rows.entry(g.visual_row).or_default().push(g)
        }
        if rows.len() < 2 {
            continue;
        }
        let mut values = Values::new();
        for (i, g) in rows {
            values.insert(i, baseline(&g, t.median_glyph_height)?);
        }
        body.entry(v.row).or_default().insert(v.col, values);
    }
    for cols in body.values() {
        if c.rows == 2
            && c.cols > 2
            && cols
                .get(&0)
                .zip(cols.get(&(c.cols - 1)))
                .is_some_and(|(a, b)| consecutive(a, b))
        {
            return Ok(Some("consecutive_ids_and_terminal_values"));
        }
        for (&col, values) in cols {
            let labels = values
                .iter()
                .filter(|(_, s)| s.chars().next().is_some_and(ucd::is_alpha))
                .map(|(&i, s)| (i, s.as_str()))
                .collect::<Vec<_>>();
            if labels.len() >= 2 && sync(&labels, cols, col) {
                return Ok(Some("distinct_labels_and_synchronous_measures"));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 文字为空、无法确定方向、原始坐标损坏须分别保留，不能把异常当成未找到压行。
    #[test]
    fn baseline_reports_direction_and_geometry_failures() {
        let mut glyph = Glyph {
            glyph_id: 0,
            source_index: 0,
            text: "表".into(),
            bbox: [1., 1., 7., 9.],
            visual_row: 0,
            explicit_space_before: false,
            explicit_break_before: false,
            writing_angle: Some(0),
            advance_bbox: None,
            origin: None,
            calibrated_connector: false,
        };
        assert_eq!(baseline(&[], 8.).unwrap(), "");
        assert_eq!(baseline(&[&glyph], 8.).unwrap(), "表");
        glyph.writing_angle = None;
        assert_eq!(
            baseline(&[&glyph], 8.).unwrap_err().message,
            "ambiguous cell writing direction"
        );
        glyph.bbox[0] = f64::INFINITY;
        for (angle, message) in [
            (0, "invalid cell glyph geometry"),
            (90, "invalid table glyph geometry"),
        ] {
            glyph.writing_angle = Some(angle);
            assert_eq!(baseline(&[&glyph], 8.).unwrap_err().message, message);
        }
    }
}
