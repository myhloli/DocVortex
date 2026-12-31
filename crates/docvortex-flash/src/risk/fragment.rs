//! 连续行和同一展示式被拆成多个角色时，根据实际间距与成员关系报告最早的冲突。
use super::*;
type Factor = (&'static str, String);
type Row = (Box4, String);
/// 在同栏内按行高、左缘和行尾延长连续正文或程序行链。
fn continued(rows: &mut [Row], program: bool) -> Option<(usize, Box4)> {
    rows.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
    let mut runs = rows.iter().map(|v| (1, v.0)).collect::<Vec<_>>();
    for (i, (b, t)) in rows.iter().enumerate() {
        let h = depth(*b);
        if !program && t.ends_with(['.', '。', '！', '？', '?', '!', ':', '：', '；', ';']) {
            continue;
        }
        for (j, (q, s)) in rows
            .iter()
            .enumerate()
            .skip(i + 1)
            .take_while(|(_, v)| v.0[1] <= b[3] + 0.85 * h)
        {
            if q[1] < b[3] - 0.3 * h
                || (q[0] - b[0]).abs() > if program { 0.026 } else { 0.012 }
                || !(0.65 * h..=1.55 * h).contains(&depth(*q))
            {
                continue;
            }
            if !program
                && ((q[2] - b[2]).abs() > 0.028 || s.chars().next().is_some_and(ucd::is_upper))
            {
                continue;
            }
            if runs[i].0 + 1 > runs[j].0 {
                runs[j] = (runs[i].0 + 1, runs[i].1)
            }
            let (n, first) = runs[j];
            if n >= if program { 4 } else { 5 } {
                return Some((n, geo::union_pair(first, *q)));
            }
        }
    }
    None
}
/// 两个重叠公式框必须另有同基线向外延伸的第三片才能构成交错。
fn interlocked(eqs: &[Box4]) -> Option<Box4> {
    let mut items = eqs.to_vec();
    items.sort_by(|a, b| a[1].total_cmp(&b[1]));
    for (i, &a) in items.iter().enumerate() {
        for &b in items[i + 1..].iter().take_while(|b| b[1] < a[3]) {
            if geo::overlap(a, b, true) < 0.55 {
                continue;
            }
            let r = geo::union_pair(a, b);
            for &q in &items {
                if q == a
                    || q == b
                    || y_overlap(q, r) < 0.55
                    || gap(r, q) > 0.018f64.min(0.65 * depth(r))
                {
                    continue;
                }
                if q[0] < r[0] - 0.012 || q[2] > r[2] + 0.012 {
                    return Some(geo::union_pair(r, q));
                }
            }
        }
    }
    None
}
/// 逐条标签需要与相邻长段至少五条实际行的上沿吻合。
fn detached(bs: &[Block]) -> Option<Box4> {
    let labels = bs
        .iter()
        .filter(|p| {
            p.upright()
                && matches!(p.k, "text" | "header" | "paragraph_title")
                && width(p.b) <= 0.18
                && re!(r"^\[[\w.:/-]{1,20}\]$").is_match(p.plain().trim_matches(ucd::is_space))
        })
        .map(|p| p.b)
        .collect::<Vec<_>>();
    if labels.len() < 5 {
        return None;
    }
    for p in bs
        .iter()
        .filter(|p| p.k == "text" && p.upright() && depth(p.b) > 0.22 && p.line_count() >= 10)
    {
        let b = p.b;
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        let mut n = 0;
        for l in &labels {
            if (0.0..0.05).contains(&(b[0] - l[2]))
                && (b[1] - 0.005..=b[3]).contains(&l[1])
                && p.lines.iter().any(|line| (l[1] - line[1]).abs() < 0.006)
            {
                n += 1;
                lo = lo.min(l[1]);
                hi = hi.max(l[1]);
            }
        }
        if n >= 5 && hi - lo > 0.15 {
            return Some(b);
        }
    }
    None
}
/// 同一页边对齐的宽公式需要穿过至少两组实测正文行。
fn strips(bs: &[Block], eqs: &[Box4]) -> Option<Box4> {
    let wide = eqs
        .iter()
        .copied()
        .filter(|&b| width(b) > 0.74 && b[0].min(1. - b[2]) < 0.035)
        .collect::<Vec<_>>();
    for r in &wide {
        let mut spans = wide
            .iter()
            .copied()
            .filter(|b| (r[0] - b[0]).abs() < 0.012 && (r[2] - b[2]).abs() < 0.012)
            .collect::<Vec<_>>();
        if spans.len() < 4 {
            continue;
        }
        spans.retain(|&b| {
            bs.iter()
                .filter(|p| p.k == "text")
                .flat_map(|p| &p.lines)
                .any(|&line| width(line) >= 0.35 && geo::overlap(line, b, false) > 0.55)
        });
        spans.sort_by(box_order);
        spans.dedup();
        if spans.len() >= 2 {
            return Some(geo::union_pair(spans[0], *spans.last().unwrap()));
        }
    }
    None
}
/// 只认同一基线上从左到右互不相交的多个独立裁片。
fn split_count(eqs: &[Box4], b: Box4) -> Option<usize> {
    let inside = eqs
        .iter()
        .copied()
        .filter(|&e| geo::overlap(e, b, false) >= 0.8)
        .collect::<Vec<_>>();
    for &e in &inside {
        let mut peers = inside
            .iter()
            .copied()
            .filter(|&q| y_overlap(e, q) >= 0.65)
            .collect::<Vec<_>>();
        peers.sort_by(box_order);
        if peers.len() >= 3 && peers.array_windows::<2>().all(|[a, b]| a[2] <= b[0]) {
            return Some(peers.len());
        }
    }
    None
}
/// 重复变量与上下标构成分子，下方短数字需相对分子居中。
fn fraction(terms: &[(Box4, char, bool)], denominators: &[Box4]) -> Option<Factor> {
    for &(base, c, styled) in terms {
        if !styled {
            continue;
        }
        let mut peers = terms
            .iter()
            .filter(|&&(b, s, _)| s == c && y_overlap(b, base) > 0.65)
            .map(|v| v.0)
            .collect::<Vec<_>>();
        peers.sort_by(box_order);
        if peers.len() < 3
            || peers
                .array_windows::<2>()
                .any(|[a, b]| !(0.0..=0.06).contains(&(b[0] - a[2])))
        {
            continue;
        }
        let row = geo::union_pair(peers[0], *peers.last().unwrap());
        if denominators.iter().any(|&b| {
            (0.0..=0.8 * depth(row)).contains(&(b[1] - row[3]))
                && (geo::center(b)[0] - geo::center(row)[0]).abs() < 0.13 * width(row)
        }) {
            return Some((
                "formula_ownership",
                format!(
                    "分子的 {} 个同变量项和居中分母各自散成文本，区域 {}",
                    peers.len(),
                    tuple(row)
                ),
            ));
        }
    }
    None
}

/// 行内有其他单行正文落入缺口，且同栏多次出现，才认为发生跨行误合并。
fn missing(gaps: &[(Box4, f64, f64)], rows: &[Row]) -> Option<Box4> {
    let mut split = Vec::<Box4>::new();
    for &(b, y, end) in gaps {
        if rows.iter().any(|(l, _)| {
            (l[0] - b[0]).abs() < 0.012 && x_overlap(b, *l) > 0.8 && (y..=end).contains(&mid(*l))
        }) {
            if split
                .iter()
                .any(|p| (p[0] - b[0]).abs() < 0.012 && (p[1] - b[1]).abs() < 0.18)
            {
                return Some(b);
            }
            split.push(b);
        }
    }
    None
}
/// 连续的程序语句若反复与同排右侧注释分离，视为代码被拆散。
fn separated(program: &[Row], comments: &[Box4]) -> Option<Box4> {
    let paired = program
        .iter()
        .map(|v| v.0)
        .filter(|&b| {
            comments
                .iter()
                .any(|&c| (b[2]..=b[2] + 0.28).contains(&c[0]) && y_overlap(b, c) >= 0.7)
        })
        .collect::<Vec<_>>();
    for (i, &b) in paired.iter().enumerate() {
        if paired[i..]
            .iter()
            .filter(|q| (b[0] - q[0]).abs() <= 0.02 && (b[1] - q[1]).abs() < 0.12)
            .take(3)
            .count()
            >= 3
        {
            return Some(b);
        }
    }
    None
}
/// 保持证据优先级。局部展示式冲突优先于整段程序或普通正文的分块异常。
pub(super) fn fragmented(bs: &[Block]) -> Option<Factor> {
    let eqs = bs
        .iter()
        .filter(|p| p.k == "equation" && p.valid)
        .map(|p| p.b)
        .collect::<Vec<_>>();
    if eqs.len() >= 3
        && let Some(r) = interlocked(&eqs)
    {
        return Some((
            "formula_ownership",
            format!("同一展示式的重叠裁片还与第三片横向相接，区域 {}", tuple(r)),
        ));
    }
    if bs.len() >= 6
        && let Some(r) = detached(bs)
    {
        return Some((
            "fragmented_text",
            format!(
                "多个条目标识独立而对应各项正文被合成一个跨行长框，区域 {}",
                tuple(r)
            ),
        ));
    }
    if eqs.len() >= 4
        && let Some(r) = strips(bs, &eqs)
    {
        return Some((
            "formula_ownership",
            format!("同一页边重复的宽公式裁片横穿多条正文，区域 {}", tuple(r)),
        ));
    }
    let (mut prose, mut program, mut math) = (vec![], vec![], vec![]);
    let (mut gaps, mut comments, mut denominators) = (vec![], vec![], vec![]);
    for p in bs
        .iter()
        .filter(|p| matches!(p.k, "text" | "paragraph_title" | "doc_title") && p.upright())
    {
        let b = p.b;
        let text = p.plain();
        let t = text.trim_matches(ucd::is_space);
        let n = t.chars().count();
        let lines = p.line_count();
        if eqs.len() >= 3
            && lines >= 3
            && re!(r"[∑∫∂√=±×÷∇]|\b(?:cos|sin|tan|log)\b").is_match(t)
            && let Some(m) = split_count(&eqs, b)
        {
            return Some((
                "formula_ownership",
                format!(
                    "同条展示式横向分成 {m} 个裁片，另有带运算符的多行文本穿过，区域 {}",
                    tuple(b)
                ),
            ));
        }
        if p.k == "text"
            && lines == 2
            && n >= 30
            && let &[a, q] = p.lines.as_slice()
            && x_overlap(a, q) > 0.8
            && 0.65 * depth(a) < q[1] - a[3]
            && q[1] - a[3] < 1.6 * depth(a)
        {
            gaps.push((b, a[3], q[1]))
        }
        if lines != 1 || depth(b) <= 0.003 || depth(b) >= 0.065 {
            continue;
        }
        if t.starts_with("//") {
            comments.push(b);
        }
        if n <= 180 && t.ends_with([';', '{', '}']) && diagnostics::statement(t) {
            program.push((b, t.to_owned()))
        }
        if p.k == "text"
            && n >= 15
            && !re!(r"^(?:[•▪◦◆—]|\(?[0-9一二三四五六七八九十]+[.)）、]|\[\d+\]|第.{1,5}条)")
                .is_match(t)
            && width(b) >= 0.095
            && (re!(r"[^\W\d_]+").find_iter(t).take(4).count() >= 4
                || t.chars()
                    .filter(|c| ('\u{3400}'..='\u{9fff}').contains(c))
                    .take(10)
                    .count()
                    >= 10)
        {
            prose.push((b, t.to_owned()))
        }
        if p.get("content").is_array()
            && let Some(c) = re!(r"^\d*([A-Za-zα-ωΑ-Ω])\d+$").captures(t)
        {
            math.push((b, c[1].chars().next().unwrap(), p.scripted()))
        } else if n <= 4 && re!(r"^\d+$").is_match(t) {
            denominators.push(b)
        }
    }
    if let Some(b) = missing(&gaps, &prose) {
        return Some((
            "fragmented_text",
            format!(
                "同栏多段的中间行被独立框切出，段框反复跨过缺失行，区域 {}",
                tuple(b)
            ),
        ));
    }
    if comments.len() >= 3
        && let Some(b) = separated(&program, &comments)
    {
        return Some((
            "fragmented_text",
            format!(
                "相邻程序行的语句和同行注释反复落入独立块，区域 {}",
                tuple(b)
            ),
        ));
    }
    for (rows, code, kind) in [
        (&mut program, true, "程序语句"),
        (&mut prose, false, "连续正文"),
    ] {
        if rows.len() >= 4
            && let Some((n, b)) = continued(rows, code)
        {
            return Some((
                "fragmented_text",
                format!("同栏{kind}逐行落入 {n} 个独立块，区域 {}", tuple(b)),
            ));
        }
    }
    if math.len() >= 3 && !denominators.is_empty() {
        fraction(&math, &denominators)
    } else {
        None
    }
}
