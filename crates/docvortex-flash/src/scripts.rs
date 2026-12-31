//! 字形角色与成对脚标的几何判定，区分原始字符索引与当前行的位置。
use super::*;
use docvortex_core::scripts::{self as kernel, Record};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum ScriptRole {
    #[default]
    Body,
    Sup,
    Sub,
}

/// 固定版 Unicode 分类。全角数字与拉丁字母能作为本地单字符角标。
pub(crate) fn flags(s: &str) -> u32 {
    let mut chars = s.chars();
    let local = chars.next().is_some_and(|c| {
        c.is_ascii_alphanumeric() || matches!(c,'０'..='９'|'Ａ'..='Ｚ'|'ａ'..='ｚ')
    }) && chars.next().is_none();
    let test = |f: fn(char) -> bool| !s.is_empty() && s.chars().all(f);
    u32::from(test(ucd::is_space))
        | u32::from(matches!(s, "\r" | "\n")) << 1
        | u32::from(test(|c| ucd::is_alpha(c) || ucd::is_numeric(c))) << 2
        | u32::from(test(ucd::is_decimal)) << 3
        | u32::from(local) << 4
        | u32::from(matches!(s, "/" | "⁄")) << 5
        | u32::from(matches!(s, "," | "，" | "-" | "–" | "—")) << 6
}
/// 为同名字体、属性和字重分配等价编号，保护位相对于当前输入序列。
pub(crate) fn records(
    chars: &[Char],
    g: &PdfPageTextGeometry,
    protected: &HashSet<usize>,
) -> Vec<Record> {
    let mut fonts = HashMap::new();
    chars
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let f = &c.font;
            let next = fonts.len() as i64;
            let id = if f.name.is_empty() {
                -1
            } else {
                *fonts.entry((&f.name, f.flags, f.weight)).or_insert(next)
            };
            kernel::record(
                Some(c.bbox.0),
                g.tight_bboxes.get(&c.char_idx).copied(),
                g.origins.get(&c.char_idx).copied(),
                flags(&c.text) | (u32::from(protected.contains(&i)) << 7),
                id,
            )
        })
        .collect()
}
/// 由原生脚标分类内核返回正文、上标或下标，保持相对输入的位置和长度。
pub fn classify_char_script_roles(
    chars: &[Char],
    g: &PdfPageTextGeometry,
    protected: &HashSet<usize>,
) -> Result<Vec<ScriptRole>> {
    if chars.is_empty() {
        return Ok(vec![]);
    }
    let roles = kernel::classify(records(chars, g, protected))
        .ok_or_else(|| invalid("native script classification rejected normalized characters"))?;
    Ok(roles
        .into_iter()
        .map(|r| match r {
            1 => ScriptRole::Sup,
            2 => ScriptRole::Sub,
            _ => ScriptRole::Body,
        })
        .collect())
}
/// 仅保留正文右侧横向重叠、相反偏移且完整独立的两个小字，避免截断多字母角标。
pub(crate) fn paired(
    chars: &[Char],
    roles: &[ScriptRole],
    g: &PdfPageTextGeometry,
) -> BTreeMap<usize, ScriptRole> {
    let raw = records(chars, g, &HashSet::new());
    let visible = chars
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            (c.text.chars().all(ucd::is_printable) && raw[i].3 & 1 == 0).then_some(i)
        })
        .collect::<Vec<_>>();
    let feature = |i: usize| {
        let (_, _, p, f, _) = raw[i];
        if f & 260 != 260 {
            return None;
        }
        Some((raw[i].1?, p?[1]))
    };
    let mut out = BTreeMap::new();
    for (position, tree) in visible.windows(3).enumerate() {
        let (a, b, c) = (tree[0], tree[1], tree[2]);
        if roles[a] != ScriptRole::Body
            || roles[b] == roles[c]
            || roles[b] == ScriptRole::Body
            || roles[c] == ScriptRole::Body
        {
            continue;
        }
        let (Some((base, oy)), Some((first, y1)), Some((second, y2))) =
            (feature(a), feature(b), feature(c))
        else {
            continue;
        };
        let h = base[3] - base[1];
        if h <= 0. || first[3] - first[1] > 0.8 * h || second[3] - second[1] > 0.8 * h {
            continue;
        }
        let overlap = first[2].min(second[2]) - first[0].max(second[0]);
        if overlap < 0.5 * (first[2] - first[0]).min(second[2] - second[0]) {
            continue;
        }
        let gap = -0.15 * h..=0.5 * h;
        if [(first, y1), (second, y2)].iter().any(|(v, y)| {
            !gap.contains(&(v[0] - base[2])) || !(0.15 * h..=h).contains(&(y - oy).abs())
        }) || (y1 - oy) * (y2 - oy) >= 0.
        {
            continue;
        }
        if let Some((next, y)) = visible.get(position + 3).and_then(|i| feature(*i))
            && next[3] - next[1] <= 0.8 * h
            && (y - y2).abs() <= 0.15 * h
            && gap.contains(&(next[0] - second[2]))
        {
            continue;
        }
        out.insert(b, roles[b]);
        out.insert(c, roles[c]);
    }
    out
}
