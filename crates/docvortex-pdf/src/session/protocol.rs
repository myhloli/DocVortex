//! 子进程只从父进程的匿名管道接收源字节。控制帧携带版本、请求号和长度，连续 RGB 直接写入目标内存。
use super::*;
use crate::images::{PageImageData, pdf_page_to_image};
use crate::visuals::{CropFailure, render_crop};
use docvortex_image::ImageArray;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
const VERSION: u32 = 2;
const FRAME_LIMIT: usize = 128 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    Open(usize),
    Close,
    Page {
        index: usize,
        options: RasterOptions,
        kind: ImageType,
        crops: Option<Vec<CropSpec>>,
    },
}
#[derive(Serialize, Deserialize)]
pub(super) enum Reply {
    Opened(usize),
    Released,
    Pixels {
        scale: f64,
        width: usize,
        height: usize,
    },
    Base64 {
        scale: f64,
        length: usize,
    },
    Crops(Vec<CropResult>),
    CropFailed(usize, CropFailure),
    Failed(String),
}
pub(super) enum Output {
    Image(RenderedPage),
    Crops(Vec<CropResult>),
}
/// 消息头和负载分开，杜绝用 JSON 展开整页像素。
pub(super) fn write_frame<T: Serialize>(
    out: &mut impl Write,
    id: u64,
    value: &T,
) -> io::Result<()> {
    let data = serde_json::to_vec(&(VERSION, id, value))?;
    if data.len() > FRAME_LIMIT {
        return Err(io::Error::other("PDF render protocol frame too large"));
    }
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(&data)
}
/// 按声明长度读取完整帧，断管或未知消息及时退出。
pub(super) fn read_frame<T: serde::de::DeserializeOwned>(
    stream: &mut impl Read,
) -> io::Result<(u64, T)> {
    let mut n = [0; 4];
    stream.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n) as usize;
    if n > FRAME_LIMIT {
        return Err(io::Error::other("PDF render protocol frame too large"));
    }
    let data = read_payload(stream, n)?;
    let (version, id, value): (u32, u64, T) = serde_json::from_slice(&data)?;
    if version != VERSION {
        return Err(io::Error::other("PDF render protocol version mismatch"));
    }
    Ok((id, value))
}
/// 检查字节长度，内存不足时返回失败，不重试截断的输入。
pub(super) fn read_payload(stream: &mut impl Read, n: usize) -> io::Result<Vec<u8>> {
    if n > i32::MAX as usize {
        return Err(io::Error::other("PDF render payload too large"));
    }
    let mut data = Vec::new();
    data.try_reserve_exact(n).map_err(io::Error::other)?;
    data.resize(n, 0);
    stream.read_exact(&mut data)?;
    Ok(data)
}
impl Reply {
    /// 只接受与任务一致的通道和有效形状，构造与子进程无关的自有像素。
    pub(super) fn output(
        self,
        stream: &mut impl Read,
        kind: ImageType,
        crop: bool,
    ) -> Result<Output> {
        let image = match self {
            Self::Crops(v) if crop => return Ok(Output::Crops(v)),
            Self::Pixels {
                scale,
                width,
                height,
            } if !crop && kind == ImageType::Pixels => {
                let n = width
                    .checked_mul(height)
                    .and_then(|n| n.checked_mul(3))
                    .ok_or_else(|| invalid("invalid bitmap bounds"))?;
                let img = ImageArray::new(width, height, 3, read_payload(stream, n)?)?;
                RenderedPage {
                    scale,
                    data: PageImageData::Pixels(img),
                }
            }
            Self::Base64 { scale, length } if !crop && kind == ImageType::Base64 => {
                let data = String::from_utf8(read_payload(stream, length)?)
                    .map_err(|_| invalid("invalid image data URI"))?;
                RenderedPage {
                    scale,
                    data: PageImageData::Base64(data),
                }
            }
            _ => return Err(worker_error("PDF render task result mismatch")),
        };
        Ok(Output::Image(image))
    }
}
/// 在同一子进程逐页复用文档，关闭确认一定在原生对象实际析构之后发出。
fn dispatch(
    doc: &mut Option<PdfDocument>,
    req: Request,
    input: &mut impl Read,
) -> Result<(Reply, Vec<u8>)> {
    let reply = match req {
        Request::Open(n) => {
            let data = read_payload(input, n)?;
            if doc.is_some() {
                return Err(invalid("Document already open"));
            }
            let opened = PdfDocument::open_internal(data.into(), PdfOptions::default(), false)
                .map_err(read_error)?;
            let count = opened.page_count();
            *doc = Some(opened);
            Reply::Opened(count)
        }
        Request::Close => {
            drop(doc.take());
            Reply::Released
        }
        Request::Page {
            index,
            options,
            kind,
            crops,
        } => {
            let page = doc
                .as_ref()
                .ok_or_else(|| invalid("Document is not open"))?
                .page(index)
                .map_err(read_error)?;
            if let Some(specs) = crops {
                let page_image = raster::page_to_image(&page, options)?;
                let mut values = Vec::with_capacity(specs.len());
                for (position, spec) in specs.iter().enumerate() {
                    match render_crop(&page_image.image, spec) {
                        Ok(value) => values.push(value),
                        Err(error) => return Ok((Reply::CropFailed(position, error), vec![])),
                    }
                }
                Reply::Crops(values)
            } else {
                let RenderedPage { scale, data } = pdf_page_to_image(&page, options, kind)?;
                return Ok(match data {
                    PageImageData::Pixels(image) => {
                        let [width, height] = image.size();
                        (
                            Reply::Pixels {
                                scale,
                                width,
                                height,
                            },
                            image.into_pixels(),
                        )
                    }
                    PageImageData::Base64(text) => (
                        Reply::Base64 {
                            scale,
                            length: text.len(),
                        },
                        text.into_bytes(),
                    ),
                });
            }
        }
    };
    Ok((reply, Vec::new()))
}
/// 父进程结束后通过 EOF 退出，不在后台持有文件或额外的共享内存对象。
#[doc(hidden)]
pub fn serve_worker() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut doc = None;
    loop {
        let (id, request) = match read_frame(&mut input) {
            Ok(req) => req,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
        let (reply, data) = dispatch(&mut doc, request, &mut input)
            .unwrap_or_else(|e| (Reply::Failed(e.to_string()), vec![]));
        write_frame(&mut output, id, &reply)?;
        output.write_all(&data)?;
        output.flush()?;
    }
}
