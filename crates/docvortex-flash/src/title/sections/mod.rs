//! 结合编号合理性、邻接正文与字体变化辨认章节，先恢复明确结构，再应用页面标题分布。
use super::*;
use unicode_normalization::UnicodeNormalization;
mod body;
pub(crate) use body::{regular, reset};
/// 项目符号或连续编号使用正文字重、字号且互为邻居时，撤销普通标题角色。
pub(crate) fn items(ls: &mut [Item], d: Option<&Body>) {
    let h = d.map_or_else(
        || {
            let v = ls
                .iter()
                .filter(|l| {
                    l.text
                        .split(ucd::is_space)
                        .filter(|w| !w.is_empty())
                        .count()
                        >= 5
                })
                .map(|l| l.height(l.bbox))
                .collect::<Vec<_>>();
            if v.is_empty() { 1. } else { median(v) }
        },
        |d| d.body_height,
    );
    let candidates = ls
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            if l.angle != 0
                || !matches!(l.semantic_type.as_deref(), None | Some("paragraph_title"))
                || l.structural_title
                || l.explicit_section_title
                || l.caption_start
                || l.font_signature.is_none()
                || l.font_coverage < 0.75
                || l.height(l.bbox) > 1.15 * h
                || l.bold()
            {
                return None;
            }
            let c = re!(r"^\s*(?:[•●▪]\s+|(\d{1,2})[.)]\s+)\S").captures(&l.text)?;
            Some((i, c.get(1).map(|m| digits(m.as_str()))))
        })
        .collect::<Vec<_>>();
    for &(i, n) in &candidates {
        let l = &ls[i];
        let h = l.height(l.bbox);
        if candidates.iter().any(|&(j, m)| {
            let r = &ls[j];
            i != j
                && match (n, m) {
                    (None, None) => true,
                    (Some(x), Some(y)) => x.abs_diff(y) == 1,
                    _ => false,
                }
                && l.font_signature == r.font_signature
                && (0.9 * h..=1.1 * h).contains(&r.height(r.bbox))
                && (l.bbox[0] - r.bbox[0]).abs() <= 0.5 * h
                && (0.75 * h..=8. * h).contains(&(cy(l.bbox) - cy(r.bbox)).abs())
        }) {
            ls[i].semantic_type = None;
            ls[i].title_suppressed = true;
        }
    }
}
/// 只需要区分两位以内的计数值，过长数字始终超出允许区间。
fn digits(s: &str) -> u16 {
    s.chars().fold(0, |x, c| {
        x.saturating_mul(10)
            .saturating_add(ucd::decimal_value(c).unwrap_or(0) as u16)
    })
}
/// 章节判定用兼容归一化及单空格文本，不覆盖输出文字。
fn normalized(s: &str) -> String {
    s.nfkc()
        .collect::<String>()
        .split(ucd::is_space)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
/// 限制多级编号范围、标题开头及句末标点，排除数量串和列表正文。
fn plausible(num: &str, label: &str) -> bool {
    let parts = re!(r"\d+")
        .find_iter(num)
        .map(|m| digits(m.as_str()))
        .collect::<Vec<_>>();
    if parts.is_empty()
        || parts.iter().any(|&n| n > 99)
        || if parts.len() == 1 {
            parts[0] > 12
        } else {
            parts[0] == 0
        }
    {
        return false;
    }
    if let Some(c) = label.trim_start_matches(ucd::is_space).chars().next()
        && (!ucd::is_alpha(c) || c.is_ascii_lowercase())
    {
        return false;
    }
    re!(r"\d+(?:\.\d+)?").find_iter(label).nth(1).is_none()
        && !label.contains([',', '，', ';', '；', ':', '：', '。', '!', '?', '！', '？'])
}
/// 句号等结尾不并入单独的章节编号。
fn terminal(s: &str) -> bool {
    s.ends_with([
        '.', '!', '?', '。', '！', '？', ':', '：', ';', '；', ',', '，',
    ])
}
/// 一组文字与固定容器采用相同局部坐标，索引始终指向未转动的源行。
struct Plane {
    rows: Vec<Slot>,
    w: f64,
    h: f64,
    boxes: Vec<Box4>,
}
/// 仅取本轮尚无语义且未排除标题的行，栏划分需要保留原始输入次序。
fn planes(ls: &[Item], size: Size, boxes: &[Box4], ordered: bool) -> Vec<Plane> {
    lines::oriented(ls, size)
        .into_iter()
        .filter_map(|(angle, mut rows)| {
            rows.retain(|r| r.line.semantic_type.is_none() && !r.line.title_suppressed);
            if rows.is_empty() {
                return None;
            }
            if ordered {
                rows.sort_by(|a, b| a.cmp(b))
            }
            let k = usize::from(matches!(angle, 90 | 270));
            Some(Plane {
                rows: rows.into_iter().map(Slot::from).collect(),
                w: size[k],
                h: size[1 - k],
                boxes: boxes.iter().map(|&b| geo::rotate(b, size, angle)).collect(),
            })
        })
        .collect()
}
/// 横向有足够重叠或左沿足够接近的行才参与段前留白和段后正文统计。
fn related(a: Box4, b: Box4, h: f64) -> bool {
    geo::axis_overlap(a, b, 0, true) >= 0.15 || (a[0] - b[0]).abs() <= 2.5 * h
}
impl Plane {
    /// 要求标题后八行高度以内有足够的正常宽度、正常字号且同栏的正文行。
    fn followers(&self, ls: &[Item], b: Box4, h: f64, count: usize) -> bool {
        self.rows
            .iter()
            .take_while(|r| r.b[1] - b[3] <= 8. * h)
            .filter(|r| {
                r.b[1] > b[1] + 0.4 * h
                    && ls[r.i].semantic_type.is_none()
                    && related(b, r.b, h)
                    && r.width() >= 0.25 * self.w
                    && (0.7..=1.4).contains(&(r.h / h))
            })
            .take(count)
            .count()
            == count
    }
    /// 从标题组之外向上查找最近同栏行，页首按一个正文高度留白。
    fn gap(&self, group: &[Slot], b: Box4, h: f64) -> f64 {
        self.rows
            .iter()
            .filter(|r| r.b[3] <= b[1] && related(r.b, b, h) && !group.iter().any(|g| g.i == r.i))
            .map(|r| r.b[3])
            .reduce(f64::max)
            .map_or(h, |y| b[1] - y)
    }
    /// 图框和表框在两个方向都覆盖该区域时禁止提取标题。
    fn contained(&self, b: Box4) -> bool {
        self.boxes.iter().any(|&v| {
            geo::axis_overlap(b, v, 0, true) >= 0.8 && geo::axis_overlap(b, v, 1, true) >= 0.8
        })
    }
    /// 优先完整编号题名，再向右寻找与独立编号同排的标题。
    fn groups(&self, ls: &[Item], h: f64) -> Vec<Vec<Slot>> {
        let mut groups = vec![];
        let mut used = HashSet::new();
        for &r in &self.rows {
            let l = &ls[r.i];
            let t = normalized(&l.text);
            if let Some(c) = re!(r"^((?:[A-Z]\s*\.\s*)?\d+(?:\s*\.\s*\d+)*)\s+(\S.*)$").captures(&t)
                && plausible(&c[1], &c[2])
            {
                groups.push(vec![r]);
                used.insert(l.source_index);
                continue;
            }
            if !re!(r"^\d+(?:\s*\.\s*\d+)*\.?$").is_match(&t) || !plausible(&t, "") {
                continue;
            }
            if let Some(&s) = self
                .rows
                .iter()
                .filter(|s| {
                    s.i != r.i
                        && !used.contains(&ls[s.i].source_index)
                        && s.b[0] >= r.b[2]
                        && s.b[0] - r.b[2] <= 4. * h.max(r.h)
                        && geo::axis_overlap(r.b, s.b, 1, true) >= 0.5
                        && s.width() <= 0.55 * self.w
                        && !terminal(&normalized(&ls[s.i].text))
                })
                .min_by(|a, b| {
                    (a.b[0] - r.b[2])
                        .total_cmp(&(b.b[0] - r.b[2]))
                        .then(a.b[1].total_cmp(&b.b[1]))
                })
            {
                groups.push(vec![r, s]);
                used.extend([l.source_index, ls[s.i].source_index]);
            }
        }
        groups
    }
    /// 对断开的短中文续行核对实际字形字体或压缩前冻结的中文样式。
    fn tail(&self, ls: &[Item], first: Slot, h: f64) -> Option<Slot> {
        let f = &ls[first.i];
        let fonts = f
            .chars
            .iter()
            .filter(|c| re!(r"^[一-鿿]$").is_match(&c.text))
            .map(|c| c.font.name.as_str())
            .collect::<HashSet<_>>();
        self.rows.iter().copied().find(|r|{
            let l=&ls[r.i];
            r.i!=first.i&&(0.0..=h).contains(&(r.b[1]-first.b[3]))&&(0.5*h..=4.*h).contains(&(r.b[0]-first.b[0]))&&r.width()<=0.5*first.width()&&re!(r"^[一-鿿]{2,16}$").is_match(l.text.trim_matches(ucd::is_space))&&
                (l.chars.iter().any(|c|fonts.contains(c.font.name.as_str()))||matches!((&f.native_cjk_style,&l.native_cjk_style),(Some((a,b,c,_)),Some((x,y,z,_)))if(a,b,c)==(x,y,z)))
        })
    }
}
/// 显式章节优先于普通页面标题，编号可单独占行，只有续行触发共享标题带。
pub(crate) fn explicit(ls: &mut [Item], size: Size, boxes: &[Box4], d: Option<&Body>) {
    let Some(h) = d.map(|v| v.body_height).filter(|&v| v > 0.) else {
        return;
    };
    for p in planes(ls, size, boxes, true) {
        for mut group in p.groups(ls, h) {
            let first = group[0];
            let tail = p.tail(ls, first, h);
            group.extend(tail);
            let b = union(group.iter().map(|s| s.b)).unwrap();
            if b[2] - b[0] > 0.7 * p.w
                || !(0.1 * p.h..=0.93 * p.h).contains(&cy(b))
                || p.contained(b)
                || !p.followers(ls, b, h, 1)
                || p.gap(&group, b, h) < (if tail.is_some() { 0.25 } else { 0.4 }) * h
            {
                continue;
            }
            let id = ls[first.i].source_index;
            for r in group {
                let l = &mut ls[r.i];
                l.semantic_type = Some("paragraph_title".into());
                l.structural_title = true;
                l.explicit_section_title = true;
                if tail.is_some() {
                    l.title_band_id = Some(id)
                }
            }
        }
        for &r in &p.rows {
            if ls[r.i].semantic_type.is_some() {
                continue;
            }
            let t = normalized(&ls[r.i].text);
            let key = t
                .trim_matches(&['[', ']', '［', '］', '【', '】', '(', ')', '（', '）'][..])
                .replace(' ', "");
            if !re!(r"(?i)^(?:introduction|references?|bibliography|acknowledge?ments?|引言|绪论|参考文献|参考资料)$").is_match(&key)||!(2..=24).contains(&t.chars().count())||terminal(&t)||t.contains(['[',']','［','］'])||r.width()>0.3*p.w||cy(r.b)<0.35*p.h||!(0.75..=1.4).contains(&(r.h/h))||p.contained(r.b)||!p.followers(ls,r.b,h,2)||p.gap(&[r],r.b,h)<0.5*h{continue}
            let l = &mut ls[r.i];
            l.semantic_type = Some("paragraph_title".into());
            l.structural_title = true;
            l.explicit_section_title = true;
        }
    }
}
/// 从非首页居中且连续的候选中选一个文档标题带，等分时保留首先出现的候选。
pub(crate) fn promote(
    ls: &mut [Item],
    size: Size,
    n: usize,
    boxes: &[Box4],
    d: Option<&Body>,
    ids: &std::collections::BTreeSet<i64>,
) {
    let Some(d) = d.filter(|_| n != 0) else {
        return;
    };
    let h = d.body_height.max(0.1);
    let mut best = None;
    let mut selected = Vec::new();
    for (angle, mut rows) in lines::oriented(ls, size) {
        rows.retain(|r| {
            ids.contains(&r.line.source_index)
                && matches!(
                    r.line.semantic_type.as_deref(),
                    None | Some("paragraph_title")
                )
                && !r.line.title_suppressed
        });
        if rows.is_empty() {
            continue;
        }
        rows.sort_by(|a, b| a.cmp(b));
        let k = usize::from(matches!(angle, 90 | 270));
        let (w, ph) = (size[k], size[1 - k]);
        let boxes = boxes
            .iter()
            .map(|&b| geo::rotate(b, size, angle))
            .collect::<Vec<_>>();
        for (i, &r) in rows.iter().enumerate() {
            if r.h < 1.25 * h
                || !(0.45..=0.85).contains(&((r.b[2] - r.b[0]) / w.max(0.1)))
                || (cx(r.b) - 0.5 * w).abs() > 0.08 * w
                || !(0.12 * ph..=0.75 * ph).contains(&cy(r.b))
                || inside(r.b, &boxes)
            {
                continue;
            }
            let mut j = i + 1;
            while j < rows.len() {
                let s = rows[j];
                let prev = rows[j - 1];
                if s.h < 1.2 * h
                    || s.b[1] - prev.b[3] > 1.5 * r.h.max(s.h)
                    || (cx(s.b) - 0.5 * w).abs() > 0.1 * w
                    || s.b[2] - s.b[0] > 0.85 * w
                    || inside(s.b, &boxes)
                    || !prev.line.title_compatible(s.line)
                {
                    break;
                }
                j += 1
            }
            let group = &rows[i..j];
            let b = union(group.iter().map(|r| r.b)).unwrap();
            let score = (
                median(group.iter().map(|r| r.h).collect()) / h,
                group.iter().map(|r| r.b[2] - r.b[0]).sum::<f64>() / w,
                group.len(),
                -cy(b) / ph,
            );
            if best.is_none_or(|v| score > v) {
                best = Some(score);
                selected = group.iter().map(|r| r.i).collect()
            }
        }
    }
    for i in selected {
        ls[i].semantic_type = Some("doc_title".into())
    }
}
