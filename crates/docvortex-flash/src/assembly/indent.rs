//! 在连续正文中恢复被跨栏标题撑宽的局部栏，并对重复悬挂缩进建立组号。
use super::*;
#[derive(Default)]
pub(crate) struct Locals {
    pub lanes: Vec<Lane>,
    pub index: BTreeMap<i64, usize>,
}
impl Locals {
    /// 没有局部栏时由调用方保留原栏。
    pub fn get(&self, l: &Item) -> Option<&Lane> {
        self.index.get(&l.source_index).map(|&i| &self.lanes[i])
    }
    /// 把至少三条填满同一窄栏的连续正文登记为相同对象。
    fn add(&mut self, band: &Band, rows: &[Slot]) {
        if rows.len() < 3 {
            return;
        }
        let left = median(rows.iter().map(|r| r.b[0]).collect());
        let right = rows
            .iter()
            .map(|r| r.b[2])
            .fold(f64::NEG_INFINITY, f64::max);
        let width = (right - left).max(0.1);
        if band.lane.width() < 1.4 * width
            || rows
                .iter()
                .filter(|r| r.width() >= 0.7 * width)
                .nth(2)
                .is_none()
        {
            return;
        }
        for &r in rows {
            self.index
                .insert(band.line(r).source_index, self.lanes.len());
        }
        self.lanes.push(Lane {
            left,
            right,
            span: false,
            rows: rows.to_vec(),
        });
    }
}
impl Band<'_> {
    /// 左缘或行高跳变、语义行会结束当前连续正文区间。
    pub(super) fn locals(&self) -> Locals {
        let mut out = Locals::default();
        let rows = &self.lane.rows;
        if self.lane.span || rows.len() < 3 {
            return out;
        }
        let tol = (0.75 * height(rows)).max(3.);
        let mut start = 0;
        let (mut low, mut high) = (f64::INFINITY, 0.0_f64);
        for (i, &r) in rows.iter().enumerate() {
            let semantic = self.line(r).semantic_type.is_some();
            if semantic
                || i > start
                    && ((r.b[0] - median(rows[start..i].iter().map(|s| s.b[0]).collect())).abs()
                        > tol
                        || high.max(r.h) / low.min(r.h).max(0.1) > 1.25)
            {
                out.add(self, &rows[start..i]);
                start = i + usize::from(semantic);
                low = f64::INFINITY;
                high = 0.;
            }
            if !semantic {
                low = low.min(r.h);
                high = high.max(r.h);
            }
        }
        out.add(self, &rows[start..]);
        out
    }
    /// 只有相邻两项都具备续行且缩进一致时才为该序列分配组号。
    pub(super) fn hanging(&self, tables: &[Box4], axes: &[Rule]) -> Groups {
        let mut groups = Groups::new();
        let rows = self
            .lane
            .rows
            .iter()
            .copied()
            .filter(|&r| self.line(r).semantic_type.is_none())
            .collect::<Vec<_>>();
        if rows.len() < 4 {
            return groups;
        }
        let h = height(&rows);
        let (start_tol, indent, cont_tol) =
            ((0.65 * h).max(5.), (0.8 * h).max(7.), (0.55 * h).max(4.));
        let adjacent = |a: Slot, b: Slot| {
            ((-0.6 * h..=1.3 * h).contains(&a.gap(b, self.ls))
                || (0.5 * h..=1.8 * h).contains(&(b.b[1] - a.b[1])))
                && !lines::merge::crosses(self.line(a).bbox, self.line(b).bbox, tables)
                && !self.lane.separates(a.b, b.b, axes)
        };
        let entry = |i: usize, left: f64, expected: Option<f64>| -> Option<(usize, f64, bool)> {
            let (a, b) = (rows[i], *rows.get(i + 1)?);
            let mid = a.width() >= 0.8 * self.lane.width() && b.width() <= 0.75 * self.lane.width();
            if i > 0
                && adjacent(rows[i - 1], a)
                && ((rows[i - 1].b[0] - left).abs() <= start_tol && !mid
                    || hyphen(&self.line(rows[i - 1]).text))
            {
                return None;
            }
            let x = b.b[0];
            if !adjacent(a, b)
                || x < left + indent
                || expected.is_some_and(|e| (x - e).abs() > cont_tol)
            {
                return None;
            }
            let mut j = i + 2;
            while j < rows.len()
                && rows[j].b[0] >= left + indent
                && (rows[j].b[0] - x).abs() <= cont_tol
                && adjacent(rows[j - 1], rows[j])
            {
                j += 1
            }
            Some((
                j,
                x,
                j < rows.len()
                    && adjacent(rows[j - 1], rows[j])
                    && (rows[j].b[0] - left).abs() <= start_tol,
            ))
        };
        let (mut i, mut group) = (0, 0);
        while i + 3 < rows.len() {
            let left = rows[i].b[0];
            let mut ranges = vec![];
            let mut expected = None;
            let mut end = i;
            while let Some((j, x, next)) = entry(end, left, expected) {
                ranges.push(end..j);
                expected.get_or_insert(x);
                end = j;
                if !next {
                    break;
                }
            }
            if ranges.len() < 2 {
                i += 1;
                continue;
            }
            for range in ranges {
                for &r in &rows[range] {
                    groups.insert(self.line(r).source_index, group);
                }
                group += 1;
            }
            i = end;
        }
        groups
    }
    /// 同一区域出现多次短强调段首，且前一行未排满时形成结构分隔。
    pub(super) fn structured(&self, out: &mut Sources) {
        let w = self.lane.width();
        for region in self
            .lane
            .rows
            .split(|&r| self.line(r).semantic_type.is_some())
        {
            let matches = region.iter().enumerate().filter(|&(_, &r)| {
                self.line(r)
                    .leading_emphasis_width
                    .is_some_and(|x| x <= 0.2 * w)
                    && r.width() >= 0.95 * w
                    && (r.b[0] - self.lane.left).abs() <= 0.75 * r.h
            });
            if matches.clone().nth(2).is_none() {
                continue;
            }
            for (i, &b) in matches {
                if i == 0 {
                    continue;
                }
                let a = region[i - 1];
                let h = a.h.max(b.h);
                if (a.b[2] - self.lane.left) / w <= 0.8
                    && (-0.25 * h..=self.gap + (0.75 * h).max(3. * self.mad))
                        .contains(&a.gap(b, self.ls))
                {
                    out.insert(self.line(b).source_index);
                }
            }
        }
    }
}
