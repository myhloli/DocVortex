//! 只有包装层由可还原的变换、等价裁剪和子 Form 组成时，才将子 Form 提升到页资源。
use super::*;
use std::sync::Arc;
type Children<'a> = Arc<[(&'a Object, Matrix)]>;
pub type Extra<'a> = Vec<(String, (&'a Object, Option<&'a Dictionary>))>;
pub struct Forms<'a> {
    r: &'a Document,
    res: &'a Dictionary,
    objects: &'a Dictionary,
    ops: usize,
    max: usize,
    wrappers: HashMap<usize, Option<Children<'a>>>,
    names: HashMap<(usize, usize), String>,
    cursor: usize,
    text: budget::Cache,
    pub extra: Extra<'a>,
}
/// 平衡的局部 q/Q 可展开；额外绘制状态、非等价裁剪和作用域错误一律保留整个 Form。
fn unwrap<'a>(r: &'a Document, obj: &'a Object, ops: &mut usize) -> Checked<Option<Children<'a>>> {
    let s = obj.as_stream()?;
    let d = &s.dict;
    let objects = dict(r, dict(r, d, b"Resources")?, b"XObject")?;
    if d.has(b"Group") || d.has(b"OC") || objects.is_empty() {
        return Ok(None);
    }
    let bbox = rect(r, d, b"BBox")?;
    let mut matrix = ID;
    let mut stack = vec![];
    let mut children = vec![];
    let (mut clip, mut count) = (0, 0);
    let data = match budget::decode(r, s, 256 * 1024) {
        Err(Failure(e)) if e.format.is_some() => return Ok(None),
        o => o?,
    };
    let stopped = budget::scan(&data, ops, |op, _, _| {
        count += 1;
        if count > 4096 {
            return Ok(true);
        }
        let args = &op.operands;
        match (clip, op.operator.as_str()) {
            (1, "h") => clip = 2,
            (1 | 2, "W" | "W*") => clip = 3,
            (3, "n") => clip = 0,
            (0, "q") if stack.len() < 256 => stack.push(matrix),
            (0, "Q") if !stack.is_empty() => matrix = stack.pop().unwrap(),
            (0, "cm") => matrix = multiply(numbers(args)?, matrix),
            (0, "re") if matrix == ID => {
                let [x, y, w, h] = numbers(args)?;
                if normalized([x, y, x + w, y + h]) != bbox {
                    return Ok(true);
                }
                clip = 1;
            }
            (0, "Do") => {
                let child = field(r, objects, args.first().ok_or(Structure)?.as_name()?)?
                    .ok_or(Structure)?;
                if !named(r, as_dict(child).ok_or(Structure)?, b"Subtype", b"Form")? {
                    return Ok(true);
                }
                children.push((child, matrix));
            }
            _ => return Ok(true),
        }
        Ok(false)
    })?;
    Ok(
        (!stopped && !children.is_empty() && stack.is_empty() && clip == 0)
            .then(|| children.into()),
    )
}
pub struct Draw<'a> {
    pub obj: &'a Object,
    pub parent: Matrix,
    pub inherited: &'a Dictionary,
    pub prefix: String,
    pub depth: usize,
}
pub struct Context<'a> {
    pub cuts: &'a [f64],
    pub inspect: bool,
    pub leaves: &'a mut Vec<Box4>,
    pub commands: Vec<([usize; 2], Option<Vec<u8>>)>,
}
impl<'a> Forms<'a> {
    /// 每次扫描使用独立额度；相同对象与相同继承作用域才能共享提升后的资源名。
    pub fn new(c: &Candidate<'a>, res: &'a Dictionary, used: usize) -> Checked<Self> {
        Ok(Self {
            r: c.reader,
            res,
            objects: dict(c.reader, res, b"XObject")?,
            ops: c.l.ops.saturating_sub(used),
            max: c.l.stream,
            wrappers: HashMap::new(),
            names: HashMap::new(),
            cursor: 0,
            text: HashMap::new(),
            extra: vec![],
        })
    }
    /// 解析当前页的外部对象，图片由调用层按实际投影处理。
    pub fn xobject(&self, name: &[u8]) -> Checked<&'a Object> {
        field(self.r, self.objects, name)?.ok_or(Structure)
    }
    /// 以原始对象矩阵为基准展开跨页包装层，并将完整子叶归属一页。
    pub fn collect(
        &mut self,
        obj: &'a Object,
        parent: Matrix,
        ctx: &mut Context<'_>,
    ) -> Checked<()> {
        self.visit(
            Draw {
                obj,
                parent,
                inherited: self.res,
                prefix: String::new(),
                depth: 0,
            },
            ctx,
        )
    }
    /// 归属以页缝容差计算；仍跨片的叶 Form 必须证实不含文本才能复用。
    fn visit(&mut self, draw: Draw<'a>, ctx: &mut Context<'_>) -> Checked<()> {
        let Draw {
            obj,
            parent,
            inherited,
            prefix,
            depth,
        } = draw;
        let cuts = ctx.cuts;
        let n = cuts.len() - 1;
        let h = cuts[n];
        let r = self.r;
        let d = as_dict(obj).ok_or(Structure)?;
        let matrix = match field(r, d, b"Matrix")? {
            Some(v) => numbers(v.as_array()?)?,
            None => ID,
        };
        let ctm = multiply(matrix, parent);
        let bbox = rect(r, d, b"BBox")?;
        let [lo, hi] = bounds(ctm, bbox, 1);
        let (top, bottom) = (h - hi, h - lo);
        if bottom <= 0. || top >= h {
            return Ok(());
        }
        let eps = ((bottom - top) * 0.01).clamp(0., 0.05);
        let first = cuts
            .partition_point(|v| *v <= top.max(0.) + eps)
            .saturating_sub(1);
        let end = n.min(
            cuts.partition_point(|v| *v < bottom.min(h) - eps)
                .max(first + 1),
        );
        let key = std::ptr::from_ref(obj) as usize;
        if ctx.inspect || end > first + 1 {
            if depth < 8 {
                if let std::collections::hash_map::Entry::Vacant(v) = self.wrappers.entry(key) {
                    v.insert(unwrap(r, obj, &mut self.ops)?);
                }
                if let Some(children) = self.wrappers[&key].clone() {
                    let [x, y, x1, y1] = bbox;
                    let clip = format!("{x:.10} {y:.10} {:.10} {:.10} re W n\n", x1 - x, y1 - y);
                    for &(child, local) in children.iter() {
                        budget::consume(&mut self.ops)?;
                        let prefix = format!("{prefix}{}{clip}{}", cm(matrix), cm(local));
                        self.visit(
                            Draw {
                                obj: child,
                                parent: multiply(local, ctm),
                                inherited: dict(r, d, b"Resources")?,
                                prefix,
                                depth: depth + 1,
                            },
                            ctx,
                        )?;
                    }
                    return Ok(());
                }
            }
            if ctx.inspect {
                let [left, right] = bounds(ctm, bbox, 0);
                ctx.leaves.push([top, bottom, left, right]);
                return Ok(());
            }
            if budget::has_text(r, obj, inherited, self.max, &mut self.ops, &mut self.text)? {
                return unsupported("text_in_form");
            }
        }
        let raw = if depth == 0 {
            None
        } else {
            let scope = field(r, d, b"Resources")?
                .and_then(as_dict)
                .is_none()
                .then_some(inherited);
            let k = (key, scope.map_or(0, |d| std::ptr::from_ref(d) as usize));
            if !self.names.contains_key(&k) {
                let name = loop {
                    let name = format!("_DVF{}", self.cursor);
                    self.cursor += 1;
                    if !self.objects.has(name.as_bytes()) {
                        break name;
                    }
                };
                self.extra.push((name.clone(), (obj, scope)));
                self.names.insert(k, name);
            }
            Some(format!("q\n{prefix}/{} Do Q\n", self.names[&k]).into_bytes())
        };
        ctx.commands.push(([first, end], raw));
        Ok(())
    }
}
