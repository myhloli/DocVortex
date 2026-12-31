//! 保留页脚编号的真实位置，区分机构列表、上标、同视觉行分片及纯几何的悬挂条目。
use super::*;
type Pair = (Slot, Slot);
/// 用首次出现的行顶部对候选脚注配对排序。
fn top((a, b): Pair) -> f64 {
    a.b[1].min(b.b[1])
}
struct Notes<'a> {
    ls: &'a [Item],
    h: f64,
    glyph: f64,
    left: f64,
    width: f64,
    indent: f64,
}
impl<'a> Notes<'a> {
    /// 所有缩进容差均相对所属脚注带计算。
    fn measure(ls: &'a [Item], rows: &[Slot]) -> Self {
        let h = height(rows);
        let widths = rows
            .iter()
            .filter_map(|r| ls[r.i].median_glyph_width)
            .collect::<Vec<_>>();
        let glyph = if widths.is_empty() {
            0.5 * h
        } else {
            median(widths)
        };
        Self {
            ls,
            h,
            glyph,
            left: rows.iter().map(|r| r.b[0]).fold(f64::INFINITY, f64::min),
            width: rows
                .iter()
                .map(|r| r.width())
                .fold(f64::NEG_INFINITY, f64::max),
            indent: (1.5 * h).max(2. * glyph),
        }
    }
    /// 数字首标允许两至三位的总宽度，普通符号沿用单字限制。
    fn marker(&self, r: Slot) -> bool {
        let limit = if re!(r"^\d{1,3}$").is_match(self.ls[r.i].text.trim()) {
            (1.25 * self.h).max(2.5 * self.glyph)
        } else {
            (0.75 * self.h).max(1.5 * self.glyph)
        };
        r.width() <= limit && r.b[0] - self.left <= 0.5 * self.h
    }
    /// 视觉行身份已知时优先使用拆分关系，纯几何匹配另需字体兼容。
    fn matches(&self, a: Slot, b: Slot, visual: bool) -> bool {
        let (p, q) = (&self.ls[a.i], &self.ls[b.i]);
        let text = p.text.trim();
        let max = if !text.is_empty() && text.chars().all(ucd::is_digit) {
            2.
        } else {
            1.5
        };
        (0.0..=max * self.h).contains(&(b.b[0] - a.b[2]))
            && b.b[0] - self.left
                >= (1.5 * a.width()).max(if visual { 0.75 * self.h } else { 0.4 * self.h })
            && (cy(a.b) - cy(b.b)).abs() <= 0.4 * self.h
            && (b.width() >= (4. * a.width()).max(4. * self.glyph)
                || re!(r"^\d{1,3}[.)]?$").is_match(text)
                    && re!(r"[A-Za-z\u3400-\u9fff]")
                        .find_iter(&q.text)
                        .nth(1)
                        .is_some())
            && (visual || p.title_compatible(q))
    }
    /// 无视觉行锚点时按顶部和间隔贪心配对，每个来源只能使用一次。
    fn pairs(&self, rows: &[Slot]) -> Vec<Pair> {
        let mut by_row = HashMap::<usize, usize>::new();
        let mut groups = Vec::<Vec<Slot>>::new();
        for &r in rows {
            let l = &self.ls[r.i];
            if l.split_from_row
                && let Some(id) = l.visual_row_id
            {
                let i = *by_row.entry(id).or_insert_with(|| {
                    groups.push(vec![]);
                    groups.len() - 1
                });
                groups[i].push(r);
            }
        }
        let mut pairs = vec![];
        for mut group in groups {
            group.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
            if let [a, b, ..] = group[..]
                && self.marker(a)
                && self.matches(a, b, true)
            {
                pairs.push((a, b));
            }
        }
        if !pairs.is_empty() {
            pairs.sort_by(|&x, &y| {
                top(x)
                    .total_cmp(&top(y))
                    .then_with(|| x.0.b[0].total_cmp(&y.0.b[0]))
            });
            return pairs;
        }
        for &a in rows.iter().filter(|&&a| self.marker(a)) {
            pairs.extend(
                rows.iter()
                    .copied()
                    .filter(|&b| b.i != a.i && self.matches(a, b, false))
                    .map(|b| (a, b)),
            );
        }
        let key = |(a, b): Pair| {
            (
                top((a, b)),
                b.b[0] - a.b[2],
                self.ls[a.i].source_index,
                self.ls[b.i].source_index,
            )
        };
        pairs.sort_by(|&x, &y| key(x).partial_cmp(&key(y)).unwrap());
        let mut used = Sources::new();
        pairs.retain(|&(a, b)| {
            let ids = [self.ls[a.i].source_index, self.ls[b.i].source_index];
            if ids.iter().any(|i| used.contains(i)) {
                return false;
            }
            used.extend(ids);
            true
        });
        pairs
    }
    /// 无编号的脚注按首行缩进方向和上一行填充度区分条目。
    fn unmarked(&self, rows: &[Slot]) -> Vec<Vec<Slot>> {
        let Some(&first) = rows.first() else {
            return vec![];
        };
        let indented = first.b[0] - self.left > self.indent;
        let mut out = vec![vec![first]];
        for w in rows.windows(2) {
            let (a, b) = (w[0], w[1]);
            let compact = !indented
                && a.width() >= 0.7 * self.width
                && (b.b[0] - a.b[0]).abs() <= 0.5 * self.indent
                && self.ls[a.i].title_compatible(&self.ls[b.i])
                && a.gap(b, self.ls) <= self.indent;
            if a.width() >= 0.8 * self.width
                || compact
                || (b.b[0] - self.left > self.indent) != indented
            {
                out.last_mut().unwrap().push(b)
            } else {
                out.push(vec![b])
            }
        }
        out
    }
    /// 优先为编号匹配同缩进续行，再分别处理前缀和未匹配的剩余行。
    fn entries(&self, rows: &[Slot]) -> Vec<Vec<Slot>> {
        let markers = self.pairs(rows);
        if markers.is_empty() {
            return self.unmarked(rows);
        }
        let start = rows.partition_point(|r| r.b[1] < top(markers[0]));
        let mut entries = self.unmarked(&rows[..start]);
        let source = |r: Slot| self.ls[r.i].source_index;
        let mut used = rows[..start]
            .iter()
            .map(|&r| source(r))
            .collect::<Sources>();
        let tol = (0.75 * self.h).max(2. * self.glyph);
        for (i, &(a, b)) in markers.iter().enumerate() {
            let end = markers.get(i + 1).map_or(f64::INFINITY, |&p| top(p));
            let mut items = vec![a, b];
            used.extend([source(a), source(b)]);
            let mut prev = b;
            for &r in rows {
                if used.contains(&source(r))
                    || r.b[1] < b.b[1]
                    || r.b[1] >= end
                    || (r.b[0] - b.b[0]).abs() > tol
                    || prev.gap(r, self.ls) > 1.5 * self.h
                {
                    continue;
                }
                items.push(r);
                used.insert(source(r));
                prev = r;
            }
            items.sort_by(|x, y| x.row(self.ls).cmp(&y.row(self.ls)));
            entries.push(items);
        }
        let leftovers = rows
            .iter()
            .copied()
            .filter(|&r| !used.contains(&source(r)))
            .collect::<Vec<_>>();
        entries.extend(self.unmarked(&leftovers));
        entries.sort_by(|a, b| a[0].b[1].total_cmp(&b[0].b[1]));
        entries
    }
}
/// 在机构信息、明确编号和上标之后才启用几何拆分。
fn split(ls: &[Item], rows: &[Slot]) -> Vec<Vec<Slot>> {
    if rows.len() < 2 {
        return if rows.is_empty() {
            vec![]
        } else {
            vec![rows.to_vec()]
        };
    }
    let notes = Notes::measure(ls, rows);
    let heading = roles::role(&ls[rows[0].i].text) == Some("affiliations");
    let body = &rows[usize::from(heading)..];
    let numbered = |r: Slot| {
        re!(r"^\s*\d+[.)]\s+").is_match(&ls[r.i].text)
            && (r.b[0] - notes.left).abs() <= 0.5 * notes.h
    };
    if body.iter().filter(|&&r| numbered(r)).nth(1).is_some() {
        let mut starts = vec![0];
        starts.extend(
            rows.iter()
                .enumerate()
                .filter_map(|(i, &r)| numbered(r).then_some(i))
                .skip(1),
        );
        starts.push(rows.len());
        return starts
            .windows(2)
            .map(|w| rows[w[0]..w[1]].to_vec())
            .collect();
    }
    let text = body
        .iter()
        .map(|r| ls[r.i].text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if (heading || re!(r"[;；]\s*\d+\s*\D").is_match(&text))
        && re!(r"(?i)department|university|institute|hospital|centre|center|大学|学院|研究所|医院")
            .is_match(&text)
        && body.windows(2).all(|w| w[0].gap(w[1], ls) <= 1.5 * notes.h)
    {
        return vec![rows.to_vec()];
    }
    let mut starts = rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let l = &ls[r.i];
            (l.footnote_marker_start || page::compact::superscript(l)).then_some(i)
        })
        .collect::<Vec<_>>();
    if starts.len() >= 2 || starts.first().is_some_and(|&i| i > 0) {
        let mut prefix = split(ls, &rows[..starts[0]]);
        starts.push(rows.len());
        prefix.extend(starts.windows(2).map(|w| rows[w[0]..w[1]].to_vec()));
        return prefix;
    }
    notes.entries(rows)
}

/// 以同组中位节距收紧脚注行框，防止字体外框盖住相邻条目。
fn tight(ls: &[Item], rows: &[Slot], size: Size) -> BTreeMap<i64, Box4> {
    let h = height(rows);
    let steps = rows
        .windows(2)
        .map(|w| w[1].b[1] - w[0].b[1])
        .filter(|&v| v > 0.25 * h)
        .collect::<Vec<_>>();
    let limit = if steps.is_empty() {
        f64::INFINITY
    } else {
        0.9 * median(steps)
    };
    rows.iter()
        .map(|r| {
            let l = &ls[r.i];
            let b = r.b;
            let half = 0.5 * (b[3] - b[1]).min(r.h).min(limit).max(0.1);
            (
                l.source_index,
                geo::inverse([b[0], cy(b) - half, b[2], cy(b) + half], size, l.angle),
            )
        })
        .collect()
}
/// 同行先按真实横坐标排列，保证独立编号位于注释之前。
fn order(mut rows: Vec<Slot>) -> Vec<Slot> {
    rows.sort_by(|a, b| {
        a.b[1]
            .total_cmp(&b.b[1])
            .then_with(|| a.b[0].total_cmp(&b.b[0]))
    });
    let tol = 0.5 * height(&rows);
    let mut groups = Vec::<Vec<Slot>>::new();
    for r in rows {
        if let Some(group) = groups.last_mut()
            && (cy(r.b) - median(group.iter().map(|s| cy(s.b)).collect())).abs() <= tol
        {
            group.push(r)
        } else {
            groups.push(vec![r])
        }
    }
    groups
        .into_iter()
        .flat_map(|mut group| {
            group.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
            group
        })
        .collect()
}
/// 附回独立脚注编号，若正文首字已有同一编号仍认领字形但不重复输出数字。
pub(crate) fn grouped(ls: &[Item], groups: &[Sources], size: Size) -> (Vec<Assembled>, Sources) {
    let mut blocks = vec![];
    let mut used = Sources::new();
    if groups.is_empty() {
        return (blocks, used);
    }
    let by_source = ls
        .iter()
        .enumerate()
        .filter(|(_, l)| l.semantic_type.as_deref() == Some("page_footnote"))
        .map(|(i, l)| (l.source_index, Slot::from(lines::Row::at(i, l, size))))
        .collect::<BTreeMap<_, _>>();
    let markers = ls
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == 0
                && l.semantic_type.is_none()
                && re!(r"^\d{1,4}[.)]?$").is_match(l.text.trim())
        })
        .map(|(i, l)| Slot::from(lines::Row::at(i, l, size)))
        .collect::<Vec<_>>();
    for group in groups {
        let mut oriented = BTreeMap::<i32, Vec<Slot>>::new();
        for &r in group.iter().filter_map(|i| by_source.get(i)) {
            oriented.entry(ls[r.i].angle).or_default().push(r);
        }
        for (angle, mut rows) in oriented {
            rows.sort_by(|a, b| a.row(ls).cmp(&b.row(ls)));
            let mut boxes = tight(ls, &rows, size);
            for mut entry in split(ls, &rows) {
                let mut duplicates = Sources::new();
                if angle == 0 && !markers.is_empty() {
                    let bounds = union(entry.iter().map(|r| boxes[&ls[r.i].source_index])).unwrap();
                    let mut attached = vec![];
                    for &r in &markers {
                        let m = &ls[r.i];
                        let b = m.ink_bbox.unwrap_or(m.bbox);
                        if used.contains(&m.source_index) || b[2] - b[0] > 4. * r.h {
                            continue;
                        }
                        let overlaps = |l: &Item| geo::axis_overlap(b, l.bbox, 1, true) >= 0.4;
                        let adjacent = entry
                            .iter()
                            .map(|r| &ls[r.i])
                            .any(|l| overlaps(l) && (b[2] - l.bbox[0]).abs() <= 0.5 * r.h);
                        if geo::overlap(b, bounds, false) >= 0.55 || adjacent && b[2] >= bounds[0] {
                            if entry.iter().map(|r| &ls[r.i]).any(|l| {
                                overlaps(l)
                                    && (b[0] - l.bbox[0]).abs() <= 0.5 * r.h
                                    && l.text.trim_start().strip_prefix(m.text.trim()).is_some_and(
                                        |s| !s.chars().next().is_some_and(ucd::is_decimal),
                                    )
                            }) {
                                duplicates.insert(m.source_index);
                            }
                            boxes.insert(m.source_index, b);
                            attached.push(r);
                        }
                    }
                    entry.extend(attached);
                }
                let ordered = order(entry);
                let members = ordered.iter().map(|r| &ls[r.i]).collect::<Vec<_>>();
                let content = join(
                    members
                        .iter()
                        .filter(|l| !duplicates.contains(&l.source_index))
                        .map(|l| &l.text),
                );
                if content.is_empty() {
                    continue;
                }
                let bounds = union(members.iter().map(|l| boxes[&l.source_index])).unwrap();
                let mut value =
                    json!({"type":"page_footnote","bbox":bounds,"angle":angle,"content":content});
                membership(&mut value, &members);
                if let Some(b) = lines::tight_group(members.iter().copied(), size) {
                    value["_tight_output_bbox"] = json!(b);
                }
                lines::retain_members(
                    &mut value,
                    members.iter().copied(),
                    members.iter().any(|l| !l.layout_glyph_ranges.is_empty()),
                );
                used.extend(members.iter().map(|l| l.source_index));
                blocks.push(Assembled::plain(value));
            }
        }
    }
    (blocks, used)
}
