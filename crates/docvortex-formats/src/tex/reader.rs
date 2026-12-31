//! 自定义规格仅描述 DocVortex 的参数边界，词法、分组、逐字和环境都由 LatexWalker 处理。
use super::*;
use std::sync::LazyLock;
use tex2word_latexwalker::{ArgsParser, EnvironmentSpec, Tok};

pub(super) type Walk<T> = std::result::Result<T, WalkError>;
/// 扩充与固定版相同的命令和环境规格，常规命令沿用解析库默认数据库。
fn context() -> ContextDb {
    let mut context = ContextDb::default_db();
    let macros = [
        ("title", "[{"),
        ("author", "[{"),
        ("thanks", "{"),
        ("footnotemark", "["),
        ("paragraph", "*[{"),
        ("caption", "*[{"),
        ("href", "[{{"),
        ("includepdf", "[{"),
        ("index", "{"),
        ("bibitem", "[{"),
        ("bibliographystyle", "{"),
        ("multicolumn", "{{{"),
        ("multirow", "{{{"),
        ("cline", "{"),
        ("rule", "[{{"),
        ("specialrule", "{{{"),
        ("shortstack", "[{"),
        ("textsuperscript", "{"),
        ("textsubscript", "{"),
        ("DeclarePairedDelimiter", "{{{"),
    ]
    .into_iter()
    .map(|(name, spec)| MacroSpec::new(name, spec))
    .chain([MacroSpec {
        macroname: "cmidrule".into(),
        args_parser: ArgsParser::Cmidrule,
    }]);
    let envs = [
        ("minipage", "[[[{"),
        ("subfigure", "[{"),
        ("tabular", "[{"),
        ("tabular*", "{[{"),
        ("thebibliography", "{"),
    ]
    .into_iter()
    .map(|(name, spec)| EnvironmentSpec::new(name, spec))
    .chain(
        ["lstlisting", "minted", "Verbatim", "verbatim*"]
            .into_iter()
            .map(|name| EnvironmentSpec {
                environmentname: name.into(),
                args_parser: ArgsParser::Code(name),
                is_math_mode: false,
            }),
    );
    context.add_context_category("docvortex", macros, envs, [], true);
    context
}
pub(super) static BODY: LazyLock<Arc<ContextDb>> = LazyLock::new(|| Arc::new(context()));
static PREAMBLE: LazyLock<Arc<ContextDb>> = LazyLock::new(|| {
    let mut db = context();
    db.add_context_category(
        "preamble",
        [
            MacroSpec::new("newif", "{"),
            MacroSpec::new("ifthenelse", "{{{"),
            MacroSpec::new("DeclareMathAlphabet", "{{{{{"),
        ],
        [],
        [],
        true,
    );
    Arc::new(db)
});
/// 解码独立文档，拒绝无效 UTF-8 或 NUL，不访问包含文件和宏包。
fn source(data: &[u8]) -> Result<Arc<str>> {
    if data.len() > limit("tex.reader.MAX_SOURCE_BYTES", 8 << 20) {
        return Err(DocumentError::limit("TeX source exceeds 8 MiB", None));
    }
    let source = std::str::from_utf8(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data))
        .map_err(|_| DocumentError::new("open_failed", "TeX input must be UTF-8", None))?;
    if source.contains('\0') {
        return Err(DocumentError::new(
            "open_failed",
            "TeX input contains null bytes",
            None,
        ));
    }
    Ok(if source.contains('\r') {
        source.replace("\r\n", "\n").replace('\r', "\n").into()
    } else {
        source.into()
    })
}
/// 将构树限额与可恢复语法错误分开，超限不能退化为巨型代码块。
pub(super) fn checked<T>(walk: Walk<T>) -> Result<Option<T>> {
    match walk {
        Ok(value) => Ok(Some(value)),
        Err(WalkError::Limit { depth }) => Err(DocumentError::limit(
            if depth {
                "TeX input is nested too deeply"
            } else {
                "TeX input contains too many nodes"
            },
            None,
        )),
        Err(_) => Ok(None),
    }
}
/// 只为 TeX 分配固定栈空间，解析完成前在调用线程等待，避免依赖宿主线程栈大小。
pub(super) fn read<T: Send>(
    data: &[u8],
    f: impl FnOnce(&mut LatexWalker) -> Result<T> + Send,
) -> Result<T> {
    let text = source(data)?;
    #[cfg(feature = "validation")]
    let limits = crate::validation::snapshot();
    let run = move || {
        let mut walker = LatexWalker::new(text, BODY.clone())
            .strict(limit("tex.reader.MAX_NODES", 300_000), 330);
        f(&mut walker)
    };
    #[cfg(feature = "validation")]
    let run = move || crate::validation::with_limits(limits, run);
    std::thread::scope(|s| {
        let handle = std::thread::Builder::new()
            .name("docvortex-tex".into())
            .stack_size(32 << 20)
            .spawn_scoped(s, run)?;
        handle
            .join()
            .map_err(|_| DocumentError::new("open_failed", "TeX reader failed", None))?
    })
}

#[derive(Default)]
pub(super) struct Header {
    pub declarations: Vec<Node>,
    pub preamble: Vec<Node>,
    pub start: Option<usize>,
}
/// 只扫描导言和正文开头的声明，不因后文有无效语法而丢失可读元数据。
pub(super) fn header(w: &mut LatexWalker) -> Walk<Header> {
    let mut result = Header::default();
    let mut pos = 0;
    let mut in_preamble = false;
    let state = ParsingState::default();
    let one = Stop {
        read_max_nodes: Some(1),
        ..Stop::default()
    };
    while pos < w.source().len() {
        let token = match w.get_token(pos, &[], true, &state) {
            Err(WalkError::EndOfStream { .. }) => break,
            v => v?,
        };
        pos = token.pos + token.len;
        if token.tok == Tok::Comment || token.tok == Tok::Char && token.arg.trim().is_empty() {
            continue;
        }
        if token.tok == Tok::BeginEnv && token.arg == "document" {
            result.start = Some(pos);
            in_preamble = false;
            w.set_context(BODY.clone());
            continue;
        }
        if token.tok == Tok::Macro {
            match token.arg.as_str() {
                "documentclass" | "pdfoutput" => in_preamble = true,
                "title" | "author" | "date" | "keywords" => {
                    w.set_context(BODY.clone());
                    let (nodes, _, size) = w.get_latex_nodes(token.pos, &one, &state)?;
                    result.declarations.extend(nodes);
                    pos = token.pos + size;
                    continue;
                }
                "section" | "chapter" | "maketitle" => break,
                _ => {}
            }
        }
        if !matches!(token.tok, Tok::Macro | Tok::BraceOpen) {
            if in_preamble { continue } else { break }
        }
        w.set_context(if in_preamble {
            PREAMBLE.clone()
        } else {
            BODY.clone()
        });
        match w.get_latex_nodes(token.pos, &one, &state) {
            Ok((nodes, _, size)) => {
                if result.start.is_none() {
                    result.preamble.extend(nodes)
                }
                pos = token.pos + size
            }
            Err(e @ WalkError::Limit { .. }) => return Err(e),
            Err(_) if !in_preamble => break,
            Err(_) => {}
        }
    }
    if result.start.is_none() {
        result.preamble.clear()
    }
    w.set_context(BODY.clone());
    Ok(result)
}
/// 完整文档止于匹配的 document 结束标记；独立片段需被完全消费。
pub(super) fn body(w: &LatexWalker, start: Option<usize>) -> Walk<Vec<Node>> {
    let stop = Stop {
        end_environment: start.map(|_| "document".to_owned()),
        ..Stop::default()
    };
    let (nodes, _, size) =
        w.get_latex_nodes(start.unwrap_or(0), &stop, &ParsingState::default())?;
    if start.is_none() && !w.source()[size..].trim().is_empty() {
        return Err(WalkError::Parse {
            msg: "Incomplete TeX input".into(),
            pos: size,
        });
    }
    Ok(nodes)
}
