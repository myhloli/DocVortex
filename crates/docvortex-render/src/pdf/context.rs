//! 每次渲染独立维护锚点、公式、图像旋转和按首次发现顺序去重的诊断。
use super::{canvas::FRAME, math::FormulaCache};
use crate::{AssetResolver, planner::anchor_blocks};
use docvortex_schema::{
    Block, BlockType, Diagnostic, FileSuffix, LAYOUT_EXTENSION, MiddleJson, inline_text,
};
use indexmap::IndexSet;
use std::{
    collections::{HashMap, HashSet},
    fmt,
};

pub(super) struct Diagnostics(IndexSet<Diagnostic>);

impl Diagnostics {
    /// 为当前渲染建立独立且保持首次出现顺序的诊断集合。
    pub fn new() -> Self {
        Self(IndexSet::new())
    }

    /// 每次报告都写 DEBUG，只有结构化结果去掉完全相同的条目。
    pub fn insert(&mut self, item: Diagnostic) {
        log::debug!("{}: {}", item.code, item.message);
        self.0.insert(item);
    }

    /// 在交付结果时移出本次渲染收集到的诊断。
    pub fn into_vec(self) -> Vec<Diagnostic> {
        self.0.into_iter().collect()
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Location {
    pub page: usize,
    pub index: Option<usize>,
    pub kind: BlockType,
}
impl Location {
    /// 保留源块的页号、可空序号和协议类别，不使用重排后的输出页号。
    pub fn new(page: usize, b: &Block) -> Self {
        Self {
            page,
            index: b.index,
            kind: b.kind,
        }
    }
    /// 为诊断追加可在 MiddleJson 中直接查找的源位置。
    pub fn report(self, diagnostics: &mut Diagnostics, code: &str, msg: impl fmt::Display) {
        diagnostics.insert(Diagnostic::new(
            code,
            format!("{msg} ({self})"),
            Some(self.page),
        ));
    }
}
impl fmt::Display for Location {
    /// 与旧版位置文本兼容，缺少索引时输出 None。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "page_idx={}, block_index=", self.page)?;
        if let Some(i) = self.index {
            write!(f, "{i}")?
        } else {
            f.write_str("None")?
        }
        write!(f, ", block_type={}", self.kind)
    }
}
pub(super) struct Context<'a> {
    pub sources: crate::raster::Sources<'a>,
    pub original: bool,
    pub suffix: FileSuffix,
    pub available: [f64; 2],
    pub formulas: FormulaCache,
    pub diagnostics: Diagnostics,
    #[cfg(test)]
    pub table_probe: Option<fn(&mut super::Canvas) -> docvortex_schema::Result<()>>,
    anchors: HashSet<String>,
    attached: HashSet<String>,
    rotations: HashMap<(usize, usize), u16>,
}
impl<'a> Context<'a> {
    /// 在生成正文之前收集可达链接目标，允许前向引用且避免目录中的重复锚点。
    pub fn new(
        middle: &MiddleJson,
        resolver: Option<&'a AssetResolver<'a>>,
        original: bool,
    ) -> Self {
        let mut anchors = HashSet::new();
        let mut rotations = HashMap::new();
        if original {
            let mut pending: Vec<_> = middle.pages.iter().flat_map(|p| p.blocks.iter()).collect();
            while let Some(b) = pending.pop() {
                if b.kind == BlockType::Index {
                    continue;
                }
                if let Some(a) = b.anchor.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    && (b.kind.visual_parent().is_none()
                        || !inline_text(b.spans()).trim().is_empty())
                {
                    anchors.insert(a.to_owned());
                }
                pending.extend(b.children());
            }
            if let Some(pages) = middle
                .extensions
                .get(LAYOUT_EXTENSION)
                .and_then(|v| v["pages"].as_array())
            {
                for p in pages {
                    if let (Some(page), Some(values)) =
                        (p["page_idx"].as_u64(), p["image_rotations"].as_object())
                    {
                        for (k, v) in values {
                            if let (Ok(index), Some(angle)) = (k.parse::<usize>(), v.as_u64())
                                && k == &index.to_string()
                            {
                                rotations.insert((page as usize, index), angle as u16);
                            }
                        }
                    }
                }
            }
        } else {
            anchors.extend(
                anchor_blocks(middle)
                    .filter_map(|b| b.anchor.as_deref())
                    .map(|s| s.trim().to_owned()),
            );
        }
        Self {
            sources: crate::raster::Sources {
                resolver,
                cache: None,
            },
            original,
            suffix: middle.metadata.file_suffix,
            available: FRAME,
            formulas: FormulaCache::default(),
            diagnostics: Diagnostics::new(),
            #[cfg(test)]
            table_probe: None,
            anchors,
            attached: HashSet::new(),
            rotations,
        }
    }
    /// 只在首个有正文的目标落点登记书签，重复目标产生一次诊断。
    pub fn attach(&mut self, anchor: Option<&str>) -> Option<String> {
        let key = anchor?.trim();
        if !self.anchors.contains(key) {
            return None;
        }
        if self.attached.insert(key.to_owned()) {
            Some(key.to_owned())
        } else {
            self.diagnostics.insert(Diagnostic::new(
                "pdf_duplicate_anchor",
                format!("Duplicate PDF anchor ignored: {key}"),
                None,
            ));
            None
        }
    }
    /// 外链保持原值，内链必须指向已登记目标。
    pub fn link(&self, url: &str) -> Option<String> {
        if let Some(anchor) = url.strip_prefix('#') {
            let key = anchor.trim();
            return self.anchors.contains(key).then(|| format!("#{key}"));
        }
        (!url.is_empty()).then(|| url.into())
    }
    /// 还原原版页面中已经转正的素材角度。
    pub fn angle(&self, location: Location) -> u16 {
        location
            .index
            .and_then(|idx| self.rotations.get(&(location.page, idx)))
            .copied()
            .unwrap_or_default()
    }
}
