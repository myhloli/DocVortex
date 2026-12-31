use docvortex::{
    Diagnostic, DocumentError, JsonOptions, ParseOptions, PdfDocument, Source, extract_metadata,
    parse, set_runtime_dir,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// 按原顺序写出诊断码、页号和消息，不要求调用方直接依赖序列化框架。
fn diagnostics(list: &[Diagnostic]) -> String {
    list.iter()
        .map(|x| {
            format!(
                "{}\0{}\0{}\0",
                x.code,
                x.page_index.map(|p| p.to_string()).unwrap_or_default(),
                x.message
            )
        })
        .collect()
}
/// 按 SDK 的三个稳定错误字段保存公开拒绝结果。
fn error(t: &Path, e: DocumentError) {
    fs::write(
        t,
        format!("{}\0{}\0{}", e.code, e.param.unwrap_or_default(), e.message),
    )
    .unwrap();
}
/// 使用同一原件调用独立的属性入口和正文入口，各自保留可能出现的错误。
fn check<'a>(get: impl Fn() -> Source<'a>, cfg: ParseOptions, out: &Path) {
    fs::create_dir(out).unwrap();
    match extract_metadata(get(), cfg.metadata_options()) {
        Ok(m) => {
            fs::write(
                out.join("metadata"),
                m.metadata.to_dict(JsonOptions::FULL).to_string(),
            )
            .unwrap();
            fs::write(out.join("suffix"), m.source_file_suffix.unwrap_or_default()).unwrap();
            fs::write(out.join("diagnostics"), diagnostics(&m.diagnostics)).unwrap();
        }
        Err(e) => error(&out.join("metadata_error"), e),
    };
    match parse(get(), cfg) {
        Ok(doc) => {
            if let Err(e) = doc.save_bundle(out.join("bundle"), false) {
                error(&out.join("bundle_error"), e);
                fs::write(
                    out.join("raw_middle"),
                    doc.middle_json.to_json(JsonOptions::FULL).unwrap(),
                )
                .unwrap();
                fs::write(
                    out.join("raw_model"),
                    doc.model_json
                        .as_ref()
                        .unwrap()
                        .to_json(JsonOptions::FULL)
                        .unwrap(),
                )
                .unwrap();
                let mut names = Vec::new();
                for (i, (n, v)) in doc.assets.iter().enumerate() {
                    fs::write(out.join(format!("asset-{i}")), v).unwrap();
                    names.push(n);
                }
                fs::write(out.join("raw_assets"), names.join("\0")).unwrap();
            }
            fs::write(out.join("parse_diagnostics"), diagnostics(&doc.diagnostics)).unwrap();
        }
        Err(e) => error(&out.join("parse_error"), e),
    };
}
/// 读取清单中的真实文件、仅字节输入或已打开的 PDF，校验 SDK 是否保持 PDF 原所有权。
fn main() {
    set_runtime_dir(PathBuf::from(std::env::args_os().nth(1).unwrap())).unwrap();
    for line in fs::read_to_string("tasks.tsv").unwrap().lines() {
        let f: Vec<_> = line.split('\t').collect();
        let (src, out) = (Path::new(f[1]), Path::new("observed").join(f[0]));
        let cfg = ParseOptions {
            file_suffix: (f[3] != "*").then(|| f[3].to_owned()),
            page_range: f[4].to_owned(),
            parse_mode: f[5].to_owned(),
            pdf_structure: f[6].to_owned(),
            keep_model_json: true,
            ..Default::default()
        };
        match f[2] {
            "path" => check(|| src.into(), cfg, &out),
            "bytes" => {
                let data = fs::read(src).unwrap();
                check(|| data.as_slice().into(), cfg, &out);
            }
            "open" => {
                let doc = PdfDocument::from_path(src).unwrap();
                let n = doc.page_count();
                check(|| (&doc).into(), cfg, &out);
                assert_eq!(doc.page_count(), n);
                doc.page(0).unwrap();
            }
            _ => unreachable!(),
        }
        println!("{}", f[0]);
    }
}
