//! 矢量分页自检。每个可见字符必须出现在唯一切片，且位置相对原点偏差在允许范围内。
use super::*;
use std::collections::BTreeMap;
type Characters = BTreeMap<String, Vec<Size>>;
/// 读取非空字符，对拼接页按 PDFium 的确证恢复原始行尾断词。
fn chars(doc: &PdfDocument, index: usize, stitched: bool, max: usize) -> Checked<Vec<Char>> {
    if doc.page_char_count(index).map_err(read_error)? > max {
        return unsupported("slice_character_budget");
    }
    let mut result = doc.get_page_chars(index, false)?;
    result.retain(|c| !c.text.trim().is_empty());
    if stitched {
        let markers = result
            .iter()
            .filter(|c| c.text == "\x02")
            .map(|c| c.char_idx)
            .collect::<Vec<_>>();
        if !markers.is_empty() {
            let ids = doc
                .page(index)
                .map_err(read_error)?
                .confirmed_hyphens(&markers)
                .map_err(read_error)?;
            for c in &mut result {
                if ids.binary_search(&c.char_idx).is_ok() {
                    c.text = "-".into()
                }
            }
        }
    }
    Ok(result)
}
/// 同字按十分之一点的行桶、原点横坐标稳定排序。
fn ordered(p: &mut [Size]) {
    p.sort_by(|a, b| {
        (a[1] * 10.)
            .round_ties_even()
            .total_cmp(&(b[1] * 10.).round_ties_even())
            .then(a[0].total_cmp(&b[0]))
    })
}
/// 重新打开派生 PDF 并真实渲染尾页，在提交前发现文字、资源和页框损坏。
pub fn check(c: &Candidate<'_>, payload: &[u8], cuts: &[f64], stitched: bool) -> Checked<()> {
    #[cfg(feature = "validation")]
    if c.l.retry && stitched {
        return unsupported("character_mismatch");
    }
    let count = cuts.len() - 1;
    let end = cuts[count];
    let width = c.size[0];
    let mut expected = vec![Characters::new(); count];
    for ch in chars(c.doc, c.index, stitched, c.l.ops)? {
        let [x, y, r, b] = ch.bbox.0;
        let mid = (y + b) * 0.5;
        if (0.0..=end).contains(&mid) {
            let i = (cuts.partition_point(|&v| v <= mid) - 1).min(count - 1);
            let [ox, oy] = ch.origin.ok_or(Structure)?;
            expected[i]
                .entry(ch.text)
                .or_default()
                .push([ox, oy - cuts[i]]);
        } else if y < end && b > 0. && x < width && r > 0. {
            return unsupported("partially_cropped_character");
        }
    }
    let result = PdfDocument::open(payload)
        .map_err(|e| Unsupported(format!("vector_processing_error: {e}")))?;
    if result.page_count() != count {
        return unsupported("slice_count_mismatch");
    }
    for (i, reference) in expected.iter_mut().enumerate() {
        let h = cuts[i + 1] - cuts[i];
        let [rw, rh] = result.page_size(i).map_err(read_error)?;
        if (width - rw).abs() > 0.02 || (h - rh).abs() > 0.02 {
            return unsupported("slice_size_mismatch");
        }
        let mut actual = Characters::new();
        for ch in chars(&result, i, stitched, c.l.ops)? {
            let y = ch.bbox.center()[1];
            if !(-2.0..=h + 2.).contains(&y) {
                return unsupported("off_page_character");
            }
            actual
                .entry(ch.text)
                .or_default()
                .push(ch.origin.ok_or(Structure)?);
        }
        if !actual.keys().eq(reference.keys()) {
            return unsupported("character_mismatch");
        }
        for (key, a) in &mut actual {
            let b = reference.get_mut(key).unwrap();
            ordered(a);
            ordered(b);
            if a.len() != b.len()
                || a.iter()
                    .zip(b)
                    .any(|(x, y)| (x[0] - y[0]).hypot(x[1] - y[1]) > 0.15)
            {
                return unsupported("character_geometry_mismatch");
            }
        }
    }
    let page = result.page(count - 1).map_err(read_error)?;
    page.render((256. / page.geometry.width.max(page.geometry.height)).min(1.))
        .map_err(read_error)?;
    Ok(())
}
