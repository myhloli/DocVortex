//! 中英双语术语、附录、并列表尾字段及高松框中文行的原生结构。
use super::*;
/// 编号行与术语行只有在其后有中文定义时才合并，直到下一编号之前保护正文。
pub(crate) fn bilingual(lines: &mut [Item]) {
    let ids = sorted(lines, (0..lines.len()).filter(|&i| lines[i].angle == 0));
    let number = |text: &str| re!(r"^\d+(?:\.\d+)+$").is_match(text.trim_matches(ucd::is_space));
    for &i in &ids {
        if lines[i].semantic_type.is_some() || !number(&lines[i].text) {
            continue;
        }
        let b = lines[i].bbox;
        let em = lines[i].effective_height.max(1.);
        let following = ids
            .iter()
            .copied()
            .filter(|&j| {
                let l = &lines[j];
                j != i
                    && l.semantic_type.is_none()
                    && (0.0..=2.5 * em).contains(&(l.bbox[1] - b[1]))
                    && (0.3 * em..=20. * em).contains(&(l.bbox[0] - b[0]))
            })
            .collect::<Vec<_>>();
        let Some(&first) = following.first() else {
            continue;
        };
        let mut title = following
            .iter()
            .copied()
            .filter(|&j| (cy(lines[j].bbox) - cy(lines[first].bbox)).abs() <= 0.35 * em)
            .collect::<Vec<_>>();
        title.sort_by(|&i, &j| lines[i].bbox[0].total_cmp(&lines[j].bbox[0]));
        let text = title
            .iter()
            .map(|&i| lines[i].text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if han(&text) == 0
            || !re!(r"[A-Za-z]{3,}").is_match(&text)
            || text.contains(['。', '；', '：', ';', ':'])
            || text.chars().count() > 140
        {
            continue;
        }
        let bottom = bounds(lines, &title)[3];
        if !ids.iter().copied().any(|j| {
            let l = &lines[j];
            j != i
                && !title.contains(&j)
                && (0.0..=2.5 * em).contains(&(l.bbox[1] - bottom))
                && l.bbox[0] >= b[0] - 0.5 * em
                && re!(r"[\u3400-\u9fff]{3,}").is_match(&l.text)
        }) {
            continue;
        }
        title.push(i);
        band(lines, &title);
        if let Some(prev) = ids
            .iter()
            .copied()
            .filter(|&j| {
                let l = &lines[j];
                l.bbox[1] < b[1] && l.semantic_type.is_none() && l.bbox[0] >= b[0] - em
            })
            .min_by(|&a, &b| lines[b].bbox[1].total_cmp(&lines[a].bbox[1]))
        {
            lines[prev].paragraph_terminal = true
        }
        let end = ids
            .iter()
            .map(|&j| &lines[j])
            .find(|l| {
                l.bbox[1] > b[1]
                    && (number(&l.text)
                        || re!(r"^\d+(?:\.\d+)*\s+\S").is_match(l.text.trim_matches(ucd::is_space)))
            })
            .map_or(f64::INFINITY, |l| l.bbox[1]);
        for &j in &ids {
            let l = &mut lines[j];
            if (bottom..end).contains(&l.bbox[1]) && l.semantic_type.is_none() {
                l.title_suppressed = true
            }
        }
    }
}
/// 只有居中的附录题名和紧随的字母节号同时出现时才提升。
pub(crate) fn appendix(lines: &mut [Item], size: Size) {
    for i in 0..lines.len() {
        let l = &lines[i];
        if l.semantic_type.is_some()
            || l.angle != 0
            || !re!(r"^附\s*录\s*[A-Z]$").is_match(l.text.trim_matches(ucd::is_space))
        {
            continue;
        }
        let b = l.bbox;
        let em = l.effective_height.max(1.);
        let members = (0..lines.len())
            .filter(|&j| {
                let v = &lines[j];
                v.angle == 0
                    && v.semantic_type.is_none()
                    && (b[1]..=b[3] + 3. * em).contains(&v.bbox[1])
                    && (cx(v.bbox) - cx(b)).abs() <= em
                    && v.bbox[2] - v.bbox[0] < 0.5 * size[0]
            })
            .collect::<Vec<_>>();
        if members.len() < 2 {
            continue;
        }
        let bottom = bounds(lines, &members)[3];
        if lines.iter().any(|v| {
            re!(r"^[A-Z]\.\d+\s+\S").is_match(&v.text)
                && (0.0..=4. * em).contains(&(v.bbox[1] - bottom))
        }) {
            band(lines, &members)
        }
    }
}
/// 表格下方多行同列短字段保留为正文，不将相邻列拼作脚注。
pub(crate) fn fields(lines: &mut [Item], tables: &[Box4]) {
    for b in tables {
        let mut ids = (0..lines.len())
            .filter(|&i| {
                let l = &lines[i];
                l.semantic_type.is_none()
                    && l.angle == 0
                    && l.bbox[1] > b[3] + 2. * l.effective_height.max(1.)
                    && (2..=14).contains(&l.text.chars().filter(|&c| !ucd::is_space(c)).count())
                    && han(&l.text) > 0
                    && !re!(r"^(?:[\d*†‡]|[一二三四五六七八九十]+[、.])")
                        .is_match(l.text.trim_matches(ucd::is_space))
            })
            .collect::<Vec<_>>();
        ids.sort_by(|&a, &b| {
            cy(lines[a].bbox)
                .total_cmp(&cy(lines[b].bbox))
                .then_with(|| lines[a].bbox[0].total_cmp(&lines[b].bbox[0]))
        });
        let mut rows: Vec<Vec<usize>> = vec![];
        for i in ids {
            if let Some(row) = rows.last_mut().filter(|r| {
                (cy(lines[i].bbox) - cy(lines[r[0]].bbox)).abs() <= 0.35 * lines[i].effective_height
            }) {
                row.push(i)
            } else {
                rows.push(vec![i])
            }
        }
        let mut bands = vec![];
        for p in rows.windows(2) {
            if p[0].len() < 2 || p[1].len() < 2 {
                continue;
            }
            let em = p
                .iter()
                .flatten()
                .map(|&i| lines[i].effective_height)
                .reduce(f64::max)
                .unwrap();
            let gap = lines[p[1][0]].bbox[1] - lines[p[0][0]].bbox[3];
            if gap > 0.
                && gap < 1.5 * em
                && p[0][..2].iter().all(|&i| {
                    p[1].iter()
                        .any(|&j| (lines[i].bbox[0] - lines[j].bbox[0]).abs() < 0.5 * em)
                })
            {
                bands.push(p)
            }
        }
        if bands.len() >= 2 {
            for &i in bands.into_iter().flatten().flatten() {
                lines[i].semantic_type = Some("text".into());
                lines[i].title_suppressed = true
            }
        }
    }
}
/// 松框膨胀时按原字墨迹合并可见范围，缺失紧框才回退到行级框。
fn visible(l: &Item) -> Box4 {
    union(l.chars.iter().filter_map(|c| c.tight_bbox.flatten())).unwrap_or_else(|| l.ink())
}
/// 利用汉字宽度恢复墨迹正常、松框异常的标题和成段正文。排版分组独立于表格视图。
pub(crate) fn cjk(lines: &mut [Item], size: Size, fixed: &[Box4], page: usize) {
    let chars = lines.iter().flat_map(|l| &l.chars);
    if !regions::inflated_chars(chars.clone()) {
        return;
    }
    let em = median(
        chars
            .filter(|c| regions::cjk(c))
            .map(|c| c.bbox[2] - c.bbox[0])
            .collect(),
    );
    let boxes = lines.iter().map(visible).collect::<Vec<_>>();
    for i in 0..lines.len() {
        let l = &mut lines[i];
        if l.angle != 0 || l.caption_start || l.title_suppressed {
            continue;
        }
        let b = boxes[i];
        let len = l.text.chars().count();
        if page > 0 && l.semantic_type.as_deref() == Some("doc_title") && len > 25 && !l.bold() {
            l.semantic_type = None
        }
        if l.semantic_type.is_some() || fixed.iter().any(|&r| geo::overlap(b, r, false) >= 0.8) {
            continue;
        }
        let numbered=re!(r"^\s*(?:\d+[.、]\s*[\u4e00-\u9fff]|[（(][一二三四五六七八九十]+[）)]|[一二三四五六七八九十]+、)").is_match(&l.text)&&len<=40&&!l.text.contains(['。','！','？',';','；']);
        let display = l.bold() && b[3] - b[1] >= 1.5 * em && len <= 40;
        if !numbered && !display || !(0.07 * size[1]..=0.92 * size[1]).contains(&cy(b)) {
            continue;
        }
        let x = l.bbox[0];
        let id = l.source_index;
        if display
            || lines.iter().enumerate().any(|(j, v)| {
                i != j
                    && v.angle == 0
                    && v.semantic_type.is_none()
                    && v.text.chars().count() >= 15
                    && boxes[j][1] > b[3]
                    && boxes[j][1] - b[3] <= 8. * em
                    && (v.bbox[0] - x).abs() <= 3. * em
            })
        {
            lines[i].section(id)
        }
    }
    let rows = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == 0
                && l.semantic_type.is_none()
                && l.paragraph_group.is_none()
                && !l.caption_start
                && (re!(r"[\u4e00-\u9fff]").find_iter(&l.text).count() >= 2
                    || l.text.trim_matches(ucd::is_space).chars().count() <= 10
                        && l.text
                            .chars()
                            .any(|c| ucd::is_alpha(c) || ucd::is_numeric(c)))
        })
        .map(|(i, line)| lines::Row {
            i,
            line,
            b: boxes[i],
            h: line.height(boxes[i]),
        })
        .collect::<Vec<_>>();
    let mut selected = vec![];
    for mut lane in lines::lanes::infer(&rows, size[0], em, true) {
        lane.rows.sort_by(|a, b| {
            a.b[1]
                .total_cmp(&b.b[1])
                .then_with(|| a.b[0].total_cmp(&b.b[0]))
        });
        let gaps = lane
            .rows
            .windows(2)
            .map(|p| p[1].b[1] - p[0].b[1])
            .filter(|d| (em..=3. * em).contains(d))
            .collect::<Vec<_>>();
        if gaps.len() < 2 {
            continue;
        }
        let pitch = median(gaps);
        for group in lane.rows.chunk_by(|a, b| {
            b.b[1] - a.b[1] <= 1.25 * pitch
                && (b.b[0] - a.b[0]).abs() <= 1.2 * em
                && a.width() >= 0.8 * (lane.right - lane.left)
                && b.line.font_signature == a.line.font_signature
        }) {
            if group.len() >= 2
                && group
                    .iter()
                    .map(|r| r.line.text.chars().count())
                    .sum::<usize>()
                    >= 35
            {
                selected.push((
                    group.iter().map(|r| r.i).collect::<Vec<_>>(),
                    1_000_000 + group[0].line.source_index,
                ))
            }
        }
    }
    for (ids, id) in selected {
        mark(lines, ids, id)
    }
}
