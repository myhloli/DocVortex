//! 流式 RTF 状态机。分组只保存可继承属性，各文字故事单独维护表格与段落缓冲。
use super::*;
use picture::Capture;
use table::Merge;
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Dest {
    #[default]
    Body,
    Skip,
    Unicode,
    Upr,
    Math,
    Picture,
    Object,
    Instruction,
    Bookmark,
    Label,
}
#[derive(Default, Clone, Copy)]
struct State {
    style: Style,
    font: Option<i32>,
    uc: usize,
    hidden: bool,
    style_id: Option<i32>,
    outline: Option<i32>,
    list: Option<i32>,
    level: usize,
    in_table: bool,
    depth: usize,
    dest: Dest,
}
#[derive(Default)]
struct Context {
    parts: Vec<Inline>,
    text: String,
    style: Style,
    blocks: Vec<Block>,
    tables: BTreeMap<usize, Builder>,
    label: Option<String>,
}
impl Context {
    /// 只在样式改变或遇到非文字行内节点时关闭文字片段。
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.parts.push(Inline::Text(
                std::mem::take(&mut self.text),
                self.style,
                None,
            ))
        }
    }
    /// 独立行内节点不可被相邻纯文本吞并。
    fn push(&mut self, value: Inline) {
        self.flush();
        self.parts.push(value)
    }
    /// 收起超出指定深度的各表格，将子表还给父单元格。
    fn close(&mut self, depth: usize) -> Result<()> {
        if depth > 4 {
            return Err(over("RTF table nesting exceeds max_table_depth=4"));
        }
        let keys = self
            .tables
            .keys()
            .copied()
            .filter(|&k| k > depth)
            .rev()
            .collect::<Vec<_>>();
        for k in keys {
            if let Some(block) = self.tables.remove(&k).unwrap().finish()? {
                if k > 1 {
                    self.tables.entry(k - 1).or_default().push(block)?
                } else {
                    self.blocks.push(block)
                }
            }
        }
        Ok(())
    }
    /// 域结果内只改文字链接，不替换公式、图像和注释。
    fn field(&mut self, f: Frame) {
        static LINK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?i)\bHYPERLINK\b(\s+\\l)?\s+(?:"([^"]*)"|(\S+))"#).unwrap()
        });
        self.flush();
        let Some(m) = LINK.captures(f.text.trim()) else {
            return;
        };
        let raw = m.get(2).or_else(|| m.get(3)).map_or("", |s| s.as_str());
        let local;
        let candidate = if m.get(1).is_some() {
            local = format!("#{}", raw.trim_start_matches('#'));
            &local
        } else {
            raw
        };
        let Some(target) = rich::document_target(candidate) else {
            return;
        };
        for part in self.parts.iter_mut().skip(f.inline_start) {
            if let Inline::Text(_, _, link) = part {
                *link = Some(target.into())
            }
        }
    }
}
#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Group {
    #[default]
    Unset,
    Other,
    Upr,
    Field,
    Note,
    Header,
    Footer,
    Picture,
    Math,
    Label,
    Bookmark,
}
#[derive(Default)]
struct Frame {
    previous: State,
    start: usize,
    ignorable: bool,
    group: Group,
    parent: Option<Box<Context>>,
    inline_start: usize,
    text: String,
    picture: Capture,
    annotation: bool,
    children: usize,
}
struct Parser<'a> {
    data: &'a [u8],
    pre: Prelude,
    state: State,
    frames: Vec<Frame>,
    ctx: Context,
    doc: Document,
    bytes: Vec<u8>,
    skip: usize,
    high: Option<u16>,
    counters: HashMap<(i32, usize), u64>,
    total: usize,
}
/// 静态目的组仅含文档定义或不显示的数据。
fn suppressed(name: &str) -> bool {
    matches!(
        name,
        "atnauthor"
            | "atnid"
            | "background"
            | "blipuid"
            | "colortbl"
            | "colorschememapping"
            | "datafield"
            | "datastore"
            | "defchp"
            | "defpap"
            | "doccomm"
            | "docvar"
            | "filetbl"
            | "fonttbl"
            | "generator"
            | "info"
            | "latentstyles"
            | "listoverridetable"
            | "listtable"
            | "nonshppict"
            | "objdata"
            | "operator"
            | "panose"
            | "revtbl"
            | "rsidtbl"
            | "stylesheet"
            | "themedata"
            | "userprops"
            | "wgrffmtfilter"
            | "xmlnstbl"
            | "bkmkend"
    )
}
impl Parser<'_> {
    /// 查找实际拥有当前捕获数据的最内层目的组。
    fn frame(&mut self, g: Group) -> Option<&mut Frame> {
        self.frames.iter_mut().rev().find(|f| f.group == g)
    }
    /// 打开子组时仅 Unicode 替代组的第二个子组可见。
    fn open(&mut self, start: usize) {
        let previous = self.state;
        if let Some(parent) = self.frames.last_mut().filter(|p| p.group == Group::Upr) {
            parent.children += 1;
            self.state.dest = if parent.children == 2 {
                Dest::Unicode
            } else {
                Dest::Skip
            }
        }
        self.frames.push(Frame {
            previous,
            start,
            ..Default::default()
        })
    }
    /// 识别有独立内容语义的目的组，未知星号组的内容不可泄露到正文。
    fn destination(&mut self, name: &str) -> bool {
        if self.frames.last().is_none_or(|f| f.group != Group::Unset) {
            return false;
        }
        if name == "ud"
            && self.state.dest == Dest::Unicode
            && let Some(parent) = self.frame(Group::Upr)
        {
            self.state.dest = parent.previous.dest;
            self.frames.last_mut().unwrap().group = Group::Other;
            return true;
        }
        if matches!(self.state.dest, Dest::Math | Dest::Picture | Dest::Skip) {
            return false;
        }
        let f = self.frames.last_mut().unwrap();
        let mut group = Group::Other;
        self.state.dest = match name {
            "upr" => {
                group = Group::Upr;
                Dest::Upr
            }
            s if suppressed(s) => Dest::Skip,
            "field" => {
                self.ctx.flush();
                f.inline_start = self.ctx.parts.len();
                group = Group::Field;
                self.state.dest
            }
            "object" => Dest::Object,
            "result" if self.state.dest == Dest::Object => Dest::Body,
            "fldinst" => Dest::Instruction,
            "fldrslt" => Dest::Body,
            "footnote" | "endnote" | "annotation" | "header" | "headerf" | "headerl"
            | "headerr" | "footer" | "footerf" | "footerl" | "footerr" => {
                f.parent = Some(Box::new(std::mem::take(&mut self.ctx)));
                group = if name.starts_with("header") {
                    Group::Header
                } else if name.starts_with("footer") {
                    Group::Footer
                } else {
                    Group::Note
                };
                if name == "annotation" {
                    f.annotation = true;
                    self.state.hidden = false
                }
                Dest::Body
            }
            "pict" => {
                group = Group::Picture;
                Dest::Picture
            }
            "mmath" => {
                group = Group::Math;
                Dest::Math
            }
            "listtext" | "pntext" => {
                group = Group::Label;
                Dest::Label
            }
            "bkmkstart" => {
                group = Group::Bookmark;
                Dest::Bookmark
            }
            "shppict" | "nesttableprops" => self.state.dest,
            "pn" => {
                self.state.list = Some(self.state.list.filter(|v| *v != 0).unwrap_or(-1));
                self.state.dest
            }
            _ if f.ignorable => Dest::Skip,
            _ => return false,
        };
        f.group = group;
        true
    }
    /// 同一逻辑公式只在成功转写时取代预览，行间公式中断当前表格。
    fn math(&mut self, start: usize, end: usize) -> Result<()> {
        let data = &self.data[start..end];
        let (formulas, display) = math::parse(data, self.encoding()).unwrap_or_default();
        if formulas.is_empty() {
            for g in named(data, "pict")? {
                if let Some(pic) = Capture::read(g)?.image(&mut self.total)? {
                    self.ctx.push(pic);
                    break;
                }
            }
        } else if display {
            self.paragraph()?;
            self.ctx.close(0)?;
            self.ctx
                .blocks
                .extend(formulas.into_iter().map(Block::Equation));
        } else {
            for tex in formulas {
                self.ctx.push(Inline::Equation(tex))
            }
        }
        Ok(())
    }
    /// 先关闭目的组，再恢复组外的字体、段落和隐藏状态。
    fn close(&mut self, end: usize) -> Result<()> {
        let Some(f) = self.frames.pop() else {
            return Ok(());
        };
        let previous = f.previous;
        match f.group {
            Group::Field => self.ctx.field(f),
            Group::Note | Group::Header | Group::Footer => {
                self.finish()?;
                let blocks = std::mem::take(&mut self.ctx.blocks);
                self.ctx = *f.parent.unwrap_or_default();
                if f.group == Group::Header {
                    self.doc.headers.extend(blocks)
                } else if f.group == Group::Footer {
                    self.doc.footers.extend(blocks)
                } else if !blocks.is_empty() {
                    let id = self.doc.notes.len();
                    self.doc.notes.push((f.annotation, blocks));
                    if !f.annotation {
                        self.ctx.push(Inline::Note(id))
                    }
                }
            }
            Group::Picture => {
                if let Some(pic) = f.picture.image(&mut self.total)? {
                    self.ctx.push(pic)
                }
            }
            Group::Math => self.math(f.start, end)?,
            Group::Label if !f.text.trim().is_empty() => {
                self.ctx.label = Some(f.text.trim().replace('\t', " "))
            }
            Group::Bookmark if !f.text.trim().is_empty() => {
                self.ctx.push(Inline::Anchor(f.text.trim().into()))
            }
            _ => (),
        }
        self.state = previous;
        Ok(())
    }
    /// 按字体选择代码页，未知字体使用头部默认值。
    fn encoding(&self) -> u16 {
        self.state
            .font
            .and_then(|id| self.pre.fonts.get(&id).copied())
            .unwrap_or(self.pre.cp)
    }
    /// 同一组内的目标可能是域指令、标签或书签，隐藏文字不进入任何输出。
    fn text(&mut self, s: &str) {
        if s.is_empty() || self.state.hidden {
            return;
        }
        let dest = match self.state.dest {
            Dest::Instruction => Group::Field,
            Dest::Bookmark => Group::Bookmark,
            Dest::Label => Group::Label,
            Dest::Body => {
                if self.ctx.style != self.state.style {
                    self.ctx.flush();
                    self.ctx.style = self.state.style
                }
                self.ctx.text.push_str(s);
                return;
            }
            _ => return,
        };
        if let Some(f) = self.frame(dest) {
            f.text.push_str(s)
        }
    }
    /// 非字节控制出现前再解码，以容纳跨转义序列的多字节文字。
    fn flush(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let mut bytes = std::mem::take(&mut self.bytes);
        self.text(&decode(&bytes, self.encoding()));
        bytes.clear();
        self.bytes = bytes
    }
    /// 现代列表按实例和层级分别计数，显式标签优先于计算值。
    fn list(&mut self) -> Option<List> {
        let mut label = self.ctx.label.take().unwrap_or_default();
        if self.state.list.is_none() && label.is_empty() {
            return None;
        }
        let id = self.state.list.unwrap_or_default();
        let level = self.state.level;
        let fallback = if label.contains(['•', '·', '\u{f0b7}']) {
            23
        } else {
            0
        };
        let spec = self
            .pre
            .lists
            .get(&id)
            .map(|v| v[level.min(v.len() - 1)])
            .unwrap_or(Level {
                kind: fallback,
                start: 1,
            });
        let current = *self
            .counters
            .entry((id, level))
            .and_modify(|v| *v += 1)
            .or_insert(spec.start);
        let ordered =
            !matches!(spec.kind, 23 | 255) && !matches!(label.trim(), "•" | "·" | "\u{f0b7}" | "o");
        if label.is_empty() && ordered {
            let kind = if matches!(spec.kind, 1 | 2) && current > 3999 {
                0
            } else {
                spec.kind
            };
            label = format!("{}.", rich::word_marker(kind, current));
        }
        Some(List {
            id,
            level,
            ordered,
            start: spec.start,
            label,
        })
    }
    /// 段落终止时按最终属性定位列表、标题及当前表格，保留独立书签。
    fn paragraph(&mut self) -> Result<()> {
        self.flush();
        if self.high.take().is_some() {
            self.text("\u{fffd}")
        }
        self.ctx.flush();
        let parts = std::mem::take(&mut self.ctx.parts);
        let list = self.list();
        if parts
            .iter()
            .all(|v| matches!(v,Inline::Text(s,..) if s.trim().is_empty()))
        {
            return Ok(());
        }
        let id = self.state.style_id.filter(|v| *v != 0).unwrap_or(-1);
        let def = self.pre.styles.get(&id).copied().unwrap_or_default();
        let paragraph = Block::Paragraph(Paragraph {
            parts,
            outline: self.state.outline.or(def.outline),
            title: def.title,
            style: def.block,
            list,
        });
        if self.state.in_table {
            self.builder().push(paragraph)?
        } else {
            self.ctx.close(0)?;
            self.ctx.blocks.push(paragraph)
        }
        Ok(())
    }
    /// 当前的故事结束时必须连同未闭合的嵌套表一起结算。
    fn finish(&mut self) -> Result<()> {
        self.paragraph()?;
        self.ctx.close(0)
    }
    /// 默认表格深度为一，明确的层数在设置时已经过上限检查。
    fn builder(&mut self) -> &mut Builder {
        self.ctx.tables.entry(self.state.depth.max(1)).or_default()
    }
    /// 组内属性按 Word 控制词顺序覆盖，段落恢复与字符恢复相互独立。
    fn word(&mut self, w: &str, n: Option<i32>) -> Result<()> {
        if self.destination(w) {
            return Ok(());
        }
        if w == "ftnalt" {
            if let Some(f) = self.frame(Group::Note) {
                f.annotation = false
            }
            return Ok(());
        }
        match self.state.dest {
            Dest::Picture => {
                if let Some(f) = self.frame(Group::Picture) {
                    f.picture.control(w)
                }
                return Ok(());
            }
            Dest::Math | Dest::Skip => return Ok(()),
            _ => (),
        }
        let enabled = n != Some(0);
        let number = n.unwrap_or_default().max(0);
        match w {
            "u" => {
                if let Some(v) = n {
                    if matches!(v as u16, 0xd800..=0xdbff) && self.high.is_some() {
                        self.text("\u{fffd}")
                    }
                    let mut s = String::new();
                    unicode(&mut self.high, v, &mut s);
                    self.text(&s);
                    self.skip = self.state.uc
                }
            }
            "uc" => self.state.uc = number as usize,
            "f" => self.state.font = n,
            "s" if n.is_some() => {
                self.state.style_id = n;
                if let Some(def) = self.pre.styles.get(&n.unwrap()) {
                    self.state.outline = def.outline.or(self.state.outline);
                    self.state.style = def.style
                }
            }
            "outlinelevel" if n.is_some() => self.state.outline = Some(number),
            "b" => self.state.style.bold = enabled,
            "i" => self.state.style.italic = enabled,
            "ul" | "uld" | "uldash" | "uldb" | "ulth" | "ulw" => {
                self.state.style.underline = enabled
            }
            "ulnone" => self.state.style.underline = false,
            "strike" | "striked" => self.state.style.strike = enabled,
            "super" | "sub" | "nosupersub" => {
                self.state.style.superscript = w == "super";
                self.state.style.subscript = w == "sub"
            }
            "v" => self.state.hidden = enabled,
            "plain" => {
                self.state.style = Style::default();
                self.state.hidden = false
            }
            "pard" => {
                if self.state.depth > 1 {
                    self.ctx.close(self.state.depth - 1)?
                }
                self.state.depth = 0;
                self.state.in_table = false;
                self.state.style_id = None;
                self.state.outline = None;
                self.state.list = None;
                self.state.level = 0;
            }
            "par" | "sect" => self.paragraph()?,
            "page" | "column" | "lbr" => self.ctx.push(Inline::Break),
            "itap" => {
                self.ctx.close(number as usize)?;
                self.state.depth = number as usize
            }
            "trowd" => {
                self.state.in_table = true;
                self.state.list = None;
                self.state.level = 0;
                self.ctx.label = None;
                self.state.depth = self.state.depth.max(1);
                self.builder().start()?
            }
            "intbl" => {
                self.state.in_table = enabled;
                if enabled {
                    self.state.depth = self.state.depth.max(1)
                }
            }
            "trhdr" => self.builder().row.header = true,
            "clmgf" => self.builder().pending.h = Merge::Start,
            "clmrg" => self.builder().pending.h = Merge::Continue,
            "clvmgf" => self.builder().pending.v = Merge::Start,
            "clvmrg" => self.builder().pending.v = Merge::Continue,
            "cellx" => self.builder().define(n)?,
            "cell" | "nestcell" => {
                self.paragraph()?;
                self.builder().cell()?
            }
            "row" | "nestrow" => {
                self.paragraph()?;
                self.builder().end()?
            }
            "ls" if n.is_some() => self.state.list = n,
            "ilvl" if n.is_some() => self.state.level = number.min(8) as usize,
            "pnlvlblt" | "pndec" | "pnucrm" | "pnlcrm" | "pnucltr" | "pnlcltr"
                if self.state.list.unwrap_or_default() == 0 =>
            {
                self.state.list = Some(if w == "pnlvlblt" { -1 } else { -2 })
            }
            _ => {
                if let Some(c) = lexer::special(w) {
                    self.text(c.encode_utf8(&mut [0; 4]))
                }
            }
        }
        Ok(())
    }
    /// 符号与回退字节共享跳过计数，星号只改变组的可忽略属性。
    fn symbol(&mut self, c: u8) -> Result<()> {
        if c == b'*'
            && let Some(f) = self.frames.last_mut()
        {
            f.ignorable = true;
            return Ok(());
        }
        if self.skip > 0 {
            self.skip -= 1;
            return Ok(());
        }
        match c {
            b'\n' => self.paragraph()?,
            b'\\' | b'{' | b'}' => self.text((c as char).encode_utf8(&mut [0; 4])),
            b'~' => self.text("\u{a0}"),
            b'_' => self.text("-"),
            _ => (),
        }
        Ok(())
    }
    /// 观测到的词法错误立即上报，单纯缺少组尾时逆序恢复现场。
    fn run(mut self) -> Result<Document> {
        let mut lexer = Lexer::new(self.data);
        while let Some((a, z, t)) = lexer.next()? {
            if !matches!(t, Kind::Text(_) | Kind::Hex(_) | Kind::Bin(_)) {
                self.flush()
            }
            match t {
                Kind::Open => self.open(a),
                Kind::Close => self.close(z)?,
                Kind::Word(name, n) => self.word(&name, n)?,
                Kind::Symbol(c) => self.symbol(c)?,
                k if self.state.dest == Dest::Picture => {
                    if let Some(f) = self.frames.last_mut().filter(|f| f.group == Group::Picture) {
                        f.picture.push(k)
                    }
                }
                _ if matches!(self.state.dest, Dest::Math | Dest::Skip) => (),
                Kind::Text(s) => lexer::bytes(&mut self.bytes, s, &mut self.skip),
                Kind::Hex(c) => {
                    if self.skip > 0 {
                        self.skip -= 1
                    } else {
                        self.bytes.push(c)
                    }
                }
                Kind::Bin(_) => (),
            }
        }
        self.flush();
        while !self.frames.is_empty() {
            self.close(self.data.len())?
        }
        self.finish()?;
        self.doc.blocks = self.ctx.blocks;
        Ok(self.doc)
    }
}
/// 从已验证文件头开始读取，组栈不跨文档共享。
pub fn read(data: &[u8]) -> Result<Document> {
    let pre = Prelude::read(data)?;
    let at = docvortex_formats::detection::rtf_header_offset(&data[..data.len().min(128)]).unwrap();
    Parser {
        data: &data[at..],
        pre,
        state: State {
            uc: 1,
            ..Default::default()
        },
        frames: vec![],
        ctx: Context::default(),
        doc: Document::default(),
        bytes: vec![],
        skip: 0,
        high: None,
        counters: HashMap::new(),
        total: 0,
    }
    .run()
}
