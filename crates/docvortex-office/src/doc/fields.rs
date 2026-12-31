//! Word 域栈。只保留显示结果，不执行指令或访问链接目标。
use super::*;
#[derive(Clone, Default)]
pub struct Run {
    pub text: String,
    pub font: sprm::Font,
    pub link: Option<String>,
    pub formula: bool,
    pub comment: bool,
}
#[derive(Default)]
struct Frame {
    instruction: String,
    result: bool,
    toc: bool,
    formula: bool,
    chart: Option<String>,
    emitted: bool,
    runs: Vec<Run>,
}
#[derive(Default)]
pub struct Fields(Vec<Frame>);
/// 按 Word 的引号和转义拆出指令参数，未知开关保留以便跳过。
fn tokens(s: &str) -> Vec<&str> {
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""(?:\\.|[^"\\])*"|\\\S|\S+"#).unwrap());
    TOKEN.find_iter(s.trim()).map(|v| v.as_str()).collect()
}
/// 反转义嵌套引号和反斜杠。
fn value(s: &str) -> String {
    s.strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(s)
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
}
/// 支持带书签和显示提示的超链接域，危险地址只保留文字。
pub(super) fn link(args: &[&str]) -> Option<String> {
    if !args
        .first()
        .is_some_and(|s| value(s).eq_ignore_ascii_case("hyperlink"))
    {
        return None;
    }
    let mut url = None;
    let mut anchor = String::new();
    let mut iter = args[1..].iter().copied().peekable();
    while let Some(arg) = iter.next() {
        if let Some(s) = arg.strip_prefix('\\') {
            if matches!(s.to_ascii_lowercase().as_str(), "l" | "o" | "t")
                && let Some(v) = iter.next_if(|v| !v.starts_with('\\'))
                && s.eq_ignore_ascii_case("l")
            {
                let v = value(v);
                if !v.trim().is_empty() {
                    anchor = format!("#{}", v.trim())
                }
            }
        } else if url.is_none() {
            url = Some(value(arg).trim().to_owned())
        }
    }
    rich::target(&format!("{}{anchor}", url.unwrap_or_default())).map(str::to_owned)
}
/// 相邻同样式文字合并，批注引用保持可独立定位。
fn append(out: &mut Vec<Run>, run: Run) {
    if run.text.is_empty() {
        return;
    }
    if !run.comment
        && let Some(prev) = out.last_mut()
        && !prev.comment
        && prev.font == run.font
        && prev.link == run.link
        && prev.formula == run.formula
    {
        prev.text.push_str(&run.text)
    } else {
        out.push(run)
    }
}
impl Fields {
    /// 普通段落、指令和域结果三个去处互斥，目录结果允许跨段。
    fn push(&mut self, p: &mut Paragraph, run: Run) {
        match self.0.last_mut() {
            Some(f) if !f.result => f.instruction.push_str(&run.text),
            Some(f) if !f.toc => append(&mut f.runs, run),
            _ => append(&mut p.runs, run),
        }
    }
    /// 分隔符后的图表和公式优先使用对象池内容。
    fn separator(&mut self, p: &mut Paragraph, r: &Reader<'_>, key: Option<u64>) {
        let Some(f) = self.0.last_mut() else { return };
        let args = tokens(&f.instruction);
        let command = args.first().map_or("", |v| v.trim_matches('"'));
        p.caption |= command.eq_ignore_ascii_case("SEQ");
        f.result = true;
        f.toc = command.eq_ignore_ascii_case("TOC");
        let Some(key) = key else { return };
        if command.eq_ignore_ascii_case("embed")
            && let Some(kind) = args.get(1)
        {
            let kind = value(kind).to_ascii_lowercase();
            if kind.starts_with("excel.chart") || kind.starts_with("msgraph.chart") {
                f.chart = r.charts.get(&key).cloned()
            }
        }
        if let Some(tex) = r.equations.get(&key) {
            f.formula = true;
            self.push(
                p,
                Run {
                    text: tex.clone(),
                    formula: true,
                    ..Run::default()
                },
            )
        }
    }
    /// 弹出当前域并将结果传给外层，批注采用独立的内部链接。
    fn end(&mut self, p: &mut Paragraph) {
        let Some(f) = self.0.pop() else { return };
        let args = tokens(&f.instruction);
        p.caption |= args
            .first()
            .is_some_and(|s| s.trim_matches('"').eq_ignore_ascii_case("SEQ"));
        if f.toc {
            return;
        }
        if f.chart.is_some() {
            if !f.emitted {
                p.images.push(Visual {
                    chart: f.chart,
                    picture: None,
                })
            }
            return;
        }
        let url = link(&args);
        for mut run in f.runs {
            if !run.comment && url.is_some() {
                run.link.clone_from(&url)
            }
            self.push(p, run)
        }
    }
    /// 图表的首选预览随表格一起保存，同一段内的重复图只保留一份。
    fn image(&mut self, p: &mut Paragraph, picture: Option<Picture>) {
        if let Some(f) = self.0.iter_mut().rev().find(|f| f.chart.is_some()) {
            p.images.push(Visual {
                chart: f.chart.clone(),
                picture,
            });
            f.emitted = true
        } else if let Some(img) = picture
            && !p.images.iter().any(|v| {
                v.chart.is_none()
                    && v.picture
                        .as_ref()
                        .is_some_and(|q| Arc::ptr_eq(&q.data, &img.data))
            })
        {
            p.images.push(Visual {
                chart: None,
                picture: Some(img),
            })
        }
    }
}
impl Paragraph {
    /// 保留含图或可见文字的段落；表内空段落另由单元格边界处理。
    pub fn visible(&self) -> bool {
        !self.runs.is_empty() || !self.images.is_empty()
    }
}
impl Reader<'_> {
    /// 从字符位置查找最终可见样式，隐藏与删除在指令区外同时生效。
    pub fn font(&mut self, u: Unit) -> Result<sprm::Font> {
        self.format
            .font(u.fc, &self.text.pieces[u.piece].prm, &mut self.b)
    }
    /// 段落控制字上的 PAPX 决定段落类型，目录书签优先于同段其他书签。
    fn finish(
        &mut self,
        mut p: Paragraph,
        u: Unit,
        end: usize,
        fields: &Fields,
        story: Story,
        terminated: bool,
    ) -> Result<Option<Paragraph>> {
        if story == Story::Comment {
            return Ok(p.visible().then_some(p));
        }
        let (style, pap) =
            self.format
                .paragraph(u.fc, &self.text.pieces[u.piece].prm, &mut self.b)?;
        p.cell = terminated && u.c == '\x07' || pap.inner_cell == Some(true);
        p.row = pap.row == Some(true) || pap.inner_row == Some(true);
        if pap.table == Some(true) || p.cell || p.row {
            p.depth = pap.depth.unwrap_or_default().max(1);
            p.format = pap.format
        } else if !p.visible() {
            return Ok(None);
        }
        if let Some(id) = pap.list {
            p.list = self.lists.item(id, pap.level.unwrap_or_default())?
        }
        p.title = style.title;
        p.heading = style
            .heading
            .or_else(|| pap.outline.filter(|v| *v > 0).map(|v| v as usize));
        p.toc = style
            .toc
            .or_else(|| fields.0.iter().any(|f| f.toc).then_some(0));
        p.code = style.code;
        let mut names = self
            .bookmarks
            .range(p.start..end.max(p.start))
            .flat_map(|(_, v)| v);
        p.anchor = names
            .clone()
            .find(|s| s.starts_with("_Toc"))
            .or_else(|| names.next())
            .cloned();
        Ok(Some(p))
    }
    /// 消费故事范围内的字符单元。域可以跨段，引用和段落属性均采用逻辑 CP。
    pub fn paragraphs(&mut self, start: usize, end: usize, story: Story) -> Result<Vec<Paragraph>> {
        let a = self.text.index(start);
        let z = self.text.index(end);
        let mut out = vec![];
        let mut fields = Fields::default();
        let mut p = Paragraph {
            start,
            ..Default::default()
        };
        for i in a..z {
            let u = self.text.units[i];
            let instruction = fields.0.last().is_some_and(|f| !f.result);
            match u.c {
                '\x13' => fields.0.push(Frame::default()),
                '\x14' => {
                    let key = (story != Story::Comment)
                        .then(|| sprm::picture(self.format.modifiers(u.fc)))
                        .flatten()
                        .map(|v| v as u64);
                    fields.separator(&mut p, self, key)
                }
                '\x15' => fields.end(&mut p),
                '\x05' if story == Story::Main => {
                    if instruction {
                        continue;
                    }
                    let style = self.font(u)?;
                    if !style.deleted
                        && !style.hidden
                        && let Some(m) = self.comments.reference(u.cp as i64)
                    {
                        fields.push(
                            &mut p,
                            Run {
                                text: m.label,
                                link: Some(m.url),
                                font: sprm::Font {
                                    superscript: true,
                                    ..Default::default()
                                },
                                comment: true,
                                ..Default::default()
                            },
                        )
                    }
                }
                _ if story == Story::Main && self.refs.contains_key(&u.cp) => fields.push(
                    &mut p,
                    Run {
                        text: format!("[{}]", self.refs[&u.cp]),
                        font: sprm::Font {
                            superscript: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ),
                '\r' | '\x07' | '\x0c' | '\x0e' => {
                    out.extend(self.finish(p, u, u.cp + 1, &fields, story, true)?);
                    p = Paragraph {
                        start: u.cp + 1,
                        ..Default::default()
                    }
                }
                '\x01' => {
                    if story != Story::Comment && !fields.0.last().is_some_and(|f| f.formula) {
                        let loc = sprm::picture(self.format.modifiers(u.fc));
                        fields.image(&mut p, self.picture(loc)?)
                    }
                }
                c => {
                    let mut c = match c {
                        '\x0b' => '\n',
                        '\x1e' => '-',
                        '\t' => '\t',
                        c if c < ' ' => continue,
                        c => c,
                    };
                    if c == '('
                        && !instruction
                        && !self.format.fonts.is_empty()
                        && let Some((id, code)) = sprm::symbol(
                            self.format.modifiers(u.fc),
                            &self.text.pieces[u.piece].prm,
                            &mut self.b,
                        )?
                        && let Some((name, charset)) = self.format.fonts.get(id)
                    {
                        c = docvortex_common::symbols::office_symbol(name, code, *charset != 2)
                            .unwrap_or(c)
                    }
                    let font = self.font(u)?;
                    if instruction || (!font.hidden && !font.deleted) {
                        if let Some(f) = fields.0.last_mut().filter(|v| !v.result) {
                            f.instruction.push(c);
                            continue;
                        }
                        let runs = fields
                            .0
                            .last_mut()
                            .filter(|v| !v.toc)
                            .map_or(&mut p.runs, |v| &mut v.runs);
                        if let Some(prev) = runs.last_mut()
                            && prev.font == font
                            && !prev.comment
                            && !prev.formula
                            && prev.link.is_none()
                        {
                            prev.text.push(c)
                        } else {
                            runs.push(Run {
                                text: c.to_string(),
                                font,
                                ..Default::default()
                            })
                        }
                    }
                }
            }
        }
        if p.visible() && z > a {
            out.extend(self.finish(p, self.text.units[z - 1], end, &fields, story, false)?)
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 目标地址解析不消耗下一个开关，也不会放行脚本协议。
    #[test]
    fn targets() {
        assert_eq!(
            link(&tokens(r#"HYPERLINK \o "提示" "https://e.cn" \l "章一""#)).as_deref(),
            Some("https://e.cn#章一")
        );
        assert_eq!(
            link(&tokens(r#"hyperlink \t \l test"#)).as_deref(),
            Some("#test")
        );
        assert!(link(&tokens("hyperlink javascript:evil")).is_none())
    }
    /// 内层批注经过外层超链接时保留自己的引用。
    #[test]
    fn keep_comment() {
        let mut f = Fields(vec![Frame {
            instruction: "HYPERLINK test".into(),
            result: true,
            ..Frame::default()
        }]);
        let mut p = Paragraph::default();
        f.push(
            &mut p,
            Run {
                text: "文".into(),
                ..Default::default()
            },
        );
        f.push(
            &mut p,
            Run {
                text: "[C1]".into(),
                link: Some("#comment".into()),
                comment: true,
                ..Default::default()
            },
        );
        f.end(&mut p);
        assert_eq!(p.runs[0].link.as_deref(), Some("test"));
        assert_eq!(p.runs[1].link.as_deref(), Some("#comment"))
    }
}
