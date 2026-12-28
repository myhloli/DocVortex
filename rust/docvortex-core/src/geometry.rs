//! 按批处理字符框、视觉行分隔和 canonical 几何，保留原始索引顺序。

use crate::median;
pub type Box4 = [f64; 4];
pub type Size = [f64; 2];

/// 共享风险筛查和完整样本的相邻锚点统计，保留两条路径的正宽度准入差异。
pub fn anchor_pairs(
    records: Vec<(usize, Box4, Box4, Size, f64)>,
    positive_source: bool,
) -> Option<Vec<(usize, f64, f64, bool)>> {
    if records.iter().any(|r| {
        r.1.iter()
            .chain(r.2.iter())
            .chain(r.3.iter())
            .any(|v| !v.is_finite())
            || !r.4.is_finite()
    }) {
        return None;
    }
    let mut result = Vec::new();
    for (index, pair) in records.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        if a.0 != b.0 {
            continue;
        }
        let height = (a.2[3] - a.2[1]).max(b.2[3] - b.2[1]);
        let width = (a.2[2] - a.2[0]).max(b.2[2] - b.2[0]);
        let shift = (a.3[1] - b.3[1]).abs();
        let advance = b.3[0] - a.3[0];
        let limit = (5.0 * a.4.max(1.0)).max(8.0 * width);
        if [height, width, shift, advance, limit]
            .iter()
            .any(|v| !v.is_finite())
        {
            return None;
        }
        if shift > 0.5_f64.max(0.25 * height) || !(0.1 < advance && advance <= limit) {
            continue;
        }
        let source_width = a.1[2] - a.1[0];
        if positive_source && source_width <= 0.0 {
            continue;
        }
        let ratio = source_width / advance;
        let overlap = a.1[2] - b.2[0];
        let following_width = b.2[2] - b.2[0];
        if [ratio, overlap, following_width]
            .iter()
            .any(|v| !v.is_finite())
        {
            return None;
        }
        result.push((
            index,
            advance,
            ratio,
            overlap >= 0.05 * following_width.max(0.1),
        ));
    }
    Some(result)
}

/// 规范并验证矩形；strict 模式不交换端点，与脚本几何契约一致。
pub fn normalize(raw: Option<Box4>, strict: bool) -> Option<Box4> {
    let b = raw?;
    let b = if strict { b } else { ordered(b) };
    (b.iter().all(|v| v.is_finite()) && nonempty(b)).then_some(b)
}

/// 只整理端点顺序，避免字符旋转时丢弃零宽或零高的标记。
pub fn ordered(mut b: Box4) -> Box4 {
    if b[2] < b[0] {
        b.swap(0, 2);
    }
    if b[3] < b[1] {
        b.swap(1, 3);
    }
    b
}

/// 按 Python min/max 保留 NaN 和相等值时的首项比较语义。
pub(crate) fn minimum(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}
/// 按 Python max 保留首项的有符号零。
pub(crate) fn maximum(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// 在已校验矩形上裁剪，不重新交换端点。
pub fn clip(raw: Option<Box4>, size: Size) -> Option<Box4> {
    let b = raw?;
    let b = [
        maximum(0.0, minimum(size[0], b[0])),
        maximum(0.0, minimum(size[1], b[1])),
        maximum(0.0, minimum(size[0], b[2])),
        maximum(0.0, minimum(size[1], b[3])),
    ];
    if b[2] <= b[0] || b[3] <= b[1] {
        None
    } else {
        Some(b)
    }
}

/// 使用既有页面视觉方向变换，不采用三角函数或坐标近似。
pub fn rotate(b: Box4, size: Size, angle: i32) -> Box4 {
    match angle {
        270 => [size[1] - b[3], b[0], size[1] - b[1], b[2]],
        90 => [b[1], size[0] - b[2], b[3], size[0] - b[0]],
        180 => [
            size[0] - b[2],
            size[1] - b[3],
            size[0] - b[0],
            size[1] - b[1],
        ],
        _ => b,
    }
}

/// 逆向旋转使用正向内核，直角旋转后局部宽高互换。
pub fn inverse(b: Box4, size: Size, angle: i32) -> Box4 {
    match angle {
        90 | 270 => rotate(b, [size[1], size[0]], 360 - angle),
        180 => rotate(b, size, angle),
        _ => b,
    }
}

/// 转换 origin，保持现有独立点坐标规则。
pub fn rotate_point(p: Size, size: Size, angle: i32) -> Size {
    match angle {
        270 => [size[1] - p[1], p[0]],
        90 => [p[1], size[0] - p[0]],
        180 => [size[0] - p[0], size[1] - p[1]],
        _ => p,
    }
}

/// 严格比较保留相等坐标的首个来源，交集取内侧端点，并集取外侧端点。
pub fn prefer_coordinate(axis: usize, current: f64, next: f64, intersect: bool) -> bool {
    if (axis < 2) == intersect {
        next > current
    } else {
        next < current
    }
}

/// 计算两个矩形的端点，交集可以为空，调用方按面积或正宽高判定。
pub fn bounds(a: Box4, b: Box4, intersect: bool) -> Box4 {
    std::array::from_fn(|i| {
        if prefer_coordinate(i, a[i], b[i], intersect) {
            b[i]
        } else {
            a[i]
        }
    })
}

/// 按首见坐标合并两个矩形。
pub fn union_pair(a: Box4, b: Box4) -> Box4 {
    bounds(a, b, false)
}

/// 求一批矩形的最小外接框，空序列返回空。
pub fn union(boxes: &[Box4]) -> Option<Box4> {
    boxes.iter().copied().reduce(union_pair)
}

/// 相交端点保持原顺序，禁止把不相交矩形间的空白翻转成有效框。
pub fn intersection(a: Box4, b: Box4) -> Box4 {
    bounds(a, b, true)
}

/// 边缘接触不产生有效交集。
pub fn nonempty(b: Box4) -> bool {
    b[2] > b[0] && b[3] > b[1]
}

/// 面积只使用非负宽高，可直接处理裁剪后的反向边界。
pub fn area(b: Box4) -> f64 {
    maximum(0.0, b[2] - b[0]) * maximum(0.0, b[3] - b[1])
}

/// 计算两个框的交集占首框或较小框的比例，保留较小框原有的宽高乘积定义。
pub fn overlap(a: Box4, b: Box4, smaller: bool) -> f64 {
    let denominator = if smaller {
        ((a[2] - a[0]) * (a[3] - a[1])).min((b[2] - b[0]) * (b[3] - b[1]))
    } else {
        area(a)
    };
    if denominator > 0.0 {
        area(intersection(a, b)) / denominator
    } else {
        0.0
    }
}

/// 计算指定轴上正交叠的长度，按需除以较短边长。
pub fn axis_overlap(a: Box4, b: Box4, axis: usize, relative: bool) -> f64 {
    let length = maximum(
        0.0,
        minimum(a[axis + 2], b[axis + 2]) - maximum(a[axis], b[axis]),
    );
    if !relative {
        return length;
    }
    let shorter = minimum(a[axis + 2] - a[axis], b[axis + 2] - b[axis]);
    if shorter > 0.0 {
        length / shorter
    } else {
        0.0
    }
}

/// 返回两轴中心，成员筛选与标注布局共用。
pub fn center(b: Box4) -> Size {
    [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0]
}

/// 四边均包含端点，用于物理字形归属和点选。
pub fn contains(b: Box4, p: Size) -> bool {
    b[0] <= p[0] && p[0] <= b[2] && b[1] <= p[1] && p[1] <= b[3]
}

/// 为视觉 run 一次计算所有框、字距阈值、分隔和输出并集。
pub fn visual_runs(
    raw: Vec<Option<Box4>>,
    overrides: Vec<Option<Box4>>,
    flags: Vec<u8>,
    size: Size,
    angle: i32,
) -> Vec<(usize, usize, Option<Box4>)> {
    let boxes: Vec<_> = raw
        .into_iter()
        .zip(overrides)
        .map(|(b, o)| clip(normalize(o, false).or_else(|| normalize(b, false)), size))
        .collect();
    let local: Vec<_> = boxes
        .iter()
        .map(|b| b.map(|v| rotate(v, size, angle)))
        .collect();
    let visible: Vec<_> = (0..flags.len())
        .filter(|i| flags[*i] & 1 != 0 && local[*i].is_some())
        .collect();
    if visible.is_empty() {
        return Vec::new();
    }
    let width = median(
        visible
            .iter()
            .map(|i| 0.1_f64.max(local[*i].unwrap()[2] - local[*i].unwrap()[0]))
            .collect(),
    );
    let page_width = if angle == 90 || angle == 270 {
        size[1]
    } else {
        size[0]
    };
    let hard = 15.0_f64.max(3.0 * width).max(0.02 * page_width);
    let gaps: Vec<_> = visible
        .windows(2)
        .map(|w| {
            let a = local[w[0]].unwrap();
            let b = local[w[1]].unwrap();
            (a[0] - b[2]).max(b[0] - a[2]).max(0.0)
        })
        .collect();
    let regular: Vec<_> = gaps.iter().copied().filter(|v| *v < hard).collect();
    let regular = if regular.len() >= 3 {
        median(regular)
    } else {
        0.0
    };
    let soft = 8.0_f64.max(2.2 * width).max(3.0 * regular);
    let mut boundaries = vec![0];
    for (w, gap) in visible.windows(2).zip(gaps) {
        if gap >= hard || ((w[0] + 1..w[1]).any(|i| flags[i] & 2 != 0) && gap >= soft) {
            boundaries.push(w[1]);
        }
    }
    boundaries.push(flags.len());
    boundaries
        .windows(2)
        .map(|w| {
            let b: Vec<_> = (w[0]..w[1])
                .filter(|i| flags[*i] & 1 != 0)
                .filter_map(|i| boxes[i])
                .collect();
            (w[0], w[1], union(&b))
        })
        .collect()
}

pub type SourceRow = (Option<Box4>, Option<Box4>, Option<Box4>, Option<Size>, f64);
pub type PreparedRow = (Box4, Box4, Size, Box4, Box4, Size);

/// 批量实现 source side-map 选择、裁剪及局部坐标，不改变字体或风险规则。
pub fn source_rows(rows: Vec<SourceRow>, size: Size, angle: i32) -> Vec<Option<PreparedRow>> {
    rows.into_iter()
        .map(|(raw, side, tight, origin, rotation)| {
            let raw = normalize(raw, false);
            let tight = normalize(tight, false);
            let source = if rotation.is_finite() && rotation.abs() <= 1e-9 {
                raw
            } else {
                let side = normalize(side, false);
                match (raw, side) {
                    (Some(r), Some(s)) => {
                        let stable = (r[2] - r[0])
                            .max(tight.map_or(0.0, |b| b[2] - b[0]))
                            .max(0.1);
                        Some(if s[2] - s[0] > 1.6 * stable { r } else { s })
                    }
                    _ => side.or(raw),
                }
            };
            let source = clip(source, size)?;
            let tight = clip(tight, size)?;
            let origin = origin.filter(|p| p.iter().all(|v| v.is_finite()))?;
            Some((
                source,
                tight,
                origin,
                rotate(source, size, angle),
                rotate(tight, size, angle),
                rotate_point(origin, size, angle),
            ))
        })
        .collect()
}
