//! Pages 混排正文与悬浮对象，Numbers 和 Keynote 保留源工作表与幻灯片的逻辑次序。
use super::*;
use docvortex_common::xycut;

impl Canvas<'_, '_> {
    /// 对含有分栏的 Pages 画布采用共享 XYCut。大量碎对象按几何坐标稳定排序。
    fn reading_order(&self, items: Vec<u64>) -> Vec<u64> {
        let ordered = self.ordered(items.into_iter());
        if ordered.len() > 256 {
            return ordered;
        }
        let boxes = ordered
            .iter()
            .map(|id| {
                let el = &self.index["elements"][id.to_string()];
                let [x, y, w, h] =
                    ["x", "y", "width", "height"].map(|k| el[k].as_f64().unwrap_or(0.));
                Some([x, y, x + w, y + h])
            })
            .collect::<Vec<_>>();
        xycut::order(&boxes, Default::default())
            .into_iter()
            .map(|i| ordered[i])
            .collect()
    }
    /// 将题注或脚注存储区折叠成独立行内块，不继承原有列表分组。
    fn auxiliary(&mut self, storage: &Value, kind: &str) -> Result<Blocks> {
        Ok(self
            .story(storage, text::Story::Auxiliary)?
            .into_iter()
            .flatten()
            .map(|mut b| json!({"type":kind,"content":b["content"].take()}))
            .collect())
    }
    /// 目录和题注对象按引用消费一次，视觉对象与其题注使用同一类型族。
    pub(super) fn inline_object(&mut self, id: u64) -> Result<Blocks> {
        let key = id.to_string();
        let text = &self.index["text"];
        if let Some(target) = text["contents"][&key].as_u64()
            && self.toc.insert(id)
        {
            let contents = self.storage(target).map_or("", |v| string(&v["text"]));
            let leaves: Blocks = split_lines(contents)
                .filter(|s| !s.trim().is_empty())
                .map(|s| json!({"type":"text","content":text_spans(s,&[])}))
                .collect();
            return Ok(if leaves.is_empty() {
                vec![]
            } else {
                vec![json!({"type":"index","ilevel":0,"content":leaves})]
            });
        }
        let mut blocks = self.emit(id, 0)?;
        if let Some(caption) = text["captions"][&key]
            .as_u64()
            .and_then(|v| self.storage(v))
            && self.captions.insert(id)
        {
            let kind = match string(&self.index["elements"][&key]["kind"]) {
                "image" => "image_caption",
                "table" => "table_caption",
                "chart" => "chart_caption",
                "code" => "code_caption",
                _ => "text",
            };
            blocks.extend(self.auxiliary(caption, kind)?)
        }
        Ok(blocks)
    }
    /// 缺失的脚注正文保留诊断，不重复报告同一编号。
    pub(super) fn footnote(&mut self, id: u64) -> Result<Blocks> {
        if !self.notes.insert(id) {
            return Ok(vec![]);
        }
        let Some(storage) = self.storage(id) else {
            report(
                &mut self.diagnostics,
                "missing_footnote",
                "Pages footnote body is missing",
            );
            return Ok(vec![]);
        };
        self.auxiliary(storage, "page_footnote")
    }
    /// 串连文本框只有首框接收整条文字流。页面布局文档按节和浮动对象的最大页号分配页。
    pub(super) fn pages_document(&mut self) -> Result<Pages> {
        let text = &self.index["text"];
        let elements = &self.index["elements"];
        for thread in values(&text["threads"]) {
            if let Some(id) = thread["storage"]
                .as_u64()
                .filter(|id| self.storage(*id).is_some())
            {
                for (i, key) in ids(&thread["boxes"])
                    .filter(|id| elements.get(id.to_string()).is_some())
                    .enumerate()
                {
                    self.threaded.insert(key, (i == 0).then_some(id));
                }
            }
        }
        let mut floating = BTreeMap::<usize, Vec<u64>>::new();
        for (k, elem) in elements.as_object().into_iter().flatten() {
            if let (Some(page), Ok(id)) = (elem["page"].as_u64(), k.parse()) {
                floating.entry(page as usize).or_default().push(id)
            }
        }
        let mut pages = if text["layout"] == true {
            let count = values(&text["sections"]).len().max(
                floating
                    .keys()
                    .next_back()
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(1),
            );
            if count > MAX_PAGES {
                return Err(limit("Pages layout exceeds the logical page limit"));
            }
            vec![vec![]; count]
        } else {
            let body = text["body"]
                .as_u64()
                .and_then(|id| self.storage(id))
                .ok_or_else(|| failed("Pages body storage is missing"))?;
            let s = string(&body["text"]);
            if floating.len() == 1
                && let Some(page) = floating.get_mut(&0)
                && !s.contains('\x0c')
                && s.trim_matches(|c: char| c.is_whitespace() || c == '\u{fffc}')
                    .is_empty()
            {
                page.extend(
                    values(&body["attachments"])
                        .iter()
                        .filter_map(|t| t[1].as_u64()),
                );
                vec![vec![]]
            } else {
                self.story(body, text::Story::Body)?
            }
        };
        let last = pages.len() - 1;
        for (page, items) in floating {
            for id in self.reading_order(items) {
                pages[page.min(last)].extend(self.inline_object(id)?)
            }
        }
        Ok(pages)
    }
    /// 可见表页超过一张且都有内容时，生成页标题并去除同名表题。
    pub(super) fn numbers_pages(&mut self) -> Result<Pages> {
        let hidden = ids(&self.index["hidden"]).collect::<HashSet<_>>();
        let sheets: Vec<_> = values(&self.index["sheets"])
            .iter()
            .filter(|s| !s["id"].as_u64().is_some_and(|v| hidden.contains(&v)))
            .collect();
        let mut pages = vec![];
        for sheet in &sheets {
            let mut blocks = vec![];
            for id in self.ordered(ids(&sheet["drawables"])) {
                blocks.extend(self.emit(id, 0)?)
            }
            pages.push(blocks)
        }
        if pages.iter().filter(|p| !p.is_empty()).count() > 1 {
            for (sheet, page) in sheets.into_iter().zip(&mut pages) {
                let name = string(&sheet["name"]);
                if page.is_empty() || name.is_empty() {
                    continue;
                }
                let title = text_spans(name, &[]);
                if page[0]["type"] == "table_caption"
                    && page[0]["content"].as_array() == Some(&title)
                {
                    page.remove(0);
                }
                page.insert(
                    0,
                    json!({"type":"paragraph_title","level":2,"content":title}),
                );
            }
        }
        Ok(pages)
    }
    /// 只将当前幻灯片开启的标题占位符提升为标题，页码跳过，备注归入页脚注。
    pub(super) fn keynote_pages(&mut self) -> Result<Pages> {
        let mut pages = vec![];
        let mut first = true;
        for slide in values(&self.index["slides"]) {
            let mut page = vec![];
            for id in self.ordered(ids(&slide["drawables"])) {
                if slide["number"] == id {
                    continue;
                }
                let items = self.emit(id, 0)?;
                if slide["title"] != id {
                    page.extend(items);
                    continue;
                }
                let mut title = vec![];
                for mut item in items {
                    if matches!(
                        string(&item["type"]),
                        "text" | "doc_title" | "paragraph_title"
                    ) {
                        if !title.is_empty() {
                            title.extend(text_spans(" ", &[]))
                        }
                        if let Some(spans) = item["content"].as_array_mut() {
                            title.append(spans)
                        }
                    } else {
                        page.push(item)
                    }
                }
                if !title.is_empty() {
                    page.insert(0,json!({"type":if first{"doc_title"}else{"paragraph_title"},"level":if first{1}else{2},"content":title}));
                    first = false;
                }
            }
            let notes = string(&slide["notes"]).trim();
            if !notes.is_empty() {
                page.push(json!({"type":"page_footnote","content":text_spans(notes,&[])}))
            }
            pages.push(page)
        }
        Ok(pages)
    }
}
