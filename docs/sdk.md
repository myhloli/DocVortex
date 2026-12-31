# 在 Rust 程序中使用 DocVortex

独立 SDK 项目可以在进程内解析本地文档，保留页面、正文、表格、公式和资源，再将同一份结果导出多次。使用 Rust 1.100.0，可在 `aarch64-apple-darwin` 或 `x86_64-unknown-linux-gnu` 上为本机构建。SDK 目录提供编译所需的锁文件、源码和外部依赖，并包含预构建的原生运行目录。

## 从仓库准备 SDK

PyPI 提供 Python 包和命令行。以下示例使用从本地源码生成的离线 SDK 目录。安装工具链后，在项目根目录依次运行 `cargo fetch --locked`、`dev/runtime.sh`、`dev/build_release.sh` 和 `python3 -IB dev/package.py` 生成本机归档。打包工具使用 Python 3.11 或更新版本。交付的 Rust 程序独立运行。

## 运行独立示例

在解压后的 SDK 顶层放入一份 sample.pdf。需要安装指定的 Rust 工具链和平台编译工具。macOS ARM64 使用 Apple 命令行开发工具，Linux x86-64 使用 GCC 和 binutils。

```sh
cargo run --manifest-path docvortex-rs/examples/sdk/Cargo.toml --offline --locked --release -- runtime sample.pdf result
```

示例只声明 docvortex 一项直接依赖，按路径读取属性和页预览，保存结果包，分别从内存和磁盘导出 Markdown、HTML。代码见 docvortex-rs/examples/sdk/src/main.rs。执行第二次时使用新的输出目录。可在顶层执行 `shasum -a 256 -c SHA256SUMS` 核对初始文件。

## 引入现有项目

使用相对于应用 Cargo.toml 的实际路径。下例中应用位于 SDK 的同级目录，解压后的 SDK 目录名为 docvortex-rs-sdk-0.12.1-macos-arm64。

```toml
[dependencies]
docvortex = { path = "../docvortex-rs-sdk-0.12.1-macos-arm64/docvortex-rs/crates/docvortex" }
```

编译时保留 docvortex-rs 和 registry 两个目录。离线 SDK 从 registry/metafile-render-1.0.0 读取固定版本的独立图元库，来源提交见 runtime/BUILD.json。WMF、EMF 和 EMF+ 由独立库负责。顶层 .cargo/config.toml 将 crates.io 解析到自带的 registry 目录。从包外离线构建时，Cargo 要从消费项目的工作目录定位该配置。第三方源归档保留各自的原始测试与开发脚本，不参与产品运行。运行时只需应用与 runtime 目录。

在示例所示的同级应用目录运行下列命令。应用的其他依赖也需要在本地可用。已存在 Cargo.lock 的应用可加 `--locked`，避免隐式更新版本。

```sh
cargo build --release --offline --config ../docvortex-rs-sdk-0.12.1-macos-arm64/.cargo/config.toml
```

下面的函数以进程工作目录为准查找 `runtime` 和 `sample.pdf`。把运行目录复制到应用所在目录，或将 `set_runtime_dir` 的参数改为实际位置。

```rust
use docvortex::{ParseOptions, RenderFormat, load_bundle, parse, set_runtime_dir};

/// 为一个源文件生成可回读的结果包和独立电子书。
fn convert_report() -> Result<(), Box<dyn std::error::Error>> {
    set_runtime_dir("runtime")?;
    let report = parse("sample.pdf", ParseOptions::default())?;
    report.save_bundle("output/analysis", false)?;
    load_bundle("output/analysis")?.export("output/report.epub", RenderFormat::Epub)?;
    Ok(())
}
```

- `set_runtime_dir` 在第一次使用原生库前调用。同一进程内只选择一次，后续切换到不同根目录会失败。也可在启动前设置 DOCVORTEX_RUNTIME_DIR。默认从可执行文件的 bin 上级寻找运行目录。
- `parse` 接受路径、字节或借用的 PdfDocument。字节输入可设置 ParseOptions.file_suffix，值不含点。CSV、TSV 在没有文件名时可能被识别为普通文本，建议显式指定 `Some("csv".into())` 或 `Some("tsv".into())`。读取属性时给 MetadataOptions 传入相同提示。网页可指定 source_context。按需将 keep_model_json 设为 true，原始分析模型默认不保留。
- 只读属性使用 `extract_metadata`。分阶段使用 `analyze`、`postprocess_document`、`DocumentResult::render` 和 `RenderArtifact::write`。完整转换使用 `convert` 或结果的 `export`。写出前核查目标目录及素材路径，覆盖策略按调用显式传递。
- `ExportResult.path` 保留用户指定的绝对路径写法。输出时直接指定目标目录，避免包含待创建目录和 `..` 的路径。例如 `missing/../report.md` 的文件可写入当前目录，但在 `missing` 不存在时回显路径可能无法直接回读。
- 原始模型为 ModelJson 2.0，语义结果为 MiddleJson 2.1，Bundle 可读取 2.0 和 2.1。新产物记录实际 Rust 生产者版本。读取既有结果时保留原版本与扩展。程序可匹配 DocumentError.code、param、kind 和非致命 diagnostics。PDF OCR 需要外部识别程序，本工具不会启动 OCR 服务。
- PDF 页对象借用文档，页索引从 0 开始。解析参数 page_range 使用从 1 开始的用户页码。隔离渲染使用 runtime/bin/docvortex-pdf-worker，主进程和工作进程之间传输文档字节与结果，不传递原生句柄。通过 pdf::session 管理渲染、取消与释放。
- 低层接口包括 `docvortex::pdf`、`docvortex::analyzers`、`docvortex::image`、`docvortex::assets`、`docvortex::content`、`docvortex::image_pagination`、`docvortex::pdf_pagination` 和 `docvortex::render`。其余格式的模型和配置见 `docvortex::formats`、`docvortex::office` 和 `docvortex::ofd`。详细映射见 docvortex-rs/migration/api-matrix.json，其中验收证据路径属于迁移工作区。

## 一份文档导出多种格式

已有 `DocumentResult` 时，`export_many` 共用一次素材准备，按给定顺序生成正文，并在同一目录提交所有文件。每种格式只传一次，最后一个参数控制覆盖。空列表、重复格式和目标冲突都会报错。所有结果准备完成后才开始写出，所以大文件批处理会同时持有多份正文。

```rust
use docvortex::{DocumentResult, RenderFormat, Result};

/// 在 output 目录同时生成 document.md、document.html 和 document.docx。
fn export_report(result: &DocumentResult) -> Result<()> {
    use RenderFormat::{Docx, Html, Markdown};
    let files = result.export_many("output", &[Markdown, Html, Docx], false)?;
    assert_eq!(files.len(), 3);
    Ok(())
}
```

后续不再使用模型和原始文档时，可以调用 `result.into_prepared_export()?` 接管语义文档和素材，释放模型并省去一次文档复制。CLI 采用这种方式。

需要单独指定选项、逐份释放输出或把结果放到不同目录时，先调用 `let prepared = result.prepare_export()?;`，再多次调用 `prepared.render(format, options)?.write(path, false)?`。快照中的同内容、同扩展名图片共用首次引用的名字，自定义回调会看到快照中的路径。

DOCX、PDF、EPUB 和 LaTeX 共用 WebP 转码结果。普通有损 RGB WebP 转为 JPEG，质量 92，色度采样 4:4:4，像素尺寸不变。无损、带透明通道或扩展容器的 WebP 采用 PNG。JPEG 会引入一次有损编码，原始 WebP 仍保留在文档与 Bundle 中。TeX 会改写正文和表格中的引用，避开大小写不同的已有图片名。

同一个 `PreparedExport` 按实际内容摘要缓存成功的转码结果，最多保存 4,096 项、合计 48 MiB 编码数据，超出预算的图片继续按需处理。该上限不包括正在解码的图片和已生成的文档。回调返回的数据仍按目标格式校验。丢弃快照会释放缓存，已经返回的旁文件仍由各自的导出结果持有。

`save_bundle` 保留语义文档和可选模型的全部逻辑路径。存在重复内容时，2.1 清单在实体文件的 `assets[]` 项中用 `aliases` 数组列出其余相对路径。读取时先核对实体的大小与 SHA256，再在内存中绑定路径。通过 `load_bundle` 和 `assets.require(path)` 读取别名。写入返回的 `asset_paths` 只列出实际文件。没有别名时仍输出 2.0。交付给旧消费者时调用 `docvortex::bundle::save_bundle_v2_0(&result, path, false)?`。

## 扩展名、文件发现与 MIME

调用 `docvortex::filetypes::file_type_for_extension("资料/快照.MHT")` 可得到 `mhtml`，`mime_type_for_extension(".TIF")` 返回 `image/tiff`。未知后缀默认使用 `application/octet-stream`，也可通过 `mime_type_for_extension_or` 指定后备值。查询只看传入的名称。传入 `.doc` 或普通路径即可。以点开头的字符串会被整体视作扩展名，传相对路径时请去掉开头的 `./`。

`filetypes` 保留 v0.11.2 的文件分组。上层应用可用 `is_office_temp_lock_file` 排除 Office 锁文件，用 `DISCOVERABLE_EXTENSIONS` 筛选扫描对象，用 `is_page_range_parse_extension` 检查选页支持。登记的 46 个后缀包括图片和可收录的纯文本。它们的分组供调用方判断如何分派，转换入口支持其中 28 个文档扩展名。WPS 输入由内容确定实际的 Office 格式。需要按内容识别时，请使用 `docvortex::detection::guess_suffix_by_path` 或 `guess_suffix_by_bytes`。

## 图像裁剪与回正

`geometry::normalize_to_int_bbox` 返回 `Result<Option<IntBBox>>`。有限框无交集时返回 `Ok(None)`，`image::crop_pil_image` 返回空图，两个裁片编码接口返回空串。非有限坐标会返回 `invalid_data`，无穷大还可通过 `DocumentError.format` 中的 `FormatException::OverflowError` 识别。归一化坐标按图像宽、高换算，JPEG 和 WebP 编码接口直接使用像素坐标。

`image::rotate_image_to_upright` 返回 `Result<Cow<'_, ImageArray<T>>>`。需要回正的 90°、180° 和 270° 角度会独立分配旋转结果，输入为空时返回错误。其他角度直接借用输入，包括空图。若只需预览，应在将空图交给编码器前检查尺寸。

`pdf::images::crop_img` 和 `pdf::images::crop_np_img` 分别对应图片对象和连续数组的模型裁片，都使用像素框，返回带白边的 RGB 图和八个贴回参数。图片对象对超出原图的部分补黑。数组按切片取负索引，单行或单列可以广播到目标，形状不兼容时返回赋值错误。数组分支使用 `ImageArray` 约定的维度，单通道为高 × 宽，多通道为高 × 宽 × 通道数。`get_crop_img` 和 `get_crop_np_img` 则是按缩放框直接截取，不加白边。

### 回填 PDF 视觉块

用现成页图调用 `docvortex::pdf::visuals::attach_visual_block_images` 时，页图和模型一一对应，起始页索引从 0 计。支持灰度、灰度加透明度、RGB 和 RGBA。函数会原地写入 `image_base64`。遇到无效框时，先前已写入的图像仍在模型中。需要整体撤销时可以在模型副本上调用。

用 `attach_visual_block_images_from_pdf` 从原 PDF 回填时，每个渲染窗口成功后才写入该批结果。工作进程报错后请重新打开文档，使用新会话重试。更新 SDK 时一并替换随包的 `runtime/bin/docvortex-pdf-worker`，混用旧版的内部通信协议会被拒绝。此版本号独立于 ModelJson、MiddleJson 和 Bundle。

## 核对源码

在解压后的 SDK 根目录运行下列命令可离线检查整个工作区及测试目标的编译。随包提供小型编译样本。复现原版差分与大规模语料测试另需迁移工作区的开发工具、参照环境和语料。

```sh
cargo check --manifest-path docvortex-rs/Cargo.toml --workspace --all-targets --all-features --locked --offline
```

要在本机查阅 API、参数和类型定义，执行以下命令并打开 `docvortex-rs/target/doc/docvortex/index.html`。设置了 `CARGO_TARGET_DIR` 时请从对应的输出目录进入 `doc/docvortex/index.html`。

```sh
cargo doc --manifest-path docvortex-rs/Cargo.toml --workspace --lib --no-deps --locked --offline
```

## 从同一 PDF 页提取多张表格和预览

已知表格位置时，可以只读这一页。将下方代码保存为消费项目的 `src/regions.rs`，在 `main.rs` 中声明 `mod regions;`。先设置运行目录，然后用 `PdfDocument::from_path` 打开文件。`inspect_regions` 接受从零开始的页号和一组候选区域，返回值顺序与输入相同。

每项由 `([左, 上, 右, 下], 角度)` 组成，坐标相对于可见页面的宽高，左上角是 `[0.0, 0.0]`，右下角是 `[1.0, 1.0]`。例如 `&[([0.1, 0.2, 0.9, 0.6], 0)]` 代表一个正向区域。角度以度为单位，通常取 0、90、180 或 270。表格识别使用页面点坐标，图像裁剪使用归一化坐标。预览保留原页方向。

```rust
use docvortex::{
    PdfDocument,
    analyzers::pdf::{
        PdfTableRecoveryError, PdfTableResult, TablePageOptions, prepare_table_page,
        recover_table_region,
    },
    image::{ImageArtifact, ImageFormat, crop_pil_image, encode_image},
    pdf::Box4,
};

/// 在识别结果为空时保留页面裁片，供上层查看或交给自己的表格模型。
pub struct Region {
    pub table: Result<Option<PdfTableResult>, PdfTableRecoveryError>,
    pub preview: ImageArtifact,
}

/// 候选框采用左上角原点的归一化坐标。每页只提取一次证据、渲染一次位图。
pub fn inspect_regions(
    pdf: &PdfDocument,
    index: usize,
    candidates: &[(Box4, i32)],
) -> Result<Vec<Region>, Box<dyn std::error::Error>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let page = pdf.page(index)?;
    let snapshot = page.get_snapshot(false)?;
    let prepared = prepare_table_page(
        &page,
        TablePageOptions {
            snapshot: Some(&snapshot),
            ..Default::default()
        },
    )?;
    let [width, height] = page.size();
    let bitmap = pdf.render_page(index, Some(1.25))?;
    let mut results = Vec::with_capacity(candidates.len());
    for &(bbox, angle) in candidates {
        let [l, t, r, b] = bbox;
        if !bbox.iter().all(|v| (0.0..=1.0).contains(v)) || l >= r || t >= b {
            return Err("需要位于页面内的非空归一化区域".into());
        }
        let points = [l * width, t * height, r * width, b * height];
        let table = recover_table_region(&prepared, points, angle);
        let crop = crop_pil_image(bbox, &bitmap.image)?;
        let preview = encode_image(&crop, ImageFormat::Png)?;
        results.push(Region { table, preview });
    }
    Ok(results)
}
```

`region.preview.data` 是 PNG 字节。按下面三种情况处理 `region.table`。

- `Ok(Some(table))` 提供 `html`、`source`、`confidence` 和 `diagnostics`。调用方可以按自己的质量要求选择是否采用。
- `Ok(None)` 表示该区域没有可采用的原生表格，可以保留已有结果。
- `Err(error)` 表示恢复过程中发生错误，例如单元格的书写方向不明确。可以记录错误并单独处理该区域，其余区域仍有结果。

示例在外层返回页面读取、参数校验和图像编码错误。它为每个候选区保留一张预览，只需要表格时可省去 `render_page`、裁剪和编码。使用 `snapshot` 时无需再传显式的文字或矢量几何数据。

## PDF 文字和字体

导出时按需嵌入字形子集。DejaVu Sans 缺字时，写入器会尝试 STIX Two Math、Droid Sans Fallback 和 Noto Emoji。字体随 SDK 提供，复制组合表情时保留源字串。表情按单色轮廓绘制，原字库不明的私用码位可能显示为空框。字体声明和许可证见 `docvortex-rs/licenses/`。

## 让带图网页可以独立流转

重新解析带图的 HTML 时，请把网页和相对路径引用的图片一起保存。表格里的本地图片也会从受限的资源目录读入。若只想传递一个网页文件，可在 Rust 里把图片内嵌到正文。下面的 `result` 可来自 `parse` 或 `load_bundle`。

```rust
let html = result.render(docvortex::RenderFormat::Html, None)?;
let standalone = docvortex::embed_html_images(std::str::from_utf8(&html.content)?, &html.assets)?;
```

`standalone` 可以作为 UTF-8 文本写入文件或再次传给解析器。该函数只内嵌显式提供的图片，遇到缺失的本地素材会报错，不读取外部文件或网络。模板中的 MathJax、Prism 和 Mermaid 脚本仍为外部链接。保留所有协议字段和素材请使用 Bundle。
