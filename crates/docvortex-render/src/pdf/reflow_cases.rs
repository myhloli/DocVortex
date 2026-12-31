//! 从上游分页契约恢复手动设定的页底余量与表格参数，仍由正式分页与绘图路径生成成品。
use super::super::{Location, style, table::Template};
use super::*;
use docvortex_schema::{DocumentMetadata, FileSuffix, PageInfo};
use serde_json::Value;
use std::{fs, path::Path};

/// 把旧单测中显式换行的普通标识交给真实段落布局。表格仍从语义网格量高度。
fn item(ctx: &mut Context<'_>, spec: &Value) -> Flow {
    let loc = Location {
        page: 0,
        index: None,
        kind: BlockType::Text,
    };
    let mut f = if spec["kind"] == "table" {
        let grid = Template::parse(spec["html"].as_str().unwrap(), false).unwrap();
        let widths: Vec<f64> = serde_json::from_value(spec["widths"].clone()).unwrap();
        assert!((widths.iter().sum::<f64>() - WIDTH).abs() < 1e-6);
        Flow::table(grid.fixed(
            ctx,
            loc,
            widths,
            serde_json::from_value(spec["pad"].clone()).unwrap(),
            spec["repeat"].as_u64().unwrap() as usize,
        ))
    } else {
        let mut style = match spec["kind"].as_str().unwrap() {
            "DocVortex PDF Body" => style::BODY,
            "DocVortex PDF Heading 2" => style::heading(2),
            "DocVortex PDF Caption" => style::CAPTION,
            "DocVortex PDF Table Cell" => style::CELL,
            name => panic!("未知段落样式 {name}"),
        };
        style.preserve = true;
        ctx.plain(loc, spec["text"].as_str().unwrap(), style)
    };
    f.wrap(WIDTH);
    f
}

/// 固定库的空白占位只影响当前页余量。渲染输入不读取任何预期分页、行高或切点。
#[test]
#[ignore = "需使用 dev/flow_pages.py 生成版面输入"]
fn page_assignments() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/flow-pages");
    let inputs: Vec<Value> =
        serde_json::from_slice(&fs::read(root.join("index.json")).unwrap()).unwrap();
    assert_eq!(inputs.len(), 15);
    let doc = MiddleJson::new(
        DocumentMetadata::new(FileSuffix::Docx, None),
        vec![PageInfo::new(0, vec![]).unwrap()],
        true,
        Default::default(),
    )
    .unwrap();
    for (idx, case) in inputs.iter().enumerate() {
        let r = &case["request"];
        let mut ctx = Context::new(&doc, None, false);
        let mut story = vec![];
        let headings = r["heading"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| item(&mut ctx, s))
            .collect();
        individual(&mut story, headings, false);
        let visible = r["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| item(&mut ctx, s))
            .collect();
        if r["table"] == true {
            tables(&mut story, visible)
        } else {
            individual(&mut story, visible, true)
        }
        let mut canvas = Canvas::new();
        let mut f = Frame {
            canvas: &mut canvas,
            logs: &mut ctx.diagnostics,
            y: 0.,
            after: 0.,
        };
        f.advance();
        f.y = r["space"].as_f64().unwrap();
        place(&mut f, &story).unwrap();
        assert!(ctx.diagnostics.into_vec().is_empty());
        let bytes = canvas.finish("", false).unwrap();
        let name = format!("{idx:03}.pdf");
        assert_eq!(case["name"], name);
        fs::write(root.join("rust").join(name), bytes).unwrap();
    }
}

/// 将多行单元格连同真实表头、注释或后续行交给公开渲染入口。
#[test]
#[ignore = "需要安装固定版用于生成多行单元格输入"]
fn export_long_rows() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/flow-pages");
    let items: Vec<Value> =
        serde_json::from_slice(&fs::read(root.join("public.json")).unwrap()).unwrap();
    for row in items {
        let document = MiddleJson::from_dict(row["request"].clone()).unwrap();
        let (data, logs) =
            crate::render_pdf_with_diagnostics(&document, &crate::PdfRenderOptions::default())
                .unwrap();
        assert!(logs.is_empty());
        let name = row["name"].as_str().unwrap();
        assert_eq!(Path::new(name).file_name().unwrap(), name);
        fs::write(root.join("rust").join(name), data).unwrap();
    }
}
