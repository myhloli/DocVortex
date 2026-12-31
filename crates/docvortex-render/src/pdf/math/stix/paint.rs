//! 输出真实轮廓。PDF 坐标系在外层已翻转，字形在各自的局部坐标恢复正向。
use super::{Area, FONT, Ink, rounded};
use std::fmt::Write;
use ttf_parser::OutlineBuilder;
#[derive(Default)]
struct Outline {
    out: String,
    x: f32,
    y: f32,
}
impl OutlineBuilder for Outline {
    /// 记录新轮廓的当前点。
    fn move_to(&mut self, x: f32, y: f32) {
        self.x = x;
        self.y = y;
        writeln!(self.out, "{x} {y} m").unwrap()
    }
    /// 写入直线终点。
    fn line_to(&mut self, x: f32, y: f32) {
        self.x = x;
        self.y = y;
        writeln!(self.out, "{x} {y} l").unwrap()
    }
    /// 二次曲线通过升阶保持完全相同的轨迹。
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.curve_to(
            (self.x + 2. * a) / 3.,
            (self.y + 2. * b) / 3.,
            (x + 2. * a) / 3.,
            (y + 2. * b) / 3.,
            x,
            y,
        )
    }
    /// 将三次曲线传给 PDF 路径操作符。
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.x = x;
        self.y = y;
        writeln!(self.out, "{a} {b} {c} {d} {x} {y} c").unwrap()
    }
    /// 封闭当前轮廓，保留字体内部的空洞。
    fn close(&mut self) {
        self.out.push_str("h\n")
    }
}
/// 复用一条式子内的相同轮廓，按基线的路径字符上限拒绝过大输出。
pub(super) fn draw(area: &Area) -> Option<String> {
    let mut cache = std::collections::HashMap::new();
    let mut out = String::from("q 0.1215686 0.1607843 0.2156863 rg\n");
    let mut painted = false;
    for mark in &area.marks {
        let x = rounded(mark.x) - rounded(area.left);
        let y = rounded(mark.y) + rounded(area.high);
        match mark.ink {
            Ink::Glyph(id, scale) => {
                let path = cache.entry(id).or_insert_with(|| {
                    let mut o = Outline::default();
                    FONT.outline_glyph(id, &mut o);
                    o.out
                });
                if path.is_empty() {
                    continue;
                }
                writeln!(
                    out,
                    "q {scale:.10} 0 0 -{scale:.10} {x:.5} {y:.5} cm\n{path}f Q"
                )
                .unwrap();
            }
            Ink::Bar(w, h) => writeln!(out, "{x:.5} {y:.5} {w:.5} {h:.5} re f").unwrap(),
        }
        if out.len() > 20_000_000 {
            return None;
        }
        painted = true;
    }
    out.push_str("Q\n");
    painted.then_some(out)
}
