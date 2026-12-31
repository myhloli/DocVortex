//! 标记文档的页底注释与拆散的段尾，均需原始字符和版面位置给出一致证据。
use super::*;
use docvortex_pdf::Orientation::{Horizontal, Vertical};
/// 一两位的上移数字须与较大的相邻正文保持合理的基线差和间隔。
fn raised(objects: &[&Object]) -> Vec<(usize, String)> {
    let chars = objects
        .iter()
        .flat_map(|v| &v.chars)
        .filter(|c| visible(c))
        .filter_map(|c| Some((c.text.as_str(), c.loose_bbox.flatten()?, c.origin?[1])))
        .collect::<Vec<_>>();
    let mut out = vec![];
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        let (s, mut b, y) = chars[i];
        i += 1;
        if s.len() != 1 || !s.as_bytes()[0].is_ascii_digit() {
            continue;
        }
        while i < chars.len() {
            let (v, a, base) = chars[i];
            let h = b[3] - b[1];
            if !v.bytes().all(|c| c.is_ascii_digit())
                || (base - y).abs() > 0.1 * h
                || (a[0] - b[2]).abs() > 0.4 * h
            {
                break;
            }
            b = geo::union_pair(b, a);
            i += 1
        }
        if s == "0" || i - start > 2 {
            continue;
        }
        for &(_, a, base) in start
            .checked_sub(1)
            .and_then(|k| chars.get(k))
            .into_iter()
            .chain(chars.get(i))
        {
            let em = a[3] - a[1];
            let gap = (a[0] - b[2]).max(b[0] - a[2]).max(0.);
            if b[3] > b[1]
                && b[3] - b[1] <= 0.82 * em
                && base - y >= 0.2 * em
                && base - y <= 0.7 * em
                && gap <= em
            {
                out.push((start, chars[start..i].iter().map(|p| p.0).collect()));
                break;
            }
        }
    }
    out
}
/// 图表边线或标题不可作为脚注分隔线，分隔线与首条注释之间不得有其他文字。
fn separator(v: &PdfPageVectorGeometry, size: Size, blocks: &[Value], id: usize, em: f64) -> bool {
    let [w, h] = size;
    let Some(b) = bbox(&blocks[id]["bbox"]) else {
        return false;
    };
    let (x, y) = (b[0] * w, b[1] * h);
    v.drawing_lines
        .iter()
        .filter(|r| r.orientation == Horizontal)
        .map(|r| r.bbox)
        .any(|bar| {
            (bar[0] - x).abs() < em
                && y - bar[3] >= 0.
                && y - bar[3] <= 2. * em
                && bar[2] - bar[0] > 3. * em
                && bar[2] - bar[0] < 0.5 * w
                && !v.drawing_lines.iter().any(|r| {
                    r.orientation == Vertical
                        && r.bbox[1] - 1. <= bar[3]
                        && bar[3] <= r.bbox[3] + 1.
                        && r.bbox[0] >= bar[0] - 1.
                        && r.bbox[0] <= bar[2] + 1.
                })
                && !blocks.iter().enumerate().any(|(i, v)| {
                    bbox(&v["bbox"]).is_some_and(|b| {
                        b[0] * w < bar[2]
                            && b[2] * w > bar[0]
                            && (i != id && bar[3] <= b[1] * h && b[1] * h < y && b[3] * h <= y
                                || v["type"] == "table"
                                    && b[1] * h - 1. <= bar[3]
                                    && bar[3] <= b[3] * h + 1.)
                    })
                })
        })
}
/// 拼接段尾前依据末字的原始字号、下移幅度恢复省略的单个下标。
fn subscript(content: &mut Spans, m: &[&Object], last: &physical::Line) {
    let Some(c) = m
        .iter()
        .rev()
        .flat_map(|o| o.chars.iter().rev())
        .find(|c| visible(c))
    else {
        return;
    };
    let Some(span) = content.last() else { return };
    let b = c.loose_bbox.flatten().unwrap_or(c.bbox.0);
    let s = string(&span["content"]);
    if span["type"] != "text"
        || !c.text.chars().all(ucd::is_decimal)
        || !s.ends_with(&c.text)
        || b[3] - b[1] >= 0.85 * last.em
        || c.origin
            .is_none_or(|p| !(0.12 * last.em..=0.65 * last.em).contains(&(p[1] - last.y)))
        || array(&span["styles"])
            .iter()
            .any(|k| k == "subscript" || k == "superscript")
    {
        return;
    }
    let mut styles: Vec<InlineStyle> =
        serde_json::from_value(span["styles"].clone()).unwrap_or_default();
    let mut prefix = s.to_owned();
    prefix.pop();
    content.pop();
    append_text_span(content, &prefix, &styles);
    styles.push(InlineStyle::Subscript);
    append_text_span(content, &c.text, &styles)
}
impl Assembler<'_> {
    /// 注释需有对应的正文上标和无干扰的短横线，升格后从正文诊断集合移除。
    pub(super) fn notes(&mut self, blocks: &mut [Value]) -> R<()> {
        let id = |i: usize| string(&blocks[i][KEY]["node_id"]).to_owned();
        let candidates = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                if b["type"] != "text"
                    || bbox(&b["bbox"])?[1] <= 0.72
                    || self.roles.get(&id(i))? != "P"
                {
                    return None;
                }
                let text = inline_span_plain_text(array(&b["content"]));
                let text = text.trim_start_matches(is_space);
                (text.starts_with(|c| ('1'..='9').contains(&c))
                    && text
                        .chars()
                        .take_while(|&v| ucd::is_decimal(v))
                        .take(3)
                        .count()
                        <= 2)
                    .then_some(i)
            })
            .collect::<Vec<_>>();
        let mut promote = vec![];
        for &i in &candidates {
            let Some(objects) = self.members.get(&id(i)) else {
                continue;
            };
            let Some((_, number)) = raised(objects).into_iter().find(|(k, _)| *k == 0) else {
                continue;
            };
            let em = objects
                .iter()
                .flat_map(|v| &v.chars)
                .find_map(|c| c.loose_bbox.flatten())
                .map_or(0., |b| b[3] - b[1]);
            if !separator(self.geometry()?, self.page.size, blocks, i, em) {
                continue;
            }
            let top = bbox(&blocks[i]["bbox"]).unwrap()[1];
            if blocks.iter().enumerate().any(|(j, b)| {
                !candidates.contains(&j)
                    && matches!(
                        string(&b["type"]),
                        "text"
                            | "caption"
                            | "image_caption"
                            | "table_caption"
                            | "doc_title"
                            | "paragraph_title"
                    )
                    && bbox(&b["bbox"]).is_some_and(|b| b[3] < top)
                    && inline_span_plain_text(array(&b["content"])).contains(&number)
                    && self
                        .members
                        .get(&id(j))
                        .is_some_and(|m| raised(m).iter().any(|(_, s)| s == &number))
            }) {
                promote.push(i);
                if self.layout {
                    for c in objects.iter().flat_map(|o| &o.chars) {
                        self.body.remove(&c.char_idx);
                    }
                }
            }
        }
        for i in promote {
            blocks[i]["type"] = "page_footnote".into()
        }
        Ok(())
    }
    /// 只拼回落在多行段末尾的同基线短片段，向后检查是否还有相邻字形竞争。
    pub(super) fn join(&self, ln: &Node, left: &mut Value, rn: &Node, right: &Value) -> bool {
        static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][.)]\s").unwrap());
        let (Some(a), Some(b)) = (bbox(&left["bbox"]), bbox(&right["bbox"])) else {
            return false;
        };
        if truth(&left["angle"])
            || truth(&right["angle"])
            || b[0] <= a[0]
            || b[1] >= a[3]
            || b[3] <= a[1]
        {
            return false;
        }
        let previous = inline_span_plain_text(array(&left["content"]));
        let following = inline_span_plain_text(array(&right["content"]));
        let Some(c) = following.chars().next().filter(|&v| ucd::is_alpha(v)) else {
            return false;
        };
        if previous.ends_with(['.', '!', '?', '。', '！', '？', ':', '：'])
            || LABEL.is_match(&following)
        {
            return false;
        }
        let (Some(l), Some(r)) = (
            self.members.get(&ln.identity),
            self.members.get(&rn.identity),
        ) else {
            return false;
        };
        let rows = physical::lines(l);
        let tail = physical::lines(r);
        if rows.len() < 2 || tail.len() != 1 {
            return false;
        }
        let last = rows.last().unwrap();
        let next = &tail[0];
        let em = last.em.min(next.em);
        let gap = next.b[0] - last.b[2];
        let w = self.page.size[0];
        if em <= 0.
            || (last.y - next.y).abs() > 0.25 * em
            || gap < -0.15 * em
            || gap > 1.5 * em
            || b[2] * w > a[2] * w + 0.5 * em
            || l.iter()
                .chain(r)
                .flat_map(|v| &v.chars)
                .any(|ch| ch.rotation != 0.)
            || !next.text.starts_with(c)
        {
            return false;
        }
        let Some(ch) = l.last().and_then(|v| v.chars.last()) else {
            return false;
        };
        if (ch.text.is_empty() || !ch.text.chars().all(is_space)) && gap < 0.3 * em {
            return false;
        }
        let right_id = r.last().unwrap().index;
        if self
            .page
            .objects
            .iter()
            .filter(|v| v.index > right_id)
            .flat_map(|v| &v.chars)
            .any(|ch| {
                visible(ch)
                    && ch
                        .origin
                        .is_some_and(|o| (o[1] - last.y).abs() <= 0.25 * em)
                    && (b[2] * w..=(b[2] * w + 1.5 * em).min(a[2] * w + 0.5 * em))
                        .contains(&ink(ch)[0])
            })
        {
            return false;
        }
        let Some(content) = left["content"].as_array_mut() else {
            return false;
        };
        subscript(content, l, last);
        append_text_span(
            content,
            resolve_text_line_boundary(&previous, &following).1,
            &[],
        );
        extend_inline_spans(content, array(&right["content"]).iter().cloned());
        left["bbox"] = json!(geo::union_pair(a, b));
        left["lines"] = json!([{"bbox":left["bbox"]}]);
        if self.layout {
            let ids = [&*left, right]
                .into_iter()
                .flat_map(|v| array(&v["_layout_glyph_ranges"]))
                .flat_map(|pair| {
                    pair[0].as_u64().unwrap() as usize..pair[1].as_u64().unwrap() as usize
                })
                .collect::<Indices>();
            retain(left, ids.into_iter());
            if !left["_tagged_line_boxes"].is_array() {
                left["_tagged_line_boxes"] = json!(
                    rows.iter()
                        .map(|r| normalized(r.b, self.page.size))
                        .collect::<Vec<_>>()
                )
            }
            if let Some(last) = left["_tagged_line_boxes"]
                .as_array_mut()
                .and_then(|v| v.last_mut())
                && let Some(local) = bbox(last)
            {
                *last = json!(geo::union_pair(local, b))
            }
        }
        true
    }
}
