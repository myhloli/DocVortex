//! 从相邻编号中点限定的区域扩张连通片段，独立检查正文前缀、分数线和裁图边界。
use super::*;
impl<'a> Lane<'a> {
    /// 无论计算公式还是检查阻隔均使用同一锚点高度和原表格坐标。
    pub(super) fn component(
        &self,
        anchor: Anchor<'a>,
        band: Size,
        used: &Claimed,
        tables: &[Box4],
    ) -> Vec<Row<'a>> {
        let a = anchor.row;
        let mut members = vec![];
        let mut candidates = vec![];
        for &r in &self.rows {
            if used.contains(&r.line.source_index)
                || !(band[0]..=band[1]).contains(&cy(r.b))
                || self.barrier(r)
                || self.prefix(r, anchor)
            {
                continue;
            }
            let tagged = wide(a, r, self.w);
            if r.width() > 0.8 * self.w && !tagged {
                continue;
            }
            candidates.push(r);
            if r.line.source_index != a.line.source_index
                && cx(r.b) < a.b[0]
                && seed(a, r, anchor.detached || tagged)
                && !lines::merge::crosses(a.line.bbox, r.line.bbox, tables)
            {
                members.push(r)
            }
        }
        if members.is_empty() {
            return members;
        }
        members.insert(0, a);
        grow(&mut members, &candidates, tables);
        if a.line.angle == 0 && marker(&a.line.text).is_some() {
            self.trim(&mut members, a)
        }
        members
    }
    /// 右缘编号不能越过上下正文；去除等号左侧的冒号引句与下一段的中文编号标题。
    fn trim(&self, ms: &mut Vec<Row>, a: Row) {
        if a.line
            .text
            .trim_matches(ucd::is_space)
            .contains(ucd::is_space)
        {
            let b = a.line.ink();
            let prose = ms.iter().filter(|r| substantial(&r.line.text));
            let top = prose
                .clone()
                .filter(|r| r.b[3] < b[1])
                .map(|r| r.b[3])
                .reduce(f64::max);
            let bottom = prose
                .filter(|r| r.b[1] > b[3])
                .map(|r| r.b[1])
                .reduce(f64::min);
            if let (Some(lo), Some(hi)) = (top, bottom) {
                ms.retain(|r| (lo..=hi).contains(&cy(r.b)))
            }
        }
        let Some(axis) = union(
            ms.iter()
                .filter(|r| r.i != a.i && r.line.text.nfkc().any(|c| c == '='))
                .map(|r| r.line.ink_bbox.unwrap_or(r.b)),
        ) else {
            return;
        };
        ms.retain(|r| {
            let b = r.line.ink_bbox.unwrap_or(r.b);
            if r.i == a.i || b[0] >= axis[0] - self.h {
                return true;
            }
            let t = r
                .line
                .text
                .trim_matches(ucd::is_space)
                .nfkc()
                .collect::<String>();
            let lead = t.ends_with(':') && b[2] < axis[0] && b[3] <= axis[1] - 0.6 * self.h;
            let title = re!(r"^\d{1,2}[^\w\s]\s*[㐀-鿿]{2,12}$").is_match(&t)
                && b[1] >= axis[3] + 0.4 * self.h;
            han(&t) == 0 || !(lead || title)
        })
    }
    /// 独立编号分式需要恰好一个靠右编号、上下正文留白，以及实际穿过上下两组字形的横线。
    pub(super) fn fraction(&self, ms: &[Row], bars: &[Box4]) -> bool {
        if ms.len() < 3 || bars.is_empty() {
            return false;
        }
        let mut markers = ms.iter().filter(|r| marker(&r.line.text).is_some());
        let (Some(tag), None) = (markers.next(), markers.next()) else {
            return false;
        };
        if tag.b[2] < self.right - (0.08 * self.w).max(3.) || tag.width() > 0.12 * self.w {
            return false;
        }
        let body = ms
            .iter()
            .copied()
            .filter(|r| r.i != tag.i)
            .collect::<Vec<_>>();
        let b = bounds(&body);
        let remaining = self.rows.iter().filter(|s| {
            !ms.iter()
                .any(|r| r.line.source_index == s.line.source_index)
        });
        let above = remaining
            .clone()
            .filter(|r| r.b[3] <= b[1])
            .map(|r| r.b[3])
            .reduce(f64::max);
        let below = remaining
            .filter(|r| r.b[1] >= b[3])
            .map(|r| r.b[1])
            .reduce(f64::min);
        let (Some(top), Some(bottom)) = (above, below) else {
            return false;
        };
        if (b[1] - top).min(bottom - b[3]) < 0.75 * self.h {
            return false;
        }
        bars.iter().any(|&v| {
            (3. * self.h..=0.75 * self.w).contains(&width(v))
                && geo::axis_overlap(v, b, 0, false) >= 0.6 * width(v)
                && body.iter().any(|r| cy(r.b) <= cy(v) - 0.1 * self.h)
                && body.iter().any(|r| cy(r.b) >= cy(v) + 0.1 * self.h)
        })
    }
    /// 运算符前出现完整正文且与栏左缘对齐时归还正文，单独识别由相邻碎片拼出的前导句。
    pub(super) fn prose(&self, ms: &[Row]) -> (bool, bool) {
        let mut left = false;
        let mut fragmented = false;
        for r in ms {
            let t = r.line.text.nfkc().collect::<String>();
            let t = t.trim_matches(ucd::is_space);
            let Some(pos) = t.find(|c| OPERATORS.contains(c)) else {
                continue;
            };
            if !prose_prefix(&t[..pos]) {
                continue;
            }
            left |= (r.b[0] - self.left).abs() <= 0.75 * self.h;
            fragmented |= ms.iter().any(|s| {
                s.i != r.i
                    && (s.b[0] - self.left).abs() <= 0.75 * self.h
                    && (0.0..=0.75 * self.h).contains(&(r.b[0] - s.b[2]))
                    && geo::axis_overlap(r.b, s.b, 1, true) >= 0.7
            })
        }
        (left || fragmented, fragmented)
    }
}
/// 字形证据完整且实际切掉了相邻正文时，才收紧未编号公式的垂直范围。
pub(super) fn tighten(v: &mut Value, ms: &[Row], a: Row, crops: &ink::Crops) {
    if a.line.angle != 0 || trailing(&a.line.text).is_some() {
        return;
    }
    let ids = ms.iter().map(|r| r.line.source_index).collect::<Claimed>();
    if !ids.iter().any(|k| crops.get(k).is_some_and(|v| v.2)) {
        return;
    }
    let mut ink = vec![];
    for r in ms {
        let Some((text, b, _)) = crops.get(&r.line.source_index) else {
            return;
        };
        if *text != r.line.text || marker(text).is_some() {
            return;
        }
        ink.push(*b)
    }
    let Some(b) = union(ink) else { return };
    let old = output(v);
    let top = old[1].max(b[1] - 0.75);
    let bottom = old[3].min(b[3] + 0.75);
    if top >= bottom {
        return;
    }
    for (k, (t, b, _)) in crops {
        if ids.contains(k) || old[2].min(b[2]) - old[0].max(b[0]) < 0.15 * width(old) {
            continue;
        }
        let cut = (top.min(b[3]) - old[1].max(b[1])).max(old[3].min(b[3]) - bottom.max(b[1]));
        if cut >= 0.4 * height(*b) && roles::prose(t, 3) {
            v["_tight_output_bbox"] = json!([old[0], top, old[2], bottom]);
            return;
        }
    }
}
/// 未参与公式的两个独立长行若被同一裁图覆盖，保留原文字并放弃本次认领。
pub(super) fn encloses(ls: &[Item], ms: &[Row], tight: Box4, h: f64) -> bool {
    let ids = ms.iter().map(|r| r.line.source_index).collect::<Claimed>();
    let other = ls
        .iter()
        .filter(|l| l.angle == 0 && !ids.contains(&l.source_index))
        .map(Item::ink)
        .filter(|&b| width(b) >= 3. * h && geo::overlap(b, tight, false) >= 0.8)
        .collect::<Vec<_>>();
    other.iter().enumerate().any(|(i, &a)| {
        other[i + 1..]
            .iter()
            .any(|&b| (cy(a) - cy(b)).abs() > 2. * h && geo::axis_overlap(a, b, 0, true) >= 0.45)
    })
}
