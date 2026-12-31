//! 页边角色由正文行和固定容器共同判断，弱诊断与实际计分各保留自己的阈值。
use super::*;
/// 进入置信度的页边冲突需要实测行框。底缘下方的短行还需版心中有相似行。
pub(super) fn scored(bs: &Located, out: &mut Factors) {
    let margins = bs
        .iter()
        .copied()
        .filter(|p| {
            matches!(p.k, "header" | "footer") && !p.text.trim_matches(ucd::is_space).is_empty()
        })
        .collect::<Vec<_>>();
    if margins.is_empty() {
        return;
    }
    let fixed = bs
        .iter()
        .copied()
        .filter(|p| matches!(p.k, "table" | "equation"))
        .collect::<Vec<_>>();
    let lines = bs
        .iter()
        .filter(|p| prose(p.k))
        .flat_map(|p| p.lines.iter().copied())
        .collect::<Vec<_>>();
    let top = bs
        .iter()
        .filter(|p| {
            matches!(p.k, "footer" | "page_number")
                && !p.text.trim_matches(ucd::is_space).is_empty()
        })
        .map(|p| p.b[1])
        .reduce(f64::max)
        .unwrap_or(0.);
    for p in margins {
        let b = p.b;
        for q in &fixed {
            if geo::overlap(b, q.b, false) >= 0.5 {
                out.insert(
                    "marginal_overlap",
                    (
                        25,
                        format!("{} 与 {} 的排版区域重叠，页边框 {}", p.k, q.k, region(b)),
                    ),
                );
            }
        }
        if b[1] < 0.06 {
            continue;
        }
        let nearby = lines
            .iter()
            .copied()
            .filter(|&l| x_overlap(b, l) >= 0.55)
            .collect::<Vec<_>>();
        let near = |d: f64, l: Box4| (-0.25 * depth(l)..=1.5 * depth(l)).contains(&d);
        let below = nearby
            .iter()
            .copied()
            .filter(|&l| {
                near(l[1] - b[3], l)
                    && (b[3] <= 0.92
                        || l[3] < top
                        || nearby.iter().any(|&body| {
                            body[1] >= 0.06
                                && body[3] <= 0.88
                                && (body[0] - l[0]).abs() <= depth(l)
                                && (0.8..=1.25).contains(&(depth(l) / depth(body)))
                        }))
            })
            .collect::<Vec<_>>();
        if nearby
            .iter()
            .any(|&l| near(b[1] - l[3], l) && below.iter().any(|&d| x_overlap(l, d) >= 0.65))
        {
            out.insert(
                "marginal_intrusion",
                (
                    25,
                    format!("{} 插在同栏连续正文之间，页边框 {}", p.k, region(b)),
                ),
            );
        }
    }
}
/// 大括号必须同时与上方的函数头和相邻语句对齐，避免把装饰字符误报为程序末尾。
fn closing_code(bs: &Located, b: Box4) -> bool {
    let rows = bs
        .iter()
        .copied()
        .filter(|p| {
            matches!(p.k, "text" | "paragraph_title" | "doc_title")
                && (0.0..=0.14).contains(&(b[1] - p.b[3]))
        })
        .collect::<Vec<_>>();
    let top = rows
        .iter()
        .filter(|p| {
            (p.b[0] - b[0]).abs() <= 0.035
                && re!(r"^\s*[\w*&:<>,\s]+\([^{}]*\)\s*\{")
                    .is_match(p.text.split("//").next().unwrap_or_default())
        })
        .map(|p| p.b[1])
        .reduce(f64::min);
    top.is_some_and(|y| {
        rows.iter().any(|p| {
            p.b[1] >= y
                && b[1] - p.b[3] <= 0.025
                && (-0.01..=0.08).contains(&(p.b[0] - b[0]))
                && (re!(r"\breturn\b[^;]{0,100};").is_match(&p.text)
                    || re!(r"\b[\w.\[\]>-]+\s*=(?:[^=;][^;]{0,99})?;").is_match(&p.text))
        })
    })
}
/// 页脚要包含带上下标的运算式，且紧跟同栏引导句。
fn formula(bs: &Located, p: &Block, h: f64) -> bool {
    let b = p.b;
    p.scripted()
        && re!(r"[=±×÷/∑√]").is_match(&p.text)
        && bs.iter().any(|q| {
            if q.k != "text"
                || !(0.0..=1.5 * h).contains(&(b[1] - q.b[3]))
                || x_overlap(b, q.b) < 0.7
            {
                return false;
            }
            let lead = q.text.trim_end_matches(ucd::is_space);
            let start = lead.char_indices().rev().nth(99).map_or(0, |v| v.0);
            lead.ends_with([':', '：'])
                && re!(r"(?i)\b(?:equation|formula|expression)\b|公式|方程|表达式")
                    .is_match(&lead[start..])
        })
}
/// 完整诊断也记录页眉夹表、同行散块和异常大字等弱征兆。
pub(super) fn role(bs: &Located) -> Option<Risk> {
    let body = bs
        .iter()
        .copied()
        .filter(|p| prose(p.k))
        .collect::<Vec<_>>();
    let heights = body
        .iter()
        .flat_map(|p| p.lines.iter().copied().map(depth))
        .collect::<Vec<_>>();
    let h = if heights.is_empty() {
        0.014
    } else {
        median(heights).min(0.03)
    };
    let fixed = bs
        .iter()
        .copied()
        .filter(|p| matches!(p.k, "code" | "algorithm" | "table" | "equation"))
        .collect::<Vec<_>>();
    let mut best = None;
    for p in bs
        .iter()
        .filter(|p| matches!(p.k, "header" | "footer" | "page_number"))
    {
        let b = p.b;
        let t = p.text.trim_matches(ucd::is_space);
        if t.is_empty() && p.k != "page_number" {
            continue;
        }
        if let Some(q) = fixed.iter().find(|q| geo::overlap(b, q.b, false) >= 0.5) {
            return Some((
                60,
                format!("{} 与 {} 的排版区域重叠，页边框 {}", p.k, q.k, region(b)),
            ));
        }
        if p.k == "page_number" {
            continue;
        }
        if re!(r"^(?:}\s*){1,3};?$").is_match(t) && closing_code(bs, b) {
            return Some((
                30,
                format!(
                    "程序开括号和末行语句对齐，但闭花括号落入页边，区域 {}",
                    region(b)
                ),
            ));
        }
        if p.k == "footer" && formula(bs, p, h) {
            return Some((
                60,
                format!("公式引导句紧接含上下标及运算符的页脚，区域 {}", region(b)),
            ));
        }
        let y = mid(b);
        let same = body
            .iter()
            .map(|q| q.b)
            .filter(|&a| x_overlap(b, a) >= 0.55)
            .collect::<Vec<_>>();
        let above = same.iter().any(|a| a[1] < y && b[1] - a[3] <= h);
        let below = same.iter().any(|a| a[3] > y && a[1] - b[3] <= h);
        if above && below {
            return Some((
                60,
                format!("{} 插在同栏连续正文之间，页边框 {}", p.k, region(b)),
            ));
        }
        if p.k == "footer"
            && below
            && fixed.iter().any(|q| {
                q.k == "table"
                    && (0.0..=1.3 * h).contains(&(b[1] - q.b[3]))
                    && x_overlap(b, q.b) >= 0.75
            })
        {
            return Some((
                60,
                format!("页脚夹在表体与其后紧邻正文之间，页边框 {}", region(b)),
            ));
        }
        let count = bs
            .iter()
            .filter(|q| {
                (q.k == p.k || q.k == "page_number") && q.b[1] - 0.002 <= y && y <= q.b[3] + 0.002
            })
            .count();
        if count >= 4
            && same
                .iter()
                .any(|a| a[1] - 1.5 * h <= b[3] && b[1] <= a[3] + 1.5 * h)
        {
            return Some((
                60,
                format!("同一行的 {count} 个页边碎块紧邻正文，页边框 {}", region(b)),
            ));
        }
        if p.k != "header" {
            continue;
        }
        if regions::notes::CAPTION
            .captures(t)
            .is_some_and(|c| c[1].trim_matches(['.', ':', '：', ' ']).is_empty())
            && fixed.iter().any(|q| {
                q.k == "table"
                    && (0.0..=2.5 * h).contains(&(q.b[1] - b[3]))
                    && x_overlap(b, q.b) >= 0.75
            })
        {
            return Some((
                60,
                format!("页眉中的表编号与下方表格对齐，页边框 {}", region(b)),
            ));
        }
        if depth(b) >= 0.032f64.max(1.45 * h)
            && width(b) >= 0.45
            && same.iter().any(|a| (0.0..=0.08).contains(&(a[1] - b[3])))
        {
            best = Some((
                30,
                format!(
                    "正文紧邻宽幅大字页眉，页眉高占页面 {:0.1}%，区域 {}",
                    depth(b) * 100.,
                    region(b)
                ),
            ))
        }
    }
    best
}
