//! 段落样式使用点为单位，间距由装订、分页与原版组装层统一折叠。
use super::{
    canvas::{Color, MUTED, SURFACE, TEXT, WHITE},
    fonts::Font,
};
#[derive(Debug, Clone, Copy)]
pub(super) struct Style {
    pub base: Font,
    pub size: f64,
    pub leading: f64,
    pub color: Color,
    pub before: f64,
    pub after: f64,
    pub indent: f64,
    pub first: f64,
    pub keep: bool,
    pub center: bool,
    pub background: Option<(Color, f64)>,
    pub preserve: bool,
    pub cell: bool,
}
pub(super) const BODY: Style = Style {
    base: Font::Body,
    size: 10.5,
    leading: 16.,
    color: TEXT,
    before: 0.,
    after: 7.,
    indent: 0.,
    first: 0.,
    keep: false,
    center: false,
    background: None,
    preserve: false,
    cell: false,
};
pub(super) const CAPTION: Style = Style {
    size: 9.,
    leading: 12.,
    color: MUTED,
    before: 3.,
    after: 5.,
    ..BODY
};
pub(super) const FOOTNOTE: Style = Style {
    size: 8.5,
    leading: 11.,
    color: MUTED,
    before: 2.,
    after: 4.,
    ..BODY
};
pub(super) const CODE: Style = Style {
    base: Font::Mono,
    size: 8.5,
    leading: 11.,
    before: 5.,
    preserve: true,
    background: Some((SURFACE, 7.)),
    ..BODY
};
pub(super) const SPATIAL: Style = Style {
    background: Some((WHITE, 5.)),
    ..CODE
};
pub(super) const FALLBACK: Style = Style {
    base: Font::Mono,
    size: 9.,
    leading: 13.,
    color: MUTED,
    before: 5.,
    after: 6.,
    center: true,
    preserve: true,
    ..BODY
};
pub(super) const PLACEHOLDER: Style = Style {
    before: 0.,
    after: 0.,
    ..CAPTION
};
pub(super) const CELL: Style = Style {
    size: 8.5,
    leading: 11.,
    after: 0.,
    preserve: true,
    cell: true,
    ..BODY
};
/// 标题保留与下一段排在同页的约束，六级以外按最邻近级别处理。
pub(super) fn heading(level: u8) -> Style {
    let size = [20., 16., 14., 12., 11., 10.][level.clamp(1, 6) as usize - 1];
    Style {
        base: Font::Bold,
        size,
        leading: size * 1.3,
        before: if level <= 3 { 10. } else { 8. },
        after: if level <= 3 { 6. } else { 4. },
        keep: true,
        ..BODY
    }
}
