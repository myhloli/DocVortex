//! 仅由 Rust 持有的 PDFium 运行时，所有句柄和回调使用同一份动态库。
use crate::{RectF, fonts::FontProvider};
use libloading::Library;
use parking_lot::{ReentrantMutex, ReentrantMutexGuard};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::{c_char, c_ulong, c_void},
    path::Path,
    sync::{Arc, OnceLock},
};
use thiserror::Error;

const LIB_SHA: &str = "33c98063af28c0b7cbf8227f4422bf5c15942df2455cf7f0a5dce3dc601d52b0";
const FONT_SHA: &str = "8a4dea0899424438af25a6f1f6eb61e5d111d85367eece0a5d30170861ae6b2e";
pub const PDFIUM_VERSION: &str = "153.0.7999.0";
pub const FONT_POLICY: &str = "droid-cjk-v1";

/// 对齐 PDFium 状态码对应的稳定文案。文档可打开但没有页面时，原生引擎也可能返回成功码。
fn open_reason(code: c_ulong) -> &'static str {
    match code {
        0 => "Success",
        2 => "File access error",
        3 => "Data format error",
        4 => "Incorrect password error",
        5 => "Unsupported security scheme error",
        6 => "Page not found or content error",
        _ => "Unknown error",
    }
}

#[derive(Debug, Error)]
pub enum PdfError {
    #[error("PDFium runtime: {0}")]
    Runtime(String),
    #[error("PDFium font: {0}")]
    Font(String),
    #[error("Failed to load document (PDFium: {}).", open_reason(*.0))]
    Open(c_ulong),
    #[error("PDFium cannot load page {0}")]
    Page(usize),
    #[error("PDFium operation failed: {0}")]
    Operation(&'static str),
    #[error("PDFium kernel: {0:?}")]
    Kernel(#[from] crate::ReadError),
    #[error("PDFium exceeds resource limit: {0}")]
    Limit(&'static str),
}

impl std::fmt::Display for crate::ReadError {
    /// 保留原内核分组错误来源。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for crate::ReadError {}
pub type Result<T> = std::result::Result<T, PdfError>;
pub(crate) type Handle = *mut c_void;

#[repr(C)]
pub(crate) struct Config {
    version: i32,
    font_paths: *const *const c_char,
    isolate: Handle,
    slot: u32,
    platform: Handle,
    renderer: i32,
    font_library: i32,
}

/// 将 ABI 入口解析和调用结构定义放在一起，减少函数顺序与签名漂移。
macro_rules! api {
    ($($name:ident($($ty:ty),*) $(-> $ret:ty)?;)+) => {
        #[allow(non_snake_case)]
        pub(crate) struct Api {
            $(pub(crate) $name: unsafe extern "system" fn($($ty),*) $(-> $ret)?,)+
        }
        impl Api {
            /// 此处只取固定哈希动态库内已核对过签名的方法，缺符号则拒绝初始化。
            unsafe fn load(lib:&Library)->Result<Self>{
                Ok(Self{
                    $($name: *unsafe{lib.get(concat!(stringify!($name),"\0").as_bytes())}
                        .map_err(|e|PdfError::Runtime(e.to_string()))?,)+
                })
            }
        }
    }
}
/// PDFium 的表单回调布局按目标平台 ABI 排列，读取进程禁用脚本和所有外部交互。
#[repr(C)]
pub(crate) struct FormConfig {
    pub version: i32,
    pub callbacks: [Handle; 16],
    pub xfa_disabled: i32,
    pub extended: [Handle; 17],
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<FormConfig>() == 280);
api! {
    FPDF_GetFormType(Handle)->i32;
    FPDFDOC_InitFormFillEnvironment(Handle,*mut FormConfig)->Handle;
    FPDFDOC_ExitFormFillEnvironment(Handle);
    FORM_OnAfterLoadPage(Handle,Handle);
    FORM_OnBeforeClosePage(Handle,Handle);
    FPDF_FFLDraw(Handle,Handle,Handle,i32,i32,i32,i32,i32,i32);
    FPDFLink_Enumerate(Handle,*mut i32,*mut Handle)->i32;
    FPDFLink_GetAction(Handle)->Handle;
    FPDFAction_GetType(Handle)->c_ulong;
    FPDFAction_GetURIPath(Handle,Handle,Handle,c_ulong)->c_ulong;
    FPDFLink_GetAnnot(Handle,Handle)->Handle;
    FPDFAnnot_GetFlags(Handle)->i32;
    FPDFPage_CloseAnnot(Handle);
    FPDFLink_CountQuadPoints(Handle)->i32;
    FPDFLink_GetQuadPoints(Handle,i32,*mut [f32;8])->i32;
    FPDFLink_GetAnnotRect(Handle,*mut RectF)->i32;
    FPDFPage_GetAnnot(Handle,i32)->Handle;
    FPDFPage_GetAnnotCount(Handle)->i32;
    FPDFAnnot_GetStringValue(Handle,*const c_char,*mut u16,c_ulong)->c_ulong;
    FPDFAnnot_GetAP(Handle,i32,*mut u16,c_ulong)->c_ulong;
    FPDFAnnot_GetSubtype(Handle)->i32;
    FPDFAnnot_GetRect(Handle,*mut RectF)->i32;
    FPDFAnnot_GetFormFieldType(Handle,Handle)->i32;
    FPDF_InitLibraryWithConfig(*const Config);
    FPDF_DestroyLibrary();
    FPDF_LoadMemDocument64(*const c_void,usize,*const c_char)->Handle;
    FPDF_CloseDocument(Handle);
    FPDF_GetLastError()->c_ulong;
    FPDF_CreateNewDocument()->Handle;
    FPDF_ImportPagesByIndex(Handle,Handle,*const i32,c_ulong,i32)->i32;
    FPDF_SaveAsCopy(Handle,Handle,c_ulong)->i32;
    FPDF_GetPageCount(Handle)->i32;
    FPDF_GetPageSizeByIndexF(Handle,i32,*mut [f32;2])->i32;
    FPDF_GetSecurityHandlerRevision(Handle)->i32;
    FPDFText_GetTextObject(Handle,i32)->Handle;
    FPDFText_GetFillColor(Handle,i32,*mut u32,*mut u32,*mut u32,*mut u32)->i32;
    FPDFText_GetStrokeColor(Handle,i32,*mut u32,*mut u32,*mut u32,*mut u32)->i32;
    FPDFPageObj_GetFillColor(Handle,*mut u32,*mut u32,*mut u32,*mut u32)->i32;
    FPDFPageObj_GetStrokeColor(Handle,*mut u32,*mut u32,*mut u32,*mut u32)->i32;
    FPDF_GetMetaText(Handle,*const c_char,Handle,c_ulong)->c_ulong;
    FPDF_LoadPage(Handle,i32)->Handle;
    FPDF_ClosePage(Handle);
    FPDF_GetPageWidthF(Handle)->f32;
    FPDF_GetPageHeightF(Handle)->f32;
    FPDF_GetPageBoundingBox(Handle,*mut RectF)->i32;
    FPDFPage_GetRotation(Handle)->i32;
    FPDFText_LoadPage(Handle)->Handle;
    FPDFText_ClosePage(Handle);
    FPDFText_CountChars(Handle)->i32;
    FPDFText_IsHyphen(Handle,i32)->i32;
    FPDFBitmap_CreateEx(i32,i32,i32,Handle,i32)->Handle;
    FPDFBitmap_Destroy(Handle);
    FPDF_RenderPageBitmapWithMatrix(Handle,Handle,*const [f32;6],*const [f32;4],i32);
    FPDF_RenderPageBitmap(Handle,Handle,i32,i32,i32,i32,i32,i32);
    FPDFText_GetBoundedText(Handle,f64,f64,f64,f64,*mut u16,i32)->i32;
    FPDFTextObj_SetTextRenderMode(Handle,i32)->i32;
    FPDFTextObj_GetTextRenderMode(Handle)->i32;
    FPDFPageObj_GetType(Handle)->i32;
    FPDFPage_CountObjects(Handle)->i32;
    FPDFPage_GetObject(Handle,i32)->Handle;
    FPDFFormObj_CountObjects(Handle)->i32;
    FPDFFormObj_GetObject(Handle,c_ulong)->Handle;
    FPDFPageObj_GetMatrix(Handle,*mut [f32;6])->i32;
    FPDFPageObj_GetMarkedContentID(Handle)->i32;
    FPDFPageObj_GetIsActive(Handle,*mut i32)->i32;
    FPDFPageObj_SetIsActive(Handle,i32)->i32;
    FPDFPageObj_HasTransparency(Handle)->i32;
    FPDFImageObj_GetImageMetadata(Handle,Handle,*mut crate::document::ImageMetadata)->i32;
    FPDFImageObj_GetImageDataRaw(Handle,Handle,c_ulong)->c_ulong;
    FPDFImageObj_GetImagePixelSize(Handle,*mut u32,*mut u32)->i32;
    FPDFImageObj_GetBitmap(Handle)->Handle;
    FPDFImageObj_GetRenderedBitmap(Handle,Handle,Handle)->Handle;
    FPDFBitmap_GetBuffer(Handle)->Handle;
    FPDFBitmap_GetFormat(Handle)->i32;
    FPDFBitmap_GetStride(Handle)->i32;
    FPDFBitmap_GetWidth(Handle)->i32;
    FPDFBitmap_GetHeight(Handle)->i32;
    FPDFPath_CountSegments(Handle)->i32;
    FPDFPath_GetPathSegment(Handle,i32)->Handle;
    FPDFPathSegment_GetPoint(Handle,*mut f32,*mut f32)->i32;
    FPDFPathSegment_GetType(Handle)->i32;
    FPDFPathSegment_GetClose(Handle)->i32;
    FPDFPath_GetDrawMode(Handle,*mut i32,*mut i32)->i32;
    FPDFPageObj_GetStrokeWidth(Handle,*mut f32)->i32;
    FPDFPageObj_GetClipPath(Handle)->Handle;
    FPDFClipPath_CountPaths(Handle)->i32;
    FPDFClipPath_CountPathSegments(Handle,i32)->i32;
    FPDFClipPath_GetPathSegment(Handle,i32,i32)->Handle;
    FPDFPageObj_GetBounds(Handle,*mut f32,*mut f32,*mut f32,*mut f32)->i32;
}
pub(crate) struct Runtime {
    pub(crate) api: Api,
    pub(crate) chars: Vec<usize>,
    pub(crate) objects: Vec<usize>,
    pub(crate) marks: Vec<usize>,
    pub(crate) font: Arc<FontProvider>,
    pid: u32,
    _library: Library,
}

static LOCK: ReentrantMutex<()> = ReentrantMutex::new(());
static RUNTIME: OnceLock<std::result::Result<Runtime, String>> = OnceLock::new();

/// 在跨 FFI 前拒绝 fork 继承的句柄，防止等待已消失的线程持有的锁。
fn check_pid() -> Result<()> {
    if let Some(Ok(runtime)) = RUNTIME.get()
        && runtime.pid != std::process::id()
    {
        return Err(PdfError::Runtime(
            "Inherited PDFium font runtime".to_owned(),
        ));
    }
    Ok(())
}

/// 原生操作的全局可重入互斥锁。
pub fn pdfium_guard() -> Result<ReentrantMutexGuard<'static, ()>> {
    check_pid()?;
    Ok(LOCK.lock())
}

/// 校验固定库或字体的身份。
fn checked_file(path: &Path, hash: &str) -> Result<Vec<u8>> {
    let data =
        std::fs::read(path).map_err(|e| PdfError::Runtime(format!("{}: {e}", path.display())))?;
    if hex::encode(Sha256::digest(&data)) != hash {
        return Err(PdfError::Runtime(format!(
            "{} SHA256 mismatch",
            path.display()
        )));
    }
    Ok(data)
}

/// 读取独立 TrueType 字体的目录，表数据保持为相对偏移。
fn table_offsets(data: &[u8]) -> Result<HashMap<u32, (usize, usize)>> {
    if data.len() < 12 || data[..4] != [0, 1, 0, 0] {
        return Err(PdfError::Font("invalid SFNT header".into()));
    }
    let count = u16::from_be_bytes([data[4], data[5]]) as usize;
    let entries = data
        .get(12..12 + count * 16)
        .ok_or_else(|| PdfError::Font("invalid table directory".into()))?;
    Ok(entries
        .as_chunks::<16>()
        .0
        .iter()
        .map(|entry| {
            let val = |i: usize| u32::from_be_bytes(entry[i..i + 4].try_into().unwrap());
            (val(0), (val(8) as usize, val(12) as usize))
        })
        .collect())
}

/// 取得旧内核所需的有序函数地址，仅限当前动态库存活期间使用。
pub(crate) fn addresses(library: &Library, symbols: &[&str]) -> Result<Vec<usize>> {
    symbols
        .iter()
        .map(|s| {
            // SAFETY: 这里不调用函数，只储存同库地址，使用处按固定的签名解释。
            let symbol = unsafe { library.get::<*const c_void>(s.as_bytes()) }
                .map_err(|e| PdfError::Runtime(e.to_string()))?;
            Ok(*symbol as usize)
        })
        .collect()
}

/// 完成资源校验后一次性加载原生入口；字体提供器始终由进程级运行时保活。
fn load_runtime() -> Result<Runtime> {
    let root =
        docvortex_core::runtime::runtime_dir().map_err(|e| PdfError::Runtime(e.to_string()))?;
    let path = root.join("lib/libpdfium.dylib");
    checked_file(&path, LIB_SHA)?;
    let fonts = root.join("resources/fonts");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(fonts.join("manifest.json")).map_err(|e| PdfError::Font(e.to_string()))?,
    )
    .map_err(|e| PdfError::Font(e.to_string()))?;
    if manifest["sha256"] != FONT_SHA
        || manifest["policy"] != FONT_POLICY
        || manifest["file"] != "DroidSansFallbackFull.ttf"
    {
        return Err(PdfError::Font(
            "font manifest does not match this runtime".into(),
        ));
    }
    let data = checked_file(&fonts.join("DroidSansFallbackFull.ttf"), FONT_SHA)
        .map_err(|e| PdfError::Font(e.to_string()))?;
    let tables = table_offsets(&data)?;
    let aliases = serde_json::from_str(include_str!("font_aliases.json"))
        .map_err(|e| PdfError::Font(e.to_string()))?;
    let suffixes = [
        "bolditalic",
        "boldoblique",
        "semibold",
        "demibold",
        "regular",
        "medium",
        "normal",
        "italic",
        "oblique",
        "light",
        "bold",
    ]
    .map(String::from)
    .to_vec();
    // SAFETY: 加载固定架构的已校验库，强引用与入口及回调同寿命。
    let library = unsafe { Library::new(path) }.map_err(|e| PdfError::Runtime(e.to_string()))?;
    let api = unsafe { Api::load(&library) }?;
    let functions = addresses(
        &library,
        &[
            "FPDF_GetDefaultSystemFontInfo",
            "FPDF_FreeDefaultSystemFontInfo",
            "FPDF_SetSystemFontInfo",
        ],
    )?;
    let chars = addresses(
        &library,
        &[
            "FPDFText_GetUnicode",
            "FPDFText_GetCharAngle",
            "FPDFText_GetLooseCharBox",
            "FPDFText_GetCharBox",
            "FPDFText_GetFontInfo",
            "FPDFText_GetFontSize",
            "FPDFText_GetFontWeight",
            "FPDFText_GetTextObject",
            "FPDFTextObj_GetTextRenderMode",
            "FPDFText_GetCharOrigin",
            "FPDFText_IsGenerated",
            "FPDFTextObj_GetFont",
            "FPDFFont_GetIsEmbedded",
            "FPDFFont_GetFontData",
            "FPDFText_HasUnicodeMapError",
        ],
    )?;
    let marks = addresses(
        &library,
        &[
            "FPDFPageObj_GetMarkedContentID",
            "FPDFPageObj_CountMarks",
            "FPDFPageObj_GetMark",
            "FPDFPageObjMark_GetName",
            "FPDFPageObjMark_GetParamBlobValue",
            "FPDFPageObjMark_GetParamIntValue",
        ],
    )?;
    let objects = addresses(
        &library,
        &[
            "FPDFPage_CountObjects",
            "FPDFPage_GetObject",
            "FPDFFormObj_CountObjects",
            "FPDFFormObj_GetObject",
            "FPDFPageObj_GetMatrix",
            "FPDFPageObj_GetType",
            "FPDFPageObj_GetClipPath",
            "FPDFClipPath_CountPaths",
            "FPDFClipPath_CountPathSegments",
            "FPDFClipPath_GetPathSegment",
            "FPDFPathSegment_GetPoint",
        ],
    )?;
    let config = Config {
        version: 2,
        font_paths: std::ptr::null(),
        isolate: std::ptr::null_mut(),
        slot: 0,
        platform: std::ptr::null_mut(),
        renderer: 0,
        font_library: 0,
    };
    // SAFETY: 当前进程仅在持锁的首次调用中初始化一次；失败时按反序释放库和默认字体。
    unsafe {
        (api.FPDF_InitLibraryWithConfig)(&config);
        let provider = FontProvider::new(
            functions.try_into().unwrap(),
            data,
            tables,
            format!("DocVortex-{FONT_POLICY}-{FONT_SHA}").into_bytes(),
            aliases,
            suffixes,
        )
        .and_then(|p| p.install().map(|_| p));
        match provider {
            Ok(font) => Ok(Runtime {
                api,
                chars,
                objects,
                marks,
                font,
                pid: std::process::id(),
                _library: library,
            }),
            Err(e) => {
                (api.FPDF_DestroyLibrary)();
                Err(PdfError::Font(e))
            }
        }
    }
}

/// 获取当前进程唯一运行时，原生初始化错误保持可见，禁止静默重置。
pub(crate) fn runtime() -> Result<&'static Runtime> {
    let _guard = pdfium_guard()?;
    let rt = RUNTIME
        .get_or_init(|| load_runtime().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|s| PdfError::Runtime(s.clone()))?;
    rt.font.check().map_err(PdfError::Font)?;
    Ok(rt)
}

#[derive(Debug, Clone, Copy)]
pub struct PdfiumRuntimeInfo {
    pub pdfium_version: &'static str,
    pub font_policy: &'static str,
    pub font_name: &'static str,
    pub font_sha256: &'static str,
    pub bundled_requests: usize,
    pub full_font_copies: usize,
}

/// 在首次页面操作前安装字体提供器，并返回运行库身份与映射统计。
pub fn initialize_pdfium_runtime() -> Result<PdfiumRuntimeInfo> {
    let rt = runtime()?;
    let (_, bundled_requests, full_font_copies) = rt.font.stats();
    Ok(PdfiumRuntimeInfo {
        pdfium_version: PDFIUM_VERSION,
        font_policy: FONT_POLICY,
        font_name: "Droid Sans Fallback Full",
        font_sha256: FONT_SHA,
        bundled_requests,
        full_font_copies,
    })
}
