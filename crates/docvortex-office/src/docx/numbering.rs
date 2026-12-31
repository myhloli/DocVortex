//! 抽象编号、具体列表及重启计数。编号跨页连续，层级栈随正文边界重置。
use super::*;
#[derive(Default)]
struct Level {
    id: i64,
    style: String,
    start: i64,
    ordered: bool,
}
#[derive(Default)]
pub(super) struct Numbering {
    abstract_levels: HashMap<i64, Vec<Level>>,
    instances: HashMap<i64, i64>,
    starts: HashMap<(i64, i64), i64>,
    counters: HashMap<(i64, i64), i64>,
    pub headings: HashSet<i64>,
}
impl Numbering {
    /// 单独索引具体编号的起点覆盖和抽象编号的层级定义。
    pub fn read(xml: &str) -> Result<Self> {
        let mut out = Self::default();
        if xml.is_empty() {
            return Ok(out);
        }
        let doc = opc::parse(xml)?;
        for n in doc.root_element().children() {
            match n.name() {
                "abstractNum" => {
                    if let Some(key) = n.number("abstractNumId") {
                        let levels = n
                            .children()
                            .filter(|v| v.name() == "lvl")
                            .filter_map(|level| {
                                Some(Level {
                                    id: level.number("ilvl")?,
                                    style: level.value("pStyle").unwrap_or_default().to_owned(),
                                    start: level
                                        .value("start")
                                        .and_then(|v| v.parse().ok())
                                        .unwrap_or(1),
                                    ordered: matches!(
                                        level.value("numFmt"),
                                        Some(
                                            "decimal"
                                                | "lowerRoman"
                                                | "upperRoman"
                                                | "lowerLetter"
                                                | "upperLetter"
                                                | "decimalZero"
                                        )
                                    ),
                                })
                            })
                            .collect();
                        out.abstract_levels.insert(key, levels);
                    }
                }
                "num" => {
                    if let Some(id) = n.number("numId") {
                        if let Some(key) = n.value("abstractNumId").and_then(|s| s.parse().ok()) {
                            out.instances.insert(id, key);
                        }
                        for v in n.children().filter(|n| n.name() == "lvlOverride") {
                            if let (Some(l), Some(start)) =
                                (v.number("ilvl"), v.value("startOverride"))
                            {
                                out.starts.insert((id, l), start.parse().unwrap_or(1));
                            }
                        }
                    }
                }
                _ => (),
            }
        }
        Ok(out)
    }
    /// 先用段落的显式层级，再查编号中与继承链相符的首个样式。
    pub fn item(&self, p: &Paragraph) -> Option<(i64, i64, bool)> {
        let id = p.num.id?;
        let levels = self
            .instances
            .get(&id)
            .and_then(|k| self.abstract_levels.get(k))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let level = p.num.level.or_else(|| {
            levels
                .iter()
                .find(|l| !l.style.is_empty() && p.style_ids.contains(&l.style))
                .map(|l| l.id)
        })?;
        Some((id, level, levels.iter().any(|l| l.id == level && l.ordered)))
    }
    /// 根据非空正文是否隔开同一多级列表识别章节标题，使用段落位置避免逐个更新编号。
    pub fn detect(&mut self, body: Node<'_, '_>, styles: &Styles) {
        let mut previous = HashMap::new();
        let mut levels = HashMap::<i64, HashSet<i64>>::new();
        let mut epoch = 0usize;
        for n in body.children() {
            if n.name() == "tbl" {
                epoch += 1;
                continue;
            }
            if n.name() != "p" {
                continue;
            }
            let p = styles.paragraph(n);
            if p.title() || fields::raw(n).trim().is_empty() {
                continue;
            }
            if let Some((id, level, _)) = self.item(&p) {
                if previous.insert(id, epoch).is_some_and(|x| x < epoch) {
                    self.headings.insert(id);
                }
                levels.entry(id).or_default().insert(level);
            } else {
                epoch += 1
            }
        }
        self.headings.retain(|k| levels[k].len() > 1);
    }
    /// 每次输出有序项后废弃更深层的旧编号。
    pub fn advance(&mut self, id: i64, level: i64) -> i64 {
        let key = (id, level);
        let start = self
            .starts
            .get(&key)
            .copied()
            .or_else(|| {
                self.instances
                    .get(&id)
                    .and_then(|k| self.abstract_levels.get(k))?
                    .iter()
                    .find(|v| v.id == level)
                    .map(|v| v.start)
            })
            .unwrap_or(1);
        let x = *self
            .counters
            .entry(key)
            .and_modify(|n| *n = n.saturating_add(1))
            .or_insert(start);
        self.counters
            .retain(|&(other, k), _| id != other || k <= level);
        x
    }
}
/// 共享列表和目录层级定位。保存路径索引，允许分组内穿插图片和标题。
#[derive(Default)]
pub(super) struct Stack {
    path: Vec<(i64, usize)>,
    pub id: Option<i64>,
}
impl Stack {
    /// 在当前层级追加文本项，必要时重建根节点，限定嵌套深度。
    pub fn push(
        &mut self,
        page: &mut Vec<Value>,
        id: i64,
        level: i64,
        group: Value,
        item: Value,
    ) -> Result<()> {
        if self.id != Some(id) {
            self.path.clear();
            self.id = Some(id)
        }
        if self.path.last().is_some_and(|q| level < q.0) {
            self.path.truncate(
                self.path
                    .iter()
                    .rposition(|v| v.0 == level)
                    .map_or(0, |x| x + 1),
            );
        }
        if self.path.len() >= 128 {
            return Err(invalid("Word list nesting too deep"));
        }
        let mut children = page;
        for &(_, index) in &self.path {
            children = children
                .get_mut(index)
                .and_then(|v| v.get_mut("content"))
                .and_then(Value::as_array_mut)
                .ok_or_else(|| invalid("Invalid Word list parent"))?;
        }
        if self.path.last().is_none_or(|v| v.0 != level) {
            self.path.push((level, children.len()));
            children.push(group);
            children = children.last_mut().unwrap()["content"]
                .as_array_mut()
                .unwrap();
        }
        children.push(item);
        Ok(())
    }
}
