//! 从当前阶段的成员重建排版栏，成员改变后须重新取证。
use super::*;
use lines::{
    Row,
    lanes::{Lane, infer},
};
pub(crate) struct Layout<'a> {
    pub lanes: Vec<Lane<'a>>,
    pub width: f64,
    pub(crate) em: f64,
    pub(crate) rows: Vec<Row<'a>>,
}
/// 对同一方向的有效墨迹推断稳定栏，重叠时保留成员更多的栏。
pub(crate) fn evidence<'a>(
    items: impl IntoIterator<Item = &'a Item>,
    size: Size,
    angle: i32,
    barriers: &[Box4],
) -> Layout<'a> {
    let width = if matches!(angle, 90 | 270) {
        size[1]
    } else {
        size[0]
    };
    let rows = items
        .into_iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == angle
                && !barriers
                    .iter()
                    .any(|&b| geo::overlap(l.bbox, b, false) >= 0.8)
        })
        .map(|(i, line)| {
            let b = geo::rotate(line.ink(), size, angle);
            Row {
                line,
                b,
                h: line.height(b),
                i,
            }
        })
        .collect::<Vec<_>>();
    let em = if rows.is_empty() {
        10.
    } else {
        median(rows.iter().map(|r| r.h).collect())
    };
    let mut lanes = vec![];
    if !rows.is_empty() {
        for lane in stable(&rows, width, em, false) {
            if let Some(last) = lanes.last_mut().filter(|l: &&mut Lane| lane.left < l.right) {
                if lane.rows.len() > last.rows.len() {
                    *last = lane
                }
            } else {
                lanes.push(lane)
            }
        }
    }
    Layout {
        lanes,
        width,
        em,
        rows,
    }
}
/// 排除跨栏和少于三个成员的偶然对齐，保持物理位置稳定排序。
fn stable<'a>(rows: &[Row<'a>], width: f64, em: f64, recalc: bool) -> Vec<Lane<'a>> {
    let mut lanes = infer(rows, width, em, recalc);
    lanes.retain(|l| !l.span && l.rows.len() >= 3);
    lanes.sort_by(|a, b| a.left.total_cmp(&b.left));
    lanes
}
impl Layout<'_> {
    /// 多栏有实质覆盖时使用通栏，单栏按两侧空白的中线划分可用空间。
    pub fn corridor(&self, b: Box4) -> Option<Size> {
        if self.lanes.is_empty() {
            return None;
        }
        if self
            .lanes
            .iter()
            .filter(|l| {
                let w = (b[2].min(l.right) - b[0].max(l.left)).max(0.);
                w >= 0.25 * (b[2] - b[0]).min(l.right - l.left)
            })
            .take(2)
            .count()
            > 1
        {
            return Some([0., self.width]);
        }
        let x = geo::center(b)[0];
        let mut left = 0.;
        for right in self
            .lanes
            .windows(2)
            .map(|p| (p[0].right + p[1].left) / 2.)
            .chain([self.width])
        {
            if left <= x && x <= right {
                return Some([left, right]);
            }
            left = right
        }
        None
    }
    /// 仅以全局栏沟或图旁重复边缘分隔相邻区域，避免把跨栏图片强行分派。
    pub fn separated(&self, one: Box4, two: Box4) -> bool {
        if let (Some(a), Some(b)) = (self.corridor(one), self.corridor(two))
            && a != b
            && a != [0., self.width]
            && b != [0., self.width]
        {
            return true;
        }
        let (l, r) = if one[0] <= two[0] {
            (one, two)
        } else {
            (two, one)
        };
        let em = self.em;
        if r[0] - l[2] <= 0.5 * em || (l[2] - l[0]).min(r[2] - r[0]) < 3. * em {
            return false;
        }
        let band = l[1].min(r[1]) - 3. * em..=l[3].max(r[3]) + 3. * em;
        let local = self
            .rows
            .iter()
            .copied()
            .filter(|v| band.contains(&geo::center(v.b)[1]))
            .collect::<Vec<_>>();
        if local.is_empty() {
            return false;
        }
        for row in local.iter().filter(|v| v.line.caption_start) {
            let b = row.b;
            let matches = local
                .iter()
                .map(|v| v.b)
                .filter(|f| {
                    (f[0] - b[0]).abs() <= 0.75 * em && b[1] <= f[1] && f[1] <= b[3] + 4. * em
                })
                .collect::<Vec<_>>();
            if matches.len() >= 2 {
                let edge = matches
                    .iter()
                    .map(|v| v[2])
                    .fold(f64::NEG_INFINITY, f64::max);
                if l[2] <= b[0] - 0.5 * em && (r[0] - b[0]).abs() <= em
                    || r[0] >= edge + 0.5 * em && (l[0] - b[0]).abs() <= em
                {
                    return true;
                }
            }
        }
        stable(&local, self.width, em, true)
            .windows(2)
            .any(|p| l[2] <= p[0].right + em && r[0] >= p[1].left - em && p[0].right < p[1].left)
    }
}
