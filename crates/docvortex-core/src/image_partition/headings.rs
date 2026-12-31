//! 从现有文字行间隔提取有限的标题关联，只提供软费用而不增加硬保护区。

use super::Component;

#[derive(Clone, Debug)]
struct Line {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    components: usize,
}

impl Line {
    /// 返回半开坐标表示的行高。
    fn height(&self) -> usize {
        self.y1 - self.y0
    }

    /// 返回该行全部组件的水平联合宽度。
    fn width(&self) -> usize {
        self.x1 - self.x0
    }
}

/// 用安全空白的补集保留文字行和整幅图片，排序后每个组件只聚合一次。
fn lines_from_bands<'a>(
    components: impl Iterator<Item = &'a Component>,
    bands: &[[usize; 2]],
    width: usize,
    height: usize,
) -> Vec<Line> {
    let mut ordered: Vec<&Component> = components.collect();
    ordered.sort_unstable_by_key(|item| (item.y0, item.x0));
    let mut index = 0;
    let mut start = 0;
    let mut lines = Vec::new();
    for &[end, next] in bands.iter().chain(std::iter::once(&[height, height])) {
        if end > start {
            let mut line = Line {
                x0: width,
                y0: start,
                x1: 0,
                y1: end,
                components: 0,
            };
            while let Some(item) = ordered.get(index).filter(|item| item.y0 < end) {
                line.x0 = line.x0.min(item.x0);
                line.x1 = line.x1.max(item.x1);
                line.components += 1;
                index += 1;
            }
            if line.components > 0 {
                lines.push(line);
            }
        }
        start = next;
    }
    lines
}

/// 只识别两段多行正文之间的孤立短行，避免将普通段末行、图片图注和列表普遍黏连。
fn isolated_heading_relations(lines: &[Line], width: usize) -> Vec<[usize; 2]> {
    let mut heights: Vec<usize> = lines
        .iter()
        .filter(|line| {
            line.components >= 2
                && line.height() >= 2
                && line.height() <= width / 12
                && line.width() >= width / 5
        })
        .map(Line::height)
        .collect();
    if heights.is_empty() {
        return Vec::new();
    }
    let middle = heights.len() / 2;
    heights.select_nth_unstable(middle);
    let typical = heights[middle];
    let text_height =
        |line: &Line| line.height() * 3 >= typical * 2 && line.height() <= typical * 2;
    let mut relations = Vec::new();
    for window in lines.windows(5) {
        let [before, last, heading, first, second] = window else {
            unreachable!();
        };
        if !window.iter().all(text_height)
            || before.width() < width * 3 / 5
            || first.width() < width * 3 / 5
            || second.width() < width * 3 / 5
            || heading.components < 2
            || heading.width() < typical * 3
            || heading.width() * 3 > first.width()
            || heading.x0.abs_diff(first.x0) > typical * 3
            || heading.x0.abs_diff(second.x0) > typical * 3
        {
            continue;
        }
        let preceding_gap = last.y0 - before.y1;
        let before_heading = heading.y0 - last.y1;
        let after_heading = first.y0 - heading.y1;
        let following_gap = second.y0 - first.y1;
        if preceding_gap <= typical
            && following_gap <= typical
            && before_heading * 2 >= typical * 3
            && after_heading * 2 >= typical * 3
            && before_heading <= typical * 8
            && after_heading <= typical * 8
        {
            relations.push([heading.y0, first.y1]);
        }
    }
    relations
}

/// 统计行内明显区别于画布的前景，强调色只按色差判断，不限定具体颜色或站点。
fn accented_text_line(rgb: &[u8], line: &Line, width: usize, background: &[u8; 3]) -> bool {
    if line.components < 3 || line.width() == 0 || line.height() == 0 {
        return false;
    }
    let mut ink = 0usize;
    let mut colored = 0usize;
    for y in line.y0..line.y1 {
        for x in line.x0..line.x1 {
            let pixel = &rgb[(y * width + x) * 3..(y * width + x + 1) * 3];
            if (0..3).any(|channel| pixel[channel].abs_diff(background[channel]) >= 48) {
                ink += 1;
                if pixel.iter().max().unwrap() - pixel.iter().min().unwrap() >= 48 {
                    colored += 1;
                }
            }
        }
    }
    ink >= line.height() * 3
        && ink * 5 <= line.width() * line.height() * 3
        && colored * 10 >= ink * 7
}

/// 将两三行强调色文字绑定其后普通正文；单行图注、彩色列表和高图片块保持原规则。
fn multiline_accent_relations(
    rgb: &[u8],
    lines: &[Line],
    width: usize,
    background: &[u8; 3],
) -> Vec<[usize; 2]> {
    let mut heights: Vec<_> = lines
        .iter()
        .filter(|line| {
            line.components >= 3
                && line.height() >= 2
                && line.height() <= width / 12
                && line.width() >= width / 2
        })
        .map(Line::height)
        .collect();
    if heights.is_empty() {
        return Vec::new();
    }
    let middle = heights.len() / 2;
    heights.select_nth_unstable(middle);
    let typical = heights[middle];
    let accents: Vec<_> = lines
        .iter()
        .map(|line| {
            line.height() * 10 >= typical * 9
                && line.height() <= typical * 2
                && accented_text_line(rgb, line, width, background)
        })
        .collect();
    let mut result = Vec::new();
    for start in 0..lines.len() {
        if !accents[start] || (start > 0 && accents[start - 1]) {
            continue;
        }
        let mut end = start;
        while end < lines.len() && accents[end] {
            end += 1;
        }
        if !(2..=3).contains(&(end - start)) || end + 1 >= lines.len() {
            continue;
        }
        let group = &lines[start..end];
        let first = &lines[end];
        let second = &lines[end + 1];
        if first.width() < width * 3 / 5
            || second.width() < width * 3 / 5
            || first.components < 3
            || second.components < 3
            || first.height() * 3 < typical * 2
            || first.height() > typical * 3 / 2
            || second.height() * 3 < typical * 2
            || second.height() > typical * 3 / 2
            || second.y0 - first.y1 > typical * 2
            || !group
                .iter()
                .any(|line| line.width() >= first.width() * 3 / 4)
            || group.iter().any(|line| {
                line.x0.abs_diff(first.x0) > typical || line.width() < first.width() / 5
            })
            || first.x0.abs_diff(second.x0) > typical
            || group
                .windows(2)
                .any(|pair| pair[1].y0 - pair[0].y1 > typical * 3)
        {
            continue;
        }
        let after = first.y0 - group.last().unwrap().y1;
        if after >= typical
            && after <= typical * 6
            && (start == 0 || group[0].y0 - lines[start - 1].y1 >= typical * 2)
        {
            result.push([group[0].y0, first.y1]);
        }
    }
    result
}

/// 复用已过滤装饰的组件与保护带，返回分析坐标中的有序且不重叠的标题首行关联。
pub(super) fn heading_relations<'a>(
    rgb: &[u8],
    components: impl Iterator<Item = &'a Component>,
    bands: &[[usize; 2]],
    width: usize,
    height: usize,
    background: &[u8; 3],
) -> Vec<[usize; 2]> {
    let lines = lines_from_bands(components, bands, width, height);
    let mut relations = isolated_heading_relations(&lines, width);
    relations.extend(multiline_accent_relations(rgb, &lines, width, background));
    relations.sort_unstable();
    let mut merged: Vec<[usize; 2]> = Vec::new();
    for [start, end] in relations {
        if let Some(last) = merged.last_mut().filter(|last| start < last[1]) {
            last[1] = last[1].max(end);
        } else {
            merged.push([start, end]);
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 独立绘制两行强调色标题和三行正文，颜色及背景极性不影响文字行的结构真值。
    fn accent_heading_fixture(dark: bool, color: [u8; 3]) -> (Vec<u8>, Vec<Line>, [u8; 3]) {
        let background = if dark { [8; 3] } else { [255; 3] };
        let body = if dark { [220; 3] } else { [20; 3] };
        let lines: Vec<Line> = [
            (16, 50, 380, 62, 15),
            (16, 76, 150, 88, 7),
            (16, 120, 380, 131, 20),
            (16, 137, 380, 148, 20),
            (16, 154, 380, 165, 20),
        ]
        .into_iter()
        .map(|(x0, y0, x1, y1, components)| Line {
            x0,
            y0,
            x1,
            y1,
            components,
        })
        .collect();
        let mut rgb = background.repeat(400 * 180);
        for (index, line) in lines.iter().enumerate() {
            let color = if index < 2 { color } else { body };
            for y in line.y0 + 1..line.y1 - 1 {
                for x in line.x0..line.x1 {
                    if (x - line.x0) % 9 < 4 {
                        rgb[(y * 400 + x) * 3..(y * 400 + x) * 3 + 3].copy_from_slice(&color);
                    }
                }
            }
        }
        (rgb, lines, background)
    }

    #[test]
    /// 不限定橙色：亮暗背景上的红、蓝两行标题都关联正文首行。
    fn recognizes_multiline_accent_heading_without_color_identity() {
        for dark in [false, true] {
            for color in [[220, 80, 40], [40, 120, 240]] {
                let (rgb, lines, background) = accent_heading_fixture(dark, color);
                assert_eq!(
                    multiline_accent_relations(&rgb, &lines, 400, &background),
                    [[50, 131]]
                );
            }
        }
    }

    #[test]
    /// 单行题注、居中第二行、高图片及实心彩色面板不能伪装成多行强调标题。
    fn rejects_accent_caption_picture_and_centered_labels() {
        for variant in 0..5 {
            let (mut rgb, mut lines, background) = accent_heading_fixture(false, [220, 80, 40]);
            match variant {
                0 => {
                    lines.remove(0);
                }
                1 => {
                    lines[1].x0 = 100;
                }
                2 => {
                    lines[0].y0 = 0;
                }
                3 => {
                    let line = &lines[0];
                    for y in line.y0..line.y1 {
                        for x in line.x0..line.x1 {
                            rgb[(y * 400 + x) * 3..(y * 400 + x) * 3 + 3]
                                .copy_from_slice(&[220, 80, 40]);
                        }
                    }
                }
                4 => {
                    for pixel in rgb.as_chunks_mut::<3>().0 {
                        if *pixel != background {
                            pixel.copy_from_slice(&[220, 80, 40]);
                        }
                    }
                }
                _ => unreachable!(),
            }
            assert!(multiline_accent_relations(&rgb, &lines, 400, &background).is_empty());
        }
    }

    /// 按真实反例的相对间距构造两段正文和独立短标题，不依赖候选切点。
    fn paragraph_heading() -> Vec<Line> {
        [
            (0, 0, 600, 9, 10),
            (0, 13, 12, 22, 1),
            (16, 39, 120, 48, 2),
            (16, 66, 596, 75, 13),
            (0, 80, 594, 89, 14),
        ]
        .into_iter()
        .map(|(x0, y0, x1, y1, components)| Line {
            x0,
            y0,
            x1,
            y1,
            components,
        })
        .collect()
    }

    #[test]
    /// 标题可只有两个连通组件，上一段末行可很短；等比缩放仍保留同一关系。
    fn accepts_isolated_heading_between_paragraphs() {
        let mut lines = paragraph_heading();
        assert_eq!(isolated_heading_relations(&lines, 600), [[39, 75]]);
        for line in &mut lines {
            line.x0 *= 2;
            line.y0 *= 2;
            line.x1 *= 2;
            line.y1 *= 2;
        }
        assert_eq!(isolated_heading_relations(&lines, 1200), [[78, 150]]);
    }

    #[test]
    /// 紧跟上一行的短段末行、居中图注、整幅图片后的图注和稀疏列表不形成标题关系。
    fn rejects_paragraph_tail_captions_and_lists() {
        for variant in 0..6 {
            let mut lines = paragraph_heading();
            match variant {
                0 => {
                    lines[2].y0 = 26;
                    lines[2].y1 = 35;
                }
                1 => {
                    lines[2].x0 = 250;
                    lines[2].x1 = 354;
                }
                2 => {
                    lines[1].y1 = 100;
                    lines[2].y0 = 117;
                    lines[2].y1 = 126;
                    lines[3].y0 = 144;
                    lines[3].y1 = 153;
                    lines[4].y0 = 158;
                    lines[4].y1 = 167;
                }
                3 => {
                    lines[1].y0 = 25;
                    lines[1].y1 = 34;
                    lines[2].y0 = 51;
                    lines[2].y1 = 60;
                    lines[3].y0 = 78;
                    lines[3].y1 = 87;
                    lines[4].y0 = 92;
                    lines[4].y1 = 101;
                }
                4 => {
                    lines[3].y0 = 52;
                    lines[3].y1 = 61;
                }
                5 => {
                    // 公报中的独立完整句宽约正文的38%，不能仅因上下有段距就当作短标题。
                    lines[2].x1 = 239;
                }
                _ => unreachable!(),
            }
            assert!(isolated_heading_relations(&lines, 600).is_empty());
        }
    }

    #[test]
    /// 图片保护带合并的高块不能被内部稀疏文字重新拆成标题行。
    fn retains_picture_band_height_during_component_aggregation() {
        let parts = [
            Component {
                x0: 10,
                y0: 10,
                x1: 20,
                y1: 15,
                pixels: 40,
            },
            Component {
                x0: 30,
                y0: 50,
                x1: 40,
                y1: 55,
                pixels: 40,
            },
        ];
        let lines = lines_from_bands(parts.iter(), &[[0, 5], [80, 100]], 100, 100);
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].y0, lines[0].y1, lines[0].components), (5, 80, 2));
    }
}
