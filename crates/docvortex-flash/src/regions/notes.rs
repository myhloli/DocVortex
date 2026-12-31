//! 表题与脚注扩展共享同一组裁剪行。辅助注号必须在正文核心中有字形或短词证据。
use super::*;
use docvortex_common::assets::folded_path;
use unicode_normalization::UnicodeNormalization;
pub(crate) static CAPTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:table|tab\.?|表格?)[\s:.–—-]*(?:\d+|[ivxlcdm]+|[一二三四五六七八九十]+)\b(.*)$",
    )
    .unwrap()
});
pub(super) static CONTINUED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:续\s*表(?:\s*[0-9０-９ivxlcdm一二三四五六七八九十]+)?|(?:table|tab\.?)\s*(?:[0-9ivxlcdm]+\s*)?(?:continued|cont\.?))$").unwrap()
});
/// 显式表注标记，供表间正文判断和脚注链共同使用。
pub(crate) fn explicit(s: &str) -> bool {
    static NOTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:(?:notes?|sources?)\b|(?:注释?|说明)\s*[:：]?|for\s+[*†‡]|[*†‡]\s*\S)")
            .unwrap()
    });
    NOTE.is_match(s.trim_matches(ucd::is_space))
}
/// 题名只有类别没有编号时，在同行右侧四倍行高内查找独立编号。
pub(super) fn peers<'a>(c: Fragment, fs: &[Fragment<'a>], em: f64) -> Vec<Fragment<'a>> {
    static NUM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:\d+|[ivxlcdm]+|[一二三四五六七八九十]+)[.:：]?$").unwrap()
    });
    let mut matches = fs
        .iter()
        .copied()
        .filter(|f| {
            f.line.source_index != c.line.source_index
                && geo::axis_overlap(c.b, f.b, 1, true) >= 0.5
                && (0.0..=4. * em).contains(&(f.b[0] - c.b[2]))
                && NUM.is_match(f.line.text.trim_matches(ucd::is_space))
        })
        .collect::<Vec<_>>();
    matches.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
    matches
}
/// 仅采用带编号或已找到配套编号的表题。小写字母引出的正文引用不作为题名。
pub(super) fn captions<'a>(fs: &[Fragment<'a>], em: f64) -> Vec<Fragment<'a>> {
    fs.iter()
        .copied()
        .filter(|f| {
            let t = f.line.text.trim_matches(ucd::is_space);
            if let Some(c) = CAPTION.captures(t) {
                return !c[1]
                    .trim_matches([' ', '.', ':', '–', '—', '-'])
                    .chars()
                    .next()
                    .is_some_and(ucd::is_lower);
            }
            matches!(
                t.trim_end_matches('.').to_ascii_lowercase().as_str(),
                "table" | "tab" | "表" | "表格"
            ) && !peers(*f, fs, em).is_empty()
        })
        .collect()
}
/// 从已确认题名所在的行开始，保留横线以上连续且没有大间距的续行。
fn title_rows<'a>(v: &View<'a>, line: Option<&Item>, b: Box4) -> Vec<Row<'a>> {
    let Some(start) = line.and_then(|l| {
        v.rows
            .iter()
            .position(|r| r.indices().any(|i| i == l.source_index))
    }) else {
        return vec![];
    };
    let mut result = Vec::<Row>::new();
    let margin = 2. * v.em;
    for (i, r) in v.rows[start..].iter().enumerate() {
        let Some(clipped) = r.clip(b, margin) else {
            continue;
        };
        if i > 0 && clipped.center >= b[1]
            || result
                .last()
                .is_some_and(|p| clipped.bbox[1] - p.bbox[3] > margin)
        {
            break;
        }
        result.push(clipped)
    }
    if result.last().is_some_and(|p| b[1] - p.bbox[3] > margin) {
        result.clear()
    }
    result
}
/// 标记识别统一采用兼容分解重组和完整大小写折叠。
fn normalize(t: &str) -> String {
    folded_path(&t.nfkc().collect::<String>())
}
/// 标记的完整字符类别限于字母、数字或符号。
fn marker_char(c: char) -> bool {
    matches!(ucd::category(c).as_bytes()[0], b'L' | b'N' | b'S')
}
/// 排除括号和标点后，表注前缀只允许最多三个原字符。
pub(crate) fn auxiliary(t: &str) -> Option<String> {
    static AUX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\s*[(\[{（［【]?([^\s)\]}）］】.:：、]{1,3})[)\]}）］】]?[.:：、)]*\s+\S.*$")
            .unwrap()
    });
    let m = normalize(&AUX.captures(t)?[1]);
    (!m.is_empty() && m.chars().all(marker_char)).then_some(m)
}
/// 检查不超过十二个非空白字符且最多四个词的简短单元。
fn compact(t: &str, m: &str) -> bool {
    let t = normalize(t);
    if t.chars().filter(|&c| !ucd::is_space(c)).take(13).count() > 12 {
        return false;
    }
    let tokens = t
        .split(|c| !marker_char(c))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    tokens.len() <= 4 && tokens.contains(&m)
}
/// 上标须相对同一物理行其他正文更小，并明显高于正常基线。
fn superscript(line: &Item, m: &str, v: &View) -> bool {
    let glyphs = line
        .chars
        .iter()
        .filter(|c| lines::printable(&c.text))
        .filter_map(|c| {
            Some((
                normalize(&c.text),
                geo::rotate(geo::normalize(Some(c.bbox.0), false)?, v.size, v.angle),
            ))
        })
        .collect::<Vec<_>>();
    if glyphs.len() < 2 {
        return false;
    }
    for i in 0..glyphs.len() {
        let mut text = String::new();
        for j in i..glyphs.len() {
            text.push_str(&glyphs[j].0);
            if !m.starts_with(&text) {
                break;
            }
            if text != m {
                continue;
            }
            let normal = glyphs[..i]
                .iter()
                .chain(&glyphs[j + 1..])
                .map(|g| g.1)
                .collect::<Vec<_>>();
            if normal.is_empty() {
                continue;
            }
            let h = median(normal.iter().copied().map(height).collect());
            if h <= 0. {
                continue;
            }
            let mark = &glyphs[i..=j];
            if median(mark.iter().map(|g| height(g.1)).collect()) <= 0.85 * h
                && median(
                    normal
                        .iter()
                        .copied()
                        .filter(|&b| height(b) >= 0.9 * h)
                        .map(cy)
                        .collect(),
                ) - median(mark.iter().map(|g| cy(g.1)).collect())
                    >= 0.12 * h
            {
                return true;
            }
        }
    }
    false
}
struct Note<'a> {
    row: Row<'a>,
    em: f64,
    fonts: HashSet<lines::Signature>,
    explicit: bool,
    marker: Option<String>,
}
pub(super) struct Notes<'a> {
    rows: Vec<Note<'a>>,
    pub any: bool,
}
impl<'a> Notes<'a> {
    /// 同一组横向边界共享行高、字体和前缀判断，纵向选取延至各候选确认之后。
    pub fn new(v: &View<'a>, b: Box4) -> Self {
        let mut any = false;
        let mut rows = vec![];
        let lines =
            v.fs.iter()
                .map(|f| (f.line.source_index, f))
                .collect::<HashMap<_, _>>();
        for row in v.rows.iter().filter_map(|r| r.clip(b, 2. * v.em)) {
            let text = row.text();
            let explicit = explicit(&text);
            let marker = auxiliary(&text);
            any |= explicit || marker.is_some();
            let fs = row
                .indices()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .filter_map(|i| lines.get(&i))
                .collect::<Vec<_>>();
            let em = if fs.is_empty() {
                height(row.bbox)
            } else {
                median(fs.iter().map(|f| f.line.height(f.b)).collect())
            };
            let fonts = fs
                .iter()
                .filter(|f| f.line.font_coverage >= 0.75)
                .filter_map(|f| f.line.font_signature.clone())
                .collect();
            rows.push(Note {
                row,
                em,
                fonts,
                explicit,
                marker,
            })
        }
        Self { rows, any }
    }
    /// 显式注释和正文引用的辅助注释采用不同的首行限制，续行须保持字号、字体和缩进。
    fn collect(&self, v: &View, b: Box4, core: &BTreeSet<i64>) -> Vec<&Row<'a>> {
        if !self.any {
            return vec![];
        }
        let mut selected = core.clone();
        let mut bottom = b[3];
        let mut first: Option<&Note> = None;
        let mut out = vec![];
        let em = v.em;
        for n in &self.rows {
            let r = &n.row;
            let x = r.bbox;
            if x[3] <= bottom {
                continue;
            }
            if r.indices().all(|i| selected.contains(&i)) {
                bottom = bottom.max(x[3]);
                continue;
            }
            if first.is_some() && x[3] - b[3] > 10. * em {
                break;
            }
            let auxiliary = n.marker.as_deref().is_some_and(|m| {
                v.fs.iter().any(|f| {
                    core.contains(&f.line.source_index)
                        && (compact(&f.line.text, m) || superscript(f.line, m, v))
                })
            });
            let gap = if first.is_some() {
                1.
            } else if auxiliary && !n.explicit {
                0.75
            } else {
                1.25
            };
            if x[1] - bottom > gap * em {
                break;
            }
            let ratio = geo::axis_overlap(x, b, 0, true);
            if let Some(head) = first {
                if (x[0] - head.row.bbox[0]).abs() > 1.5 * em
                    || !(0.75..=1.25).contains(&(n.em / head.em.max(0.1)))
                    || !head.fonts.is_empty()
                        && !n.fonts.is_empty()
                        && head.fonts.is_disjoint(&n.fonts)
                    || ratio < 0.35
                {
                    break;
                }
            } else {
                let dx = (x[0] - b[0]).abs();
                if n.explicit {
                    if ratio < 0.35 || dx > 2. * em || n.em > 1.15 * em {
                        break;
                    }
                } else {
                    if !auxiliary || ratio < 0.5 || dx > 3. * em || n.em > 1.05 * em {
                        break;
                    }
                    let metrics =
                        v.fs.iter()
                            .filter(|f| !core.contains(&f.line.source_index))
                            .map(|f| (f.line.source_index, cy(f.b), f.line.height(f.b)))
                            .collect::<Vec<_>>();
                    let body = docvortex_core::note_index::HeightIndex::new(&metrics)
                        .height(b[1] - 3. * em, b[3] + 10. * em, 1.25 * em)
                        .unwrap_or(1.25 * em);
                    if n.em > 0.9 * body {
                        break;
                    }
                }
                first = Some(n)
            }
            out.push(r);
            selected.extend(r.indices());
            bottom = bottom.max(x[3]);
        }
        out
    }
}
/// 按原始片段来源合并注释，排除已归核心的行和横跨表头下缘的题名片段。
pub(super) fn annotation<'a, 'b: 'a>(
    kind: &str,
    rows: impl IntoIterator<Item = &'a Row<'b>>,
    excluded: &BTreeSet<i64>,
    local: Option<Box4>,
) -> Option<Annotation> {
    let fs = rows
        .into_iter()
        .flat_map(|r| r.fragments.iter())
        .collect::<Vec<_>>();
    if fs.is_empty() {
        return None;
    }
    let geometry = docvortex_core::annotation_geometry::AnnotationGeometry::new(
        fs.iter()
            .map(|f| (f.line.source_index as usize, f.line.bbox, f.b))
            .collect(),
    )?;
    let (lines, u) = geometry.aggregate(
        (0..fs.len()).collect(),
        excluded.iter().map(|&x| x as usize).collect(),
        local,
    )?;
    let bbox = |ids: [usize; 4]| std::array::from_fn(|i| fs[ids[i]].line.bbox[i]);
    let line_bboxes = lines
        .into_iter()
        .map(|(id, indices, _)| (id as i64, bbox(indices)))
        .collect::<BTreeMap<_, _>>();
    Some(Annotation {
        kind: kind.into(),
        bbox: bbox(u?),
        line_indices: line_bboxes.keys().copied().collect(),
        line_bboxes,
    })
}
/// 根据边界和正文确定核心框，在水平坐标中增加题名与注释，最后统一转回原方向。
pub(super) fn expand<'a, 'b: 'a>(
    v: &View<'b>,
    boundary: Box4,
    core: impl IntoIterator<Item = &'a Row<'b>>,
    caption: Option<&Item>,
    notes: &Notes,
    score: f64,
) -> Candidate {
    let mut ids = BTreeSet::new();
    let mut local = boundary;
    for r in core {
        ids.extend(r.indices());
        local = geo::union_pair(local, r.bbox)
    }
    let title = title_rows(v, caption, boundary);
    let foot = notes.collect(v, boundary, &ids);
    let annotations = [
        annotation("caption", &title, &ids, Some(local)),
        annotation("footnote", foot.iter().copied(), &ids, None),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    for a in &annotations {
        ids.retain(|id| !a.line_indices.contains(id))
    }
    let core = geo::inverse(local, v.size, v.angle);
    for r in title.iter().chain(foot) {
        local = geo::union_pair(local, r.bbox)
    }
    Candidate {
        bbox: geo::inverse(local, v.size, v.angle),
        core_bbox: Some(core),
        local_bbox: local,
        angle: v.angle,
        score,
        line_indices: ids,
        annotations,
        ..Default::default()
    }
}
