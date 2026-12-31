//! 在原流中保留绘制顺序和持久状态。文字按基线归属一页，图形允许在相邻页同时绘制和裁剪。
use super::*;
use lopdf::content::Content;
use std::borrow::Cow;
type Pages = [usize; 2];
type Bytes<'a> = Cow<'a, [u8]>;
type Part<'a> = (Option<Pages>, Bytes<'a>);
enum Segment<'a> {
    Raw(Pages, Bytes<'a>),
    Text(Vec<Part<'a>>),
    Scope(Pages, usize, Bytes<'a>),
}
pub struct Assigned<'a> {
    items: Vec<Segment<'a>>,
    pub leaves: Vec<Box4>,
    pub inline: Size,
    pub extra: forms::Extra<'a>,
}
/// 半开区间只包含实际归属的切片。
fn owns([a, b]: Pages, i: usize) -> bool {
    a <= i && i < b
}
impl Assigned<'_> {
    /// 按作用域跳过完全没有绘制的状态段，保留有内容的文字块中的所有位置操作。
    pub fn write(&self, index: usize, out: &mut Vec<u8>, remaining: &mut usize) -> Checked<()> {
        let mut put = |s: &[u8]| -> Checked<()> {
            *remaining = remaining
                .checked_sub(s.len())
                .ok_or_else(|| limit("slice_content_byte_budget"))?;
            out.extend_from_slice(s);
            Ok(())
        };
        let mut cursor = 0;
        while cursor < self.items.len() {
            let item = &self.items[cursor];
            cursor += 1;
            match item {
                Segment::Scope(p, after, _) if !owns(*p, index) => cursor = *after,
                Segment::Raw(p, v) | Segment::Scope(p, _, v) if owns(*p, index) => {
                    put(v)?;
                    put(b"\n")?
                }
                Segment::Text(block)
                    if block.iter().any(|(p, _)| p.is_some_and(|s| owns(s, index))) =>
                {
                    put(b"\nBT\n")?;
                    for (p, v) in block {
                        if p.is_none_or(|s| owns(s, index)) {
                            put(v)?;
                            put(b"\n")?
                        }
                    }
                    put(b"ET\n")?
                }
                _ => {}
            }
        }
        Ok(())
    }
}
#[derive(Clone, Copy)]
struct State {
    ctm: Matrix,
    size: f64,
    leading: f64,
    rise: f64,
    width: f64,
    miter: f64,
}
/// 检查规定位置的数值操作数。
fn arg(args: &[Object], i: usize) -> Checked<f64> {
    Ok(args.get(i).ok_or(Structure)?.as_float_f64()?)
}
impl State {
    /// 只维护影响文字高度和描边范围的状态，其余已确认无影响的属性原样传递。
    fn update(&mut self, op: &str, args: &[Object], r: &Document, res: &Dictionary) -> Checked<()> {
        match op {
            "Tf" => self.size = arg(args, 1)?,
            "TL" => self.leading = arg(args, 0)?,
            "Ts" => self.rise = arg(args, 0)?,
            "Tr" if arg(args, 0)? >= 4. => return unsupported("text_clipping"),
            "w" => self.width = arg(args, 0)?,
            "M" => self.miter = arg(args, 0)?,
            "gs" => {
                let key = args.first().ok_or(Structure)?.as_name()?;
                let gs = field(r, dict(r, res, b"ExtGState")?, key)?
                    .and_then(as_dict)
                    .ok_or(Structure)?;
                self.width = number(r, gs, b"LW", self.width)?;
                self.miter = number(r, gs, b"ML", self.miter)?;
                if gs.iter().any(|(key, _)| {
                    !matches!(
                        key.as_slice(),
                        b"Type"
                            | b"ca"
                            | b"CA"
                            | b"BM"
                            | b"AIS"
                            | b"SA"
                            | b"OP"
                            | b"op"
                            | b"OPM"
                            | b"RI"
                            | b"LW"
                            | b"ML"
                            | b"LJ"
                            | b"LC"
                            | b"BG2"
                            | b"UCR2"
                            | b"SM"
                            | b"SMask"
                    )
                }) {
                    return unsupported("complex_graphics_state");
                }
            }
            _ => {}
        }
        Ok(())
    }
}
const EMPTY: Size = [f64::INFINITY, f64::NEG_INFINITY];
/// 将局部对象的投影并入包含它的纵向区间。
fn grow(v: &mut Size, [a, b]: Size) {
    v[0] = v[0].min(a);
    v[1] = v[1].max(b)
}
/// 标记最近一层图形作用域所影响的页区间，出栈时再向外合并。
fn painted(stack: &mut [(State, usize, Pages)], p: Pages) {
    if let Some((_, _, span)) = stack.last_mut() {
        span[0] = span[0].min(p[0]);
        span[1] = span[1].max(p[1])
    }
}
/// 分别记录普通片段和文字块中的显示操作，空文字块可以整体删除。
fn push<'a>(
    items: &mut Vec<Segment<'a>>,
    block: &mut Option<Vec<Part<'a>>>,
    p: Pages,
    v: Bytes<'a>,
) {
    if let Some(text) = block {
        text.push((Some(p), v))
    } else {
        items.push(Segment::Raw(p, v))
    }
}
/// 将双引号与单引号的原始字符串转换为不带换行副作用的 Tj。
fn show(args: &[Object]) -> Checked<Vec<u8>> {
    let op = Operation::new("Tj", vec![args.last().ok_or(Structure)?.clone()]);
    let mut data = vec![b'\n'];
    data.extend(
        Content {
            operations: vec![op],
        }
        .encode()?,
    );
    Ok(data)
}
/// 顺序跟踪 PDF 图形状态、路径、文字行矩阵与绘制归属。
pub fn assign<'a>(
    c: &Candidate<'a>,
    ops: &'a Operations,
    norm: Matrix,
    cuts: &[f64],
    inspect: bool,
) -> Checked<Assigned<'a>> {
    let r = c.reader;
    let res = dict(r, c.source, b"Resources")?;
    let mut forms = forms::Forms::new(c, res, ops.len())?;
    let mut leaves = vec![];
    let mut inline = EMPTY;
    let mut items = vec![];
    let n = cuts.len() - 1;
    let height = cuts[n];
    let all = [0, n];
    let extent = |lo: f64, hi: f64| {
        [
            cuts.partition_point(|v| *v < height - hi).saturating_sub(1),
            n.min(cuts.partition_point(|v| *v <= height - lo)),
        ]
    };
    let mut state = State {
        ctm: norm,
        size: 0.,
        leading: 0.,
        rise: 0.,
        width: 1.,
        miter: 10.,
    };
    let mut stack = vec![];
    let mut tm = ID;
    let mut block: Option<Vec<Part<'a>>> = None;
    let mut path = Vec::<u8>::new();
    let mut span = EMPTY;
    let mut clip = false;
    for (token, bytes) in ops.iter() {
        let op = token.operator.as_str();
        let args = &token.operands;
        let mut raw = Bytes::Borrowed(bytes);
        match op {
            "m" | "l" | "c" | "v" | "y" | "h" | "re" => {
                if op == "re" {
                    let [x, y, w, h] = numbers(args)?;
                    grow(&mut span, bounds(state.ctm, [x, y, x + w, y + h], 1))
                } else {
                    if !args.len().is_multiple_of(2) {
                        return unsupported("path_geometry");
                    }
                    for v in args.as_chunks::<2>().0 {
                        let m = state.ctm;
                        let y = arg(v, 0)? * m[1] + arg(v, 1)? * m[3] + m[5];
                        grow(&mut span, [y, y])
                    }
                }
                path.extend_from_slice(bytes);
                continue;
            }
            "W" | "W*" => {
                clip = true;
                path.extend_from_slice(bytes);
                continue;
            }
            "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "n" => {
                let stroke = !matches!(op, "f" | "F" | "f*" | "n");
                let scale = state.ctm[1].hypot(state.ctm[3]);
                let pad = 2.
                    + if stroke {
                        state.width.abs() * state.miter.max(1.) * scale
                    } else {
                        0.
                    };
                let p = if !clip && span[0] <= span[1] {
                    extent(span[0] - pad, span[1] + pad)
                } else {
                    all
                };
                if op != "n" {
                    if inspect {
                        let margin = if stroke {
                            (state.width * state.miter).abs() * scale
                        } else {
                            0.
                        };
                        grow(&mut inline, [span[0] - margin, span[1] + margin]);
                    }
                    painted(&mut stack, p);
                }
                path.extend_from_slice(bytes);
                push(
                    &mut items,
                    &mut block,
                    p,
                    Bytes::Owned(std::mem::take(&mut path)),
                );
                span = EMPTY;
                clip = false;
                continue;
            }
            _ if !path.is_empty() => return unsupported("interleaved_path"),
            "q" | "Q" if block.is_some() => return unsupported("graphics_scope_inside_BT"),
            "q" => {
                if stack.len() >= 256 {
                    return unsupported("graphics_stack_depth");
                }
                stack.push((state, items.len(), [n, 0]))
            }
            "Q" => {
                let (saved, start, p) = stack
                    .pop()
                    .ok_or_else(|| Unsupported("unbalanced_content".into()))?;
                state = saved;
                painted(&mut stack, p);
                let Some(Segment::Raw(_, token)) = items.get(start) else {
                    return unsupported("unbalanced_content");
                };
                items[start] = Segment::Scope(p, items.len() + 1, token.clone());
            }
            "cm" => state.ctm = multiply(numbers(args)?, state.ctm),
            "BT" => {
                if block.is_some() {
                    return unsupported("nested_BT");
                }
                tm = ID;
                block = Some(vec![]);
                continue;
            }
            "ET" => {
                let Some(text) = block.take() else {
                    return unsupported("unmatched_ET");
                };
                items.push(Segment::Text(text));
                continue;
            }
            "Tm" => tm = numbers(args)?,
            "Td" | "TD" | "T*" | "'" | "\"" => {
                if op == "TD" {
                    state.leading = -arg(args, 1)?
                }
                let [dx, dy] = if matches!(op, "Td" | "TD") {
                    numbers(args)?
                } else {
                    [0., -state.leading]
                };
                tm = multiply([1., 0., 0., 1., dx, dy], tm);
            }
            "Tf" | "TL" | "Tc" | "Tw" | "Tz" | "Tr" | "Ts" | "rg" | "RG" | "g" | "G" | "k"
            | "K" | "sc" | "SC" | "scn" | "SCN" | "cs" | "CS" | "gs" | "w" | "J" | "j" | "M"
            | "d" | "ri" | "i" => state.update(op, args, r, res)?,
            "Do" => {
                let obj = forms.xobject(args.first().ok_or(Structure)?.as_name()?)?;
                let d = as_dict(obj).ok_or(Structure)?;
                if named(r, d, b"Subtype", b"Form")? {
                    let mut ctx = forms::Context {
                        cuts,
                        inspect,
                        leaves: &mut leaves,
                        commands: vec![],
                    };
                    forms.collect(obj, state.ctm, &mut ctx)?;
                    for (p, cmd) in ctx.commands {
                        painted(&mut stack, p);
                        push(
                            &mut items,
                            &mut block,
                            p,
                            cmd.map_or(Bytes::Borrowed(bytes), Bytes::Owned),
                        );
                    }
                    continue;
                }
                if !named(r, d, b"Subtype", b"Image")? {
                    return unsupported("unknown_xobject");
                }
                let ys = bounds(state.ctm, [0., 0., 1., 1.], 1);
                if inspect {
                    grow(&mut inline, ys)
                }
                let p = extent(ys[0], ys[1]);
                painted(&mut stack, p);
                push(&mut items, &mut block, p, raw);
                continue;
            }
            "BI" | "sh" => {
                if inspect {
                    grow(
                        &mut inline,
                        if op == "sh" {
                            [0., height]
                        } else {
                            bounds(state.ctm, [0., 0., 1., 1.], 1)
                        },
                    )
                }
                painted(&mut stack, all)
            }
            "Tj" | "TJ" | "BDC" | "BMC" | "EMC" => {}
            _ => return unsupported(&format!("unsupported_operator_{op}")),
        }
        if matches!(op, "Tj" | "TJ" | "'" | "\"") {
            let Some(text) = block.as_mut() else {
                return unsupported("text_outside_BT");
            };
            let m = multiply(tm, state.ctm);
            let y = m[5] + m[3] * (state.rise + 0.4 * state.size);
            if inspect {
                if m[1] != 0. {
                    return unsupported("rotated_inline_text");
                }
                let baseline = m[5] + m[3] * state.rise;
                let margin = (state.size * m[3]).abs();
                grow(&mut inline, [baseline - margin, baseline + margin])
            }
            let owner = if y == 0. {
                n - 1
            } else {
                cuts.partition_point(|v| *v <= height - y)
                    .checked_sub(1)
                    .unwrap_or(n)
            };
            if matches!(op, "'" | "\"") {
                if op == "\"" {
                    let s = format!("\n{:.12} Tw {:.12} Tc", arg(args, 0)?, arg(args, 1)?);
                    text.push((Some(all), Bytes::Owned(s.into_bytes())))
                }
                text.push((None, Bytes::Borrowed(b"\nT*")));
                raw = Bytes::Owned(show(args)?);
            }
            let p = [owner, owner + 1];
            painted(&mut stack, p);
            text.push((Some(p), raw))
        } else if let Some(text) = block.as_mut()
            && matches!(op, "Tm" | "Td" | "T*")
        {
            text.push((None, raw))
        } else {
            push(&mut items, &mut block, all, raw)
        }
    }
    if block.is_some() || !stack.is_empty() || !path.is_empty() {
        return unsupported("unbalanced_content");
    }
    Ok(Assigned {
        items,
        leaves,
        inline,
        extra: forms.extra,
    })
}
