//! 仅将稳定等距、同字体且有三项以上明确锚点的局部正文转换为列表。
use super::{merge::*, *};
/// 识别行首圆点的闭合填充矢量，过滤装饰框和横线。
fn dot(l: &Item, paths: &[PdfPathInfo], h: f64) -> Option<Box4> {
    paths.iter().find_map(|p| {
        let b = p.bbox;
        (p.fill_visible
            && !p.stroke_visible
            && p.rectangle_bboxes.is_empty()
            && (8..=100).contains(&p.segment_count)
            && (0.12 * h..=0.5 * h).contains(&width(b))
            && (0.12 * h..=0.5 * h).contains(&depth(b))
            && (0.8..=1.2).contains(&(width(b) / depth(b)))
            && (0.2 * h..=2. * h).contains(&(l.bbox[0] - b[2]))
            && ((b[1] + b[3] - l.bbox[1] - l.bbox[3]) / 2.).abs() <= 0.4 * h)
            .then_some(b)
    })
}
/// 先验证所有候选项，再生成列表容器和保留来源行的分项块。
fn items(b: &Assembled, paths: &[PdfPathInfo]) -> Option<Vec<Assembled>> {
    if b.kind() != "text" || b.members.len() < 3 || b.members.iter().any(|l| l.angle != 0) {
        return None;
    }
    let h = members::typical(&b.members);
    let mut rows = b.members.iter().collect::<Vec<_>>();
    rows.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
    });
    if rows
        .iter()
        .any(|l| !(0.85 * h..=1.15 * h).contains(&l.height(l.bbox)))
        || rows
            .windows(2)
            .any(|w| !(-0.3 * h..=0.7 * h).contains(&(w[1].bbox[1] - w[0].bbox[3])))
    {
        return None;
    }
    let letters = rows
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            re!(r"^\s*([a-z])[.)]\s+\S")
                .captures(&l.text)
                .map(|m| (i, m[1].as_bytes()[0]))
        })
        .collect::<Vec<_>>();
    let lettered =
        letters.len() >= 3 && letters[0].0 == 0 && letters.windows(2).all(|w| w[0].1 + 1 == w[1].1);
    let mut starts = if lettered {
        letters
            .into_iter()
            .map(|(i, _)| (i, None))
            .collect::<Vec<_>>()
    } else {
        rows.iter()
            .enumerate()
            .filter_map(|(i, l)| dot(l, paths, h).map(|v| (i, Some(v))))
            .collect::<Vec<_>>()
    };
    if starts.len() < 3
        || starts[0].0 != 0
        || starts.iter().any(|&(i, _)| {
            (rows[i].bbox[0] - rows[0].bbox[0]).abs() > 0.2 * h
                || rows[i].font_signature != rows[0].font_signature
        })
    {
        return None;
    }
    starts.push((rows.len(), None));
    let mut entries = vec![];
    for pair in starts.windows(2) {
        let lines = &rows[pair[0].0..pair[1].0];
        if lines
            .iter()
            .any(|l| !(-0.2 * h..=2. * h).contains(&(l.bbox[0] - lines[0].bbox[0])))
        {
            return None;
        }
        let boxes = lines.iter().map(|l| l.bbox).collect::<Vec<_>>();
        let mut value = b.value.clone();
        value["bbox"] = json!(union(boxes.iter().copied().chain(pair[0].1)));
        value["content"] = json!(join(lines.iter().map(|l| &l.text)));
        value["_local_line_bboxes"] = json!(boxes);
        value["_local_output_line_bboxes"] = json!(boxes);
        value["_line_heights"] = json!(lines.iter().map(|l| l.height(l.bbox)).collect::<Vec<_>>());
        value["_output_bbox_repaired"] = json!(false);
        entries.push(Assembled {
            value,
            members: lines.iter().copied().cloned().collect(),
        });
    }
    let bbox = union(entries.iter().map(Assembled::bbox));
    entries.insert(
        0,
        Assembled::plain(json!({"type":"list","content":"","bbox":bbox,"angle":0})),
    );
    Some(entries)
}
/// 未满足全部条件的候选原样保留。
pub(crate) fn split(blocks: Vec<Assembled>, paths: &[PdfPathInfo]) -> Vec<Assembled> {
    let mut output = Vec::with_capacity(blocks.len());
    for b in blocks {
        if let Some(items) = items(&b, paths) {
            output.extend(items)
        } else {
            output.push(b)
        }
    }
    output
}
