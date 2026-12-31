//! 共用阅读计划。原文档只读，跨页归并分别保留正文片段和物理来源树。
use super::RenderMode;
use docvortex_common::content::{
    inline::join_inline_spans, table::merge_table_content_with_columns,
};
use docvortex_schema::{
    BBox, Block, BlockContent, BlockType::*, InlineSpan, JsonOptions,
    MERGE_TRANSPARENT_BLOCK_TYPES, MiddleJson, inline_text, parse_block,
};
use serde::Serialize;
use std::borrow::Cow;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceRef {
    pub page_idx: usize,
    pub block_index: usize,
    pub child_path: Vec<usize>,
    pub bbox: BBox,
}
impl SourceRef {
    /// 从原始页、顶层索引和子路径生成稳定 HTML 定位键。
    pub fn key(&self) -> String {
        let mut s = format!("p{}-b{}", self.page_idx, self.block_index);
        for i in &self.child_path {
            s.push_str(&format!("-c{i}"))
        }
        s
    }
}
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct SourceNode {
    pub refs: Vec<SourceRef>,
    pub children: Vec<SourceNode>,
}
impl SourceNode {
    /// 在任何合并前按原始层次记录来源，缺失几何信息的节点仍保留子树。
    pub fn capture(
        block: &Block,
        page_idx: usize,
        block_index: usize,
        path: &mut Vec<usize>,
    ) -> Self {
        let refs = block
            .bbox
            .map(|bbox| SourceRef {
                page_idx,
                block_index,
                child_path: path.clone(),
                bbox,
            })
            .into_iter()
            .collect();
        let children = block
            .children()
            .iter()
            .enumerate()
            .map(|(i, c)| {
                path.push(i);
                let node = Self::capture(c, page_idx, block_index, path);
                path.pop();
                node
            })
            .collect();
        Self { refs, children }
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct PlannedBlock<'a> {
    pub page_idx: usize,
    pub block: Cow<'a, Block>,
    pub text_contents: Vec<&'a [InlineSpan]>,
    pub removed: bool,
    pub sources: Option<SourceNode>,
}

impl<'a> PlannedBlock<'a> {
    /// 同一页内允许合并，完整分页模式不跨物理页移动内容。
    fn accepts(&self, current: &Self, mode: RenderMode) -> bool {
        current.block.continues_prev == Some(true)
            && !current.removed
            && (mode == RenderMode::Default || self.page_idx == current.page_idx)
    }
    /// 保留原文段落边界，渲染格式可在拼接文字时使用统一行边界规则。
    pub fn joined(&self) -> Vec<InlineSpan> {
        join_inline_spans(&self.text_contents)
    }
    /// 将同一逻辑文本的来源附加到前一个节点。
    fn append_text(&mut self, current: &Self) {
        let list = self.block.kind == List;
        if list {
            let tail = self
                .block
                .to_mut()
                .children_mut()
                .last_mut()
                .expect("list tail");
            tail.content = BlockContent::Inline(join_inline_spans(
                std::iter::once(tail.spans()).chain(current.text_contents.iter().copied()),
            ));
        } else {
            self.text_contents.extend_from_slice(&current.text_contents)
        }
        if let (Some(left), Some(right)) = (&mut self.sources, &current.sources) {
            if list && let Some(child) = left.children.last_mut() {
                child.refs.extend_from_slice(&right.refs)
            }
            left.refs.extend_from_slice(&right.refs);
        }
    }
    /// 列表合并后同步追加直属子项的来源。
    fn append_list(&mut self, current: &Self) {
        if let BlockContent::Children(items) = &mut self.block.to_mut().content {
            items.extend_from_slice(current.block.children())
        }
        if let (Some(left), Some(right)) = (&mut self.sources, &current.sources) {
            left.refs.extend_from_slice(&right.refs);
            left.children.extend_from_slice(&right.children)
        }
    }
    /// 成功合并后追加表体物理区域，仅保留末页脚注及其原始路径。
    fn replace_table(&mut self, current: &Self, block: Block) {
        if let (Some(left), Some(right)) = (&mut self.sources, &current.sources) {
            left.refs.extend_from_slice(&right.refs);
            let additions = current
                .block
                .children()
                .iter()
                .zip(&right.children)
                .collect::<Vec<_>>();
            let body = additions
                .iter()
                .find(|(c, _)| c.kind == TableBody)
                .map(|(_, s)| *s);
            let old = std::mem::take(&mut left.children);
            for (b, mut src) in self.block.children().iter().zip(old) {
                if b.kind == TableFootnote {
                    continue;
                }
                if b.kind == TableBody
                    && let Some(added) = body
                {
                    src.refs.extend_from_slice(&added.refs)
                }
                left.children.push(src)
            }
            left.children.extend(
                additions
                    .into_iter()
                    .filter(|(c, _)| c.kind == TableFootnote)
                    .map(|(_, s)| s.clone()),
            )
        }
        self.block = Cow::Owned(block)
    }
}
/// 按原序遍历，普通正文和参考文献分开维护可续接目标。
fn merge_text(blocks: &mut [PlannedBlock<'_>], mode: RenderMode) {
    let mut normal: Option<usize> = None;
    let mut reference: Option<usize> = None;
    for i in 0..blocks.len() {
        let (left, right) = blocks.split_at_mut(i);
        let current = &mut right[0];
        let k = current.block.kind;
        let previous = match k {
            Text => normal,
            RefText => reference,
            _ => None,
        };
        let anchored = k == Text
            && current
                .block
                .anchor
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        if !anchored
            && let Some(p) = previous
            && left[p].accepts(current, mode)
        {
            left[p].append_text(current);
            current.removed = true
        }
        if k == Text && !current.removed {
            normal = Some(i)
        } else if k == List {
            normal = (current.block.sub_type.as_deref() == Some("text")
                && current
                    .block
                    .children()
                    .last()
                    .is_some_and(|b| b.kind == Text))
            .then_some(i)
        }
        if k == RefText {
            if !current.removed {
                reference = Some(i)
            }
        } else if !MERGE_TRANSPARENT_BLOCK_TYPES.contains(&k) {
            reference = None
        }
    }
}
/// 跨页参考列表可以越过页眉等辅助块，普通列表要求相邻。
fn merge_lists(blocks: &mut [PlannedBlock<'_>], mode: RenderMode) {
    let mut prior: Option<usize> = None;
    let mut reference: Option<usize> = None;
    for i in 0..blocks.len() {
        let (left, right) = blocks.split_at_mut(i);
        let current = &mut right[0];
        let k = current.block.kind;
        if k != List {
            prior = None;
            if !MERGE_TRANSPARENT_BLOCK_TYPES.contains(&k) {
                reference = None
            }
            continue;
        }
        let previous = if current.block.sub_type.as_deref() == Some("ref_text") {
            reference
        } else {
            prior
        };
        if let Some(p) = previous
            && left[p].block.sub_type == current.block.sub_type
            && left[p].accepts(current, mode)
        {
            left[p].append_list(current);
            current.removed = true
        }
        if !current.removed {
            prior = Some(i);
            reference = Some(i)
        }
    }
}
/// 续表跟踪实际物理前驱与累计结果，失败时从当前片段开启新一轮。
fn merge_tables(blocks: &mut [PlannedBlock<'_>]) {
    let mut previous_page: Option<usize> = None;
    let mut target: Option<usize> = None;
    let mut mapping = None;
    let opts = JsonOptions {
        exclude_none: true,
        ..JsonOptions::FULL
    };
    for i in 0..blocks.len() {
        let (left, right) = blocks.split_at_mut(i);
        let current = &mut right[0];
        if current.removed || current.block.kind != Table {
            continue;
        }
        if current.block.continues_prev == Some(true)
            && previous_page.and_then(|p| p.checked_add(1)) == Some(current.page_idx)
            && let Some(p) = target
            && let Some((raw, mapped)) = merge_table_content_with_columns(
                &left[p].block.to_dict(opts),
                &current.block.to_dict(opts),
                mapping.as_ref(),
                false,
            )
            && let Ok(merged) = parse_block(raw)
        {
            left[p].replace_table(current, merged);
            current.removed = true;
            mapping = Some(mapped)
        }
        if !current.removed {
            target = Some(i);
            mapping = None
        }
        previous_page = Some(current.page_idx)
    }
}
/// 不改写输入，保留空页和已被前驱吸收的块，供各格式按原来源定位。
pub fn build_render_plan(
    middle: &MiddleJson,
    mode: RenderMode,
    include_source_map: bool,
) -> Vec<Vec<PlannedBlock<'_>>> {
    let mut blocks = vec![];
    for page in &middle.pages {
        for b in &page.blocks {
            let sources = include_source_map.then(|| {
                SourceNode::capture(
                    b,
                    page.page_idx,
                    b.index.expect("validated block"),
                    &mut vec![],
                )
            });
            let text_contents = if matches!(b.kind, Text | RefText) {
                vec![b.spans()]
            } else {
                vec![]
            };
            blocks.push(PlannedBlock {
                page_idx: page.page_idx,
                block: Cow::Borrowed(b),
                text_contents,
                removed: false,
                sources,
            })
        }
    }
    merge_text(&mut blocks, mode);
    merge_lists(&mut blocks, mode);
    if mode == RenderMode::Default {
        merge_tables(&mut blocks)
    }
    let mut it = blocks.into_iter();
    middle
        .pages
        .iter()
        .map(|page| it.by_ref().take(page.blocks.len()).collect())
        .collect()
}
/// 仅把非空正文、标题、页脚注和视觉说明作为书签目标，目录叶子只是引用。
pub fn anchor_blocks(middle: &MiddleJson) -> impl Iterator<Item = &Block> {
    middle
        .pages
        .iter()
        .flat_map(|p| &p.blocks)
        .flat_map(|b| {
            if b.kind.is_visual() {
                b.children()
            } else {
                std::slice::from_ref(b)
            }
        })
        .filter(|b| {
            b.kind.has_anchor()
                && b.anchor.as_ref().is_some_and(|s| !s.trim().is_empty())
                && !inline_text(b.spans()).trim().is_empty()
        })
}
use docvortex_common::unicode::is_space;
/// 显式标题优先，否则选用首个有内容的文档标题。
pub(crate) fn document_title(middle: &MiddleJson, explicit: Option<&str>) -> String {
    if let Some(s) = explicit
        .map(|s| s.trim_matches(is_space))
        .filter(|s| !s.is_empty())
    {
        return s.into();
    }
    for block in middle
        .pages
        .iter()
        .flat_map(|p| &p.blocks)
        .filter(|b| b.kind == DocTitle)
    {
        let text = inline_text(block.spans());
        let text = text.trim_matches(is_space);
        if !text.is_empty() {
            return text.into();
        }
    }
    "DocVortex Document".into()
}
