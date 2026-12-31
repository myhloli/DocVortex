//! 展示公式先收集候选，再用正文宿主、实际规则线和成员身份解决冲突。
use super::*;
use unicode_normalization::UnicodeNormalization;
pub(crate) mod attach;
pub(crate) mod recover;
mod release;
pub(crate) struct Options<'a> {
    pub tables: &'a [Box4],
    pub size: Size,
    pub drawings: Option<&'a [PdfDrawingLine]>,
    pub crops: Option<&'a ink::Crops>,
    pub branches: Option<&'a ink::Branches>,
    pub terminal: &'a page::terminal::Rows,
    pub visuals: &'a [Box4],
}
/// 公式暂存的原行编号须按加入次序读取，输出前统一移除。
fn members(v: &Value) -> impl Iterator<Item = i64> + '_ {
    v["_formula_members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
}
/// 成员去重时保持源编号顺序。
fn sources(v: &Value) -> Claimed {
    members(v).collect()
}
/// 公式内部文本不包含结构化内联片段。
fn content(v: &Value) -> &str {
    v["content"].as_str().unwrap_or_default()
}
/// 还原公式的转正角度，未标注的块按水平方向。
fn angle(v: &Value) -> i32 {
    v["angle"].as_i64().unwrap_or(0) as i32
}
/// 追加一个来源和对应的字形区间，已有片段的归属不变。
fn append(v: &mut Value, l: &Item) {
    v["_formula_members"]
        .as_array_mut()
        .expect("formula members")
        .push(json!(l.source_index));
    lines::retain_members(v, std::iter::once(l), !l.layout_glyph_ranges.is_empty())
}
/// 将多个块已有的诊断区间求并，不为未开启诊断的页面分配集合。
pub(crate) fn merge_glyphs(v: &mut Value, other: &Value) {
    let mut ranges = vec![];
    for b in [&*v, other] {
        if let Some(a) = b["_layout_glyph_ranges"].as_array() {
            ranges.extend(
                a.iter()
                    .filter_map(|r| Some([r[0].as_u64()? as usize, r[1].as_u64()? as usize])),
            );
        }
    }
    if !ranges.is_empty() {
        v["_layout_glyph_ranges"] = json!(lines::combined(ranges, []))
    }
}
/// 嵌套块只在独立的词边界上判定文字重复，避免删除变量的子串。
fn contains(outer: &str, inner: &str) -> bool {
    let word = |c: char| c == '_' || ucd::is_alpha(c) || ucd::is_numeric(c);
    !inner.is_empty()
        && outer.char_indices().any(|(i, _)| {
            outer[i..].starts_with(inner)
                && !outer[..i].chars().next_back().is_some_and(word)
                && !outer[i + inner.len()..].chars().next().is_some_and(word)
        })
}
/// 等式编号只在末尾写出一次，保留首次遇到的次序。
pub(crate) fn join(first: &str, second: &str, nested: bool) -> String {
    let pattern = re!(r"\\tag\{[^{}]+\}");
    let all = format!("{first} {second}");
    let tags = pattern
        .find_iter(&all)
        .map(|m| m.as_str())
        .collect::<indexmap::IndexSet<_>>();
    let a = pattern.replace_all(first, "");
    let b = pattern.replace_all(second, "");
    let (a, b) = (a.trim_matches(ucd::is_space), b.trim_matches(ucd::is_space));
    let mut body = if nested && contains(a, b) {
        a.to_owned()
    } else if nested && contains(b, a) {
        b.to_owned()
    } else {
        format!("{a} {b}").trim_matches(ucd::is_space).to_owned()
    };
    body.extend(tags);
    body
}
/// 一轮是未认领行，另一轮为所有行，复用正文判定。只有补齐缺失成员时才替换旧块。
fn whole(
    ls: &[Item],
    p: &Options,
    blocks: &mut Vec<Value>,
    used: &mut Claimed,
) -> Result<Vec<bool>> {
    let flags = ls.iter().map(detached_prose).collect::<Vec<_>>();
    let (rest, subset): (Vec<_>, Vec<_>) = ls
        .iter()
        .zip(flags.iter().copied())
        .filter(|(l, _)| !used.contains(&l.source_index))
        .unzip();
    let (extra, ids) = cluster::recover(&rest, &subset, p.tables, p.size, None, &[])?;
    blocks.extend(extra);
    used.extend(ids);
    let full = ls.iter().collect::<Vec<_>>();
    let (averaged, _) = cluster::recover(&full, &flags, p.tables, p.size, p.drawings, p.visuals)?;
    Ok(replace_wholes(blocks, used, averaged))
}
/// 保留一个完整的既有公式，只有新增成员不侵入第三块时才接受第二次识别。
fn replace_wholes(blocks: &mut Vec<Value>, used: &mut Claimed, averaged: Vec<Value>) -> Vec<bool> {
    let mut accepted = vec![false; blocks.len()];
    for v in averaged {
        let ids = sources(&v);
        let matched = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| members(b).any(|i| ids.contains(&i)))
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if matched
            .iter()
            .filter(|&&i| content(&blocks[i]).contains("\\tag{"))
            .nth(1)
            .is_some()
            || matched.len() == 1 && ids.is_subset(&sources(&blocks[matched[0]]))
            || matched
                .iter()
                .any(|&i| !sources(&blocks[i]).is_subset(&ids))
            || collision(output(&v), &matched, blocks, 0.25, false)
        {
            continue;
        }
        for &i in matched.iter().rev() {
            blocks.remove(i);
            accepted.remove(i);
        }
        blocks.push(v);
        accepted.push(true);
        used.extend(ids)
    }
    accepted
}
/// 将可恢复的旁侧字形补入公式，但不抢占另一正文行，也不扩张到独立公式上。
fn around(ls: &[Item], blocks: &mut [Value], used: &mut Claimed, accepted: &[bool]) {
    if blocks.is_empty() {
        return;
    }
    let h = if ls.is_empty() {
        10.
    } else {
        median(ls.iter().map(|l| l.height(l.bbox)).collect())
    };
    for i in 0..blocks.len() {
        let core = output(&blocks[i]);
        for l in ls {
            let Some(ink) = l.ink_bbox else { continue };
            if used.contains(&l.source_index)
                || !(core[0]..=core[2]).contains(&cx(ink))
                || distance(core, ink) > 0.7 * h
            {
                continue;
            }
            let t = l.text.trim_matches(ucd::is_space);
            let n = t.chars().count();
            if n > 20
                || roles::prose(t, 3)
                || n > 2 && !operator(t)
                || ls.iter().any(|s| {
                    s.source_index != l.source_index
                        && geo::axis_overlap(ink, s.ink(), 1, true) >= 0.4
                        && distance(ink, s.ink()) <= h
                        && roles::prose(&s.text, 3)
                })
            {
                continue;
            }
            let b = geo::union_pair(core, ink);
            if accepted.get(i) == Some(&true) && collision(b, &[i], blocks, 0.25, false) {
                continue;
            }
            let v = &mut blocks[i];
            v["bbox"] = json!(geo::union_pair(bbox(v), l.bbox));
            v["_tight_output_bbox"] = json!(b);
            v["content"] = json!(format!("{}\n{t}", content(v)));
            append(v, l);
            used.insert(l.source_index);
        }
    }
}
/// 宿主释放、分式恢复和行内文字回填均以同一份来源集合为准。
pub(crate) fn build(ls: Vec<Item>, p: Options) -> Result<(Vec<Value>, Vec<Item>)> {
    build_with(ls, p, whole)
}
/// 上游单测可替换两次检测的候选集，重放时仍由正式冲突判定与后处理决定输出。
#[cfg(feature = "validation")]
pub(crate) fn injected(
    ls: Vec<Item>,
    p: Options,
    [(extra, ids), (full, _)]: [Blocks; 2],
) -> Result<(Vec<Value>, Vec<Item>)> {
    build_with(ls, p, |_, _, blocks, used| {
        blocks.extend(extra);
        used.extend(ids);
        Ok(replace_wholes(blocks, used, full))
    })
}
/// 分量来源与合并后的角色处理相互独立，产品构建只使用基于实际字形的空间分量。
fn build_with(
    mut ls: Vec<Item>,
    p: Options,
    detect: impl FnOnce(&[Item], &Options, &mut Vec<Value>, &mut Claimed) -> Result<Vec<bool>>,
) -> Result<(Vec<Value>, Vec<Item>)> {
    let rules = p.drawings.unwrap_or_default();
    let spatial::First {
        result: (mut blocks, mut used),
        mut paragraphs,
        ..
    } = spatial::analyze(&mut ls, p.tables, p.size, rules, p.crops)?;
    let (extra, ids) = fragments::mixed(&ls, &used, p.tables, p.size)?;
    blocks.extend(extra);
    used.extend(ids);
    let accepted = detect(&ls, &p, &mut blocks, &mut used)?;
    let accepted = release::hosts(&mut ls, &p, &mut blocks, &mut used, accepted)?;
    let (extra, ids) = fragments::anchored(&ls, &used, p.tables, p.size)?;
    blocks.extend(extra);
    used.extend(ids);
    around(&ls, &mut blocks, &mut used, &accepted);
    let barriers = p
        .tables
        .iter()
        .chain(p.visuals)
        .copied()
        .collect::<Vec<_>>();
    recover::chains(&ls, &mut blocks, &mut used, rules, &barriers, p.size)?;
    let recovered = recover::bands(&ls, &mut blocks, &mut used, p.tables, p.size, rules)?;
    attach::suffixes(&ls, &mut blocks, &mut used, p.tables, p.size);
    if let Some(branches) = p.branches {
        attach::conditions(&ls, &mut blocks, &mut used, branches)
    }
    attach::accents(&ls, &mut blocks, &mut used);
    attach::coincident(&ls, &mut blocks, p.size)?;
    paragraphs.retain(|l| !recovered.contains(&l.source_index));
    if !p.terminal.is_empty() {
        release::terminal(
            &ls,
            &mut blocks,
            &mut used,
            &mut paragraphs,
            p.terminal,
            p.size,
        )?
    }
    paragraphs.extend(release::inline(
        &ls,
        &mut blocks,
        &mut used,
        &barriers,
        p.size,
        rules,
    )?);
    for v in &mut blocks {
        v.as_object_mut().unwrap().remove("_formula_members");
    }
    ls.retain(|l| {
        !used.contains(&l.source_index)
            && (!l.formula_candidate_only || l.paragraph_formula_context)
    });
    ls.extend(paragraphs);
    Ok((blocks, ls))
}
