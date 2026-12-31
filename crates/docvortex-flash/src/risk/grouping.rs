//! 版面分组和顺序。结构树误压扁的列表需要可见原行印证，程序和表题使用模型已有证据。
use super::*;
/// 检查是否有多个项目符合原始缩进和升序编号约束。
fn paragraph(bs: &[Block], reader: Option<&dyn Evidence>) -> Result<u32> {
    let Some(source) = reader.filter(|r| r.has_lines()) else {
        return Ok(0);
    };
    let mut candidates = vec![];
    for p in bs.iter().filter(|p| {
        p.k == "text"
            && p.get("_pdf_structure")
                .as_object()
                .is_some_and(|v| !v.is_empty())
            && depth(p.b) >= 0.1
            && p.line_count() == 1
    }) {
        if p.text.contains('\n')
            || p.get("content").as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|s| s["type"] == "line_break" || s["type"] == "hard_break")
            })
        {
            continue;
        }
        if re!(r"[•▪◦●‣]|\(?\d{1,4}[.)]")
            .find_iter(&p.text)
            .take(2)
            .count()
            == 2
        {
            candidates.push(p.text.split_whitespace().collect::<String>());
        }
    }
    if candidates.is_empty() {
        return Ok(0);
    }
    let mut starts = source
        .lines()?
        .iter()
        .map(|l| {
            let t = line_text(l);
            (
                l.bbox.0,
                t.trim_matches(ucd::is_space).to_owned(),
                t.split_whitespace().collect::<String>(),
            )
        })
        .collect::<Vec<_>>();
    starts.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
    for t in candidates {
        if tagged::physical::stacked(
            starts
                .iter()
                .filter(|(_, _, s)| t.contains(s.as_str()))
                .map(|(b, s, _)| (b[0], b[1], depth(*b), s.as_str())),
        ) {
            return Ok(25);
        }
    }
    Ok(0)
}
/// 代码被误标为标题，且紧接同缩进的独立闭括号，累计丢失的换行。
fn code(bs: &[Block]) -> usize {
    let ends = bs
        .iter()
        .filter(|p| p.upright() && p.k == "text" && matches!(p.trimmed(), "}" | "};"))
        .map(|p| p.b)
        .collect::<Vec<_>>();
    bs.iter()
        .filter(|p| {
            p.upright()
                && matches!(p.k, "paragraph_title" | "doc_title")
                && re!(r"\{[^{}]*;\s*$").is_match(&p.text)
                && ends.iter().any(|&b| {
                    let h = depth(b);
                    (b[0] - p.b[0]).abs() <= 1.1 * h
                        && (-0.3 * h..=1.6 * h).contains(&(b[1] - p.b[3]))
                })
        })
        .map(|p| p.line_count().max(1) + 1)
        .sum()
}
type Cell = (Box4, bool);
type Row = (f64, Vec<Cell>);
/// 沿题注两侧推进行组，每行至少需要三个可持续对齐的轨迹。
fn caption_rows<'a>(
    rows: impl Iterator<Item = &'a Row>,
    mut edge: f64,
    direction: f64,
    h: f64,
) -> usize {
    let mut tracks = Vec::<f64>::new();
    let mut count = 0;
    for (y, row) in rows {
        let d = direction * (y - edge);
        if d < 0. {
            continue;
        }
        if d > if count == 0 { 3. * h } else { 2.3 * h } {
            break;
        }
        let numeric = row.iter().filter(|c| c.1).count();
        if row.len() < 4 || numeric < 2 || numeric == row.len() {
            if count == 0 && row.len() >= 3 {
                continue;
            }
            break;
        }
        if row
            .array_windows::<2>()
            .any(|[a, b]| a.0[2] > b.0[0] + 0.1 * h)
        {
            break;
        }
        let edges = row
            .iter()
            .map(|&(b, value)| if value { geo::center(b)[0] } else { b[0] })
            .collect::<Vec<_>>();
        if count == 0 {
            tracks = edges
        } else {
            tracks.retain(|&x| edges.iter().any(|&v| (x - v).abs() <= h))
        }
        if tracks.len() < 3 {
            break;
        }
        edge = *y;
        count += 1;
    }
    if count >= 3 { count } else { 0 }
}
/// 独立表题附近仅凭多条混合数值行识别失去容器的表格，排除图、表和代码内部的文字。
fn table(bs: &[Block]) -> usize {
    if bs.len() < 13 {
        return 0;
    }
    let captions = bs
        .iter()
        .filter(|p| {
            p.upright()
                && matches!(
                    p.k,
                    "text" | "caption" | "table_caption" | "paragraph_title"
                )
                && regions::notes::CAPTION.is_match(&p.text)
                && annotations::strong(&p.text)
        })
        .map(|p| p.b)
        .collect::<Vec<_>>();
    if captions.is_empty() {
        return 0;
    }
    let containers = bs
        .iter()
        .filter(|p| p.valid && matches!(p.k, "image" | "table" | "chart" | "code"))
        .map(|p| p.b)
        .collect::<Vec<_>>();
    let mut cells = vec![];
    for p in bs
        .iter()
        .filter(|p| p.upright() && matches!(p.k, "text" | "paragraph_title") && p.line_count() <= 1)
    {
        let t = p.trimmed();
        if !t.is_empty()
            && t.chars().count() <= 38
            && !containers
                .iter()
                .any(|&b| geo::overlap(p.b, b, false) >= 0.5)
        {
            cells.push((
                p.b,
                re!(r"^(?:[+−–—-]?\d+(?:[.,]\d+)*(?:[%*∗])?|[−–—-])$").is_match(t),
            ));
        }
    }
    cells.sort_by(|a, b| mid(a.0).total_cmp(&mid(b.0)));
    let mut best = 0;
    for c in captions {
        let subset = cells
            .iter()
            .copied()
            .filter(|&(b, _)| {
                c[0] - 0.008 <= b[0] && b[2] <= c[2] + 0.008 && width(b) <= 0.45 * width(c)
            })
            .collect::<Vec<_>>();
        if subset.len() < 12 {
            continue;
        }
        let h = median(subset.iter().map(|v| depth(v.0)).collect());
        let mut rows = vec![];
        for cell in subset {
            let y = mid(cell.0);
            if rows.last().is_none_or(|r: &Row| y - r.0 > 0.45 * h) {
                rows.push((y, vec![]))
            }
            rows.last_mut().unwrap().1.push(cell);
        }
        for (_, row) in &mut rows {
            row.sort_by(|a, b| a.partial_cmp(b).unwrap())
        }
        best = best
            .max(caption_rows(rows.iter(), c[3], 1., h))
            .max(caption_rows(rows.iter().rev(), c[1], -1., h));
    }
    best
}
/// 同分时优先保留原始证据顺序，折叠列表、代码和表行互不叠加。
pub(super) fn loss(bs: &[Block], reader: Option<&dyn Evidence>) -> Result<Option<Risk>> {
    let mut best = (paragraph(bs, reader)?, "collapsed_paragraph");
    for (n, kind) in [
        (3 * code(bs), "lost_code_breaks"),
        (9 * table(bs), "lost_table_rows"),
    ] {
        if n > best.0 as usize {
            best = (n.min(u32::MAX as usize) as u32, kind)
        }
    }
    Ok((best.0 > 0).then(|| (best.0.min(30), best.1.to_owned())))
}
/// 同一节点的同排正文之间插入了另一个节点的脚注，末尾上标还须与远处脚注的编号吻合。
pub(super) fn displaced(bs: &[Block]) -> u32 {
    let mut points = 0;
    for [p, q, r] in bs.array_windows::<3>() {
        if [p, q, r].iter().any(|s| s.k != "text" || !s.upright()) {
            continue;
        }
        let owner = &p.get("_pdf_structure")["node_id"];
        let note = &q.get("_pdf_structure")["node_id"];
        if owner.is_null()
            || *owner == ""
            || *owner != r.get("_pdf_structure")["node_id"]
            || note.is_null()
            || *note == ""
            || owner == note
        {
            continue;
        }
        let (a, n, c) = (p.b, q.b, r.b);
        if a[3].min(c[3]) <= a[1].max(c[1])
            || n[1] <= a[3].max(c[3]) + 0.025
            || a[2].min(c[2]).min(n[2]) <= a[0].max(c[0]).max(n[0])
        {
            continue;
        }
        let Some(last) = p.get("content").as_array().and_then(|a| a.last()) else {
            continue;
        };
        if last["styles"]
            .as_array()
            .is_some_and(|styles| styles.iter().any(|v| v == "superscript"))
            && let Some(m) =
                re!(r"^([0-9]{1,3})\s+").captures(q.text.trim_start_matches(ucd::is_space))
            && last["content"]
                .as_str()
                .is_some_and(|t| t.trim_matches(ucd::is_space) == &m[1])
        {
            points += 3;
        }
    }
    points.min(9)
}
