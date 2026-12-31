//! PICF 内嵌图与 OfficeArt 浮动图。WMF 和 EMF 的解码统一交给外部库。
use super::*;
/// 跳过定长 PICF 头，从首个受支持的 BLIP 或旧图像签名恢复内容。
pub(super) fn inline(
    data: &[u8],
    at: usize,
    b: &mut Budget,
    images: &mut Images,
) -> Result<Option<Picture>> {
    let (Some(n), Some(h)) = (data.le32(at), data.le16(at + 4)) else {
        return Ok(None);
    };
    let Some(d) = data
        .window(at, n as usize)
        .and_then(|s| s.get(h as usize..))
    else {
        return Ok(None);
    };
    let mut tree = officeart::Records::tree(d);
    while let Some(rec) = tree.next(b)? {
        if let Some(img) = if rec.kind == 0xf007 {
            officeart::bse(rec.data, None, b)?
        } else {
            officeart::blip(rec)
        } {
            return Ok(Some(if img.limit_reason.is_some() {
                images.admit(img, format_args!("DOC Data offset {at}"), d)
            } else {
                images.admit(img, format_args!("DOC image"), d)
            }));
        }
    }
    for (sig, ext) in [
        (b"\xd7\xcd\xc6\x9a".as_slice(), "wmf"),
        (b"\x89PNG\r\n\x1a\n", "png"),
        (b"\xff\xd8\xff", "jpg"),
        (b"GIF8", "gif"),
        (b"BM", "bmp"),
        (b"II*\0", "tiff"),
        (b"MM\0*", "tiff"),
    ] {
        if let Some(i) = d.windows(sig.len()).position(|s| s == sig) {
            return Ok(Some(images.admit(
                Picture::new(&d[i..], ext),
                format_args!("DOC image"),
                d,
            )));
        }
    }
    Ok(None)
}
impl Reader<'_> {
    /// 限额、图像去重和公式候选缓存属于同一份文档。
    pub fn picture(&mut self, location: Option<usize>) -> Result<Option<Picture>> {
        let Some(at) = location else { return Ok(None) };
        inline(self.data, at, &mut self.b, &mut self.images)
    }
    /// 浮动图先找完全匹配的锚，组合形状再回退到最近的先行形状。
    pub fn floating(
        &mut self,
        fib: &Fib,
        table: &[u8],
        word: &[u8],
    ) -> Result<Vec<(usize, Picture)>> {
        let (cps, items) = plc(fib.part(table, 40), 26, &mut self.b)?;
        if items.is_empty() {
            return Ok(vec![]);
        }
        let mut anchors = BTreeMap::new();
        for (cp, rec) in cps.into_iter().zip(items) {
            anchors
                .entry(rec.le32(0).unwrap())
                .and_modify(|v: &mut (usize, usize)| v.1 = v.1.max(cp))
                .or_insert((cp, cp));
        }
        let d = fib.part(table, 50);
        let assets = officeart::bstore(d, Some(word), &mut self.images, &mut self.b)?;
        let mut shapes = BTreeMap::new();
        let mut pos =
            officeart::record_at(d, 0, &mut self.b, false)?.map_or(d.len(), |r| 8 + r.data.len());
        while pos < d.len() {
            pos += 1;
            let Some(r) = officeart::record_at(d, pos, &mut self.b, false)? else {
                break;
            };
            for s in officeart::shapes(r.data, &mut self.b)? {
                if let Some(id) = s.id {
                    shapes.entry(id).or_insert(s);
                }
            }
            pos += 8 + r.data.len();
        }
        Ok(shapes
            .into_iter()
            .filter_map(|(id, s)| {
                if s.hidden {
                    return None;
                }
                let picture = assets.get(&s.pib?)?;
                let (&key, &(first, last)) = anchors.range(..=id).next_back()?;
                Some((if key == id { first } else { last }, picture.clone()))
            })
            .collect())
    }
}
