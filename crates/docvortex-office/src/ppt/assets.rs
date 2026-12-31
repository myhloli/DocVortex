//! 从 Pictures、OfficeArt 和 ExOleObjStg 恢复原生公式、图表与预览素材。
use super::*;
use crate::officeart::{self, Images, Picture};
use crate::ole::{MAX_ENTRY_BYTES, MAX_PICTURES};
use docvortex_formats::limit;

#[derive(Default)]
pub struct Assets {
    pub pictures: HashMap<u32, Picture>,
    pub equations: HashMap<u32, String>,
    pub charts: HashMap<u32, String>,
}
/// 单个嵌入对象的压缩输入、未压缩结果与 OLE 目录必须同时有效。
fn storage(r: Record<'_>) -> Result<Option<Vec<u8>>> {
    if r.kind != 4113 {
        return Ok(None);
    }
    let large = || {
        over(format!(
            "OLE object exceeds max_entry_bytes={MAX_ENTRY_BYTES}"
        ))
    };
    let bytes = match r.instance {
        0 if r.data.len() > MAX_ENTRY_BYTES => return Err(large()),
        0 => r.data.to_owned(),
        1 => {
            let Some(size) = r.data.le32(0).filter(|v| *v > 0) else {
                return Ok(None);
            };
            if size as usize > MAX_ENTRY_BYTES {
                return Err(large());
            }
            let Some(v) = officeart::inflate_checked(
                &r.data[4..],
                true,
                MAX_ENTRY_BYTES,
                Some(size as usize),
            )
            .map_err(|_| large())?
            else {
                return Ok(None);
            };
            v
        }
        _ => return Ok(None),
    };
    Ok(Ole::open(&bytes).is_ok().then_some(bytes))
}
/// 优先按图片流偏移取出原始 BLIP，缺失时再查 BSE 内嵌记录。
fn picture(body: &[u8], pictures: &[u8], b: &mut Budget) -> Result<Option<Picture>> {
    if let Some(ptr) = body.le32(28)
        && let Some(r) = record_at(pictures, ptr as usize, b, false)?
    {
        let decoded = if r.kind == 0xf007 {
            officeart::bse(r.data, None, b)?
        } else {
            officeart::blip(r)
        };
        if decoded.is_some() {
            return Ok(decoded);
        }
    }
    officeart::bse(body, None, b)
}
impl Assets {
    /// 收集静态图片和内部图表、公式的 OLE 引用，外部对象不读取。
    pub fn load(layout: &Persist<'_>, pictures: &[u8], b: &mut Budget) -> Result<Self> {
        let mut assets = Self::default();
        let mut images = Images::new("ppt.parser.MAX_ASSET_TOTAL_BYTES");
        let mut refs = IndexMap::new();
        let mut items = Records::ppt(layout.document);
        let mut idx = 0;
        while let Some(r) = items.next(b)? {
            let d = r.data;
            if r.kind == 0xf007 {
                idx += 1;
                if idx <= MAX_PICTURES
                    && let Some(image) = picture(d, pictures, b)?
                {
                    assets
                        .pictures
                        .insert(idx as u32, images.admit_bse(image, r, idx, true));
                }
            } else if r.kind == 4035
                && d.len() >= 24
                && d.le32(4) == Some(0)
                && let Some(kind @ (4 | 6 | 14)) = d.le32(12)
                && let Some(id) = d.le32(8).filter(|v| *v > 0)
                && let Some(ptr) = d.le32(16).filter(|v| *v > 0)
            {
                refs.entry(id).or_insert((kind, ptr));
            }
        }
        if idx > MAX_PICTURES {
            log::warn!("PPT_PICTURE_LIMIT: ignored BSE records after {MAX_PICTURES}");
        }
        let max = limit("ppt.parser.MAX_ASSET_TOTAL_BYTES", MAX_ENTRY_BYTES);
        let mut total = 0;
        let mut objects = vec![];
        for (id, (kind, ptr)) in refs {
            let Some(r) = layout.get(ptr, b)? else {
                continue;
            };
            if let Some(bytes) = storage(r)? {
                total += bytes.len();
                if total > max {
                    return Err(over(format!(
                        "embedded assets exceed max_asset_total_bytes={max}"
                    )));
                }
                objects.push((id, kind, bytes));
            }
        }
        for (id, kind, data) in &objects {
            if *kind == 6
                && let Some(eq) = equation::decode_equation_object(data)?
            {
                assets.equations.insert(*id, eq);
            }
        }
        for (id, kind, data) in objects {
            if kind != 6
                && let Some(html) = xls::storage_chart(&data)?
            {
                assets.charts.insert(id, html);
            }
        }
        Ok(assets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    /// 无尾部校验和的 Office 同步刷新流，仍需严格检查 CFB、声明长度和额外字节。
    #[test]
    fn sync_flush() {
        let mut file = cfb::CompoundFile::create(Cursor::new(vec![])).unwrap();
        file.create_stream("Workbook")
            .unwrap()
            .write_all(b"content")
            .unwrap();
        file.flush().unwrap();
        let bytes = file.into_inner().into_inner();
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&bytes).unwrap();
        encoder.flush().unwrap();
        let mut payload = (bytes.len() as u32).to_le_bytes().to_vec();
        payload.extend(encoder.get_ref());
        let read = |data: &[u8]| {
            storage(Record {
                kind: 4113,
                instance: 1,
                data,
                ..Default::default()
            })
            .unwrap()
        };
        assert_eq!(read(&payload).unwrap(), bytes);
        payload[0] ^= 1;
        assert!(read(&payload).is_none());
        let mut complete = (bytes.len() as u32).to_le_bytes().to_vec();
        complete.extend(encoder.finish().unwrap());
        assert_eq!(read(&complete).unwrap(), bytes);
        complete.push(0);
        assert!(read(&complete).is_none());
    }
}
