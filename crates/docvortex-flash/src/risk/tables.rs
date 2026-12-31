//! 检查表格是否只剩列头、吞入整幅插图或在已有数据中再次出现独立表题。
use super::*;
use docvortex_common::{
    content::text::split_lines,
    markup::{Markup, ROOT},
};
use regions::notes::CAPTION;
/// 金额与比例按原始分组和单位匹配，文本中的普通数字不算独立金额。
pub(super) fn amount(s: &str) -> bool {
    re!(r"^[-+−(]?\s*[$€£¥]?\s*(?:\d{1,3}(?:[, .’']\d{3})+|\d+)(?:[.,]\d{1,2})?\s*[%‰)]?$")
        .is_match(s)
}
/// 判断是否含有指定数量的 Unicode 字母。
fn letters(s: &str, n: usize) -> bool {
    s.chars().filter(|&c| ucd::is_alpha(c)).take(n).count() == n
}
/// 只识别首次出现的强表题编号。
fn caption(s: &str) -> Option<String> {
    if !CAPTION.is_match(s) || !annotations::strong(s) {
        return None;
    }
    annotations::label(s)
}
struct Cell {
    text: String,
    data: bool,
    single_line: bool,
    basic: bool,
    wide: bool,
}
struct Grid {
    rows: Vec<Vec<Cell>>,
    media: bool,
}
/// 折叠 HTML 中的可见空白，与正文投影的列间空隙分开处理。
fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
impl Grid {
    /// 遍历当前表的直接行和分区，不把嵌套表的行直接拼入外表。
    fn parse(html: &str) -> Option<Self> {
        let tree = Markup::parse_fragment(html);
        let table = tree.find(ROOT, "table")?;
        let media = tree
            .descendants(table)
            .any(|id| matches!(tree[id].name.as_str(), "img" | "svg" | "object"));
        let mut rows = vec![];
        for tr in tree.descendants(table).filter(|&id| tree[id].name == "tr") {
            let parent = tree[tr].parent?;
            let section = tree[parent].name.as_str();
            if parent != table
                && (!matches!(section, "tbody" | "thead" | "tfoot")
                    || tree[parent].parent != Some(table))
            {
                continue;
            }
            let mut cells = vec![];
            for id in tree.child_elements(tr) {
                let v = &tree[id];
                if !matches!(v.name.as_str(), "td" | "th") {
                    continue;
                }
                cells.push(Cell {
                    text: tree
                        .text(id, "", false)
                        .trim_matches(ucd::is_space)
                        .to_owned(),
                    data: section != "thead" && v.name == "td",
                    single_line: !tree
                        .descendants(id)
                        .any(|c| matches!(tree[c].name.as_str(), "br" | "p" | "div" | "table")),
                    basic: section != "tfoot"
                        && v.attr("colspan").unwrap_or("1") == "1"
                        && v.attr("rowspan").unwrap_or("1") == "1",
                    wide: v
                        .attr("colspan")
                        .and_then(|s| s.trim().parse::<f64>().ok())
                        .is_some_and(|n| n >= 3.),
                });
            }
            rows.push(cells)
        }
        Some(Self { rows, media })
    }
    /// 表内至少两行同时具有可读行名和两格独立金额。
    fn numeric(&self) -> bool {
        self.rows
            .iter()
            .rev()
            .filter(|r| {
                r.iter().any(|v| v.data)
                    && r.iter().any(|v| letters(&v.text, 1))
                    && r.iter()
                        .filter(|v| amount(&compact(&v.text)))
                        .take(2)
                        .count()
                        >= 2
            })
            .nth(1)
            .is_some()
    }
    /// 跨三列以上的编号题名必须前后都有数据，且其后重新开始独立表头。
    fn inner(&self) -> Option<String> {
        let data = self
            .rows
            .iter()
            .map(|r| {
                r.iter()
                    .filter(|v| v.text.chars().any(ucd::is_digit))
                    .take(2)
                    .count()
                    >= 2
            })
            .collect::<Vec<_>>();
        for i in 2..self.rows.len().saturating_sub(2) {
            let [c] = &self.rows[i][..] else { continue };
            if c.wide
                && let Some(id) = caption(&c.text)
                && data[..i].iter().filter(|&&x| x).count() >= 2
                && data[i + 1..].iter().filter(|&&x| x).count() >= 2
                && self.rows[i + 1]
                    .iter()
                    .filter(|v| letters(&v.text, 1))
                    .count()
                    >= 2
            {
                return Some(id);
            }
        }
        None
    }
    /// 上方并列不同图号、空白中排和下方多个来源同时出现才认定图被表格吞入。
    fn figures(&self) -> Option<usize> {
        let r = &self.rows;
        if self.media
            || r.len() < 3
            || r[1..r.len() - 1]
                .iter()
                .flatten()
                .any(|v| !v.text.is_empty())
        {
            return None;
        }
        let labels = r[0]
            .iter()
            .map(|v| compact(&v.text))
            .filter(|s| {
                re!(r"(?i)^(?:图\s*[0-9０-９一二三四五六七八九十]|fig(?:ure)?\.?\s*[0-9])")
                    .is_match(s)
                    && annotations::strong(s)
            })
            .filter_map(|s| annotations::label(&s))
            .collect::<HashSet<_>>();
        let sources = r
            .last()?
            .iter()
            .filter(|v| {
                re!(r"(?i)^(?:data sources?|sources?|数据来源|资料来源|来源)\s*[:：]\s*\S")
                    .is_match(&v.text)
            })
            .count();
        (labels.len() >= 2 && sources >= labels.len()).then_some(labels.len())
    }
}
/// 只有单行未合并的列名和表下紧贴且水平分离的数据列能形成脱落表体证据。
fn detached(b: Box4, content: &str, bs: &[Block]) -> Option<usize> {
    if content.matches("<tr>").count() != 1 {
        return None;
    }
    let (w, h) = (width(b), depth(b));
    let mut row = bs
        .iter()
        .filter(|v| {
            let a = v.b;
            v.upright()
                && matches!(v.k, "text" | "paragraph_title" | "doc_title")
                && b[0] - 0.015 * w <= a[0]
                && a[2] <= b[2] + 0.015 * w
                && width(a) < 0.55 * w
                && (-0.15 * h..=0.025_f64.min(0.75 * h)).contains(&(a[1] - b[3]))
        })
        .collect::<Vec<_>>();
    row.sort_by(|p, q| p.b[0].total_cmp(&q.b[0]));
    if row.len() < 3 || row.last()?.b[2] - row[0].b[0] < 0.65 * w {
        return None;
    }
    let top = row.iter().map(|p| p.b[1]);
    if top.clone().reduce(f64::max)? - top.reduce(f64::min)? > 0.5 * h
        || row.windows(2).any(|v| v[0].b[2] > v[1].b[0] + 0.005 * w)
        || row.iter().filter(|v| letters(&v.plain(), 2)).count() < 2
    {
        return None;
    }
    let grid = Grid::parse(content)?;
    let cells = grid.rows.first()?;
    (cells.len() >= row.len() && cells.iter().all(|c| c.basic && letters(&c.text, 1)))
        .then_some(row.len())
}
/// 按真实行高聚合表外的短单元，再检查两条金额右端轨是否延续至少三行。
pub(super) fn continued(b: Box4, bs: &[Block]) -> Option<usize> {
    let w = width(b);
    let mut stop = 1_f64.min(b[3] + 0.48);
    let mut cells = vec![];
    for v in bs.iter().filter(|v| v.upright()) {
        let [x, y, r, base] = v.b;
        if y < b[3] - 0.002 || y >= stop || x < b[0] - 0.012 * w || r > b[2] + 0.012 * w {
            continue;
        }
        if matches!(
            v.k,
            "caption" | "table" | "image" | "chart" | "code" | "doc_title" | "paragraph_title"
        ) && r - x > 0.45 * w
        {
            stop = stop.min(y)
        }
        if v.k == "text" && base - y <= 0.045 && r - x < 0.55 * w {
            let s = v.plain();
            let text = s.trim_matches(ucd::is_space);
            if !text.is_empty() {
                cells.push((y, x, r, base, text.to_owned()))
            }
        }
    }
    if cells.len() < 9 {
        return None;
    }
    cells.sort_by(|p, q| p.partial_cmp(q).unwrap());
    type Cell = (f64, f64, f64, f64, String);
    let mut rows: Vec<Vec<Cell>> = vec![];
    for cell in cells {
        if cell.0 >= stop {
            break;
        }
        if let Some(row) = rows.last_mut()
            && cell.0 - row[0].0 <= 0.4 * 0.025_f64.min(cell.3 - cell.0).min(row[0].3 - row[0].0)
        {
            row.push(cell)
        } else {
            rows.push(vec![cell])
        }
    }
    let mut rails = vec![];
    for r in rows {
        if r.len() < 3
            || !r.iter().any(|c| letters(&c.4, 2))
            || r.iter().map(|c| c.2).reduce(f64::max)? - r.iter().map(|c| c.1).reduce(f64::min)?
                < 0.32 * w
        {
            continue;
        }
        let mut pairs = r
            .iter()
            .filter(|v| v.2 - v.1 < 0.22 * w && amount(&v.4))
            .map(|v| [v.1, v.2])
            .collect::<Vec<_>>();
        pairs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for &[a, b] in pairs.array_windows::<2>() {
            if b[0] - a[1] >= 0.025 * w {
                rails.push([r[0].0, a[1], b[1]])
            }
        }
    }
    for &[y, x, t] in &rails {
        if y - b[3] > 0.05 {
            break;
        }
        let mut heights = rails
            .iter()
            .filter(|r| (r[1] - x).abs() <= 0.018 * w && (r[2] - t).abs() <= 0.018 * w)
            .map(|v| v[0])
            .collect::<Vec<_>>();
        heights.dedup();
        if heights.len() >= 3 && heights.last()? - heights.first()? >= 0.038 {
            return Some(heights.len());
        }
    }
    None
}

/// 识别纯文本投影行上的固定列分隔符，保留单列原句。
fn fields(content: &str) -> Vec<Vec<String>> {
    split_lines(content)
        .filter(|s| !s.trim_matches(ucd::is_space).is_empty())
        .map(|s| {
            re!(r"[ \t]{2,}")
                .split(&annotations::normalized(s))
                .map(str::to_owned)
                .collect()
        })
        .collect()
}
/// 表题两侧至少各有两行具备两个以上数值字段的数据。
fn between(lines: &[Vec<String>]) -> Option<String> {
    let data = lines
        .iter()
        .map(|r| {
            usize::from(
                r.len() >= 3 && r.iter().filter(|v| v.chars().any(ucd::is_digit)).count() >= 2,
            )
        })
        .collect::<Vec<_>>();
    let total = data.iter().sum::<usize>();
    let mut before = 0;
    for (r, n) in lines.iter().zip(data) {
        if before >= 2
            && total - before - n >= 2
            && let Some(id) = caption(&r[0])
        {
            return Some(id);
        }
        before += n;
    }
    None
}
/// 区分表前独立完整句和数据中的短标签。
fn embedded(lines: &[Vec<String>]) -> Option<(usize, usize)> {
    for (i, r) in lines.iter().enumerate().skip(5) {
        if r.len() != 1 || caption(&r[0]).is_none() {
            continue;
        }
        let mut n = 0;
        let mut endings = 0;
        for row in &lines[..i] {
            if row.len() != 1 || !letters(&row[0], 20) {
                continue;
            }
            n += 1;
            let mut chars = row[0].chars().peekable();
            while let Some(c) = chars.next() {
                if "。！？".contains(c)
                    || ".!?".contains(c) && chars.peek().is_none_or(|&c| ucd::is_space(c))
                {
                    endings += 1
                }
            }
        }
        let after = lines[i + 1..]
            .iter()
            .take(6)
            .filter(|r| r.len() >= 3)
            .count();
        if n >= 2 && endings >= 2 && after >= 3 {
            return Some((n, after));
        }
    }
    None
}
/// 弱证据保留首次发现；明确的多表粘连、图面误认和正文吞并优先。
pub(super) fn structure(bs: &[Block]) -> Option<Risk> {
    let mut weak = None;
    for v in bs.iter().filter(|v| v.upright() && v.k == "table") {
        let Some(html) = v
            .raw
            .get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let b = v.b;
        if weak.is_none()
            && let Some(n) = detached(b, html, bs)
        {
            weak = Some((
                30,
                format!(
                    "表区仅有一行列名，下方紧邻的 {n} 列数据落在独立文本框，区域 {}",
                    region(b)
                ),
            ))
        }
        if weak.is_none()
            && html.starts_with("<table")
            && html.matches("<tr").count() >= 3
            && depth(b) >= 0.035
            && width(b) >= 0.22
            && let Some(n) = continued(b, bs)
            && Grid::parse(html).is_some_and(|g| g.numeric())
        {
            weak = Some((
                30,
                format!(
                    "表内已有独立数值行，表外 {n} 行文字和数值仍沿两条列线对齐，区域 {}",
                    region(b)
                ),
            ))
        }
        if weak.is_none()
            && !html.trim_start().starts_with('<')
            && re!(r"(?im)^\s*(?:tab|表)").is_match(html)
            && let Some(id) = between(&fields(html))
        {
            weak = Some((
                30,
                format!(
                    "表体内的编号表题 {id} 前后均有独立多列数据，区域 {}",
                    region(b)
                ),
            ))
        }
        if depth(b) < 0.1 {
            continue;
        }
        if html
            .trim_start()
            .get(..6)
            .is_some_and(|s| s.eq_ignore_ascii_case("<table"))
        {
            let inner = html.contains("colspan")
                && re!(r"(?i)>\s*(?:table|tab\.|表)\s*[A-Z0-9一二三四五六七八九十]").is_match(html);
            let figures =
                re!(r"(?i)(?:data sources?|sources?|数据来源|资料来源|来源)\s*[:：]\s*\S")
                    .is_match(html);
            if !inner && !figures {
                continue;
            }
            let Some(grid) = Grid::parse(html) else {
                continue;
            };
            if inner && let Some(id) = grid.inner() {
                return Some((
                    60,
                    format!(
                        "已有网格内的表题 {id} 跨越多列，其后重启独立表头与数据行，区域 {}",
                        region(b)
                    ),
                ));
            }
            if figures && let Some(n) = grid.figures() {
                return Some((
                    60,
                    format!(
                        "表框内 {n} 个编号图题对应空图面行及来源行，区域 {}",
                        region(b)
                    ),
                ));
            }
        } else if depth(b) >= 0.2
            && width(b) >= 0.5
            && let Some((n, m)) = embedded(&fields(html))
        {
            return Some((
                60,
                format!(
                    "表框内独立表题前有 {n} 行长正文，题后才出现 {m} 行多列数据，区域 {}",
                    region(b)
                ),
            ));
        }
    }
    weak
}
pub(super) mod container;
pub(super) mod integrity;
