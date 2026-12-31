//! 从未占用图元重建布局输入。重复使用的同框图片按出现次序剔除。
use super::*;
use crate::source::Snapshot;
impl TaggedAnalysis<'_> {
    /// 获取原件中的页序号，选页编号不改变物理页面坐标。
    pub(crate) fn original_page(&self, n: usize) -> usize {
        self.pages[n].page_index
    }
    /// 将结构占用从文字、路径、绘图和位图中同步剔除。返回页眉是否出现文献标题。
    pub(crate) fn subtract(&self, n: usize, s: &mut Snapshot) -> bool {
        if !self.trusted_order {
            return false;
        }
        let p = &self.pages[n];
        let [w, h] = p.size;
        s.trusted = self.blocks[n]
            .iter()
            .filter(|v| matches!(string(&v["type"]), "text" | "paragraph_title" | "doc_title"))
            .filter_map(|b| bbox(&b["bbox"]))
            .map(|[l, t, r, b]| [l * w, t * h, r * w, b * h])
            .collect();
        let removed = p
            .objects
            .iter()
            .filter(|o| self.claimed[n].contains(&o.index) || o.artifact)
            .collect::<Vec<_>>();
        if removed.is_empty() {
            return false;
        }
        let reference = removed.iter().any(|o| {
            o.artifact
                && o.bbox.is_some_and(|b| b[3] <= 0.1 * h)
                && !o.chars.is_empty()
                && reference_heading(&o.chars.iter().map(|c| c.text.as_str()).collect::<String>())
        });
        let paths = removed
            .iter()
            .filter_map(|o| o.path_index)
            .collect::<HashSet<_>>();
        let boxes = removed
            .iter()
            .filter(|o| o.kind == 2)
            .filter_map(|o| o.bbox)
            .collect::<Vec<_>>();
        let chars = removed
            .iter()
            .flat_map(|o| o.raw_indices.iter().copied())
            .collect::<HashSet<_>>();
        let excluded = removed.iter().map(|o| o.index).collect::<HashSet<_>>();
        let mut images = HashMap::<_, std::collections::VecDeque<_>>::new();
        for o in p.objects.iter().filter(|o| o.kind == 3) {
            if let Some(b) = o.bbox {
                images
                    .entry(b.map(f64::to_bits))
                    .or_default()
                    .push_back(o.index)
            }
        }
        s.objects.image_infos.retain(|image| {
            images
                .get_mut(&image.bbox.map(f64::to_bits))
                .and_then(|q| q.pop_front())
                .is_none_or(|id| !excluded.contains(&id))
        });
        s.objects.form_infos.clear();
        s.objects.form_bboxes.clear();
        s.objects.text_visibility_uncertain = false;
        s.paths.retain(|p| !paths.contains(&p.source_index));
        s.drawings.retain(|d| {
            !boxes.iter().any(|b| {
                b[0] <= d.bbox[0] && b[1] <= d.bbox[1] && b[2] >= d.bbox[2] && b[3] >= d.bbox[3]
            })
        });
        let g = &mut s.geometry;
        g.chars
            .retain(|c| !char_ids(c).iter().any(|k| chars.contains(k)));
        g.tight_bboxes.retain(|k, _| !chars.contains(k));
        g.origins.retain(|k, _| !chars.contains(k));
        g.loose_bboxes.retain(|k, _| !chars.contains(k));
        s.owned = false;
        reference
    }
}
