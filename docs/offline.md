# DocVortex-RS 离线转换工具

从 Office 文档、电子书、网页、PDF 等本地文件提取正文、表格、公式和图片。先保存一个 Bundle，之后就能离开原文件生成多种格式，免去反复解析大文件的时间。

适用于 macOS 14 及以上的 Apple Silicon Mac。二进制采用本机临时签名，未经 Apple 公证。请从官方 Release 下载并核对 SHA256SUMS。系统可能要求手动确认来源，受管理的设备请遵循组织策略。目录中包含两个程序、PDFium、关闭遥测构建的 ONNX Runtime、内嵌 Magika 模型、字体和渲染资源。解压后保留目录结构，进入目录即可使用。转换不需要 Python、网络、Office 或 TeX 发行版。

## 第一次转换

```sh
./bin/docvortex-rs --version
./bin/docvortex-rs convert report.docx -o output/md/report.md
./bin/docvortex-rs bundle report.docx -o output/report.bundle
./bin/docvortex-rs export output/report.bundle --format html -o output/web/report.html
./bin/docvortex-rs export output/report.bundle --format pdf -o output/print/report.pdf
```

单格式导出时建议使用单独目录。Markdown、HTML、LaTeX 和结构化输出可能带 images 目录，转移时需要一并复制。目标文件内容相同可以重复执行，内容不同时默认拒绝覆盖。确认要替换时加 `--overwrite`。成功后 `convert` 和 `export` 输出主文件路径，`bundle` 输出结果包内 `manifest.json` 的路径。诊断写入标准错误。

输出请直接指定目标文件名，例如 `out/report.md`。避免在输出路径里用尚未创建的目录再接 `..`。沿用原版的路径显示方式时，文件能成功写出，但回显的 `missing/../report.md` 可能无法直接打开。

## 一次导出多种格式

```sh
./bin/docvortex-rs convert report.docx --formats markdown,html,docx -o output/batch
./bin/docvortex-rs export output/report.bundle --formats markdown,html,latex,structured_content,docx,epub,pdf -o output/all
```

`--formats` 接受逗号分隔、无重复的格式名，`-o` 指定目录。主文件统一命名为 `document.md`、`document.html` 等，成功时按顺序逐行打印主文件路径。整批使用默认渲染选项，共享一份图片目录。发生冲突时默认保留原有内容，整批不写出。需要指定页面布局、完整模式、HTML 片段或来源定位时用单数 `--format`。

图片较多时，建议将 DOCX、PDF、EPUB 和 LaTeX 放在一次批量导出中，复用同一份图片转码结果。普通有损 RGB WebP 会再次有损编码成 JPEG，质量 92，色度采样 4:4:4，像素尺寸不变。无损、透明及扩展 WebP 使用 PNG。Markdown、HTML、结构化 JSON 和 Bundle 保留原始素材。LaTeX 中的图片路径会自动更新，迁移时请一起复制图片目录。

存在重复图片时默认生成 Bundle 2.1，模型和语义文档的不同路径共用一个实体文件。读取它需要支持 2.1 的程序。若要交给 DocVortex v0.11.2 至 v0.11.5 或旧版 Rust 工具，创建时使用 `bundle --legacy-bundle` 写出 2.0。没有重复图片时默认也是 2.0。请将结果包写入新目录，覆盖同名文件不会清理目录中已有的多余文件。

## 输入与输出

|来源|可用扩展名|
|---|---|
|文字处理|doc、docx、odt、rtf、pages、wps|
|演示文稿|ppt、pptx、odp、key、dps|
|电子表格|xls、xlsx、ods、numbers、csv、tsv、et|
|网页、电子书与排版|html、htm、shtml、mht、mhtml、epub、tex、latex|
|固定版式|pdf、ofd|

WPS 由内容确定是旧式复合文档还是对应的 OOXML。原版不支持的格式、加密文件及超限输入会按各自的契约报错。图像预处理与分页由 SDK 提供。

`convert` 和 `export` 使用相同的输出选项。文件扩展名不会覆盖显式的格式选择，默认输出 Markdown。

|--format|建议后缀|用途|
|---|---|---|
|markdown|.md|检索、编辑及模型输入|
|html|.html|浏览器阅读与定位|
|structured_content|.json|有序的结构化内容，完整模型与中间协议请用 Bundle|
|latex|.tex|排版源代码|
|docx|.docx|可编辑的 Word 文档|
|epub|.epub|电子书阅读器|
|pdf|.pdf|固定版式阅读或打印|

- `--full` 在 Markdown 与 HTML 中保留物理页视图。HTML 另有 `--fragment` 和 `--source-map`，分别用于只取文章片段和保留源位置。
- `--pdf-layout auto` 在 PDF 来源的几何信息足够时沿用页面布局，否则采用重排。显式 `original` 要求 PDF 来源及可用几何，`reflow` 强制重排。
- PDF 导出会为缺失的货币符号、数学字母和部分组合表情嵌入随包字体的子集。表情以单色显示。缺少来源字库的私用字符可能显示为空框，复制时保留源码位。
- EPUB 会按阅读器的可用高度缩小独立长图。部分阅读器（含 MuPDF）在窄屏上可能裁切嵌套表格里的宽图。需要核对细节时，可用同一份 Bundle 导出 PDF 或 DOCX。
- `bundle --without-model` 可省略原始分析模型。保留全部模型有利于核查版面和诊断。整个结果包一起移动，`export` 接受包目录或其中的 manifest.json。
- 兼容 v0.11.2 的 HTML 模板保留 MathJax、Prism 和 Mermaid 的外部脚本地址。离线转换可以完成，浏览器断网阅读时动态公式、代码高亮和图表增强可能不可用。PDF 和 DOCX 可直接阅读。LaTeX 导出提供源文件，另行编译需对应的 TeX 环境。

## PDF 模式

```sh
./bin/docvortex-rs classify report.pdf
./bin/docvortex-rs bundle report.pdf --pages 1-3 --parse-mode auto -o output/first.bundle
./bin/docvortex-rs export output/first.bundle --format pdf --pdf-layout reflow -o output/first.pdf
```

`classify` 输出 txt 或 ocr。默认自动识别可提取的文本。需要 OCR 或显式传入 `--parse-mode ocr` 时，DocVortex 返回 pdf_ocr_unsupported，图像识别请使用 MinerU。`--parse-mode txt` 只提取已有文字层，不会识别扫描图像。`--pdf-structure off` 关闭作者提供的标签结构。`--pages` 从 1 编号，支持范围和倒计页码，如 r1 表示末页。默认处理全部页。

## 运行与排查

HTML 回读会加载资源根目录内的表格图片。出现 `Missing materialized HTML image` 时，请检查相对路径、图片文件以及资源根目录。使用 Rust SDK 可以先用 `embed_html_images` 将网页和图片合并为单个文件。

定位 PDF 导出中的字体、公式和版面问题时，可在子命令前加入 `--log-level DEBUG`。日志写到标准错误，标准输出仍是目标路径。遇到 `Rendered partial EMF` 或 `Rendered partial WMF` 时，表示图元的部分效果采用近似绘制或无法还原，可按诊断码和输出尺寸核对原图。

`--log-level` 放在子命令之前。使用 `./bin/docvortex-rs convert --help` 等命令查看选项。退出码 0 表示成功，1 表示处理失败，2 表示命令参数或输入路径错误。可在包根目录执行 `shasum -a 256 -c SHA256SUMS` 核对文件。该构建供本机验证，未经公证或发布。

自定义脚本可以设置 DOCVORTEX_RUNTIME_DIR 指向包含 bin、lib、resources 的完整目录。正常解压使用无需设置。如需切换版本，请确保未遗留其他版本的环境变量。保留 bin/docvortex-pdf-worker，PDF 渲染会按需通过本地管道调用它。PDF 子进程数量及超时可通过 DOCVORTEX_PDF_RENDER_THREADS 和 DOCVORTEX_PDF_RENDER_TIMEOUT 调整，单位分别为进程数和秒。

本项目使用 MIT 许可证。第三方组件、字体、模型及其来源和许可证见 licenses 目录及 licenses/crates.json。独立 metafile-render Rust 库提供 WMF、EMF、EMF+ 渲染。
