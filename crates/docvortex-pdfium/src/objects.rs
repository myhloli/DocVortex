//! 同库对象树与裁剪遍历；借用地址只允许在原页面作用域内消费。
use crate::ReadError;
use docvortex_core::extraction::{
    self, apply_matrix, mapped_box, multiply, visual_box, visual_point,
};
use std::ffi::{c_float, c_int, c_uint, c_ulong, c_void};
pub type Matrix = [f64; 6];
pub type Bounds = [f64; 4];
pub type Object = (usize, Matrix, Matrix, usize, Option<Bounds>);
/// 已核验 ABI 的文字外框 getter，地址只在同步页面读取中借用。
type BoundsGetter = unsafe extern "system" fn(
    *mut c_void,
    *mut c_float,
    *mut c_float,
    *mut c_float,
    *mut c_float,
) -> c_int;
/// 颜色读取与既有 ABI 完全相同，不在页面作用域之外保存函数或对象地址。
type ColorGetter = unsafe extern "system" fn(
    *mut c_void,
    *mut c_uint,
    *mut c_uint,
    *mut c_uint,
    *mut c_uint,
) -> c_int;
/// 顶层覆盖的必要条件，矩形与裁剪另行核验。
struct CoverFilter {
    count: unsafe extern "system" fn(*mut c_void) -> c_int,
    draw_mode: unsafe extern "system" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int,
    color: ColorGetter,
}
impl CoverFilter {
    /// 只有四至五段的实心不透明路径才可能完全覆盖文字；失败读取保持保守拒绝。
    unsafe fn eligible(&self, raw: *mut c_void) -> bool {
        unsafe {
            if !(4..=5).contains(&(self.count)(raw)) {
                return false;
            }
            let (mut fill, mut stroke) = (0, 0);
            if (self.draw_mode)(raw, &mut fill, &mut stroke) == 0 || fill == 0 {
                return false;
            }
            let (mut r, mut g, mut b, mut alpha) = (0, 0, 0, 0);
            (self.color)(raw, &mut r, &mut g, &mut b, &mut alpha) != 0 && alpha == 255
        }
    }
}
#[repr(C)]
#[derive(Default)]
struct RawMatrix {
    values: [c_float; 6],
}
struct Api {
    cover_filter: Option<CoverFilter>,
    page_count: unsafe extern "system" fn(*mut c_void) -> c_int,
    page_get: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void,
    form_count: unsafe extern "system" fn(*mut c_void) -> c_int,
    form_get: unsafe extern "system" fn(*mut c_void, c_ulong) -> *mut c_void,
    matrix: unsafe extern "system" fn(*mut c_void, *mut RawMatrix) -> c_int,
    kind: unsafe extern "system" fn(*mut c_void) -> c_int,
    clip: unsafe extern "system" fn(*mut c_void) -> *mut c_void,
    paths: unsafe extern "system" fn(*mut c_void) -> c_int,
    segments: unsafe extern "system" fn(*mut c_void, c_int) -> c_int,
    segment: unsafe extern "system" fn(*mut c_void, c_int, c_int) -> *mut c_void,
    point: unsafe extern "system" fn(*mut c_void, *mut c_float, *mut c_float) -> c_int,
}
impl Api {
    /// 裁剪路径在父坐标中变换；损坏的局部路径不抹掉继承裁剪。
    unsafe fn clip_bounds(
        &self,
        raw: *mut c_void,
        parent: Matrix,
        inherited: Option<Bounds>,
    ) -> Option<Bounds> {
        unsafe {
            let clip = (self.clip)(raw);
            if clip.is_null() {
                return inherited;
            }
            let mut result = inherited;
            for path in 0..(self.paths)(clip).max(0) {
                let points = (0..(self.segments)(clip, path).max(0)).filter_map(|index| {
                    let segment = (self.segment)(clip, path, index);
                    let (mut x, mut y) = (0.0, 0.0);
                    ((self.point)(segment, &mut x, &mut y) != 0).then_some((x as f64, y as f64))
                });
                result = extraction::clip_path(points, parent, result);
            }
            result
        }
    }
    /// 按原深度优先顺序遍历叶子，在 Rust 内过滤类型以减少 Python 临时对象。
    #[allow(clippy::too_many_arguments)]
    unsafe fn walk(
        &self,
        container: *mut c_void,
        form: bool,
        parent: Matrix,
        depth: usize,
        inherited: Option<Bounds>,
        max_depth: usize,
        kind: c_int,
        output: &mut Vec<OrderedObject>,
        mut roots: Option<&mut Vec<OrderedObject>>,
        order: &mut usize,
    ) {
        unsafe {
            if depth >= max_depth {
                return;
            }
            let count = if form {
                (self.form_count)(container)
            } else {
                (self.page_count)(container)
            };
            for index in 0..count.max(0) {
                let raw = if form {
                    (self.form_get)(container, index as c_ulong)
                } else {
                    (self.page_get)(container, index)
                };
                if raw.is_null() {
                    continue;
                }
                let mut matrix = RawMatrix::default();
                if (self.matrix)(raw, &mut matrix) == 0 {
                    continue;
                }
                let combined = multiply(matrix.values.map(f64::from), parent);
                let object_kind = (self.kind)(raw);
                // 类型先于裁剪判断：类型不匹配的叶子（如纯路径页上的 Path）不必读 clip。
                if object_kind == 5 {
                    let clip = self.clip_bounds(raw, parent, inherited);
                    self.walk(
                        raw,
                        true,
                        combined,
                        depth + 1,
                        clip,
                        max_depth,
                        kind,
                        output,
                        roots.as_deref_mut(),
                        order,
                    );
                } else if kind == -1 || object_kind == kind {
                    let clip = self.clip_bounds(raw, parent, inherited);
                    output.push((*order, (raw as usize, combined, parent, depth, clip)));
                } else if depth == 0
                    && object_kind == 2
                    && !output.is_empty()
                    && self
                        .cover_filter
                        .as_ref()
                        .is_some_and(|filter| filter.eligible(raw))
                    && let Some(paths) = roots.as_deref_mut()
                {
                    paths.push((
                        *order,
                        (
                            raw as usize,
                            combined,
                            parent,
                            depth,
                            self.clip_bounds(raw, parent, inherited),
                        ),
                    ));
                }
                if object_kind != 5 {
                    *order += 1;
                }
            }
        }
    }
}
/// TEXT 对象地址、最终可见性和页面视觉坐标中的有效裁剪框。
pub type TextVisibility = (usize, bool, Option<Bounds>);
/// 稳定绘制序号及借用对象几何，仅在页面锁的生命周期内消费。
pub type OrderedObject = (usize, Object);
/// 可见文字的绘制序号、对象地址及视觉外框。
pub type TextPaint = (usize, usize, Bounds);
/// 可见性和遮挡证据的单次遍历结果。
pub type PaintVisibility = (Vec<TextVisibility>, Vec<OrderedObject>, Vec<TextPaint>);

/// 一次 TEXT 对象遍历同时计算绘制状态和有效裁剪；不跨调用保存 PDFium 地址。
///
/// # Safety
/// 调用方必须验证 14 个函数的 ABI，并持有同一 PDFium 页面、运行库和全局锁。
pub unsafe fn read_text_visibility(
    addresses: Vec<usize>,
    handle: usize,
    frame: [f64; 4],
    rotation: i32,
    max_depth: usize,
) -> Result<Vec<TextVisibility>, ReadError> {
    unsafe {
        read_paint_visibility(addresses, handle, frame, rotation, max_depth, false).map(|v| v.0)
    }
}

/// 同次对象树读取返回文字状态和顶层 Path，避免无覆盖证据时再次遍历全部文字。
///
/// # Safety
/// 调用方必须核验标准 ABI，并使页面、函数库和全局锁在本次读取中保持存活。
pub unsafe fn read_text_visibility_with_roots(
    addresses: Vec<usize>,
    handle: usize,
    frame: [f64; 4],
    rotation: i32,
    max_depth: usize,
) -> Result<PaintVisibility, ReadError> {
    unsafe { read_paint_visibility(addresses, handle, frame, rotation, max_depth, true) }
}

/// 同步执行既有可见性规则，额外几何仅在遮挡调用方需要时收集。
unsafe fn read_paint_visibility(
    addresses: Vec<usize>,
    handle: usize,
    frame: [f64; 4],
    rotation: i32,
    max_depth: usize,
    collect_roots: bool,
) -> Result<PaintVisibility, ReadError> {
    unsafe {
        if !(if collect_roots {
            addresses.len() == 17
        } else {
            addresses.len() == 14
        }) || addresses.contains(&0)
            || handle == 0
        {
            return Err(ReadError::InvalidInput(
                "invalid PDFium text visibility arguments",
            ));
        }
        if !frame.iter().all(|value| value.is_finite())
            || frame[2] <= frame[0]
            || frame[3] <= frame[1]
            || ![0, 90, 180, 270].contains(&rotation)
        {
            return Err(ReadError::InvalidInput(
                "invalid PDFium text visibility geometry",
            ));
        }
        let filter = if collect_roots {
            Some(CoverFilter {
                count: std::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void) -> c_int>(
                    addresses[15],
                ),
                draw_mode: std::mem::transmute::<
                    usize,
                    unsafe extern "system" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int,
                >(addresses[16]),
                color: std::mem::transmute::<usize, ColorGetter>(addresses[12]),
            })
        } else {
            None
        };
        let (objects, roots) = read_objects_and_roots(
            addresses[..11].to_vec(),
            handle,
            1,
            max_depth,
            collect_roots,
            filter,
            None,
        )?;
        let last_cover = roots.iter().map(|record| record.0).max();
        let render_mode: unsafe extern "system" fn(*mut c_void) -> c_int =
            std::mem::transmute(addresses[11]);
        let color: unsafe extern "system" fn(
            *mut c_void,
            *mut c_uint,
            *mut c_uint,
            *mut c_uint,
            *mut c_uint,
        ) -> c_int = std::mem::transmute(addresses[12]);
        let stroke_color: unsafe extern "system" fn(
            *mut c_void,
            *mut c_uint,
            *mut c_uint,
            *mut c_uint,
            *mut c_uint,
        ) -> c_int = std::mem::transmute(addresses[13]);
        let alpha = |raw: *mut c_void,
                     getter: unsafe extern "system" fn(
            *mut c_void,
            *mut c_uint,
            *mut c_uint,
            *mut c_uint,
            *mut c_uint,
        ) -> c_int|
         -> u32 {
            let (mut red, mut green, mut blue, mut alpha) = (0, 0, 0, 255);
            if getter(raw, &mut red, &mut green, &mut blue, &mut alpha) == 0 {
                return 255;
            }
            alpha
        };
        let visibility: Vec<_> = objects
            .iter()
            .map(|&(_, (address, _, _, _, clip))| {
                let raw = address as *mut c_void;
                let mode = render_mode(raw);
                let mut visible = mode != 3 && mode != 7;
                if (0..=2).contains(&mode) || (4..=6).contains(&mode) {
                    visible = ((mode == 0 || mode == 2 || mode == 4 || mode == 6)
                        && alpha(raw, color) > 0)
                        || ((mode == 1 || mode == 2 || mode == 5 || mode == 6)
                            && alpha(raw, stroke_color) > 0);
                }
                let clip = clip.map(|value| {
                    if value[2] <= value[0] || value[3] <= value[1] {
                        visible = false;
                        value
                    } else {
                        visual_box(value, frame, rotation)
                    }
                });
                (address, visible, clip)
            })
            .collect();
        let mut paint = Vec::new();
        if let Some(last) = last_cover {
            // 同一 Form 可能多次引用相同对象，所有位置按最终可见性映射取证。
            let visible: std::collections::HashMap<_, _> = visibility
                .iter()
                .map(|&(address, visible, _)| (address, visible))
                .collect();
            let getter: BoundsGetter = std::mem::transmute(addresses[14]);
            for (order, (address, _, parent, _, _)) in objects {
                if order >= last || !visible[&address] {
                    continue;
                }
                let mut values = [0.0f32; 4];
                let ptr = values.as_mut_ptr();
                if getter(
                    address as *mut c_void,
                    ptr,
                    ptr.add(1),
                    ptr.add(2),
                    ptr.add(3),
                ) != 0
                {
                    let bounds = mapped_box(values.map(f64::from), |point| {
                        visual_point(apply_matrix(point, parent), frame, rotation)
                    });
                    paint.push((order, address, bounds));
                }
            }
        }
        Ok((visibility, roots, paint))
    }
}

/// 借用有效页面同步读取指定类型叶子，不跨调用缓存原生地址。
///
/// # Safety
///
/// 调用方必须验证函数 ABI，并持有同一 PDFium 运行库、页面和全局锁。
pub unsafe fn read_objects(
    addresses: Vec<usize>,
    handle: usize,
    kind: c_int,
    max_depth: usize,
) -> Result<Vec<Object>, ReadError> {
    unsafe {
        read_objects_and_roots(addresses, handle, kind, max_depth, false, None, None)
            .map(|v| v.0.into_iter().map(|(_, object)| object).collect())
    }
}

/// 从已借用的页面或 Form 根开始遍历，沿用统一裁剪和矩阵计算。
///
/// # Safety
///
/// 调用方须核验同库 ABI，并保证根句柄、父变换及原有页面锁在调用期间有效。
pub unsafe fn read_objects_from(
    addresses: Vec<usize>,
    handle: usize,
    kind: c_int,
    max_depth: usize,
    root: (bool, Matrix, usize, Option<Bounds>),
) -> Result<Vec<Object>, ReadError> {
    unsafe {
        read_objects_and_roots(addresses, handle, kind, max_depth, false, None, Some(root))
            .map(|v| v.0.into_iter().map(|(_, object)| object).collect())
    }
}

/// 沿相同遍历顺序收集指定叶子，可选顶层路径不跨页面作用域保存。
unsafe fn read_objects_and_roots(
    addresses: Vec<usize>,
    handle: usize,
    kind: c_int,
    max_depth: usize,
    collect_roots: bool,
    cover_filter: Option<CoverFilter>,
    root: Option<(bool, Matrix, usize, Option<Bounds>)>,
) -> Result<(Vec<OrderedObject>, Vec<OrderedObject>), ReadError> {
    unsafe {
        if addresses.len() != 11 || addresses.contains(&0) || handle == 0 || max_depth > 64 {
            return Err(ReadError::InvalidInput(
                "invalid PDFium object bridge arguments",
            ));
        }
        let api = Api {
            cover_filter,
            page_count: std::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void) -> c_int>(
                addresses[0],
            ),
            page_get: std::mem::transmute::<
                usize,
                unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void,
            >(addresses[1]),
            form_count: std::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void) -> c_int>(
                addresses[2],
            ),
            form_get: std::mem::transmute::<
                usize,
                unsafe extern "system" fn(*mut c_void, c_ulong) -> *mut c_void,
            >(addresses[3]),
            matrix: std::mem::transmute::<
                usize,
                unsafe extern "system" fn(*mut c_void, *mut RawMatrix) -> c_int,
            >(addresses[4]),
            kind: std::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void) -> c_int>(
                addresses[5],
            ),
            clip: std::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void) -> *mut c_void>(
                addresses[6],
            ),
            paths: std::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void) -> c_int>(
                addresses[7],
            ),
            segments: std::mem::transmute::<
                usize,
                unsafe extern "system" fn(*mut c_void, c_int) -> c_int,
            >(addresses[8]),
            segment: std::mem::transmute::<
                usize,
                unsafe extern "system" fn(*mut c_void, c_int, c_int) -> *mut c_void,
            >(addresses[9]),
            point: std::mem::transmute::<
                usize,
                unsafe extern "system" fn(*mut c_void, *mut c_float, *mut c_float) -> c_int,
            >(addresses[10]),
        };
        let mut output = Vec::new();
        let mut roots = Vec::new();
        let (is_form, matrix, depth, clip) =
            root.unwrap_or((false, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 0, None));
        api.walk(
            handle as *mut c_void,
            is_form,
            matrix,
            depth,
            clip,
            max_depth,
            kind,
            &mut output,
            if collect_roots {
                Some(&mut roots)
            } else {
                None
            },
            &mut 0,
        );
        Ok((output, roots))
    }
}
