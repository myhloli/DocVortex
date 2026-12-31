//! 跨库读写验证，使用基线 MTEF、EMF、WMF、真实文档图片和打包字体。
use anyhow::{Context, Result, ensure};
use docvortex_pdfium::PdfDocument;
use krilla::{
    Document,
    action::{Action, LinkAction},
    annotation::{Annotation, LinkAnnotation, Target},
    geom::{PathBuilder, Point, Rect, Size, Transform},
    image::Image,
    page::PageSettings,
    paint::Fill,
    text::{Font, TextDirection},
};
use krilla_svg::SurfaceExt;
use std::fs;

/// 解析真实 TeX 文本，记录各公式路径的语义及警告，检查分式、根号和上标。
fn formulas() -> Result<String> {
    let sample = fs::read_to_string("output/oracle/source/tests/fixtures/tex/sample.tex")?;
    let tree = mitex_parser::parse_without_macro(
        &sample,
        mitex_parser::CommandSpec::new(Default::default()),
    );
    ensure!(
        tree.descendants()
            .filter(|n| n.kind() == mitex_parser::syntax::SyntaxKind::ItemFormula)
            .count()
            == 2
    );
    fs::write("output/m1-tree.txt", format!("{tree:#?}"))?;
    let input = r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}";
    let expr = mathema::from_latex(input)?;
    let mathml = expr.to_mathml()?;
    let omml = expr.to_omml()?;
    ensure!(mathml.contains("<mfrac") && mathml.contains("<msqrt") && mathml.contains("<msup"));
    ensure!(omml.contains("<m:f>") && omml.contains("<m:rad>") && omml.contains("<m:sSup>"));
    let mtef = fs::read("tests/fixtures/m1/quadratic.mtef")?;
    for (format, value) in [
        ("mathml", mathema::from_mathml(&mathml)?),
        ("omml", mathema::from_omml(&omml)?),
        ("mtef", mathema::from_mtef_bytes(&mtef)?),
    ] {
        let tex = value.to_latex()?;
        println!("{format} {tex}");
        ensure!(tex.contains(r"\frac") && tex.contains(r"\sqrt"));
    }
    let (svg, diag) = expr.to_svg_with_diagnostics()?;
    ensure!(svg.contains("<path") && diag.is_empty(), "{diag:?}");
    fs::write("output/m1.svg", &svg)?;
    Ok(svg)
}

/// 生成带中文、可点击链接、表格、矢量公式、位图的单页文档。
fn create_pdf(svg: &str) -> Result<Vec<u8>> {
    let font = Font::new(
        fs::read("resources/fonts/DroidSansFallbackFull.ttf")?.into(),
        0,
    )
    .context("font")?;
    let mut doc = Document::new();
    let mut page = doc.start_page_with(PageSettings::from_wh(480., 320.).unwrap());
    let target = Target::Action(Action::Link(LinkAction::new("https://example.org/".into())));
    page.add_annotation(Annotation::new_link(
        LinkAnnotation::new(Rect::from_xywh(32., 22., 150., 24.).unwrap(), target),
        None,
    ));
    {
        let mut surface = page.surface();
        surface.set_fill(Some(Fill::default()));
        for (x, y, size, text) in [
            (32., 42., 21., "文档转换验证"),
            (48., 90., 15., "类型"),
            (168., 90., 15., "内容"),
            (48., 152., 15., "矢量公式"),
            (48., 243., 15., "图片样本"),
        ] {
            surface.draw_text(
                Point::from_xy(x, y),
                font.clone(),
                size,
                text,
                false,
                TextDirection::Auto,
            );
        }
        for (x, y, w, h) in [
            (32., 64., 416., 1.),
            (32., 103., 416., 1.),
            (32., 192., 416., 1.),
            (32., 281., 416., 1.),
            (32., 64., 1., 218.),
            (145., 64., 1., 218.),
            (447., 64., 1., 218.),
        ] {
            let mut path = PathBuilder::new();
            path.push_rect(Rect::from_xywh(x, y, w, h).unwrap());
            surface.draw_path(&path.finish().unwrap());
        }
        let tree = usvg::Tree::from_str(svg, &usvg::Options::default())?;
        let scale = (250. / tree.size().width()).min(65. / tree.size().height());
        surface.push_transform(&Transform::from_translate(168., 115.));
        surface
            .draw_svg(
                &tree,
                Size::from_wh(scale * tree.size().width(), scale * tree.size().height()).unwrap(),
                Default::default(),
            )
            .context("svg")?;
        surface.pop();
        let image = Image::from_webp(
            fs::read("output/oracle/reference/matrix-pdf/bundle/images/page_1_equation_5.webp")?
                .into(),
            true,
        )
        .map_err(anyhow::Error::msg)?;
        let (w, h) = (image.size().0 as f32, image.size().1 as f32);
        let scale = (250. / w).min(65. / h);
        surface.push_transform(&Transform::from_translate(168., 237. - h * scale / 2.));
        surface.draw_image(image, Size::from_wh(scale * w, scale * h).unwrap());
        surface.pop();
    }
    drop(page);
    doc.finish().map_err(|e| anyhow::anyhow!("{e:?}"))
}

/// 使用独立对象树和渲染库验证相同产物，同时覆盖无效输入、越界和并发释放。
fn readback(data: Vec<u8>) -> Result<()> {
    let parsed = lopdf::Document::load_mem(&data)?;
    let pages = parsed.get_pages();
    ensure!(pages.len() == 1);
    let annotations = parsed.get_page_annotations(pages[&1])?;
    ensure!(annotations.len() == 1);
    ensure!(annotations[0].get(b"A")?.as_dict()?.get(b"URI")?.as_str()? == b"https://example.org/");
    ensure!(
        PdfDocument::open(Vec::<u8>::new()).is_err()
            && PdfDocument::open(b"broken".to_vec()).is_err()
    );
    let document = PdfDocument::open(data.clone())?;
    ensure!(document.page(1).is_err());
    let page = document.page(0)?;
    ensure!(page.render(0.).is_err() && page.render(f64::NAN).is_err());
    ensure!(page.render_region([10, 10], [6, 5, 8, 5]).is_err());
    let text = page
        .text_snapshot()?
        .records
        .iter()
        .filter_map(|r| char::from_u32(r.0))
        .collect::<String>();
    println!(
        "{text:?} paths={} images={}",
        page.objects(2)?.len(),
        page.objects(3)?.len()
    );
    ensure!(text.contains("文档转换验证") && text.contains("矢量公式"));
    ensure!(page.objects(2)?.len() > 7 && page.objects(3)?.len() == 1);
    let pixels = page.render(1.)?.data;
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                for _ in 0..3 {
                    let doc = PdfDocument::open(data.clone()).unwrap();
                    assert_eq!(doc.page(0).unwrap().render(1.).unwrap().data, pixels);
                }
            });
        }
    });
    Ok(())
}

/// 只使用独立 SDK 的公开接口，检查 Office 需要的 SVG、后备图、栅格和部分支持诊断。
fn metafiles() -> Result<()> {
    use metafile_render::{MetafileOutputFormat, RenderOptions, render_metafile};
    for (name, side, partial) in [
        ("basic.wmf", 200, false),
        ("geometry-only.emf", 531, false),
        ("fallback-only.emf", 531, true),
    ] {
        let source = fs::read(format!("tests/fixtures/m1/{name}"))?;
        for output_format in [MetafileOutputFormat::Svg, MetafileOutputFormat::Png] {
            let result = render_metafile(
                &source,
                RenderOptions {
                    output_format,
                    ..Default::default()
                },
            )?;
            ensure!((result.width, result.height, result.partial) == (side, side, partial));
            let codes = result
                .diagnostics
                .iter()
                .map(|d| d.code)
                .collect::<Vec<_>>();
            if partial {
                ensure!(
                    codes
                        == [
                            "emfplus_brush_approximation",
                            "emfplus_brush_approximation",
                            "emfplus_brush_approximation",
                            "emfplus_unsupported_brush"
                        ]
                );
            } else {
                ensure!(codes.is_empty());
            }
            if output_format == MetafileOutputFormat::Svg {
                let (fallback, width, height) =
                    docvortex_common::assets::extract_generated_svg_fallback(&result.data)?;
                ensure!((width, height) == (side, side));
                ensure!(fallback.starts_with(b"\x89PNG\r\n\x1a\n"));
                let text = std::str::from_utf8(&result.data)?;
                ensure!(
                    text.contains("metafile-render-raster-fallback")
                        && text.contains("iVBORw0KGgo")
                );
                let tree = usvg::Tree::from_str(text, &usvg::Options::default())?;
                ensure!(!tree.root().children().is_empty());
            } else {
                ensure!(result.data.starts_with(b"\x89PNG\r\n\x1a\n"));
            }
            println!("{name} {:?} {side}x{side} {codes:?}", result.output_format);
        }
    }
    Ok(())
}

/// 串联技术验证，确保二进制重新打开后保留关键语义。
fn main() -> Result<()> {
    metafiles()?;
    let svg = formulas()?;

    let data = create_pdf(&svg)?;
    fs::write("output/m1.pdf", &data)?;
    readback(data)
}
