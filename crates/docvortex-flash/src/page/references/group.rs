//! 将悬挂缩进和连续编号投影到段组，页首作者单位使用独立的负编号。
use super::*;
/// 作者简介、出版者附注和责任编辑是书目区以外的正文。
fn postscript(text: &str) -> bool {
    re!(r"[(（]\s*\d{4}\s*[—–-]").is_match(text)&&re!(r"(?i)研究|博士|本科|教授|research|born").is_match(text)||
    re!(r"(?i)^(?:publisher[’']s\s+note|author\s+(?:information|contributions)|competing\s+interests)\b").is_match(text.trim_matches(ucd::is_space))||
    re!(r"^\s*[［\[]?\s*(?:责任编辑|编者|编辑说明)\s*[:：]").is_match(text)
}
/// 按排版行而非对象次序恢复文献条目，方括号模式下卷页数字不产生新条目。
pub(crate) fn entries(p: &mut Prepared) {
    let mut id = 0;
    for &[left, top, right, bottom] in &p.references {
        let ls = &p.lines;
        let numbered = p.numbered;
        let start =
            |l: &Item| number(&l.text).is_some_and(|(_, brackets, _)| !p.bracketed || brackets);
        let mut ids = ls
            .iter()
            .enumerate()
            .filter(|(_, l)| {
                let b = l.bbox;
                l.angle == 0
                    && (left..right).contains(&cx(b))
                    && (top..=bottom).contains(&cy(b))
                    && !marginal(l)
                    && l.semantic_type.as_deref() != Some("doc_title")
                    && (numbered || l.semantic_type.as_deref() != Some("page_footnote"))
                    && (!numbered
                        || b[2] - b[0] <= 1.15 * (right - left)
                            && l.text
                                .chars()
                                .any(|c| ucd::is_alpha(c) || ucd::is_numeric(c)))
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if ids.len() < if numbered { 1 } else { 3 } {
            continue;
        }
        let h = median(ids.iter().map(|&i| em(&ls[i])).collect());
        let edge = ids
            .iter()
            .map(|&i| ls[i].bbox[0])
            .min_by(f64::total_cmp)
            .unwrap();
        ids.sort_by(|&i, &j| {
            cy(ls[i].bbox)
                .total_cmp(&cy(ls[j].bbox))
                .then(ls[i].bbox[0].total_cmp(&ls[j].bbox[0]))
        });
        if let Some(y) = ids
            .iter()
            .filter(|&&i| postscript(&ls[i].text))
            .map(|&i| ls[i].bbox[1])
            .min_by(f64::total_cmp)
        {
            ids.retain(|&i| ls[i].bbox[1] < y)
        }
        if !ids.iter().any(|&i| (ls[i].bbox[0] - edge).abs() <= 0.5 * h) {
            continue;
        }
        let numbered = numbered && ids.iter().any(|&i| start(&ls[i]));
        if !numbered
            && ids
                .iter()
                .filter(|&&i| ls[i].bbox[0] - edge > 0.5 * h && ls[i].bbox[0] - edge < 4. * h)
                .take(2)
                .count()
                < 2
        {
            continue;
        }
        let mut rows = Vec::<Vec<usize>>::new();
        let claimed = ids
            .iter()
            .map(|&i| ls[i].source_index)
            .collect::<HashSet<_>>();
        for i in ids {
            if let Some(row) = rows.last_mut()
                && (cy(ls[i].bbox) - median(row.iter().map(|&j| cy(ls[j].bbox)).collect())).abs()
                    < 0.6 * h
            {
                row.push(i)
            } else {
                rows.push(vec![i])
            }
        }
        for (k, row) in rows.iter_mut().enumerate() {
            row.sort_by(|&i, &j| p.lines[i].bbox[0].total_cmp(&p.lines[j].bbox[0]));
            let first = &p.lines[row[0]];
            let new = start(first) || !numbered && first.bbox[0] - edge <= 0.5 * h;
            if k == 0 || new {
                id += 1
            }
            for &i in row.iter() {
                let l = &mut p.lines[i];
                l.paragraph_group = Some(id);
                if numbered {
                    l.reference_start = Some(new)
                }
                l.semantic_type = None;
                l.title_suppressed = true;
            }
        }
        unclaim(&mut p.groups, &claimed)
    }
}
/// 摘要或出版日期之前的编号机构和联系信息按负编号归组，遇到明显分隔终止。
pub(crate) fn front(ls: &mut [Item], size: Size) {
    let end = ls
        .iter()
        .filter(|l| roles::role(&l.text) == Some("abstract"))
        .map(|l| l.bbox[1])
        .min_by(f64::total_cmp)
        .or_else(|| {
            ls.iter()
                .filter(|l| {
                    re!(r"(?i)^\s*[（(]?(?:received|accepted|published)\b").is_match(&l.text)
                })
                .map(|l| l.bbox[1])
                .min_by(f64::total_cmp)
        });
    let Some(end) = end else { return };
    let mut ids = ls
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == 0 && (0.12 * size[1]..end).contains(&l.bbox[1]))
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let markers = ids
        .iter()
        .filter_map(|&i| {
            re!(r"^\s*(\d{1,2})\s+\D")
                .captures(&ls[i].text)
                .map(|m| (i, decimal(&m[1])))
        })
        .collect::<Vec<_>>();
    if markers.is_empty()||!ids.iter().any(|&i|re!(r"(?i)university|institute|department|laboratory|centre|center|大学|学院|研究所|实验室|医院").is_match(&ls[i].text)||roles::metadata(&ls[i].text)==Some("contact")){return}
    let top = markers
        .iter()
        .map(|&(i, _)| ls[i].bbox[1])
        .min_by(f64::total_cmp)
        .unwrap();
    let x = median(markers.iter().map(|&(i, _)| ls[i].bbox[0]).collect());
    let mut numbers = markers
        .into_iter()
        .map(|(i, n)| (ls[i].source_index, n))
        .collect::<HashMap<_, _>>();
    for &i in &ids {
        let l = &ls[i];
        let text = l.text.trim_matches(ucd::is_space);
        if re!(r"^\d{1,2}$").is_match(text) && (l.bbox[0] - x).abs() < l.effective_height {
            numbers.insert(l.source_index, decimal(text));
        }
    }
    ids.sort_by(|&a, &b| {
        cy(ls[a].ink())
            .total_cmp(&cy(ls[b].ink()))
            .then(ls[a].bbox[0].total_cmp(&ls[b].bbox[0]))
    });
    let mut group = None;
    let mut previous: Option<(f64, f64)> = None;
    for i in ids {
        let l = &mut ls[i];
        if l.bbox[1] < top {
            continue;
        }
        if let Some(n) = numbers.get(&l.source_index) {
            group = Some(-n)
        } else if previous.is_some_and(|(y, h)| l.bbox[1] - y > 1.5 * l.effective_height.max(h)) {
            group = None
        }
        if re!(r"(?i)^(?:received|accepted|date|draft)\b").is_match(&l.text) {
            group = None
        }
        if group.is_some() {
            l.paragraph_group = group;
            l.semantic_type = None;
            l.title_suppressed = true
        }
        previous = Some((l.bbox[3], l.effective_height))
    }
}
