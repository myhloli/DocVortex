//! 图形初步定位仅消费原生文字、位图、路径和轴线；后续认领另行判断标题、表格与跨栏冲突。
use super::*;
use docvortex_core::rule_graphics as kernel;
mod chart;
pub(crate) mod paths;
/// 宽度、高度和短边在同一个坐标系内计算，允许零宽的投影。
fn width(b: Box4) -> f64 {
    b[2] - b[0]
}
/// 取框高。
fn height(b: Box4) -> f64 {
    b[3] - b[1]
}
/// 图形证据需要限制最短边，避免长细装饰线误入。
fn side(b: Box4) -> f64 {
    width(b).min(height(b))
}
/// 取局部横坐标中心。
fn cx(b: Box4) -> f64 {
    geo::center(b)[0]
}
/// 取局部纵坐标中心。
fn cy(b: Box4) -> f64 {
    geo::center(b)[1]
}
/// 使用已有分类内核判断数字、负号、百分比和小数的组合。
fn numeric(l: &Item, mode: usize) -> bool {
    use docvortex_core::text_pipeline::{UnicodeProperties, graphic_numeric_flags};
    let props = if l.text.is_ascii() {
        UnicodeProperties::default()
    } else {
        docvortex_pdf::text::properties([l.text.as_str()])
    };
    graphic_numeric_flags(&l.text, &props) & (1 << mode) != 0
}
impl Source {
    /// 只采纳水平方向文字估算图形尺度。
    pub(crate) fn median_height(&self, fallback: f64) -> f64 {
        let h = self
            .lines
            .iter()
            .filter(|l| l.angle == 0)
            .map(|l| l.height(l.bbox))
            .collect::<Vec<_>>();
        if h.is_empty() { fallback } else { median(h) }
    }
    /// 避免中文松框大幅超出字宽造成图形检测尺度过大。
    fn graphic_height(&self, fallback: f64) -> f64 {
        let mut w = vec![];
        let mut ink = vec![];
        for c in &self.chars {
            if let Some(b) = c.tight_bbox.flatten()
                && c.text.len() == 3
                && matches!(c.text.chars().next(), Some('\u{4e00}'..='\u{9fff}'))
            {
                w.push(width(c.bbox.0));
                ink.push(height(b))
            }
        }
        if w.len() < 20 {
            return fallback;
        }
        let x = median(w);
        if x > 0. && fallback >= 2.2 * x && (0.5 * x..=1.4 * x).contains(&median(ink)) {
            x
        } else {
            fallback
        }
    }
}
/// 强图形证据按面积优先。已完全包含则跳过，部分覆盖则合并为一个区域。
fn merge(mut candidates: Vec<Box4>) -> Vec<Box4> {
    candidates.sort_by(|a, b| geo::area(*b).total_cmp(&geo::area(*a)));
    let mut out = vec![];
    for b in candidates {
        if out.iter().any(|&v| geo::overlap(b, v, false) >= 0.9) {
            continue;
        }
        let mut new = b;
        out.retain(|&v| {
            if geo::overlap(b, v, true) >= 0.75 {
                new = geo::union_pair(new, v);
                false
            } else {
                true
            }
        });
        out.push(new)
    }
    out.sort_by(by_position);
    out
}
pub(crate) mod bars;
/// 两个字体签名去掉子集前缀和非语义分隔符后是否为同族。
fn same_family(a: &Item, b: &Item) -> bool {
    let key = |l: &Item| l.font_signature.as_ref().and_then(|s| lines::family(&s.0));
    key(a).zip(key(b)).is_some_and(|(x, y)| x == y)
}
static NOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:sources?|notes?)\s*:").unwrap());
/// 图形边缘的多行标题独立成段，图核扩展时保护这些标题及同字体续行。
fn protect(lines: &mut [Item], cores: &[Box4], em: f64, taken: &Ids) -> HashSet<i64> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Za-z]{2,}\b").unwrap());
    let mut result = HashSet::new();
    let mut order = (0..lines.len())
        .filter(|&i| lines[i].angle == 0 && !taken.contains(&lines[i].source_index))
        .collect::<Vec<_>>();
    order.sort_by(|&i, &j| {
        let (x, y) = (&lines[i], &lines[j]);
        (x.bbox[1], x.bbox[0], x.source_index)
            .partial_cmp(&(y.bbox[1], y.bbox[0], y.source_index))
            .unwrap()
    });
    for (k, &i) in order.iter().enumerate() {
        let seed = &lines[i];
        if !chart::FIGURE.is_match(&seed.text) {
            continue;
        }
        let mut wrapped = vec![i];
        let b = seed.bbox;
        if seed.font_signature.is_some() {
            for &j in &order[k + 1..] {
                let prev = lines[*wrapped.last().unwrap()].bbox;
                let l = &lines[j];
                if l.bbox[1] - prev[3] > 0.75 * em {
                    break;
                }
                if !same_family(l, seed)
                    || (l.dominant_font_weight.unwrap_or(400.)
                        - seed.dominant_font_weight.unwrap_or(400.))
                    .abs()
                        >= 100.
                    || (l.bbox[0] - b[0]).abs() > 0.3 * em
                    || cy(l.bbox) <= cy(prev)
                {
                    continue;
                }
                if WORD.find_iter(&l.text).take(2).count() < 2
                    || chart::FIGURE.is_match(&l.text)
                    || width(l.bbox) > 1.5 * width(b)
                {
                    break;
                }
                wrapped.push(j)
            }
        }
        let span = union(wrapped.iter().map(|&j| lines[j].bbox)).unwrap();
        if wrapped.len() >= 2
            && annotations::strong(&seed.text)
            && cores.iter().any(|&a| {
                geo::axis_overlap(span, a, 0, true) >= 0.35
                    && (0.0..=4. * em).contains(&(a[1] - span[3]))
                    && b[3] <= a[1]
            })
        {
            let group = lines
                .iter()
                .filter(|l| !taken.contains(&l.source_index))
                .filter_map(|l| l.paragraph_group)
                .max()
                .map_or(0, |g| g + 1);
            for j in wrapped {
                let l = &mut lines[j];
                l.semantic_type = Some("caption".into());
                l.title_suppressed = true;
                l.paragraph_group = Some(group);
                result.insert(l.source_index);
            }
        }
        let matches = cores
            .iter()
            .copied()
            .filter(|&a| {
                geo::axis_overlap(b, a, 0, true) >= 0.35
                    && ((a[3] - 2.5 * em..=a[3] + 2.5 * em).contains(&cy(b))
                        || (-0.25 * em..=4. * em).contains(&(a[1] - b[3])))
            })
            .collect::<Vec<_>>();
        let Some(top) = matches.iter().map(|a| a[1]).reduce(f64::min) else {
            continue;
        };
        let seed = &lines[i];
        result.insert(seed.source_index);
        let mut prev = b;
        let above = matches.iter().any(|a| b[3] <= a[1] + 0.25 * em);
        for &j in &order[k + 1..] {
            let l = &lines[j];
            let a = l.bbox;
            if a[1] - prev[3] > 0.75 * em {
                break;
            }
            if cy(a) <= cy(prev) {
                continue;
            }
            let inset = above
                && a[0] >= b[0] - 0.25 * em
                && a[2] <= b[2] + 0.25 * em
                && !numeric(l, 1)
                && !chart::FIGURE.is_match(&l.text)
                && !NOTE.is_match(&l.text)
                && a[3] <= top;
            if above && !inset {
                break;
            }
            if !inset && (a[0] - b[0]).abs() > em
                || seed.font_signature.is_some()
                    && l.font_signature.is_some()
                    && seed.font_signature != l.font_signature
            {
                continue;
            }
            result.insert(l.source_index);
            prev = a;
            if l.text
                .trim_end_matches(ucd::is_space)
                .ends_with(['.', '!', '?'])
            {
                break;
            }
        }
    }
    result
}
pub(crate) use chart::descriptions;
/// 九类候选依次输入并集计算，观察者只能读取计算产物，不能更改图元。
pub(crate) fn detect(s: &mut Source, mut observe: impl FnMut(&'static str, &[Box4])) -> Vec<Box4> {
    if s.snap.paths.is_empty() && s.images.is_empty() {
        return vec![];
    }
    let em = s.graphic_height(s.median_height(1.));
    let mut all = vec![];
    let mut add = |name, boxes: Vec<Box4>| {
        observe(name, &boxes);
        all.extend(boxes)
    };
    add("isolated_vector_components", paths::isolated(s));
    add("_detect_native_diagram_components", paths::diagrams(s, em));
    add("_detect_stacked_column_graphics", chart::stacked(s, em));
    add("_detect_native_raster_axis_graphics", chart::axes(s));
    add("_detect_native_bar_graphics", bars::detect(s, em));
    add(
        "_detect_captioned_concentric_path_graphics",
        chart::rings(s, em),
    );
    add("_detect_complex_path_containers", paths::containers(s, em));
    add("_detect_axis_path_graphics", paths::axes(s, em));
    add("_detect_complex_drawing_components", paths::drawings(s, em));
    merge(all)
}
/// 无需分组诊断时仅保留确定的强图形区域。
pub(crate) fn strong(s: &mut Source) -> Vec<Box4> {
    detect(s, |_, _| {})
}
#[cfg(feature = "validation")]
/// 回放独立图形函数，按要求保留组段后的编号。
pub(crate) fn check(
    s: &mut Source,
    op: &str,
    args: &serde_json::Value,
    kwargs: &serde_json::Value,
) -> serde_json::Value {
    use serde_json::json;
    let em = args[0]
        .as_f64()
        .or_else(|| kwargs["em"].as_f64())
        .unwrap_or_default();
    match op {
        "isolated" => json!(paths::isolated(s)),
        "axes" => json!(chart::axes(s)),
        "stacked" => json!(chart::stacked(s, em)),
        "diagram" => json!(paths::diagrams(s, em)),
        "rings" => json!(chart::rings(s, em)),
        "bars" => json!(bars::detect(s, em)),
        "descriptions" => {
            descriptions(s);
            json!(
                s.lines
                    .iter()
                    .map(|l| l.paragraph_group)
                    .collect::<Vec<_>>()
            )
        }
        "multi_grid" => json!(regions::multicolumn(
            s,
            em,
            serde_json::from_value(args[1].clone()).unwrap()
        )),
        "filled" => {
            let items = regions::tiled(
                s,
                &serde_json::from_value::<Vec<Box4>>(args[0].clone()).unwrap_or_default(),
            );
            let mut values = vec![];
            for c in items {
                let mut v = json!(c);
                // 拼色候选按矩形数量加固定整数分，对外投影沿用该运算的整型结果。
                v["score"] = (c.score as i64).into();
                values.push(v);
            }
            serde_json::Value::Array(values)
        }
        "strong_scene" => json!(strong(s)),
        _ => unreachable!(),
    }
}
use serde_json::{Value, json};
type Ids = std::collections::BTreeSet<i64>;
type Blocks = (Vec<Value>, Ids);
/// 几何排序保持绘制顺序解决同坐标冲突。
fn order(a: Box4, b: Box4) -> std::cmp::Ordering {
    a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0]))
}
/// 读取内部块的页面绝对坐标，保留坐标的浮点精度。
pub(crate) fn bbox(block: &Value) -> Box4 {
    std::array::from_fn(|i| block["bbox"][i].as_f64().expect("internal visual bbox"))
}
/// 同一图元的重复提取可有半点以内的描边误差。
pub(crate) fn equal(a: Box4, b: Box4) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 0.5)
}
/// 图内文字按视觉行聚合，带旋转日期的数值图先统一横轴再排序。
pub(crate) fn content(items: &[&Item], size: Size, spatial: bool) -> Result<String> {
    let clean = |s: &str| {
        docvortex_core::text_pipeline::clean_pdf_text(s, true, false)
            .trim_matches(ucd::is_space)
            .to_string()
    };
    let count = items
        .iter()
        .filter(|l| re!(r"^[\d.,%+/−-]+$").is_match(l.text.trim_matches(ucd::is_space)))
        .count();
    let chart = count >= 6 && count as f64 >= 0.45 * items.len() as f64;
    if chart && spatial && items.iter().all(|l| l.angle == 0) {
        return Ok(clean(&table::labels(items)));
    }
    let mut groups = indexmap::IndexMap::new();
    for &l in items {
        let key = l
            .visual_row_id
            .map_or((l.angle, true, l.source_index), |v| {
                (l.angle, false, v as i64)
            });
        groups.entry(key).or_insert_with(Vec::new).push(l);
    }
    let mut rows = vec![];
    let mut rotated = vec![];
    for group in groups.into_values() {
        let b = union(group.iter().map(|l| l.bbox)).unwrap();
        let text = lines::visual_row(group.iter().map(|&l| (l, l.local(size))).collect(), size)?;
        if !text.is_empty() {
            if chart && matches!(group[0].angle, 90 | 270) {
                rotated.push((rows.len(), b, group[0].angle, group[0].effective_height))
            }
            rows.push((b, text))
        }
    }
    for &(_, b, a, h) in &rotated {
        let peers = rotated
            .iter()
            .filter(|&&(_, r, angle, em)| {
                angle == a && (r[1] - b[1]).abs().min((r[3] - b[3]).abs()) <= 0.5 * h.min(em)
            })
            .collect::<Vec<_>>();
        if peers.len() >= 3 {
            let top = peers.iter().map(|q| q.1[1]).reduce(f64::min).unwrap();
            for &(i, _, _, _) in peers {
                rows[i].0[1] = top
            }
        }
    }
    rows.sort_by(|a, b| order(a.0, b.0));
    Ok(clean(
        &rows.into_iter().map(|v| v.1).collect::<Vec<_>>().join("\n"),
    ))
}
/// 行框不足以确认包含关系时，只有全部可见字都带墨迹框才采用紧框。
fn form_member(l: &Item, b: Box4) -> Option<Box4> {
    if geo::overlap(l.bbox, b, false) >= 0.9 {
        return Some(l.bbox);
    }
    let ink = if let Some(ink) = l.ink_bbox {
        ink
    } else {
        let boxes = l
            .chars
            .iter()
            .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
            .map(|c| geo::normalize(c.tight_bbox.flatten(), false))
            .collect::<Option<Vec<_>>>()?;
        union(boxes)?
    };
    (geo::overlap(ink, b, false) >= 0.99).then_some(ink)
}
/// Form 同时要求几何覆盖和可用的对象归属证据。
fn owned(s: &Source, l: &Item, b: Box4) -> Option<Box4> {
    if let Some((_, ids)) = s.roles.members.iter().find(|v| v.0 == b)
        && !forms::owns(l, ids)
    {
        return None;
    }
    form_member(l, b)
}
/// 被多个容器覆盖的行只需要其中一个有效的原件归属。
pub(crate) fn allows(s: &Source, l: &Item, region: Box4) -> bool {
    let mut inside = false;
    for (b, ids) in &s.roles.members {
        if geo::overlap(*b, region, false) >= 0.75 && form_member(l, *b).is_some() {
            inside = true;
            if forms::owns(l, ids) {
                return true;
            }
        }
    }
    !inside
}
pub(crate) mod blocks;
pub(crate) mod caption;
pub(crate) mod filled;
pub(crate) mod form;
pub(crate) mod partitions;
pub(crate) mod raster;
pub(crate) use paths::connect;
pub(crate) mod parallel;
