//! 用图题限定原生图的候选区域，并用表格轨道、代码、正文和数学细线限制扩张。
use super::*;

/// 只有指向独立英文图号的行才触发整页表区与清单竞争。
pub(crate) fn supported(s: &mut Source) -> Result<Blocks> {
    let indices = s
        .lines
        .iter()
        .filter(|l| annotations::strong(&l.text))
        .map(|l| l.source_index)
        .collect::<Ids>();
    if !s.lines.iter().any(|l| {
        indices.contains(&l.source_index) && re!(r"(?i)^\s*(?:figure|fig\.)").is_match(&l.text)
    }) {
        return Ok(Default::default());
    }
    let labels = s
        .lines
        .iter()
        .filter(|l| re!(r"(?i)^\s*(?:table|tab\.?|表)\s*\d").is_match(&l.text))
        .collect::<Vec<_>>();
    let mut tables = vec![];
    let mut verified = None;
    for c in regions::detect(s, &[]) {
        let b = c.core();
        if !labels.is_empty() && !c.annotations.is_empty()
            || regions::closed(s, &c, false)
            || c.angle == 0
                && labels.iter().any(|l| {
                    indices.contains(&l.source_index)
                        && !c.line_indices.contains(&l.source_index)
                        && (0.0..=1.5 * l.height(l.bbox))
                            .contains(&(l.bbox[1] - b[3]).max(b[1] - l.bbox[3]))
                        && geo::axis_overlap(l.bbox, b, 0, true) >= 0.8
                })
                && verified
                    .get_or_insert_with(|| regions::visual::collect(s))
                    .iter()
                    .any(|r| {
                        geo::overlap(b, r.bbox, false).min(geo::overlap(r.bbox, b, false)) >= 0.9
                    })
        {
            tables.push(b)
        }
    }
    let mut code = code::background(s, &[], &Ids::new(), [])
        .0
        .iter()
        .map(bbox)
        .collect::<Vec<_>>();
    code.extend(code::ruled(s,&[],&Ids::new()).0.iter().filter(|b|re!(r"(?im)^\s*(?:\d+\s*[:.]?\s*)?(?:int|float|void|class|def|for|while|if|return|else)\b").find_iter(b["content"].as_str().unwrap()).count()>=2).map(bbox));
    build(s, &indices, &tables, &code)
}
/// 不让图题越过同一张图上方的大字居中标题和标题的续行。
fn display(s: &Source, cb: Box4, em: f64) -> f64 {
    let mut floor: f64 = 0.;
    for &image in &s.images {
        if !(0.0..=8. * em).contains(&(cb[1] - image[3]))
            || geo::axis_overlap(image, cb, 0, true) < 0.35
        {
            continue;
        }
        let w = width(image);
        for l in &s.lines {
            let b = l.bbox;
            let h = l.height(b);
            if l.angle != 0
                || l.caption_start
                || h < 1.3 * em
                || width(b) < 0.5 * w
                || (cx(b) - cx(image)).abs() > 0.08 * w
                || !(0.5 * em..=4. * em).contains(&(image[1] - b[3]))
            {
                continue;
            }
            let mut end = b[3];
            let mut rest = s.lines.iter().collect::<Vec<_>>();
            rest.sort_by(|l, r| l.bbox[1].total_cmp(&r.bbox[1]));
            for r in rest {
                let t = r.bbox;
                if r.angle == 0
                    && r.font_signature == l.font_signature
                    && (0.0..=0.75 * em).contains(&(t[1] - end))
                    && t[3] < image[1]
                    && (cx(t) - cx(image)).abs() <= 0.08 * w
                    && (0.85..=1.15).contains(&(r.height(t) / h))
                {
                    end = t[3]
                }
            }
            floor = floor.max(end)
        }
    }
    floor
}
/// 图顶以外的分式横线和邻近等式限定图体上界。
fn math(boxes: &[Box4], lines: &[Item], w: f64, em: f64, mut floor: f64) -> f64 {
    let Some(top) = boxes
        .iter()
        .filter(|&&b| height(b) > 0.25 * em || width(b) >= 0.5 * w)
        .map(|b| b[1])
        .reduce(f64::min)
    else {
        return floor;
    };
    for &stroke in boxes.iter().filter(|r| r[3] <= top - 1.5 * em) {
        let near = lines
            .iter()
            .filter(|l| {
                l.angle == 0
                    && geo::axis_overlap(stroke, l.ink(), 0, true) > 0.
                    && distance(stroke, l.ink()) <= em
            })
            .collect::<Vec<_>>();
        if near.iter().any(|l| l.ink()[3] <= stroke[1])
            && near.iter().any(|l| l.ink()[1] >= stroke[3])
            || near.iter().any(|l| {
                l.text.chars().count() <= 48
                    && l.text.contains(['=', '＝', '±', '×', '÷'])
                    && distance(stroke, l.ink()) <= 0.8 * em
            })
        {
            floor = near
                .iter()
                .fold(floor.max(stroke[3]), |y, l| y.max(l.bbox[3]))
        }
    }
    floor
}
/// 左侧独立图片、右侧多行同字体说明和四条外框都齐备时保留侧置图题。
fn framed<'a>(s: &'a Source, caption: &'a Item) -> Option<Vec<&'a Item>> {
    if caption.font_signature.is_none()
        || !re!(r"(?i)^\s*(?:figure|fig\.)\s*\d+\s*$").is_match(&caption.text)
    {
        return None;
    }
    let b = caption.bbox;
    let em = caption.height(b);
    if s.images
        .iter()
        .filter(|&&r| {
            side(r) >= 8. * em
                && (0.0..=6. * em).contains(&(b[0] - r[2]))
                && (r[1]..=r[3]).contains(&cy(b))
        })
        .count()
        != 1
    {
        return None;
    }
    let mut desc = s
        .lines
        .iter()
        .filter(|l| {
            !std::ptr::eq(*l, caption)
                && l.angle == caption.angle
                && l.semantic_type.is_none()
                && l.font_signature == caption.font_signature
                && (0.85..=1.15).contains(&(l.height(l.bbox) / em))
                && (0.5 * em..=6. * em).contains(&(l.bbox[0] - b[2]))
                && (cy(l.bbox) - cy(b)).abs() <= 3. * em
        })
        .collect::<Vec<_>>();
    desc.sort_by(|l, r| order(l.bbox, r.bbox));
    let xs = desc.iter().map(|l| l.bbox[0]);
    if desc.len() < 3
        || desc
            .iter()
            .map(|l| re!(r"[A-Za-z]{2,}").find_iter(&l.text).count())
            .sum::<usize>()
            < 8
        || xs.clone().reduce(f64::max)? - xs.reduce(f64::min)? > 0.5 * em
        || desc
            .windows(2)
            .any(|p| !(0.7 * em..=1.75 * em).contains(&(cy(p[1].bbox) - cy(p[0].bbox))))
    {
        return None;
    }
    let u = desc.iter().fold(b, |b, l| geo::union_pair(b, l.bbox));
    let h = s.drawings.iter().filter(|l| {
        l.orientation == Orientation::Horizontal
            && l.width <= 0.15 * em
            && l.bbox[0] <= u[0] + 0.25 * em
            && l.bbox[2] >= u[2] - 0.25 * em
    });
    let v = s.drawings.iter().filter(|l| {
        l.orientation == Orientation::Vertical
            && l.width <= 0.15 * em
            && l.bbox[1] <= u[1] + 0.25 * em
            && l.bbox[3] >= u[3] - 0.25 * em
    });
    if !h
        .clone()
        .any(|l| (-0.1 * em..=0.5 * em).contains(&(u[1] - l.bbox[3])))
        || !h
            .clone()
            .any(|l| (-0.1 * em..=0.5 * em).contains(&(l.bbox[1] - u[3])))
        || !v.clone().any(|l| (0.0..=em).contains(&(u[0] - l.bbox[2])))
        || !v
            .clone()
            .any(|l| (0.0..=1.5 * em).contains(&(l.bbox[0] - u[2])))
    {
        return None;
    }
    desc.insert(0, caption);
    Some(desc)
}
/// 至少四个三列数值行具有相近左锚点，才标记图体内部的原生数值网格。
pub(crate) fn grid(members: &[&Item]) -> bool {
    let mut numbers = members
        .iter()
        .copied()
        .filter(|l| numeric(l, 2))
        .collect::<Vec<_>>();
    if numbers.len() < 12 {
        return false;
    }
    let em = median(numbers.iter().map(|l| l.height(l.bbox)).collect());
    numbers.sort_by(|l, r| {
        cy(l.bbox)
            .total_cmp(&cy(r.bbox))
            .then(l.bbox[0].total_cmp(&r.bbox[0]))
    });
    let mut rows: Vec<Vec<&Item>> = vec![];
    for l in numbers {
        if rows
            .last()
            .is_none_or(|p| (cy(l.bbox) - cy(p[0].bbox)).abs() > 0.4 * em)
        {
            rows.push(vec![])
        }
        rows.last_mut().unwrap().push(l)
    }
    rows.retain(|r| r.len() >= 3);
    rows.len() >= 4
        && rows
            .iter()
            .filter(|r| {
                rows[0]
                    .iter()
                    .filter(|p| r.iter().any(|q| (p.bbox[0] - q.bbox[0]).abs() <= em))
                    .count()
                    >= 3
            })
            .count()
            >= 4
}
/// 将图旁游离文段按同栏、同字体和行距连续性归组，保留图外正文。
pub(crate) fn prose(s: &mut Source, rasters: &[Box4], indices: &Ids, em: f64) -> Ids {
    let words = re!(r"[A-Za-z]{2,}|[\u3400-\u9fff]");
    let mut free = s
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == 0
                && l.semantic_type.is_none()
                && !indices.contains(&l.source_index)
                && words.is_match(&l.text)
                && (0.7 * em..=1.3 * em).contains(&l.height(l.bbox))
                && rasters
                    .iter()
                    .all(|&b| geo::overlap(l.ink(), b, false) <= 0.1)
        })
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    free.sort_by(|&i, &j| order(s.lines[i].bbox, s.lines[j].bbox));
    let mut rows: Vec<Vec<usize>> = vec![];
    for i in free {
        let b = s.lines[i].bbox;
        if let Some(r) = rows.iter_mut().rev().find(|r| {
            geo::axis_overlap(s.lines[r[0]].bbox, b, 1, true) >= 0.65
                && (-0.1 * em..=3. * em).contains(
                    &(b[0]
                        - r.iter()
                            .map(|&j| s.lines[j].bbox[2])
                            .reduce(f64::max)
                            .unwrap()),
                )
        }) {
            r.push(i)
        } else {
            rows.push(vec![i])
        }
    }
    let mut pending = rows
        .into_iter()
        .map(|row| {
            let b = union(row.iter().map(|&i| s.lines[i].bbox)).unwrap();
            let main = *row
                .iter()
                .rev()
                .max_by_key(|&&i| s.lines[i].text.chars().count())
                .unwrap();
            (row, b, main)
        })
        .collect::<Vec<_>>();
    let mut protected = Ids::new();
    while !pending.is_empty() {
        let mut run = vec![pending.remove(0)];
        loop {
            let (last, prev, main) = run.last().unwrap();
            let Some((pos, (_, after, _))) = pending
                .iter()
                .enumerate()
                .filter(|(_, (_, b, i))| {
                    s.lines[*i].font_signature == s.lines[*main].font_signature
                        && (b[0] - prev[0]).abs() <= 0.4 * em
                        && (-0.25 * em..=0.85 * em).contains(&(b[1] - prev[3]))
                        && cy(*b) > cy(*prev) + 0.5 * em
                })
                .min_by(|a, b| a.1.1[1].total_cmp(&b.1.1[1]))
            else {
                break;
            };
            if run.len() >= 2
                && last.iter().any(|&i| s.lines[i].paragraph_terminal)
                && last
                    .iter()
                    .rev()
                    .map(|&i| s.lines[i].text.trim_end_matches(ucd::is_space))
                    .find(|t| !t.is_empty())
                    .is_some_and(|t| t.ends_with(['.', '!', '?', '。', '！', '？']))
                && width(*prev) < 0.65 * width(*after)
            {
                break;
            }
            run.push(pending.remove(pos));
        }
        if run.len() < 3 {
            continue;
        }
        let ids = run
            .iter()
            .flat_map(|r| r.0.iter().copied())
            .collect::<Vec<_>>();
        let text = ids
            .iter()
            .map(|&i| s.lines[i].text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if words.find_iter(&text).count() < 15
            || !re!(r"[.!?。！？][\d\s]*$").is_match(text.trim_matches(ucd::is_space))
        {
            continue;
        }
        protected.extend(ids.iter().map(|&i| s.lines[i].source_index));
        let b = union(run.iter().map(|r| r.1)).unwrap();
        let (tail, edge, _) = run.last().unwrap();
        if rasters.iter().any(|&image| {
            geo::axis_overlap(b, image, 0, true) <= 0.1
                && geo::axis_overlap(b, image, 1, true) >= 0.5
                && width(b) <= 1.5 * width(image)
                && (-0.3 * em..=2. * em).contains(&(b[1] - image[1]))
                && (0.0..=5. * em).contains(&(b[3] - image[3]))
        }) && s.lines[tail[0]].paragraph_terminal
            && edge[2] - b[0] < 0.7 * width(b)
        {
            let group = s
                .lines
                .iter()
                .filter_map(|l| l.paragraph_group)
                .max()
                .map_or(0, |n| n + 1);
            for i in ids {
                s.lines[i].paragraph_group = Some(group)
            }
        }
    }
    protected
}
/// 文字行具有正文长度且未被 Form 或实心绘制区容纳时，限制候选向上查找的范围。
fn barrier(
    s: &Source,
    cb: Box4,
    lane: Size,
    em: f64,
    captions: &[usize],
    i: usize,
    indices: &Ids,
) -> bool {
    let l = &s.lines[i];
    let b = l.bbox;
    l.angle == 0
        && b[3] <= cb[1] - 0.3 * em
        && (lane[0]..=lane[1]).contains(&cx(b))
        && (captions.contains(&i)
            || ((re!(r"[A-Za-z]{3,}").find_iter(&l.text).count() >= 6
                || re!(r"[\u3400-\u9fff]").find_iter(&l.text).count() >= 10)
                && width(b) > 0.25 * (lane[1] - lane[0])
                && !indices.contains(&l.source_index)
                && !s
                    .snap
                    .objects
                    .form_bboxes
                    .iter()
                    .any(|&r| geo::overlap(b, r, false) >= 0.9)
                && !s.snap.paths.iter().any(|p| {
                    p.fill_visible
                        && p.segment_count >= 4
                        && geo::area(b) < geo::area(p.bbox)
                        && geo::area(p.bbox) < 0.4 * s.size[0] * s.size[1]
                        && geo::overlap(b, p.bbox, false) >= 0.95
                })))
}
/// 在同栏同层图题之间按间隙中线切分，保留紧贴图号的同行说明。
fn lane(
    s: &Source,
    captions: &[usize],
    pos: usize,
    layout: &layout::Layout,
    em: f64,
) -> Option<(Box4, Size)> {
    let b = s.lines[pos].bbox;
    let cb = s
        .lines
        .iter()
        .enumerate()
        .filter(|(i, l)| {
            l.angle == 0
                && !captions.contains(i)
                && geo::axis_overlap(b, l.bbox, 1, true) >= 0.5
                && (l.bbox[0] - b[2]).abs().min((b[0] - l.bbox[2]).abs()) <= em
        })
        .fold(b, |b, (_, l)| geo::union_pair(b, l.bbox));
    let [mut left, mut right] = layout.corridor(cb)?;
    for &i in captions {
        let p = s.lines[i].bbox;
        if i == pos || (cy(p) - cy(cb)).abs() > 1.5 * em {
            continue;
        }
        if p[2] <= cb[0] - 0.5 * em {
            left = left.max((p[2] + cb[0]) * 0.5)
        } else if p[0] >= cb[2] + 0.5 * em {
            right = right.min((p[0] + cb[2]) * 0.5)
        }
    }
    Some((cb, [left, right]))
}
/// 过滤图外长句、正文句尾和来源不同的 Form 字形。
fn member(s: &Source, l: &Item, b: Box4) -> bool {
    let overlap = geo::overlap(l.bbox, b, false);
    if !allows(s, l, b)
        || l.text.split_whitespace().count() >= 8
            && overlap < 0.9
            && !s.snap.objects.form_bboxes.iter().any(|&f| {
                geo::overlap(l.bbox, f, false) >= 0.95 && geo::overlap(f, b, false) >= 0.75
            })
    {
        return false;
    }
    let t = l.text.trim_end_matches(ucd::is_space);
    !(overlap < 0.5
        && (t.ends_with(['。', '！', '？'])
            || t.ends_with(['.', '!', '?'])
                && re!(r"[A-Za-z]{2,}").find_iter(&l.text).count() >= 2))
}
/// 以图题所在走廊内的矢量和栅格为核，进行两轮字形扩张，避免图题自我认领。
pub(crate) fn build(
    s: &mut Source,
    indices: &Ids,
    tables: &[Box4],
    code: &[Box4],
) -> Result<Blocks> {
    let [w, h] = s.size;
    let em = s.median_height(10.);
    let mut captions = s
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == 0
                && re!(r"(?i)^\s*fig(?:ure)?\.?[ \t]*\d+[A-Za-z]?(?:\s*[.:])?").is_match(&l.text)
                && indices.contains(&l.source_index)
                && !s.roles.retained.iter().any(|&b| owned(s, l, b).is_some())
        })
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let rasters = s
        .images
        .iter()
        .copied()
        .filter(|&b| side(b) >= 5. * em)
        .collect::<Vec<_>>();
    let protected = if !indices.is_empty() {
        prose(s, &rasters, indices, em)
    } else {
        Ids::new()
    };
    let mut primitives = s.images.clone();
    primitives.extend(
        s.snap
            .paths
            .iter()
            .filter(|p| {
                (p.fill_visible || p.stroke_visible)
                    && !(p
                        .fill_rgba
                        .is_some_and(|c| c[..3].iter().all(|&v| v >= 250))
                        && !p.stroke_visible
                        && geo::area(p.bbox) > 0.02 * w * h)
            })
            .map(|p| p.bbox),
    );
    let barriers = tables.iter().chain(code).copied().collect::<Vec<_>>();
    let layout = layout::evidence(&s.lines, s.size, 0, &barriers);
    let mut blocks = vec![];
    let mut claimed = Ids::new();
    let code_members = s
        .lines
        .iter()
        .filter(|l| code.iter().any(|&b| geo::overlap(l.bbox, b, false) >= 0.8))
        .map(|l| l.source_index)
        .collect::<Ids>();
    captions.sort_by(|&i, &j| order(s.lines[i].bbox, s.lines[j].bbox));
    for &pos in &captions {
        let caption = &s.lines[pos];
        if let Some(parts) = framed(s, caption) {
            let mut block = json!({"type":"caption","bbox":union(parts.iter().map(|l|l.bbox)),"angle":0,"content":parts.iter().map(|l|l.text.trim_matches(ucd::is_space)).collect::<Vec<_>>().join(" "),"_line_heights":parts.iter().map(|l|l.height(l.bbox)).collect::<Vec<_>>(),"_font_signatures":parts.iter().filter_map(|l|l.font_signature.as_ref()).collect::<std::collections::BTreeSet<_>>()});
            lines::retain_members(&mut block, parts.iter().copied(), s.roles.diagnostics);
            claimed.extend(parts.iter().map(|l| l.source_index));
            blocks.push(block);
            continue;
        }
        let Some((cb, [left, right])) = lane(s, &captions, pos, &layout, em) else {
            continue;
        };
        let mut floor = s
            .lines
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != pos && barrier(s, cb, [left, right], em, &captions, *i, indices))
            .map(|(_, l)| l.bbox[3])
            .reduce(f64::max)
            .unwrap_or(0.06 * h);
        floor = floor.max(display(s, cb, em));
        for b in &barriers {
            if b[3] <= cb[1] && b[2] > left && b[0] < right {
                floor = floor.max(b[3])
            }
        }
        let mut candidates = primitives
            .iter()
            .copied()
            .filter(|&b| {
                b[1] >= floor - 0.3 * em
                    && b[3] <= cb[1] + 0.2 * em
                    && (left..=right).contains(&cx(b))
                    && b[0] >= left - em
                    && b[2] <= right + em
                    && !barriers.iter().any(|&r| geo::overlap(b, r, false) >= 0.25)
            })
            .collect::<Vec<_>>();
        let Some(bottom) = candidates.iter().map(|b| b[3]).reduce(f64::max) else {
            continue;
        };
        if cb[1] - bottom > 8. * em {
            continue;
        }
        let y = math(&candidates, &s.lines, right - left, em, floor);
        if y > floor {
            candidates.retain(|b| b[1] >= y);
            floor = y
        }
        let Some(mut b) = union(candidates.iter().copied()) else {
            continue;
        };
        let raster = s.images.iter().any(|&image| {
            geo::overlap(image, b, false) >= 0.95 && geo::area(image) >= 0.85 * geo::area(b)
        });
        if code.iter().any(|&r| geo::overlap(b, r, true) >= 0.8)
            || width(b) < 4. * em
            || height(b) < 3. * em
            || candidates.len() < 4
                && !s
                    .images
                    .iter()
                    .any(|&image| geo::overlap(image, b, false) >= 0.95)
        {
            continue;
        }
        let mut members = vec![];
        for _ in 0..2 {
            members = s
                .lines
                .iter()
                .filter(|l| {
                    let i = l.source_index;
                    !claimed.contains(&i)
                        && (!raster || !protected.contains(&i))
                        && !code_members.contains(&i)
                        && !indices.contains(&i)
                        && (l.semantic_type.is_none() || matches!(l.angle, 90 | 270))
                        && l.bbox[1] >= floor
                        && l.bbox[3] <= cb[1]
                        && (left..=right).contains(&cx(l.bbox))
                        && distance(l.ink(), b) <= 4. * em
                        && member(s, l, b)
                })
                .collect::<Vec<_>>();
            b = members.iter().fold(b, |b, l| geo::union_pair(b, l.ink()))
        }
        if blocks.iter().any(|v| equal(b, bbox(v))) {
            continue;
        }
        let mut block = json!({"type":"image","bbox":b,"angle":0,"content":content(&members,s.size,false)?,"_caption_graphic":true,"_native_numeric_grid":grid(&members)});
        lines::retain_members(&mut block, members.iter().copied(), s.roles.diagnostics);
        claimed.extend(members.iter().map(|l| l.source_index));
        blocks.push(block)
    }
    Ok((blocks, claimed))
}
