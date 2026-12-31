//! 把原字或 OCR 四边形按中位字宽和行高放回等宽文本中，不依赖表格识别成功。
use super::*;
#[derive(Clone)]
struct Fragment {
    text: String,
    b: Box4,
}
/// 保留普通标点，只规范化印刷引号、连接号、空格和拉丁连字。
pub(super) fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '‘' | '’' | '‚' | '′' => out.push('\''),
            '“' | '”' | '„' | '″' => out.push('"'),
            '‐'..='―' | '−' | '\x02' => out.push('-'),
            '\u{a0}' => out.push(' '),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' => out.push_str("ft"),
            'ﬆ' => out.push_str("st"),
            _ => out.push(c),
        }
    }
    out
}
#[derive(Default)]
struct Run<'a> {
    text: String,
    b: Box4,
    last: Option<(&'a Char, Box4)>,
    width: f64,
    count: usize,
    space: bool,
}
impl Run<'_> {
    /// 片段在页面原方向形成，确定最终范围后才转到表内局部方向。
    fn flush(&mut self, out: &mut Vec<Fragment>, size: Size, angle: i32) {
        let text = self.text.trim_matches(ucd::is_space);
        if !text.is_empty() {
            out.push(Fragment {
                text: text.to_owned(),
                b: geo::rotate(self.b, size, angle),
            })
        }
        *self = Self::default()
    }
}
/// 在中英文混排文本中区分相邻字母数字和标点。
pub(super) fn alnum(c: char) -> bool {
    ucd::is_alpha(c) || ucd::is_numeric(c)
}
/// 遇到新行或足够宽的净空结束片段；显式空格和几何推断的词界只保留一次。
fn fragments(chars: &[Char], table: Box4, angle: i32, tight: bool) -> Vec<Fragment> {
    let [x, y, r, d] = table;
    let size = [r - x, d - y];
    let mut out = vec![];
    let mut run = Run::default();
    for (ch, _) in selected(chars, table, None) {
        let s = ch.text.as_str();
        if matches!(s, "\r" | "\n") {
            run.flush(&mut out, size, angle);
            continue;
        }
        if !s.is_empty() && s.chars().all(ucd::is_space) {
            if run.last.is_some() {
                run.space = true
            }
            continue;
        }
        let Some([a, b, c, e]) = geo::normalize(Some(ch.bbox.0), false) else {
            continue;
        };
        let bbox = [a - x, b - y, c - x, e - y];
        let h = bbox[3] - bbox[1];
        if h < 0.5 || s.is_empty() {
            continue;
        }
        let text = normalize(s);
        if let Some((prev, last)) = run.last {
            let gap = bbox[0] - last[2];
            let width = run.b[2] - run.b[0];
            let overlap = bbox[1] < run.b[3] + 2. && bbox[3] > run.b[1] - 2.;
            let change = bbox[1] > last[3] + 2.
                || bbox[1] > last[3] && gap < -5.
                || width > 20. && gap < -(width * 0.5);
            if !overlap
                || change
                || gap >= 15.
                || run.space && gap > run.width / run.count as f64 * 2.2
            {
                run.flush(&mut out, size, angle);
            } else if run.space
                || gap > h * 0.35
                    && run.text.chars().next_back().is_some_and(alnum)
                    && text.chars().next().is_some_and(alnum)
                || tight && needs_tight_space(prev, ch, None)
            {
                run.text.push(' ');
                run.space = false
            }
        }
        run.b = if run.last.is_some() {
            geo::union_pair(run.b, bbox)
        } else {
            bbox
        };
        run.text.push_str(&text);
        run.last = Some((ch, bbox));
        run.width += bbox[2] - bbox[0];
        run.count += 1;
    }
    run.flush(&mut out, size, angle);
    out
}
/// NumPy 参考把整个点集按 float32 转换后再取坐标极值。
fn coordinate(v: &Value) -> Option<f64> {
    let val = match v {
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    } as f32;
    val.is_finite().then_some(val as f64)
}
/// 接受扁平顶点和规则多维数组，拒绝嵌套维度不一致或非有限坐标。
fn points(v: &Value, out: &mut Vec<f64>, shape: &mut Vec<usize>, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    if let Some(a) = v.as_array() {
        if depth == shape.len() {
            shape.push(a.len())
        }
        return !a.is_empty()
            && shape.get(depth) == Some(&a.len())
            && a.iter().all(|p| points(p, out, shape, depth + 1));
    }
    if depth == shape.len() {
        shape.push(0)
    }
    let Some(x) = coordinate(v) else { return false };
    out.push(x);
    shape[depth] == 0
}
/// 取合法文字和裁剪后的 OCR 多边形范围。置信度不参与位置投影。
fn ocr(raw: &Value, size: Size) -> Option<Fragment> {
    let item = raw.as_array()?;
    let rec = item.get(1)?.as_array()?;
    if rec.len() < 2 {
        return None;
    }
    let text = normalize(rec[0].as_str()?);
    let text = text.trim_matches(ucd::is_space);
    if text.is_empty() {
        return None;
    }
    let mut data = vec![];
    if !points(item.first()?, &mut data, &mut vec![], 0) || !data.len().is_multiple_of(2) {
        return None;
    }
    let bbox = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| [p[0], p[1], p[0], p[1]])
        .reduce(geo::union_pair)?;
    let b = geo::intersection(bbox, [0., 0., size[0], size[1]]);
    // 与 v0.11.2 相同，先分别限制两端，再按非严格坐标规则整理反向框。
    let b = geo::normalize(Some(b), false)?;
    Some(Fragment {
        text: text.into(),
        b,
    })
}
struct Band {
    top: f64,
    bottom: f64,
    items: Vec<Fragment>,
}
/// 先按半行高分桶，再验证同一行各片段垂直相容且不会横向碰撞。
fn bands(mut items: Vec<Fragment>, w: f64, h: f64) -> Vec<Band> {
    let tol = (h * 0.5).max(5.);
    let key = |f: &Fragment| ((f.b[1] / tol).round_ties_even(), f.b[0]);
    items.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap());
    let mut rows = Vec::<Band>::new();
    for f in items {
        let b = f.b;
        if let Some(row) = rows.last_mut() {
            let span = row.top..=row.bottom;
            let top = row.top.min(b[1]);
            let bottom = row.bottom.max(b[3]);
            if (span.contains(&geo::center(b)[1]) || span.contains(&b[1]))
                && bottom - top <= 1.8 * h
                && !row
                    .items
                    .iter()
                    .any(|v| geo::axis_overlap(v.b, b, 0, false) > (w / 3.).max(5.))
            {
                row.top = top;
                row.bottom = bottom;
                row.items.push(f);
                continue;
            }
        }
        rows.push(Band {
            top: b[1],
            bottom: b[3],
            items: vec![f],
        })
    }
    for row in &mut rows {
        row.items.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]))
    }
    rows.sort_by(|a, b| a.top.total_cmp(&b.top));
    rows
}
/// 在写出前扣除所有非空行的公共缩进，避免为原始页面的绝对偏移反复分配空格。
fn project(mut items: Vec<Fragment>, blank: bool) -> String {
    items.retain(|i| !i.text.is_empty() && geo::nonempty(i.b));
    if items.is_empty() {
        return String::new();
    }
    let w = median(
        items
            .iter()
            .map(|i| (i.b[2] - i.b[0]) / i.text.chars().count() as f64)
            .collect(),
    )
    .max(0.1);
    let h = median(items.iter().map(|i| i.b[3] - i.b[1]).collect()).max(0.1);
    let rows = bands(items, w, h);
    let column = |b: Box4| (b[0] / w).round_ties_even() as usize;
    let indent = rows.iter().map(|r| column(r.items[0].b)).min().unwrap();
    let mut out = String::new();
    let mut prev = None::<f64>;
    for row in rows {
        if let Some(bottom) = prev {
            let gap = row.top - bottom;
            let newlines = if blank && gap > 1.25 * h {
                ((gap / h).round_ties_even() as usize).max(2)
            } else {
                1
            };
            if out.try_reserve(newlines).is_err() {
                return String::new();
            }
            out.extend(std::iter::repeat_n('\n', newlines));
        }
        let mut at = 0;
        for f in row.items {
            let next = column(f.b)
                .saturating_sub(indent)
                .max(at + usize::from(at > 0 && !out.ends_with(' ')));
            if out.try_reserve(next - at).is_err() {
                return String::new();
            }
            out.extend(std::iter::repeat_n(' ', next - at));
            out.push_str(&f.text);
            at = next + f.text.chars().count()
        }
        prev = Some(row.bottom)
    }
    out
}
/// 可选保留行间空白，表格和原生等宽代码区共享物理字符选择。
pub(crate) fn project_pdf_spatial_text(
    chars: &[Char],
    region: Box4,
    rotation: i32,
    blank: bool,
    tight: bool,
) -> String {
    geo::normalize(Some(region), false).map_or_else(String::new, |b| {
        project(fragments(chars, b, angle(rotation), tight), blank)
    })
}
/// 从预读取的页面证据投影指定表格区域，角度按页面视觉方向给出。
pub fn project_native_table_text(page: &PdfTablePage, bbox: Box4, angle: i32) -> String {
    project_pdf_spatial_text(&page.geometry.chars, bbox, angle, false, true)
}
/// OCR 输入每项由坐标数组和识别结果二元组构成，空白或退化输入返回空文本。
pub fn project_table_text(ocr_result: &Value, table_size: [i64; 2]) -> String {
    if table_size.iter().any(|&x| x <= 0) {
        return String::new();
    }
    let size = table_size.map(|x| x as f64);
    let items = ocr_result
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| ocr(v, size))
        .collect();
    project(items, false)
}
/// 图表按完整标签而非单字投影，保持标签原始文字和相对列位置。
pub(crate) fn labels(items: &[&Item]) -> String {
    project(
        items
            .iter()
            .map(|l| Fragment {
                text: l.text.clone(),
                b: l.bbox,
            })
            .collect(),
        false,
    )
}
