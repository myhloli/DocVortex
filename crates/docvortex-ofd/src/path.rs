//! 缩写路径的文档级计费和轴线提取。绘制与表格复用同一批解析命令。
use super::{
    geometry::*,
    resources::{Style, no, yes},
    *,
};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Default)]
pub(crate) struct Budget {
    tokens: usize,
    commands: usize,
}
#[derive(Debug, Clone, Copy)]
pub(crate) struct Axis {
    pub bbox: BBox,
    pub horizontal: bool,
    pub width: f64,
    pub order: usize,
}
#[derive(Debug)]
pub(crate) enum Command {
    Move(Point),
    Line(Point),
    Close,
    Curve(char, Box<[f64]>),
}
impl Budget {
    /// 按文档流累计令牌和显式操作符，支持省略重复操作符的连续参数组。
    pub fn parse(&mut self, value: &str) -> Result<Vec<Command>> {
        static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"CM|[SMLQBAC]|[-+]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][-+]?\d+)?").unwrap()
        });
        let mut commands = Vec::new();
        let mut op = "";
        let mut cursor = 0;
        let mut params = vec![];
        let mut pending = false;
        let max = limit("ofd.path.MAX_PATH_COMMANDS", 2_000_000);
        let max_tokens = limit("ofd.path.MAX_PATH_TOKENS", 16_000_000);
        for m in TOKEN.find_iter(value) {
            self.tokens += 1;
            if self.tokens > max_tokens {
                return Err(exceeded(format!("max_path_tokens={max_tokens}")));
            }
            if !value[cursor..m.start()]
                .trim_matches([' ', '\n', '\t', '\r', ','])
                .is_empty()
            {
                return Ok(vec![]);
            }
            cursor = m.end();
            let token = m.as_str();
            if token.as_bytes()[0].is_ascii_uppercase() {
                if !params.is_empty() {
                    return Ok(vec![]);
                }
                self.commands += 1;
                if self.commands > max {
                    return Err(exceeded(format!("max_path_commands={max}")));
                }
                op = token;
                pending = op != "C";
                if !pending {
                    commands.push(Command::Close);
                    op = ""
                }
                continue;
            }
            let arity = match op {
                "" => return Ok(vec![]),
                "A" => 7,
                "B" => 6,
                "Q" => 4,
                _ => 2,
            };
            let Some(number) = token.parse::<f64>().ok().filter(|n| n.is_finite()) else {
                return Ok(vec![]);
            };
            params.push(number);
            if params.len() == arity {
                if op == "A"
                    && (params[0] < 0.
                        || params[1] < 0.
                        || !matches!(params[3], 0. | 1.)
                        || !matches!(params[4], 0. | 1.))
                {
                    return Ok(vec![]);
                }
                commands.push(match op {
                    "M" | "S" => Command::Move([params[0], params[1]]),
                    "L" | "CM" => Command::Line([params[0], params[1]]),
                    _ => Command::Curve(
                        if op == "B" {
                            'C'
                        } else {
                            op.chars().next().unwrap()
                        },
                        std::mem::take(&mut params).into_boxed_slice(),
                    ),
                });
                params.clear();
                pending = false;
            }
        }
        if pending || !params.is_empty() || !value[cursor..].trim().is_empty() {
            commands.clear()
        }
        Ok(commands)
    }
}
/// 抽取直线段及各子路径的闭合边。混合曲线只参与绘图。
fn segments(commands: &[Command], m: Matrix) -> Vec<[Point; 2]> {
    let (mut point, mut origin) = (None, None);
    let mut segments = vec![];
    for op in commands {
        match *op {
            Command::Move(p) => {
                point = Some(apply(m, p));
                origin = point
            }
            Command::Line(p) => {
                let next = apply(m, p);
                if let Some(start) = point {
                    segments.push([start, next])
                }
                point = Some(next)
            }
            Command::Close => {
                if let (Some(a), Some(b)) = (point, origin)
                    && a != b
                {
                    segments.push([a, b])
                }
                point = origin
            }
            Command::Curve(..) => return vec![],
        }
    }
    segments
}
/// 只有封闭、轴向且长宽比足够高的无描边矩形才代表实线。
fn thin_fill(lines: &[[Point; 2]], clip: BBox, order: usize) -> Option<Axis> {
    if lines.len() != 4 || lines.iter().any(|[a, b]| a[0] != b[0] && a[1] != b[1]) {
        return None;
    }
    let mut points = vec![];
    for p in lines.iter().flatten() {
        if !points.contains(p) {
            points.push(*p)
        }
    }
    if points.len() != 4 {
        return None;
    }
    let b = points
        .iter()
        .map(|&[x, y]| [x, y, x, y])
        .reduce(union_pair)?;
    if points
        .iter()
        .any(|[x, y]| (*x != b[0] && *x != b[2]) || (*y != b[1] && *y != b[3]))
    {
        return None;
    }
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    let width = w.min(h);
    if width <= 0. || w.max(h) < 5. * width {
        return None;
    }
    Some(Axis {
        bbox: intersect(b, clip)?,
        horizontal: w >= h,
        width,
        order,
    })
}
/// 计算页面空间中的笔画粗细与方向，保留倾斜容差及真实裁剪。
pub(crate) fn axes(
    commands: &[Command],
    m: Matrix,
    clip: BBox,
    style: &Style,
    order: usize,
) -> Vec<Axis> {
    let segments = segments(commands, m);
    if style.get("Stroke").is_some_and(|s| no(s)) {
        if style.get("Fill").is_some_and(|s| yes(s))
            && matches!(commands.last(), Some(Command::Close))
        {
            return thin_fill(&segments, clip, order).into_iter().collect();
        }
        return vec![];
    }
    let width = style
        .get("LineWidth")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or(0.353)
        .max(0.1)
        * m[0].hypot(m[1]).max(m[2].hypot(m[3]));
    let half = width.max(0.1) / 2.;
    segments
        .into_iter()
        .filter_map(|[[x, y], [r, b]]| {
            let (dx, dy) = ((r - x).abs(), (b - y).abs());
            let length = dx.hypot(dy);
            if length <= 0. {
                return None;
            }
            let tolerance = (length * 0.02).max(0.2);
            let horizontal = dy <= tolerance;
            let bounds = if horizontal {
                [x.min(r), y.min(b) - half, x.max(r), y.max(b) + half]
            } else if dx <= tolerance {
                [x.min(r) - half, y.min(b), x.max(r) + half, y.max(b)]
            } else {
                return None;
            };
            Some(Axis {
                bbox: intersect(bounds, clip)?,
                horizontal,
                width,
                order,
            })
        })
        .collect()
}
