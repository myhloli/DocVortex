//! 公式拆分后的短片段只按真实接边连接，正文栏沟会切断位于两栏的数学内容。
use super::*;
/// 短数学片段需含数字或运算符，排除纯序号和正文单词。
fn short(p: &Block) -> bool {
    if !p.valid || width(p.b) > 0.18 || depth(p.b) > 0.055 {
        return false;
    }
    let t = p.trimmed();
    !t.is_empty()
        && t.chars().count() <= 32
        && !re!(r"^[\[(]\s*[\dA-Za-z.]+\s*[\])]$|[\u3400-\u9fff]").is_match(t)
        && re!(r"[\d=±<>≤≥≈≠+−×·√∑∫∞∈∩⊆/→∝]").is_match(t)
        && re!(r"[A-Za-z]{2,}").find_iter(t).all(|m| {
            matches!(
                m.as_str(),
                "sin" | "cos" | "log" | "exp" | "lim" | "max" | "min" | "ln" | "tan" | "Pr"
            ) || re!(r"^[A-Z][a-z]$").is_match(m.as_str())
        })
}
/// 同一公式框内出现多条数学页眉，还要有独立数学正文落在其中才能定性。
pub(super) fn marginal(bs: &[Block]) -> bool {
    let pieces = |k: &str| {
        bs.iter()
            .filter(|p| p.k == k && p.a == 0 && short(p))
            .map(|p| p.b)
            .collect::<Vec<_>>()
    };
    let heads = pieces("header");
    if heads.len() < 2 {
        return false;
    }
    let body = pieces("text");
    bs.iter()
        .filter(|p| p.k == "equation" && p.upright())
        .any(|p| {
            heads
                .iter()
                .filter(|&&b| geo::overlap(b, p.b, false) >= 0.2)
                .take(2)
                .count()
                == 2
                && body.iter().any(|&b| geo::overlap(b, p.b, false) >= 0.9)
        })
}
/// 在页面百分位格点上核对两侧正文是否支持一条连续栏沟。
fn gutter(l: f64, r: f64, y: f64, body: &[Box4]) -> bool {
    let start = ((100. * (l - 0.003)).ceil() as i32).max(16);
    let stop = ((100. * (r + 0.003)).floor() as i32).min(84);
    (start..=stop).any(|i| {
        let x = i as f64 / 100.;
        body.iter().any(|a| {
            (x - 0.09..=x + 0.002).contains(&a[2])
                && body.iter().any(|b| {
                    let top = a[1].max(b[1]);
                    let end = a[3].min(b[3]);
                    (x - 0.002..=x + 0.09).contains(&b[0])
                        && end - top >= 0.026
                        && (top - 0.13..=end + 0.13).contains(&y)
                })
        })
    })
}
/// 一行中彼此相接的公式框或短片段才属于同一带。
fn joined(a: Box4, b: Box4, body: &[Box4]) -> bool {
    let (left, right) = if a[0] <= b[0] { (a, b) } else { (b, a) };
    let (top, end) = (a[1].max(b[1]), a[3].min(b[3]));
    let h = depth(a).min(depth(b));
    h > 0.
        && end - top >= 0.6 * h
        && (-0.0021..=0.023f64.min(1.3 * h + 0.005)).contains(&(right[0] - left[2]))
        && !gutter(left[2], right[0], (top + end) / 2., body)
}
/// 每条展示式带至少含两个公式，且发生跨带交错的两组中应有一组吞入标题。
pub(super) fn shattered(bs: &[Block]) -> bool {
    let title = |k: &str| matches!(k, "doc_title" | "paragraph_title");
    if bs.iter().filter(|p| p.k == "equation").count() < 4 || !bs.iter().any(|p| title(p.k)) {
        return false;
    }
    let body = bs
        .iter()
        .filter(|p| p.valid && matches!(p.k, "text" | "ref_text") && width(p.b) > 0.16)
        .map(|p| p.b)
        .collect::<Vec<_>>();
    let peers = bs
        .iter()
        .filter(|p| p.valid && (p.k == "equation" || ((p.k == "text" || title(p.k)) && short(p))))
        .collect::<Vec<_>>();
    let mut components = Vec::<HashSet<usize>>::new();
    for (i, a) in peers.iter().enumerate() {
        for b in &peers[i + 1..] {
            if (a.k != "equation" && b.k != "equation") || !joined(a.b, b.b, &body) {
                continue;
            }
            let mut group = HashSet::from([a.i, b.i]);
            components.retain(|c| {
                if c.is_disjoint(&group) {
                    return true;
                }
                group.extend(c);
                false
            });
            components.push(group);
        }
    }
    let mut bands = components
        .iter()
        .filter(|g| g.iter().filter(|&&i| bs[i].k == "equation").count() >= 2)
        .map(|g| {
            (
                union(g.iter().map(|&i| bs[i].b)).unwrap(),
                g.iter().any(|&i| title(bs[i].k)),
            )
        })
        .collect::<Vec<_>>();
    bands.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
    bands.iter().enumerate().any(|(i, &(a, t))| {
        bands[i + 1..].iter().any(|&(b, u)| {
            (t || u) && (0.0..=0.28).contains(&(b[1] - a[3])) && x_overlap(a, b) >= 0.45
        })
    })
}
