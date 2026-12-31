//! 判断短块是否把算式的基线、上下标或分隔符错误地拆成了正文和标题。
use super::*;
use unicode_normalization::UnicodeNormalization;
struct Shard<'a> {
    i: usize,
    b: Box4,
    k: &'a str,
    t: &'a str,
    sign: bool,
    atom: bool,
}
/// 数学符号或修饰符在最多两个非空白字符中才提供单独证据。
fn symbol(t: &str) -> bool {
    let mut chars = t.chars().filter(|&c| !ucd::is_space(c));
    chars.clone().take(3).count() <= 2 && chars.any(|c| matches!(ucd::category(c), "Sm" | "Sk"))
}
/// 分隔符块视作数学符号，单个序号或金额没有这种证据。
fn delimiter(t: &str) -> bool {
    re!(r"^[\[\]{}()]+$").is_match(t)
}
/// 横向齐列的列表符号和正文排除在数学簇之外。
fn entries(group: &[Shard]) -> bool {
    let body = group
        .iter()
        .filter(|s| !s.sign && s.t.chars().filter(|&c| ucd::is_alpha(c)).take(7).count() >= 7)
        .collect::<Vec<_>>();
    if body.len() < 3 {
        return false;
    }
    let x = body[0].b[0];
    if (body.iter().filter(|p| (p.b[0] - x).abs() < 0.008).count() as f64) < 0.8 * body.len() as f64
    {
        return false;
    }
    let marks = group
        .iter()
        .filter(|s| s.b[2] < x && body.iter().any(|p| (p.b[1] - s.b[1]).abs() <= 0.025))
        .map(|s| s.b[0])
        .collect::<Vec<_>>();
    marks.len() >= 3
        && marks.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            - marks.iter().copied().fold(f64::INFINITY, f64::min)
            < 0.012
}
/// 相邻文字间既要有数学证据，也要有基线破碎、顺序倒置或被吞入的标题。
fn reason(group: &[Shard]) -> Option<String> {
    if group.len() < 5 {
        return None;
    }
    let local = group
        .iter()
        .filter(|s| s.k != "equation")
        .collect::<Vec<_>>();
    let strong = group.iter().filter(|s| s.sign).count();
    if local.len() < 4 || strong < 2 || entries(group) {
        return None;
    }
    let mut pairs = 0;
    let mut atoms = HashSet::new();
    for (i, a) in group.iter().enumerate() {
        if !a.sign && !a.atom {
            continue;
        }
        for (j, b) in group
            .iter()
            .enumerate()
            .skip(i + 1)
            .take_while(|(_, b)| b.b[1] <= a.b[3] + 0.025)
        {
            if (!b.sign && !b.atom) || gap(a.b, b.b) > 0.15 {
                continue;
            }
            let stacked = x_overlap(a.b, b.b) >= 0.4 && b.b[1] >= a.b[3] - 0.003;
            if stacked {
                if a.atom {
                    atoms.insert(i);
                }
                if b.atom {
                    atoms.insert(j);
                }
            }
            if y_overlap(a.b, b.b) >= 0.35 || (stacked && a.i > b.i) {
                pairs += 1
            }
        }
    }
    if strong < 3 && atoms.len() < 3 {
        return None;
    }
    let title = group.iter().enumerate().any(|(i, s)| {
        s.k == "paragraph_title"
            && (atoms.contains(&i)
                || delimiter(s.t)
                || (s.t.chars().count() <= 3 && s.sign && !s.t.chars().any(ucd::is_alpha)))
    });
    let dense = local.len() >= 8
        && strong >= 4
        && local
            .iter()
            .map(|s| s.b[3])
            .fold(f64::NEG_INFINITY, f64::max)
            - local[0].b[1]
            <= 0.25
        && median(local.iter().map(|s| s.t.chars().count() as f64).collect()) <= 14.;
    (pairs >= 2 || title || dense).then(|| {
        format!(
            "相邻 {} 个短块含 {strong} 个数学符号或上下标块，公式基线碎裂，起始区域 {}",
            group.len(),
            tuple(group[0].b)
        )
    })
}
/// 从真实短块中投影数学符号及简短原子，按局部几何连通性分组。
pub(super) fn shattered(bs: &[Block]) -> Option<String> {
    if bs.len() < 5 {
        return None;
    }
    let owners = bs
        .iter()
        .filter(|p| p.valid && matches!(p.k, "table" | "image" | "chart" | "code"))
        .map(|p| p.b)
        .collect::<Vec<_>>();
    let mut shards = Vec::new();
    for p in bs {
        let k = p.collision();
        let b = p.b;
        if !matches!(k, "text" | "paragraph_title" | "equation")
            || !p.upright()
            || p.line_count() > 2
            || width(b) > 0.5
            || depth(b) > 0.08
        {
            continue;
        }
        let t = p.trimmed();
        let n = t.chars().count();
        if n == 0 || n > 45 || owners.iter().any(|&q| geo::overlap(b, q, false) >= 0.85) {
            continue;
        }
        let normalized = t.nfkc().collect::<String>();
        let sign =
            re!(r"[=±×÷∑∫∂√∞∝≈≤≥∈⊂∪∩→←α-ωΑ-Ω∇∆\uf8eb-\uf8fe]|[A-Za-z0-9]\s*[/^]\s*[A-Za-z0-9.]")
                .is_match(&normalized)
                || delimiter(t)
                || p.scripted()
                || symbol(t);
        let atom=n<=12&&re!(r"^(?:(?:[A-Za-zΑ-Ωα-ω]\d+){1,3}|[A-Za-zΑ-Ωα-ω]{1,3}|\d+(?:\.\d+)?)(?:[/^=][A-Za-zΑ-Ωα-ω0-9.]+)?$").is_match(&normalized.split_whitespace().collect::<String>());
        shards.push(Shard {
            i: p.i,
            b,
            k,
            t,
            sign,
            atom,
        })
    }
    if shards.iter().filter(|s| s.sign).count() < 2 {
        return None;
    }
    shards.sort_by(|a, b| a.b[1].total_cmp(&b.b[1]));
    let mut groups: Vec<Vec<Shard>> = vec![];
    for s in shards {
        let b = s.b;
        let mut group = None::<usize>;
        let mut j = 0;
        while j < groups.len() {
            if groups[j]
                .iter()
                .rev()
                .any(|p| p.b[1] >= b[1] - 0.115 && b[1] - p.b[3] <= 0.035 && gap(b, p.b) <= 0.15)
            {
                if let Some(i) = group {
                    let more = groups.remove(j);
                    groups[i].extend(more);
                    continue;
                }
                group = Some(j);
            }
            j += 1;
        }
        if let Some(i) = group {
            groups[i].push(s)
        } else {
            groups.push(vec![s])
        }
    }
    groups.iter_mut().find_map(|group| {
        group.sort_by(|a, b| a.b[1].total_cmp(&b.b[1]));
        reason(group)
    })
}
