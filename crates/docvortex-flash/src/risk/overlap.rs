//! 顶层块冲突以行框确认，避免把视觉对象与自身题注、标签和正文所属区域重复计分。
use super::*;
use indexmap::IndexMap;
/// 压缩到参与碰撞检查的角色，大面积页面底图豁免。
fn role(p: &Block) -> Option<&'static str> {
    if !p.valid {
        return None;
    }
    match p.collision() {
        "text" => Some("text"),
        "paragraph_title" | "doc_title" => Some("title"),
        "image" | "chart" if width(p.b).min(depth(p.b)) < 0.94 => Some("image"),
        "table" => Some("table"),
        "equation" => Some("equation"),
        _ => None,
    }
}
/// 同类块重叠还需验证内部是否有至少一组行重叠。
fn aligned(a: &Block, b: &Block) -> f64 {
    let first = a.geometry(true, true);
    let other = b.geometry(true, true);
    first
        .iter()
        .map(|&l| {
            other
                .iter()
                .map(|&r| geo::overlap(l, r, true))
                .fold(0., f64::max)
        })
        .fold(0., f64::max)
}
/// 根据角色对和交叠比例，筛除结构从属、单纯背景和符号型短口径片段。
fn strength(a: &Block, b: &Block, r: &str, s: &str) -> Option<(&'static str, f64)> {
    let f = geo::overlap(a.b, b.b, true);
    if f < 0.2 || a.child_of(b) || b.child_of(a) {
        return None;
    }
    match (r, s) {
        ("text", "text") => {
            let (x, y) = (geo::area(a.b), geo::area(b.b));
            if f < 0.85
                || x.min(y) < 0.15 * x.max(y)
                || a.trimmed().chars().count().min(b.trimmed().chars().count()) < 12
            {
                return None;
            }
            let tagged = |p: &Block| {
                p.get("_tagged_line_boxes")
                    .as_array()
                    .is_some_and(|v| !v.is_empty())
            };
            let share = if tagged(a) || tagged(b) {
                f.min(aligned(a, b))
            } else {
                f
            };
            return (share >= 0.85).then_some(("text_in_text", share));
        }
        ("title", "title") => {
            if f < 0.5 || a.trimmed().is_empty() || b.trimmed().is_empty() {
                return None;
            }
            let share = f.min(aligned(a, b));
            return (share >= 0.5).then_some(("title_title", share));
        }
        ("image", "table") | ("table", "image") => {
            return (f < 0.9
                && geo::overlap(a.b, b.b, false).min(geo::overlap(b.b, a.b, false)) >= 0.1)
                .then_some(("image_table", f));
        }
        _ => {}
    }
    let (p, q, other) = if r == "text" {
        (a, b, s)
    } else if s == "text" {
        (b, a, r)
    } else {
        return None;
    };
    let t = p.trimmed();
    if t.is_empty() {
        return None;
    }
    let kind = match other {
        "equation" if re!(r"[^\W\d_]{2,}").is_match(t) => "equation_text",
        "image" if geo::overlap(p.b, q.b, false) < 0.95 || !q.trimmed().is_empty() => "image_text",
        "title" => "title_text",
        _ => return None,
    };
    let axis = usize::from(!matches!(p.a, 90 | 270));
    let targets = q.geometry(false, true);
    let mut share = 0.0f64;
    for &l in p.geometry(true, false).iter() {
        for &target in targets.iter() {
            if geo::axis_overlap(l, target, axis, true) >= 0.5 {
                share = share.max(geo::overlap(l, target, false));
            }
        }
    }
    (f.min(share) >= 0.2).then_some((kind, f.min(share)))
}
/// 不同类型分别依据最大交叠和计数封顶。
fn points(kind: &str, peak: f64, count: u32) -> u32 {
    let (base, step) = match kind {
        "image_table" => {
            return if peak >= 0.35 {
                25
            } else {
                (45. * peak).round_ties_even() as u32
            };
        }
        "equation_text" => (18., 8),
        "image_text" | "title_text" => (10., 6),
        "title_title" => (6., 2),
        _ => (8., 5),
    };
    ((base * peak).round_ties_even() as u32 + step * (count - 1).min(4)).min(60)
}
/// 自上而下扫描重叠组，按首次出现的顺序累积各角色的独立风险。
pub(super) fn collision(bs: &[Block]) -> Option<Risk> {
    let mut objects = bs
        .iter()
        .filter_map(|p| Some((role(p)?, p)))
        .collect::<Vec<_>>();
    objects.sort_by(|a, b| a.1.b[1].total_cmp(&b.1.b[1]));
    let mut by_kind = IndexMap::<&str, (u32, f64)>::new();
    let mut small = false;
    for (i, &(r, a)) in objects.iter().enumerate() {
        for &(s, b) in objects[i + 1..].iter().take_while(|(_, b)| b.b[1] < a.b[3]) {
            if b.b[0] >= a.b[2] || b.b[2] <= a.b[0] {
                continue;
            }
            let Some((k, f)) = strength(a, b, r, s) else {
                continue;
            };
            let v = by_kind.entry(k).or_default();
            v.0 += 1;
            v.1 = v.1.max(f);
            if k == "equation_text" && f >= 0.9 && v.0 == 1 {
                let (child, parent) = if r == "text" { (a, b) } else { (b, a) };
                small = child.line_count() == 1
                    && child.trimmed().chars().count() <= 12
                    && geo::area(child.b) <= 0.1 * geo::area(parent.b)
            }
        }
    }
    let mut survived = 1.0;
    let mut scored = vec![];
    let single = small && by_kind.len() == 1;
    for (k, (n, peak)) in by_kind {
        let value = if single && n == 1 {
            (8. * peak).round_ties_even() as u32
        } else {
            points(k, peak, n)
        };
        if value > 0 {
            survived *= 1. - value as f64 / 100.;
            scored.push((std::cmp::Reverse(value), k, n, peak));
        }
    }
    if scored.is_empty() {
        return None;
    }
    scored.sort_by_key(|v| (v.0, v.1));
    let summary = scored
        .iter()
        .map(|(_, k, n, p)| format!("{k}×{n}({:0.0}%)", p * 100.))
        .collect::<Vec<_>>()
        .join("、");
    let score = (100. * (1. - survived)).round_ties_even().clamp(1., 60.) as u32;
    Some((score, format!("顶层块跨角色重叠：{summary}")))
}

/// 每条边两端的度数之和扣去该边后若小于边数，则存在与之完全独立的另一对。
fn disjoint(edges: &[(usize, usize)], local: &HashSet<usize>) -> bool {
    let mut inside = edges
        .iter()
        .filter(|(i, j)| local.contains(i) && local.contains(j));
    let mut degree = HashMap::<usize, usize>::new();
    let mut n = 0;
    for &(i, j) in inside.clone() {
        *degree.entry(i).or_default() += 1;
        *degree.entry(j).or_default() += 1;
        n += 1;
    }
    n >= 2 && inside.any(|&(i, j)| degree[&i] + degree[&j] <= n)
}
/// 以展示式顶缘作局部窗口，要求公式互撞和正文抢占分别有两对互相独立的证据。
pub(super) fn dense(bs: &[Block]) -> Option<Risk> {
    let equations = bs
        .iter()
        .filter(|p| p.k == "equation" && p.upright())
        .collect::<Vec<_>>();
    if equations.len() < 6 {
        return None;
    }
    let upright = bs
        .iter()
        .filter(|p| matches!(p.k, "text" | "equation") && p.upright())
        .collect::<Vec<_>>();
    let (mut ee, mut et) = (vec![], vec![]);
    for p in &equations {
        for q in &upright {
            let eq = q.k == "equation";
            if (eq && q.i <= p.i) || geo::overlap(p.b, q.b, true) < 0.05 {
                continue;
            }
            if eq {
                ee.push((p.i, q.i))
            } else {
                et.push((p.i, q.i))
            }
        }
    }
    if ee.len().min(et.len()) < 2 {
        return None;
    }
    for anchor in equations {
        let top = anchor.b[1];
        let window = upright
            .iter()
            .copied()
            .filter(|p| p.b[1] >= top && p.b[3] <= top + 0.26)
            .collect::<Vec<_>>();
        for seed in window.iter().filter(|p| p.k == "equation") {
            let mut n = 0;
            let local = window
                .iter()
                .filter(|p| gap(seed.b, p.b) <= 0.03)
                .map(|p| {
                    n += usize::from(p.k == "equation");
                    p.i
                })
                .collect::<HashSet<_>>();
            if n >= 6 && disjoint(&ee, &local) && disjoint(&et, &local) {
                return Some((
                    30,
                    format!("局部公式密集区存在多对独立公式及正文碰撞，区域起点 {top:0.3}"),
                ));
            }
        }
    }
    None
}
