//! 原生 PDF 页接口逐字段对照。每个差异保留双方可定位的路径和完整 Rust 输出，成功时释放该页数据。
use docvortex_pdf::PdfDocument;
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
#[path = "support/diff.rs"]
mod diff;
use diff::{difference, load};
struct Audit {
    group: PathBuf,
    failed: Vec<Value>,
    totals: BTreeMap<String, usize>,
    checks: Vec<String>,
}
impl Audit {
    /// 核验整个接口结果。数值按准确浮点比较，不对角度、字体、字框或来源做规约。
    fn compare(&mut self, key: &str, n: usize, label: &str, expected: &Value, actual: Value) {
        *self.totals.entry(label.to_string()).or_default() += 1;
        if *expected == actual {
            return;
        }
        let delta = difference(expected, &actual);
        if self.failed.len() < 16 {
            eprintln!("diff {key} {n} {label} {delta}")
        }
        self.failed.push(json!([key, n, label, delta]));
        let folder = self.group.join("rust").join(key).join(n.to_string());
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{label}.json.zlib"));
        let mut out = ZlibEncoder::new(fs::File::create(path).unwrap(), Compression::fast());
        out.write_all(&serde_json::to_vec(&actual).unwrap())
            .unwrap();
        out.finish().unwrap();
    }
    /// 成功证据由独立的基线压缩记录提供，每次只加载当前接口和当前页。
    fn page(&mut self, key: &str, n: usize, label: &str, v: Value) {
        let file = self
            .group
            .join(key)
            .join(n.to_string())
            .join(format!("{label}.json.zlib"));
        let old: Value =
            serde_json::from_reader(ZlibDecoder::new(fs::File::open(file).unwrap())).unwrap();
        self.compare(key, n, label, &old, v)
    }
    /// 在相同文档上重复借用并获取快照，校验字符数量、索引和是否保留扩展字段。
    fn check(&mut self, row: &Value) {
        let path = row["path"].as_str().unwrap();
        let key = row["key"].as_str().unwrap();
        let bytes = fs::read(path).unwrap();
        assert_eq!(row["sha"], hex::encode(Sha256::digest(&bytes)));
        let doc = PdfDocument::open(bytes).unwrap();
        self.compare(
            key,
            0,
            "page_count",
            &row["page_count"],
            json!(doc.page_count()),
        );
        self.compare(
            key,
            0,
            "metadata",
            &row["metadata"],
            json!(doc.metadata().unwrap()),
        );
        let mut retained = None;
        for (n, ref_page) in row["pages"].as_array().unwrap().iter().enumerate() {
            let page = doc.page(n).unwrap();
            self.compare(key, n, "size", &ref_page["size"], json!(page.size()));
            self.compare(
                key,
                n,
                "rotation",
                &ref_page["rotation"],
                json!(page.rotation()),
            );
            self.compare(
                key,
                n,
                "count",
                &ref_page["count"],
                json!(doc.page_char_count(n).unwrap()),
            );
            if self.checks.iter().any(|c| c == "raster") {
                let file = self
                    .group
                    .join(key)
                    .join(n.to_string())
                    .join("raster.json.zlib");
                let expected: Value =
                    serde_json::from_reader(ZlibDecoder::new(fs::File::open(file).unwrap()))
                        .unwrap();
                let detail = expected.get("base64").is_some();
                let v = raster_evidence(&doc, &page, detail);
                *self.totals.entry("pixels".into()).or_default() +=
                    v["adaptive"][0].as_u64().unwrap() as usize
                        * v["adaptive"][1].as_u64().unwrap() as usize;
                *self.totals.entry("encoded".into()).or_default() += usize::from(detail);
                self.compare(key, n, "raster", &expected, v);
            }
            if self.checks.iter().any(|c| c == "snapshots") {
                let s = page.get_snapshot(false).unwrap();
                let visible = doc.get_page_snapshot(n, true).unwrap();
                assert!(std::sync::Arc::ptr_eq(
                    &s,
                    &doc.get_page_snapshot(n, false).unwrap()
                ));
                assert!(!std::sync::Arc::ptr_eq(&s, &visible));
                s.validate_page(&page).unwrap();
                assert_eq!(s.rotation, page.rotation());
                assert_eq!(s.page_size, page.size());
                self.page(key, n, "vector", json!(s.vector_geometry()));
                self.page(key, n, "links", json!(s.link_annotations()));
                for (name, snap) in [("text", &s), ("visible", &visible)] {
                    let mut data = snap.text_geometry();
                    self.page(
                        key,
                        n,
                        name,
                        json!({"text":data,"unicode":snap.unicode_map_error_indices()}),
                    );
                    data.chars.clear();
                    assert_eq!(
                        snap.text_geometry().chars.len(),
                        ref_page[format!("{name}_chars")].as_u64().unwrap() as usize
                    );
                    self.page(
                        key,
                        n,
                        &format!("{name}_lines"),
                        json!(snap.get_lines(0.7, 0.1).unwrap()),
                    );
                }
                if n == 0 {
                    let other = PdfDocument::open(doc.bytes()).unwrap();
                    assert!(s.validate_page(&other.page(0).unwrap()).is_err());
                    retained = Some(s);
                } else if let Some(first) = &retained {
                    assert!(first.validate_page(&page).is_err())
                }
            }
            if self.checks.iter().any(|c| c == "isolation") {
                let size = page.size();
                let scale = (512. / size[0].max(size[1])).min(1.);
                let before = page.render(scale).unwrap();
                let full = [before.width, before.height];
                let region = [0, 0, full[0], full[1]];
                let nodes = page.page_nodes(15).unwrap();
                if let Some(node) = nodes.iter().find(|node| node.active()) {
                    let probe = page
                        .render_isolated(full, region, true, &[node, node])
                        .unwrap();
                    assert_eq!(probe.len(), full[0] as usize * full[1] as usize * 4);
                    assert!(node.active());
                    assert!(page.render_isolated(full, [0; 4], false, &[node]).is_err());
                    assert!(node.active());
                    *self.totals.entry("isolated".into()).or_default() += 1;
                }
                let _items = page.get_page_objects().unwrap();
                assert_eq!(before.data, page.render(scale).unwrap().data, "{key} {n}");
                *self.totals.entry("restored".into()).or_default() += 1;
            }
            if self.checks.iter().any(|c| c == "images") {
                let items = page.get_page_objects().unwrap();
                *self.totals.entry("image_count".into()).or_default() += items.image_infos.len();
                self.page(key, n, "objects", json!(items));
                if ref_page.get("images_direct").is_some() {
                    self.page(key,n,"images_direct",json!({"bboxes":doc.get_page_image_bboxes(n).unwrap(),"infos":doc.get_page_image_infos(n).unwrap()}));
                }
            }
            if self.checks.iter().any(|c| c == "forms") {
                let forms = page.get_form_geometry().unwrap();
                assert_eq!(forms.form_bboxes, doc.get_page_form_bboxes(n).unwrap());
                *self.totals.entry("form_count".into()).or_default() += forms.form_infos.len();
                let file = self
                    .group
                    .join(key)
                    .join(n.to_string())
                    .join("objects.json.zlib");
                let old: Value =
                    serde_json::from_reader(ZlibDecoder::new(fs::File::open(file).unwrap()))
                        .unwrap();
                self.compare(
                    key,
                    n,
                    "form_bboxes",
                    &old["form_bboxes"],
                    json!(forms.form_bboxes),
                );
                self.compare(
                    key,
                    n,
                    "form_infos",
                    &old["form_infos"],
                    json!(forms.form_infos),
                );
            }
            if self.checks.iter().any(|c| c == "links") {
                let links = page.get_link_annotations().unwrap();
                *self.totals.entry("link_count".into()).or_default() += links.len();
                self.page(key, n, "links", json!(links));
                let sig = doc.get_page_signature_bboxes(n).unwrap();
                *self.totals.entry("signature_count".into()).or_default() += sig.len();
                let file = self
                    .group
                    .join(key)
                    .join(n.to_string())
                    .join("objects.json.zlib");
                let old: Value =
                    serde_json::from_reader(ZlibDecoder::new(fs::File::open(file).unwrap()))
                        .unwrap();
                self.compare(key, n, "signatures", &old["signature_bboxes"], json!(sig));
            }
            if self.checks.iter().any(|c| c == "vector") {
                let v = page.get_vector_geometry().unwrap();
                *self.totals.entry("drawings".into()).or_default() += v.drawing_lines.len();
                *self.totals.entry("paths".into()).or_default() += v.path_infos.len();
                assert_eq!(v.drawing_lines, doc.get_page_drawing_lines(n).unwrap());
                assert_eq!(v.path_infos, doc.get_page_path_infos(n).unwrap());
                self.page(key, n, "vector", json!(v));
            }
            if self.checks.iter().any(|c| c == "lines") {
                for (name, visible) in [("text", false), ("visible", true)] {
                    let s = page.get_text_snapshot(visible).unwrap();
                    let lines = s.get_lines(0.7, 0.1).unwrap();
                    *self.totals.entry(format!("{name}_line_count")).or_default() += lines.len();
                    self.page(key, n, &format!("{name}_lines"), json!(lines));
                    let k = format!("{name}_direct_lines");
                    if ref_page.get(&k).is_some() {
                        self.page(key, n, &k, json!(doc.get_page_lines(n, visible).unwrap()));
                    }
                }
            }
            if self.checks.iter().any(|c| c == "text") {
                for (name, visible) in [("text", false), ("visible", true)] {
                    let s = page.get_text_snapshot(visible).unwrap();
                    assert_eq!(s.raw_char_count(), page.get_char_count().unwrap());
                    let geo = s.text_geometry();
                    *self.totals.entry(format!("{name}_chars")).or_default() += geo.chars.len();
                    self.page(
                        key,
                        n,
                        name,
                        json!({"text":geo,"unicode":s.unicode_map_error_indices()}),
                    );
                    let k = format!("{name}_simple");
                    if ref_page.get(&k).is_some() {
                        self.page(key, n, &k, json!(page.get_chars(visible).unwrap()))
                    }
                }
            }
        }
        drop(doc);
        if let Some(s) = retained {
            self.page(
                key,
                0,
                "text",
                json!({"text":s.text_geometry(),"unicode":s.unicode_map_error_indices()}),
            );
            self.page(key, 0, "vector", json!(s.vector_geometry()));
            self.page(key, 0, "links", json!(s.link_annotations()));
            *self.totals.entry("after_close".into()).or_default() += 1;
        }
    }
}
/// 限定分组与接口，可选只跑指定文档。完整组才写正式验收记录。
fn main() {
    let mut args = std::env::args().skip(1);
    let group = args.next().unwrap_or("fixed".into());
    let checks = args.next().unwrap_or("text".into());
    let keys = args.collect::<Vec<_>>();
    let base = Path::new("output/native/pdf").join(&group);
    let documents = load(&base.join("index.json"));
    let mut audit = Audit {
        group: base.clone(),
        failed: vec![],
        totals: BTreeMap::new(),
        checks: checks.split(',').map(str::to_owned).collect(),
    };
    for row in documents.as_array().unwrap() {
        if !keys.is_empty() && !keys.iter().any(|k| row["key"] == *k) {
            continue;
        }
        if row.get("error").is_some() {
            panic!("unhandled baseline error {row}")
        }
        audit.check(row);
        eprintln!(
            "{} completed, {} differences",
            row["key"],
            audit.failed.len()
        );
    }
    let report =
        json!({"group":group,"checks":checks,"totals":audit.totals,"failures":audit.failed});
    if keys.is_empty() {
        fs::write(
            base.join(format!("report-{checks}.json")),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap()
    }
    println!(
        "{group} {checks} {} {} failures",
        report["totals"],
        audit.failed.len()
    );
    if !audit.failed.is_empty() {
        std::process::exit(1)
    }
}

/// 使用通道原始顺序记录完整像素的长度和指纹。
fn pixels(image: &docvortex_image::ImageArray) -> Value {
    json!([
        image.width(),
        image.height(),
        image.pixels().len(),
        hex::encode(Sha256::digest(image.pixels()))
    ])
}
/// 在选定页上额外核验编码、补边、模型框和缩放。预览和自动放大使用不同的公共接口。
fn raster_evidence(doc: &PdfDocument, page: &docvortex_pdf::PdfPage<'_>, detail: bool) -> Value {
    use docvortex_pdf::{images::*, raster::*};
    let opts = RasterOptions::default();
    let size = [page.geometry.width, page.geometry.height];
    let choices = [
        opts,
        RasterOptions {
            dpi: Some(110),
            auto_upscale: Some(false),
            ..opts
        },
        RasterOptions {
            dpi: Some(200),
            max_upscale_dpi: Some(320),
            ..opts
        },
        RasterOptions {
            dpi: Some(72),
            auto_upscale: Some(true),
            max_upscale_dpi: Some(240),
            ..opts
        },
        RasterOptions {
            dpi: Some(260),
            max_width_or_height: 980,
            ..opts
        },
    ];
    let scales = choices.map(|cfg| {
        json!([
            compute_render_scale(size, cfg, None),
            resolve_page_render_scale(page, cfg),
            estimate_page_image_bytes(size, cfg)
        ])
    });
    let adaptive = page_to_image(page, opts).unwrap();
    assert_eq!(adaptive.scale, scales[0][1].as_f64().unwrap());
    let adaptive = pixels(&adaptive.image);
    let n = page.index;
    let preview = doc.render_page(n, Some(0.625)).unwrap();
    let mut explicit = pixels(&preview.image);
    explicit
        .as_array_mut()
        .unwrap()
        .insert(0, json!(preview.scale));
    let mut info = json!({"size":size,"scales":scales,"explicit":explicit,"adaptive":adaptive});
    if detail {
        let rendered = pdf_page_to_image(
            page,
            RasterOptions {
                dpi: Some(72),
                auto_upscale: Some(false),
                ..opts
            },
            ImageType::Base64,
        )
        .unwrap();
        let PageImageData::Base64(data) = rendered.data else {
            panic!()
        };
        info["base64"] = json!([
            rendered.scale,
            data.len(),
            hex::encode(Sha256::digest(&data))
        ]);
        let boxes = [
            [1.1, 2.3, 12.1, 21.],
            [-1.2, -4., 7., 8.],
            [100., 100., 99., 101.],
            [0., 3., 1., 3.],
        ];
        info["crop"] = json!(boxes.map(|b| [
            pixels(&get_crop_img(b, &preview.image, 1.25).unwrap()),
            pixels(&get_crop_np_img(b, &preview.image, 1.25).unwrap())
        ]));
        let (img, pos) = crop_img([-1.25, 3.2, 21.75, 42.1], &preview.image, [3, 2]).unwrap();
        info["paste"] = json!([pixels(&img), pos]);
        let rect = [0.125, 0.3, 0.717, 0.702];
        info["exports"] = json!(["jpeg", "png", "webp"].map(|fmt| {
            match doc.render_image(n, Some(rect), fmt.parse().unwrap(), Some(0.625)) {
                Ok(art) => json!([
                    fmt,
                    art.width,
                    art.height,
                    art.data.len(),
                    hex::encode(Sha256::digest(&art.data))
                ]),
                Err(e) => json!([fmt, e.to_string()]),
            }
        }));
        let crop = doc.crop_image(rect, n).unwrap();
        info["jpeg"] = json!([crop.len(), hex::encode(Sha256::digest(&crop))]);
    }
    info
}
