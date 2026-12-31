//! 合并同一视觉行内的小字、标签与脚标，普通文本和待判定公式的来源区间相互独立。
use super::*;
use docvortex_core::inline_pairs;
use indexmap::IndexMap;
use pipeline::VisualTextRun;

pub(crate) struct Visual {
    pub runs: Vec<VisualTextRun>,
    pub signatures: Vec<Signature>,
}
/// 用原始字符顺序和整页字体族对照，一次完成组行、旋转切分及排版统计。
pub(crate) fn runs(chars: &[Char], size: Size, rotation: i32, angles: &[f64]) -> Result<Visual> {
    if !size.iter().chain(angles).all(|x| x.is_finite()) {
        return Err(invalid("nonfinite visual snapshot arguments"));
    }
    let mut records = text_records(chars)?;
    let mut fonts = Fonts::default();
    for (row, c) in records.iter_mut().zip(chars) {
        (row.signature_id, row.font_weight) = fonts.get(c)
    }
    let props = properties(chars.iter().map(|c| c.text.as_str()));
    let items =
        pipeline::prepare_visual_lines(&records, size, rotation, angles, &props, &fonts.families);
    Ok(Visual {
        runs: items,
        signatures: fonts.signatures,
    })
}
/// 冻结完成局部合并后的来源序号，再按视觉行、片段号恢复交错顺序。
pub(crate) fn items(visual: &Visual, chars: &[Char], size: Size) -> Result<Vec<Item>> {
    let mut normal = vec![];
    let mut formulas = vec![];
    for r in &visual.runs {
        let mut item = Item::new(
            r.text.clone(),
            r.bbox,
            r.angle,
            -1,
            r.indices.iter().map(|&i| chars[i].clone()).collect(),
        );
        item.visual_row_id = Some(r.row_id);
        item.run_index = r.run_index;
        item.split_from_row = r.split;
        item.formula_candidate_only = r.formula;
        if r.coarse_fallback {
            let local = item.local(size);
            item.effective_height = (local[3] - local[1]).max(0.1)
        } else if let Some(t) = r.typography {
            item.apply(t, &visual.signatures);
            item.native_typographic_scale = r.typographic_scale;
            item.paragraph_terminal = r.paragraph_terminal;
        } else {
            item.fill(size)?
        }
        if r.formula {
            formulas.push(item)
        } else {
            normal.push(item)
        }
    }
    let mut merged = merge(normal, size)?;
    merged.extend(merge(formulas, size)?);
    for (i, item) in merged.iter_mut().enumerate() {
        item.source_index = i as i64
    }
    merged.sort_by_key(Item::key);
    Ok(merged)
}
/// 根据前缀或后缀关系组成主行，保留原始字符及先前形成的公式区域。
fn combine(base: &mut Item, child: &Item, prefix: bool, detached: bool) {
    if child.source_index >= 0 && (base.source_index < 0 || child.source_index < base.source_index)
    {
        base.source_index = child.source_index
    }
    base.formula_candidate_only &= child.formula_candidate_only;
    base.bbox = geo::union_pair(base.bbox, child.bbox);
    if prefix {
        base.text = format!(
            "{} {}",
            child.text.trim_matches(ucd::is_space),
            base.text.trim_start_matches(ucd::is_space)
        );
        base.chars.splice(0..0, child.chars.iter().cloned());
    } else {
        base.text = format!(
            "{}{}",
            base.text.trim_end_matches(ucd::is_space),
            child.text.trim_matches(ucd::is_space)
        );
        base.chars.extend_from_slice(&child.chars)
    }
    base.split_from_row |= child.split_from_row;
    base.inline_math_regions
        .extend_from_slice(&child.inline_math_regions);
    base.restored_inline_cluster |= child.restored_inline_cluster || detached;
}
/// 先合并更小的子标记。显式栈避免异常嵌套耗尽调用栈。
pub(super) fn merge(mut lines: Vec<Item>, size: Size) -> Result<Vec<Item>> {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\[（(［]\d{1,4}[\]）)］]$").unwrap());
    let mut angles = HashMap::new();
    let records = lines
        .iter()
        .map(|line| {
            let next = angles.len();
            let compact: String = line.text.chars().filter(|c| !ucd::is_space(*c)).collect();
            (
                line.local(size),
                line.effective_height,
                line.scale(),
                compact.chars().count(),
                RE.is_match(&compact),
                line.visual_row_id.unwrap_or(usize::MAX),
                *angles.entry(line.angle).or_insert(next),
            )
        })
        .collect();
    let matches = inline_pairs::matches(records)
        .ok_or_else(|| invalid("native inline script matcher rejected normalized lines"))?;
    let mut children = IndexMap::<usize, IndexMap<bool, (usize, bool)>>::new();
    for (child, base, prefix, detached) in matches {
        children
            .entry(base)
            .or_default()
            .insert(prefix, (child, detached));
    }
    let mut consumed = vec![false; lines.len()];
    for m in children.values() {
        for &(i, _) in m.values() {
            consumed[i] = true
        }
    }
    let mut visited = vec![false; lines.len()];
    for &i in children
        .keys()
        .filter(|&&i| !consumed[i])
        .chain(children.keys())
    {
        let mut stack = vec![(i, false)];
        while let Some((id, finish)) = stack.pop() {
            if finish {
                for prefix in [true, false] {
                    if let Some(&(other, detached)) = children.get(&id).and_then(|v| v.get(&prefix))
                    {
                        let child = lines[other].clone();
                        combine(&mut lines[id], &child, prefix, detached);
                    }
                }
                lines[id].fill(size)?;
            } else if !std::mem::replace(&mut visited[id], true) {
                stack.push((id, true));
                if let Some(links) = children.get(&id) {
                    stack.extend(links.values().rev().map(|&(v, _)| (v, false)))
                }
            }
        }
    }
    let mut result = lines
        .into_iter()
        .zip(consumed)
        .filter_map(|(v, used)| (!used).then_some(v))
        .collect::<Vec<_>>();
    result.sort_by_key(Item::key);
    Ok(result)
}
