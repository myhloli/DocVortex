//! 只对当前文档中含义明确的公式使用受限语义投影。
//! 参数和宏体始终交给同一 LatexWalker，保留与公式相互独立的预算。
use super::*;
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};
use tex2word_latexwalker::SpecialsSpec;
mod definitions;
mod render;
use definitions::Definitions;

#[derive(serde::Deserialize)]
struct Vocabulary {
    commands: HashSet<String>,
    greek: HashSet<String>,
    accents: HashSet<String>,
    fonts: HashSet<String>,
    text: HashSet<String>,
    plain: HashSet<String>,
    args: HashMap<String, String>,
    environments: HashSet<String>,
}
static VOCAB: LazyLock<Vocabulary> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../../resources/math/tex-vocabulary.json"
    ))
    .expect("已验证的数学词表")
});
/// 只注册有确定参数形状的命令，按原始定义顺序覆盖，无动态执行。
fn context(defs: &Definitions) -> Arc<ContextDb> {
    let mut db = ContextDb::new();
    let macros = VOCAB
        .text
        .iter()
        .chain(&VOCAB.fonts)
        .map(|name| MacroSpec::new(name, "{"))
        .chain([
            MacroSpec::new("operatorname", "*{"),
            MacroSpec::new("label", "{"),
            MacroSpec::new("ensuremath", "{"),
        ])
        .chain(
            VOCAB
                .args
                .iter()
                .map(|(name, spec)| MacroSpec::new(name, spec.clone())),
        )
        .chain(
            defs.macros
                .iter()
                .map(|(name, d)| MacroSpec::new(name, "{".repeat(d.count))),
        );
    db.add_context_category(
        "local-math",
        macros,
        [],
        (1..=9).map(|i| SpecialsSpec {
            specials_chars: format!("#{i}"),
        }),
        false,
    );
    Arc::new(db)
}
#[derive(Debug)]
enum Failure {
    Preserve,
    Limit,
}
use Failure::*;
type Attempt<T> = std::result::Result<T, Failure>;
struct Math<'a> {
    defs: &'a Definitions,
    context: Arc<ContextDb>,
    warnings: &'a mut Warnings,
    position: usize,
    steps: usize,
    remaining: usize,
    max_chars: usize,
    depth: usize,
}
impl Math<'_> {
    /// 整本文档共享工作量上限，耗尽后只保留需要展开的原式。
    fn charge(&mut self, count: usize) -> Attempt<()> {
        let Some(next) = self.remaining.checked_sub(count) else {
            self.remaining = 0;
            return Err(Limit);
        };
        self.remaining = next;
        Ok(())
    }
    /// 数学上下文关闭默认命令参数，禁止猜测特殊字符重定义和隐式编码。
    fn parse(&mut self, source: &str) -> Attempt<Vec<Node>> {
        self.steps += 1;
        let length = source.chars().count();
        self.charge(length)?;
        if length > self.max_chars || self.steps > limit("tex.math._MAX_CALLS", 256) {
            return Err(Limit);
        }
        if source.contains("^^") {
            return Err(Preserve);
        }
        let (nodes, _, size) = LatexWalker::new(source, self.context.clone())
            .strict(300_000, 330)
            .get_latex_nodes(0, &Stop::default(), &ParsingState::default())
            .map_err(|e| match e {
                WalkError::Limit { .. } => Limit,
                _ => Preserve,
            })?;
        if size != source.len() {
            return Err(Preserve);
        }
        Ok(nodes)
    }
    /// 原子化替换单个数学表达式，任一语义边界不确定时整式保持原状。
    fn normalize(&mut self, src: &str, pos: usize, display: bool) -> Option<String> {
        static COMMAND: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\\([A-Za-z]+|\*)").unwrap());
        let project = display
            && (src.contains(r"\label")
                || src.starts_with(r"\begin{eqnarray")
                || src.starts_with(r"\begin{multline"));
        if !project
            && !COMMAND
                .captures_iter(src)
                .any(|c| self.defs.macros.contains_key(&c[1]) || VOCAB.plain.contains(&c[1]))
        {
            return None;
        }
        self.position = pos;
        self.steps = 0;
        let result = self
            .parse(src)
            .and_then(|nodes| self.render(&nodes, &[], &[]));
        match result {
            Ok(value) if project => docvortex_common::content::tex::portable_display(value.trim()),
            Ok(value) if !value.trim().is_empty() => Some(value.trim().to_owned()),
            Err(Limit) => {
                self.warnings.warn(
                    "tex_math_limit",
                    "Math expansion limit reached; the original formula was retained.",
                );
                None
            }
            _ => None,
        }
    }
}
/// 完成所有公式后才组装表格。临时位置一律从原始协议中移除。
pub(super) fn finish(
    blocks: &mut [Value],
    mut preamble: Vec<Node>,
    mut nodes: Vec<Node>,
    warnings: &mut Warnings,
) {
    let mut defs = Definitions::default();
    // 相同作用域的条件语义必须跨越正文入口。
    preamble.append(&mut nodes);
    defs.collect(&preamble, true);
    drop(preamble);
    let mut math = Math {
        defs: &defs,
        context: context(&defs),
        warnings,
        position: 0,
        steps: 0,
        depth: 0,
        remaining: limit("tex.math._MAX_WORK", 8 << 20),
        max_chars: limit("tex.math._MAX_FORMULA", 20_000),
    };
    inline::formulas(blocks, &mut |n| {
        let Some(pos) = n
            .as_object_mut()
            .and_then(|m| m.remove("_tex_pos"))
            .and_then(|v| v.as_u64())
        else {
            return;
        };
        if let Some(value) = math.normalize(
            n["content"].as_str().unwrap_or(""),
            pos as usize,
            n["type"] == "equation",
        ) {
            n["content"] = value.into()
        }
    });
    for block in blocks {
        if block["type"] == "table"
            && let Some(parts) = block["content"].as_array()
        {
            block["content"] = table::html(parts).into()
        }
    }
}
