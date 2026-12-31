# DocVortex-RS 全量 Rust 迁移方案

> 迁移期间的历史记录。当前交付和安装方式见[迁移指南](docs/upgrade.md)，发行摘要以对应 GitHub Release 为准。

## 一、目标与边界

在原 DocVortex 同级创建独立 Git 项目 docvortex-rs，提供完整 Rust SDK、CLI 和可移动的离线运行目录。固定参照 DocVortex v0.11.2，Git 提交 `f92089f75d120f42763d81d5b61a071288025e72`。原库只读，工作树上未提交的 HTML 变动和相关测试仅记作后续差异。未经授权不提交、推送、发布。

首版本机 macOS ARM64 验收。业务全部 Rust，允许直接调用 PDFium、ONNX Runtime 等底层原生库。生产过程不可依赖 Python、PyO3、原 DocVortex、LibreOffice、Pandoc、Node.js 或其他外部转换服务。原版 Python 只在独立的开发验收环境中充当参照。后续再处理其他平台、Python 绑定与 MinerU 直接替换。保留原项目明确不支持的范围，包括 OCR 识别，继续返回 pdf_ocr_unsupported。

协议、正文、结构、错误行为严格对齐，二进制文件按回读和视觉质量验收。先保证正确性，再优化性能。耗时或峰值 RSS 回退超过 5% 需反序复测、解释并单列优化项。首个可用里程碑是一条完整的转换与 Bundle 复用链，提前验证 PDF 风险。

基线统计为 158989 行 Python 业务代码，其中 PDF 分析 68831 行、Office 33432 行、渲染 15301 行，已有 Rust 29858 行。Python 测试约 13.2 万行，公开清单有 45 个模块 379 项，支持 21 种格式、28 个扩展名、7 种输出。

## 二、架构与技术决策

独立 Cargo Workspace，Rust 1.100.0、Edition 2024，锁定 Cargo.lock。crates 目录包含以下独立模块。

|crate|职责|
|---|---|
|docvortex|Rust SDK，完整及分阶段 API|
|docvortex-core|原 Rust 计算内核及契约测试|
|docvortex-schema|类型、协议、校验、诊断|
|docvortex-common|文本、几何、语言、素材、后处理及安全写出|
|docvortex-image|像素运算、裁剪、转码和图像计算|
|docvortex-pagination|长图分区、分页与内容归属|
|docvortex-pdfium|PDFium 同库绑定、字体和句柄生命周期|
|docvortex-pdf|页面读取、分类、分页、渲染、文档重写、独立渲染工作进程|
|docvortex-flash|PDF 版面、原生文字、图表、公式、跨页关系与阅读顺序|
|docvortex-ofd|版式文档解析、几何、表格、图像与文本|
|docvortex-office|Office、ODF、WPS、iWork|
|docvortex-formats|输入判型、包预检、网页、电子书、TeX、CSV、TSV|
|docvortex-render|七种输出及公共渲染辅助|
|docvortex-cli|转换、分类、保存结果包与再次导出的命令行|
|xtask|差分、基准与打包工具|

文件、字节或借用的 PDF 文档 → 输入准备与判型 → 分格式分析 → ModelJson 2.0 → 确定性后处理与素材物化 → MiddleJson 2.1 → DocumentResult → Bundle 或 RenderArtifact → 写出。各格式共享同一套语义、后处理、素材及渲染器。每种计算只保留一份实现。原 core 连同测试整体迁移。保留 PDFium 现有字符、路径、字体和对象读取，由 Rust 自主管理运行时及所有资源。拆出 PyO3 层中的业务逻辑、IWA 对象图、区域和样式计算，移除 Python 对象与私有协议。保留固定字体、Unicode 数据、CSS、许可证和来源。

以下为真实样本验证后的落地选型，具体版本以 Cargo.lock 为准。用 Rust 完成缺失的业务语义，不能把第三方库支持某种格式直接记为对齐。

- serde、serde_json、thiserror、clap。
- 原有 PDFium 桥和 153.0.7999.0，lopdf 处理 PDF 对象、重写、矢量分页和输出。方案初期试用 krilla，最终由 Rust 直接排版和写出内容流、字体、链接与图像。
- magika 1.1.0、ort、关闭遥测编译的 ONNX Runtime 1.30.0 处理判型和代码语言。模型与原版比对哈希。
- zip、quick-xml、cfb，html5ever、scraper、ammonia。
- image、resvg 和自有数值内核，rustybuzz、ttf-parser、fontdb，WMF、EMF 和 EMF+ 仅通过独立项目 metafile-render 的 Rust SDK 调用，不内置其解析绘制实现。当前用同级仓库路径依赖并关闭默认 CLI 特性。该仓库另有 Python 绑定，DocVortex-RS 不引用绑定。
- iwork 0.4.0 与 snap。原拟评估 mitex-parser，落地为 tex2word-latexwalker 的结构化语法树。mathema 处理数学标记转换和矢量输出。PDF 另用 STIX 数学字体度量。Office 原生公式与 MTEF 在 docvortex-office 中处理。

## 三、接口与协议

SDK crate 名为 docvortex。提供 extract_metadata、analyze、postprocess_document、parse、render_artifact、convert、load_bundle。Rust 原生的枚举、借用、结果和错误类型保留 MetadataResult、AnalysisResult、DocumentResult、RenderArtifact、ExportResult、Diagnostic 的职责。支持路径、字节和借用 PDF 文档。结果可独立保存 Bundle、加载、再次导出。覆盖页面、快照、字符、几何、表格恢复、文字证据、布局评估、图像计算、素材管理、分页、标注及渲染辅助。逐项映射 379 个公开登记项以及类方法、配置参数、回调与下游真实调用，Rust 风格同义入口可以合并，每项都需证据。

调用示例为 parse("report.pdf", ParseOptions::default())，结果支持 export("report.md", RenderFormat::Markdown)、save_bundle("report.bundle", false)，load_bundle 后可继续导出。命令 docvortex-rs convert report.pdf -o report.md、docvortex-rs classify report.pdf。保留七种 --format、页范围、覆盖策略、日志、parse-mode、pdf-structure、pdf-layout、退出状态。

- docvortex.model 2.0、docvortex.middle 2.1、docvortex.bundle 2.0、HTML v1、原有 Structured Content。
- 保持默认值、字段约束、坐标系、页码、扩展、素材路径及摘要、错误码和诊断。新结果生产者名为 docvortex，记录真实 Rust 项目版本。现有文件读取不改写、不伪造生产者、不丢扩展。
- 新旧版结果包双向加载并重新导出。无原文件也能使用，文件写出有路径预检、覆盖控制与失败回滚。

## 四、持续执行阶段

### M0 工程与基线

建立独立 Workspace、开发约定、进度和差分框架。从固定 Git 对象生成干净参照源码、环境及匹配扩展，冻结源码、依赖、字体、模型、动态库、输入与原版输出。生成公开能力、格式、用例映射与后续差异清单。重复运行验证稳定性，注入正文、结构、素材、诊断错误确认工具能检出。工作区 .venv4 仅作为解释器来源，其安装元数据和实际导入路径不作为基线。

### M1 内核与技术验证

移植 Rust core 及测试。独立加载 PDFium 和 CJK 字体回调，读取字符、字框、矢量、图片、页面，正常和异常路径释放句柄。验证 Magika 文件类型与代码语言。验证中文、表格、公式、图片、链接的 PDF 写出，LaTeX、OMML、MathML、MTEF、EMF/WMF。验证离线目录定位。脱离 Python 处理真实 PDF，记录依赖差异，技术验证不代表迁移完成。

### M2 首条端到端链路

Schema、诊断、错误、输入与素材，ModelJson → MiddleJson 后处理，CSV/TSV 分析，Markdown、HTML、Structured Content，Bundle 读写与摘要，SDK 与 CLI 串联。用含图片、公式、表格、列表和跨页结构的旧版 Bundle 验证。移除原文件后再次导出，新旧双向读取。

### M3 公共语义与全部导出

补齐文本、表格、图片、几何、公式。Markdown 转义、列表、公式分隔、内嵌 HTML 和图像。HTML 标记、分页、来源映射、内嵌图和回读。LaTeX 表格、公式、图片、引用、转义。DOCX 样式、编号、合并单元格、图片、OMML。EPUB OPF、导航、章节、MathML、资源与链接。PDF auto/original/reflow、字体、矢量公式与跨页排版。Structured Content 保留完整语义、元数据、扩展和资源。仅从 MiddleJson 和素材渲染，不改变输入。真实 Bundle 七种输出回读。

### M4 网页、电子书、LaTeX

HTML/HTM/SHTML 普通网页与语义协议，MHTML/MHT 的 MIME 资源、编码、引用和限制，EPUB 章节、富文本、脚注、图片和公式，TeX/LaTeX 的正文、数学环境、宏展开、表格、列表、代码和参考。UTF-8 单文件，不编译、不读取引用文件，不保存或恢复已转换的原始公式。歧义保持原版保守行为，避免手写简陋语法解析和规则堆叠。逐格式验证元数据、正文、素材、七种输出及 MathJax/KaTeX 和最终文档视觉质量。

### M5 Office

1. 共享 ZIP、OPC、XML、OLE、图片、公式、图表与资源预算。
2. DOCX 段落、样式、编号、域、页眉页脚、批注、表格。
3. PPTX 幻灯片、形状、文本、图片、图表、备注。
4. XLSX 工作表、区域、数字格式、合并和图表。
5. DOC、PPT、XLS 二进制记录及嵌入对象。
6. RTF、ODT、ODS、ODP。
7. WPS、ET、DPS 的六种对应容器组合。
8. Pages、Numbers、Keynote 的 IWA 对象图与正文投影。

覆盖七种输出，检查大型工作表、隐藏表、复杂合并、嵌入对象、旧二进制、多节文档。

### M6 OFD 与图像

OFD 结构、资源、字体、字形、路径、复合对象、阅读顺序、表格、印章、坐标、视觉对象。图片编解码、缩放、变换、轮廓、连通域、形态学和裁剪。长图、宽折页、流式 PNG、大 JPEG、单图 PDF 及分页映射。OFD 逐页复核，图像多位深数值契约与分页无漏重、内存可控。

### M7 PDF 全量原生分析

1. PDFDocument、PDFPage、损坏页、选页映射与生命周期。
2. 字符、字体、字形、路径、图片、快照、Unicode、源索引和方向。
3. 分类、Tagged PDF、PDF/UA、结构树与几何回退。
4. 去重、空格、连字、上下标和行构造。
5. 布局、阅读顺序、分栏、段落、标题、目录、参考文献。
6. 有线、无线、跨页表格与单元格、样式。
7. 公式、图形、图片、代码、题注、成员、裁图、编号和边界。
8. 页眉页脚、脚注、段落连续性及全文标题层级。
9. 布局置信度、风险、文字证据、区域表格恢复。
10. 长 PDF、矢量分页、布局标注、栅格回退、坐标映射。
11. 渲染会话、进程池、缓存、预算、超时、取消及退出。

严格按采集源证据、页面准备、跨页分类、页面组装、行内物化推进。同进程 PDFium 串行化，并行渲染用隔离 Rust 工作进程，RAII 管理所有句柄，不跨进程传指针。保留 auto/txt/ocr 和 pdf_ocr_unsupported。局部契约、真实样本、完整语料重放和变化页视觉裁决缺一不可。

### M8 全量验收与离线交付

检查 API 映射、格式矩阵、原有测试覆盖，性能、内存及回归。提供 docs、SDK 示例、CLI 指南、迁移说明、许可证。macOS ARM64 可移动目录中 bin 放 docvortex-rs 和 docvortex-pdf-worker，lib 放 PDFium 和 ONNX Runtime，resources 放字体、HTML、EPUB 和 Unicode，另含 licenses 和 README。Magika 模型内嵌。SDK 允许显式指定运行目录。独立消费项目验证 SDK，移动目录、清空开发环境、无网络及 Python 时验证完整 CLI。

## 五、质量验收

- ModelJson、MiddleJson 逐字段，生产者版本单列，正文、表格、公式比较内容顺序、层级及成员。元数据、诊断、错误码、参数、页码和触发条件保持一致。
- Markdown、HTML、LaTeX 比较文本和语义，所有实质差异复核。原样素材比较字节，重新编码比较解码内容、尺寸和画质。DOCX / EPUB 解包验证结构、关系、表格、公式、资源并实际回读。PDF 逐页比较文本、坐标、链接、图片、尺寸与视觉。Bundle 校验双向回读、摘要、脱离原件的再次导出。
- 21 × 7 共 147 个基本格，28 个扩展名，WPS 六个组合。原 PDF 性能集 31 份 298 页，非 PDF 性能清单 22 例。完整回归还需所有相关测试、真实样本、历史问题、人工标注、压力样本，按文件指纹去重。
- 采用 flash-pdf-iteration 证据要求，保存原件、旧标框、新标框、模型、中间结果、HTML、素材。打开实质变化页逐项记录接受、修复或待审。禁止批量重建金标、放宽断言、删除用例、无理由忽略字段、空输出或伪造通过。
- 同机同输入同字体同原生库对比 Release，计冷启动、预热解析、渲染和完整转换、各阶段耗时、单文档与进程树 RSS。普通、大型、密集表格和多文档连续处理。AB/BA 交替至少五轮中位数，超过 5% 反序复测，记录原因和优化事项。

## 六、持续执行与恢复

MIGRATION.md 为本计划。migration 下 progress.json 记录当前阶段、任务、阻塞和下一步，api-matrix.json 记录公开映射，format-matrix.json 记录输入输出，baseline.json 记录基线指纹，decisions.md 记录决策与差异。大型产物置于忽略的 output/ 按阶段和运行编号隔离。每轮读取进度并核实源码与基线身份，选择依赖满足的任务，跟踪真实调用链，建立断言和差分，实施，运行局部、真实语料与关联回归，记录证据和下一步，然后继续。状态为 pending、in_progress、implemented、verified、blocked，实际验证后才可 verified。阻塞登记证据并推进独立事项。新增函数和方法写中文说明。常规检查使用 fmt、Clippy、Rust 测试及差分验收。未经授权不提交、推送或发布。

### 最终完成条件

2026 年 12 月 31 日，本机 macOS ARM64 全量回归完成 25 组。对应的离线包与数据见[验收摘要](migration/acceptance-macos-arm64.md)、[交付索引](migration/acceptance-macos-arm64.json)和[性能记录](migration/performance.md)。

以下结论限于本计划确定的交付范围。扩展参照测试中的 Draw Guide 图注框断言和开发适配实验中的 Python 锁断言均保留失败记录与裁决，详见[测试覆盖范围](migration/coverage.md)。原仓库在本任务期间有其他提交，迁移始终读取 v0.11.2 快照，未修改或回退原工作区。M0 记录的状态清单和已跟踪文件的未提交补丁摘要均复核一致。

- [x] 所有 21 种输入、28 个扩展名、7 种输出与 WPS 组合通过。
- [x] 379 个登记项以及相关公开方法、选项和回调映射及验证。
- [x] 数据协议及 Bundle 双向兼容。
- [x] 各专项和历史问题回归通过，所有实质输出差异完成逐项裁决。
- [x] 性能、内存报告齐全，回退完成反序复测及说明。
- [x] 离线发行包脱离 Python 和开发目录可用，独立项目可调用 SDK。
- [x] 无必要能力缺口、占位实现、静默降级和待裁决异常。
- [x] 源 DocVortex 工作区保持原状。
