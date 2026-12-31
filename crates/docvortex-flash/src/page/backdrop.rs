//! 在原生行还可用时验证延伸底图上方的标题，只有阅读序确定后才真正替换容器。
use super::*;
pub(crate) struct Backdrop {
    outer: Box4,
    inner: Box4,
    content: String,
    labels: Vec<Assembled>,
}
/// 空白的类型和连续数量不影响底图正文与候选标题的完全覆盖判定。
fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
/// 裁剪图及其外框都已认领，且原生行组段前后内容均完全匹配，才能延迟投影。
pub(super) fn prepare(s: &Source, images: &mut [Value]) -> Result<Vec<Backdrop>> {
    let mut deferred = vec![];
    for info in &s.raster.composites {
        let Some((inner, crop)) = info.raster_pair else {
            continue;
        };
        if crop == info.bbox || !images.iter().any(|v| graphics::bbox(v) == inner) {
            continue;
        }
        let Some(outer) = images
            .iter_mut()
            .rev()
            .find(|v| graphics::bbox(v) == info.bbox)
        else {
            continue;
        };
        let labels = s
            .lines
            .iter()
            .filter(|l| {
                let b = l.ink_bbox.unwrap_or(l.bbox);
                l.angle == 0
                    && !l.text.trim().is_empty()
                    && b[3] < crop[1]
                    && geo::overlap(b, info.bbox, false) >= 0.95
            })
            .collect::<Vec<_>>();
        let content = outer["content"].as_str().unwrap_or_default().to_owned();
        let expected = compact(&content);
        if labels.is_empty() || compact(&graphics::content(&labels, s.size, false)?) != expected {
            continue;
        }
        let heights = s
            .lines
            .iter()
            .filter(|l| l.effective_height > 0. && geo::overlap(l.bbox, info.bbox, false) <= 0.05)
            .map(|l| l.effective_height)
            .collect::<Vec<_>>();
        let body = if heights.is_empty() {
            0.
        } else {
            median(heights)
        };
        let rows = labels
            .into_iter()
            .cloned()
            .map(|mut l| {
                let title = body > 0.
                    && l.effective_height >= 1.4 * body
                    && l.dominant_font_weight.unwrap_or(400.) >= 600.;
                l.semantic_type = Some(if title { "paragraph_title" } else { "text" }.into());
                l
            })
            .collect::<Vec<_>>();
        let labels = assembly::build(&rows, s.size, assembly::Options::default())?;
        if labels
            .iter()
            .map(|v| compact(v.text()))
            .collect::<Vec<_>>()
            .join(" ")
            != expected
        {
            continue;
        }
        // 产品只保存有类型的来源，校验构建额外投影基线内部字段以逐阶段比对。
        #[cfg(feature = "validation")]
        {
            outer["_deferred_backdrop_titles"] =
                json!([inner, content, crate::validation::assembled(&labels)]);
        }
        deferred.push(Backdrop {
            outer: info.bbox,
            inner,
            content,
            labels,
        });
    }
    Ok(deferred)
}
/// 若排序或绑定中改变了原文、移除了内图或认领了外框，就保留原始容器。
pub(super) fn materialize(blocks: Vec<Assembled>, mut deferred: Vec<Backdrop>) -> Vec<Assembled> {
    if deferred.is_empty() {
        return blocks;
    }
    let images = blocks
        .iter()
        .filter(|v| v.kind() == "image")
        .map(Assembled::bbox)
        .collect::<Vec<_>>();
    let owners = blocks
        .iter()
        .filter_map(|v| assembly::bounds(&v.value["_native_annotation_parent_bbox"]))
        .collect::<Vec<_>>();
    let mut output = vec![];
    for b in blocks {
        if b.kind() == "image"
            && let Some(n) = deferred.iter().position(|d| {
                d.outer == b.bbox()
                    && b.text() == d.content
                    && images.contains(&d.inner)
                    && !owners.contains(&d.outer)
            })
        {
            output.extend(deferred.remove(n).labels)
        } else {
            output.push(b)
        }
    }
    output
}
