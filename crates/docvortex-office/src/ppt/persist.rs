//! 从最近的 UserEdit 和历史目录恢复活动保存版本；目录损坏时按顶层记录恢复。
use super::*;

pub(super) struct Persist<'a> {
    pub data: &'a [u8],
    pub document: Record<'a>,
    pub recovered: bool,
    pub offsets: HashMap<u32, usize>,
    pub entries: [Vec<(u32, u32)>; 3],
    pub external: HashMap<u32, Vec<Record<'a>>>,
    pub size: [f64; 2],
}
/// 读取从最新目录往前合并的连续编号段，旧版记录不覆盖新值。
fn merge(map: &mut HashMap<u32, usize>, d: &[u8]) -> Result<()> {
    let mut pos = 0;
    while pos < d.len() {
        let h = d
            .le32(pos)
            .ok_or_else(|| malformed("PowerPoint persist directory is truncated"))?;
        pos += 4;
        let n = (h >> 20) as usize;
        let first = h & 0xfffff;
        if n == 0 || pos + n * 4 > d.len() {
            return Err(malformed("PowerPoint persist directory entry is invalid"));
        }
        for i in 0..n {
            map.entry(first + i as u32)
                .or_insert(d.le32(pos).unwrap() as usize);
            pos += 4
        }
    }
    Ok(())
}
type Directory<'a> = (Record<'a>, HashMap<u32, usize>);
/// 遍历版本链，重复偏移按目录损坏恢复；超长链始终返回资源错误。
fn latest<'a>(data: &'a [u8], user: &[u8], b: &mut Budget) -> Result<Option<Directory<'a>>> {
    let mut at = user.le32(16).unwrap_or_default() as usize;
    let mut document = None;
    let mut seen = HashSet::new();
    let mut map = HashMap::new();
    for _ in 0..100 {
        if at == 0 {
            let Some(offset) = document.and_then(|id| map.get(&id)).copied() else {
                return Ok(None);
            };
            let Some(r) = record_at(data, offset, b, true)?.filter(|v| v.kind == 1000) else {
                return Ok(None);
            };
            return Ok(Some((r, map)));
        }
        if !seen.insert(at) {
            return Ok(None);
        }
        let Some(edit) = record_at(data, at, b, true)?.filter(|v| v.kind == 4085) else {
            return Ok(None);
        };
        document = document.or_else(|| edit.data.le32(16));
        let Some(ptr) = edit.data.le32(12) else {
            return Ok(None);
        };
        let Some(dir) = record_at(data, ptr as usize, b, true)?.filter(|r| r.kind == 6002) else {
            return Ok(None);
        };
        merge(&mut map, dir.data)?;
        at = edit.data.le32(8).unwrap_or_default() as usize;
    }
    Err(over("UserEdit chain exceeds max_user_edit_chain=100"))
}
impl<'a> Persist<'a> {
    /// 在任何恢复之前验证文件版本、加密标记、根记录边界与容器深度。
    pub fn load(data: &'a [u8], user: &[u8], b: &mut Budget) -> Result<Self> {
        if user.le16(2).is_some_and(|v| v != 4086) {
            return Err(malformed(
                "PowerPoint 95 or earlier Current User stream is unsupported",
            ));
        }
        if user.le32(12) == Some(4090610911) {
            return Err(encrypted("password-protected PPT is unsupported"));
        }
        let mut cursor = 0;
        while cursor < data.len() {
            let Some(root) = record_at(data, cursor, b, cursor == 0)? else {
                break;
            };
            let mut iter = Records::ppt(root);
            while iter.next(b)?.is_some() {}
            cursor = root.offset + 8 + root.data.len()
        }
        let (document, offsets, recovered) = match latest(data, user, b) {
            Ok(Some((record, map))) => (record, map, false),
            Err(e) if e.kind == ErrorKind::ResourceLimit => return Err(e),
            _ => {
                let mut roots = Records::new(data);
                let mut doc = None;
                while let Some(v) = roots.next(b)? {
                    if v.kind == 1000 && v.version == 15 {
                        doc = Some(v)
                    }
                }
                let doc =
                    doc.ok_or_else(|| malformed("PowerPoint DocumentContainer is missing"))?;
                let mut roots = Records::new(data);
                let mut map = HashMap::new();
                while let Some(v) = roots.next(b)? {
                    if v.kind == 6002 {
                        let _ = merge(&mut map, v.data);
                    }
                }
                (doc, map, true)
            }
        };
        let mut layout = Self {
            data,
            document,
            offsets,
            recovered,
            entries: Default::default(),
            external: HashMap::new(),
            size: [5760., 4320.],
        };
        let mut iter = Records::ppt(document);
        let mut has_size = false;
        let mut lists = [None; 3];
        while let Some(r) = iter.next(b)? {
            match r.kind {
                12052 => return Err(encrypted("encrypted PPT record stream is unsupported")),
                1001 if !has_size => {
                    if let Some(w @ 1..100000) = r.data.le32(0)
                        && let Some(h @ 1..100000) = r.data.le32(4)
                    {
                        layout.size = [w as f64, h as f64];
                        has_size = true
                    }
                }
                4080 if r.instance < 3 => {
                    lists[r.instance as usize].get_or_insert(r);
                }
                _ => (),
            }
        }
        for (i, list) in lists.into_iter().enumerate() {
            let Some(list) = list else { continue };
            let mut items = Records::new(list.data);
            let mut current = None;
            while let Some(v) = items.next(b)? {
                if v.kind == 1011 {
                    current = v.data.le32(0).filter(|n| *n != 0);
                    let id = v.data.le32(12).unwrap_or(0);
                    if let Some(reference) = current
                        && (i != 1 || id != 0)
                    {
                        layout.entries[i].push((reference, id))
                    }
                } else if i == 0
                    && let Some(id) = current
                {
                    layout.external.entry(id).or_default().push(v)
                }
            }
        }
        Ok(layout)
    }
    /// 解除持久对象编号到活动流中真实记录的映射。
    pub fn get(&self, id: u32, b: &mut Budget) -> Result<Option<Record<'a>>> {
        let Some(&offset) = self.offsets.get(&id) else {
            return Ok(None);
        };
        record_at(self.data, offset, b, false)
    }
}
