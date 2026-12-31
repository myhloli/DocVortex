//! 对表格的容器和行完整性都使用原生可见字形。依次按几何中心、真实基线重组成物理行。
use super::*;
pub(super) struct Segment {
    pub b: Box4,
    pub text: String,
}
pub(super) struct Row {
    pub y: f64,
    pub parts: Vec<Segment>,
    pub em: f64,
}
impl Row {
    /// 当前排第一个连续文字段。
    pub(super) fn first(&self) -> Box4 {
        self.parts[0].b
    }
    /// 当前排最后一个连续文字段。
    pub(super) fn last(&self) -> Box4 {
        self.parts.last().unwrap().b
    }
    /// 拼接各连续段的实际文本。
    pub(super) fn text(&self, sep: &str) -> String {
        self.parts
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(sep)
    }
}
/// 仅把九成以上墨迹被容器覆盖且未旋转的非空字符放入候选。
pub(super) fn rows(lines: &[Line], b: Box4, baseline: bool) -> Vec<Row> {
    let mut letters = vec![];
    for span in lines
        .iter()
        .flat_map(|l| &l.spans)
        .filter(|s| s.rotation % 360. == 0.)
    {
        for c in &span.chars {
            if c.text.trim_matches(ucd::is_space).is_empty() {
                continue;
            }
            let q = ink(c);
            if depth(q) <= 0. || geo::overlap(q, b, false) < 0.9 {
                continue;
            }
            let h = depth(q).max(c.bbox.height());
            let y = if baseline {
                c.origin.map_or(c.bbox[3], |v| v[1])
            } else {
                mid(q)
            };
            letters.push((y, q, h, c.text.as_str()))
        }
    }
    if letters.is_empty() {
        return vec![];
    }
    letters.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let d = if baseline { 0.4 } else { 0.5 } * median(letters.iter().map(|l| l.2).collect());
    let mut rows = vec![];
    let mut rest = letters.as_mut_slice();
    while !rest.is_empty() {
        let y = rest[0].0;
        let end = rest.partition_point(|l| l.0 - y <= d);
        let (items, tail) = rest.split_at_mut(end);
        rest = tail;
        let em = median(items.iter().map(|l| l.2).collect());
        items.sort_by(|a, b| (&a.1, a.2, a.3).partial_cmp(&(&b.1, b.2, b.3)).unwrap());
        let mut parts = Vec::<Segment>::new();
        for &(_, q, _, text) in items.iter() {
            if let Some(p) = parts.last_mut()
                && q[0] - p.b[2] <= em
            {
                p.b = geo::union_pair(p.b, q);
                p.text.push_str(text);
            } else {
                parts.push(Segment {
                    b: q,
                    text: text.to_owned(),
                })
            }
        }
        rows.push(Row { y, parts, em });
    }
    rows
}
/// 以连续段的正间距作为列缝。每行区间互不相交，所以活动区间数等于覆盖行数。
pub(super) fn gutters(rows: &[&Row]) -> Vec<Size> {
    let mut events = vec![];
    for row in rows {
        for [a, b] in row.parts.array_windows::<2>() {
            if b.b[0] > a.b[2] {
                events.extend([(a.b[2], 1i32), (b.b[0], -1)])
            }
        }
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<Size> = vec![];
    let mut active = 0;
    let required = rows.len().div_ceil(2).max(2) as i32;
    for [(x, delta), (r, _)] in events.array_windows::<2>() {
        active += delta;
        if active >= required && r > x {
            if let Some([_, right]) = out.last_mut()
                && *right == *x
            {
                *right = *r
            } else {
                out.push([*x, *r])
            }
        }
    }
    out
}
