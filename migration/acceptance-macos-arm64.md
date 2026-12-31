# DocVortex-RS 本机验收摘要

> 迁移期间的历史记录。当前交付和安装方式见[迁移指南](../docs/upgrade.md)，发行摘要以对应 GitHub Release 为准。

本文对应 macOS ARM64 的本地构建，参照为 DocVortex v0.11.2，提交 `f92089f75d120f42763d81d5b61a071288025e72`。未发布。使用说明见 [CLI](../docs/offline.md) 和 [Rust SDK](../docs/sdk.md)。本机所有分组的日志摘要、源码、DocVortex-RS 两个离线包和性能记录由[验收索引](acceptance-macos-arm64.json)关联。

## 当前归档与 v0.11.5 增量

当前两份归档保持本地版本 0.1.0。请按下表摘要和 `BUILD.json` 中的 `incremental_reference` 区分构建。[增量验收](sync-0.11.5-macos-arm64.json)记录了 MTEF v3、PDF 底色分界、文档图片转码与缓存的实际检查，复验命令见[差分验收](../docs/validation.md)。原 M8 和第一次后续改动的数字仅适用于各自的历史构建。

| 当前本机归档 | 字节数 | SHA-256 |
| --- | ---: | --- |
| `docvortex-rs-0.1.0-macos-arm64.tar.gz` | 46,137,739 | `d0bd163d0b4442a6ee8845643fd7b27661b53904a2e6783cbb562ef37f2191d5` |
| `docvortex-rs-sdk-0.1.0-macos-arm64.tar.gz` | 104,884,978 | `3cc52af53e002e39a152bf80567ffe10ed56f55d8d8c0434227c4f2db5437cfa` |

## M8 后的第一批改动

该构建新增素材去重和多格式批量导出，修复表格图片、带 ICC 配置的 JPEG 和旧 DOC 公式。查看[当时的记录](decisions.md#m8-后续改动素材去重多格式共享与三个错误修复)及[历史归档与复验数据](compact-exports-macos-arm64.json)。旧 CLI 与 SDK 归档分别保存在 `output/package-history/tmpk6nmbln1` 和 `output/package-history/tmppe35bk_b`。

| 历史本机归档 | 字节数 | SHA-256 |
| --- | ---: | --- |
| `docvortex-rs-0.1.0-macos-arm64.tar.gz` | 46,153,234 | `f9274d347ba38df8b0a4e6dbfd2565320dedd46e3087a7137069e5dabeece6d1` |
| `docvortex-rs-sdk-0.1.0-macos-arm64.tar.gz` | 104,894,413 | `bd43d2c9d7c6996595cfe7be0dd53c1820705086b7b85c80f895f13b001aadba` |

## M8 原始交付物

下表和下文的全量迁移验收对应改动前的归档。原有 CLI 和 SDK 压缩包已分别保存在 `output/package-history/tmpa7u6tzn7` 和 `output/package-history/tmprhr4lx9v`。

从项目根目录进入 `dist/` 可找到 DocVortex-RS 的 CLI 和 SDK。两者均附同名的 `.sha256` 校验文件和解压目录。需要单独调用图元渲染时，同级项目 `metafile-render/review-artifacts/rust-port/standalone-sdk/delivery/` 中有独立套件，内含其 Rust SDK、命令行和 CPython 3.11 及以上版本可用的 ABI3 wheel。两个项目的运行包可分开使用。

| 本机归档 | 字节数 | SHA-256 |
| --- | ---: | --- |
| `docvortex-rs-0.1.0-macos-arm64.tar.gz` | 46,098,016 | `267215824ea24bb57bc0c7f3f5bf6de141b1816690cb76c5b58e7323dc5c222d` |
| `docvortex-rs-sdk-0.1.0-macos-arm64.tar.gz` | 104,827,326 | `b37b9ae75dc536ff5c9d25a607ce9d985e7910548593fda5dabcace825f20141` |
| `metafile-render-0.4.2-local-macos-arm64.tar.gz` | 29,198,550 | `deba33764551889823f99df5cdf22467bcd75486566f177606adf7de5bc2dd74` |
| `metafile-render-sdk-0.4.2.tar.gz` | 24,019,756 | `9ca60889a973f83481485c6c242543f696e089ac181fd7bd16deac276ac72d62` |

CLI 解压后包含可执行程序、PDF 工作进程、原生库、模型、字体和许可证。SDK 可在独立 Rust 项目使用，离线构建需要本机开发工具。Magika 模型随程序嵌入。ONNX Runtime 1.30.0 使用关闭遥测的本机构建，原因和退出复测见[决策记录](decisions.md)。CLI 和 SDK 均不依赖 Python。Python 只用于开发对照与另一个项目的可选绑定。

[metafile-render](https://github.com/myhloli/metafile-render/blob/v1.0.0/docs/rust-migration.md) 作为同级 Rust 库负责 WMF、EMF 和 EMF+，另有自己的构建和测试。DocVortex-RS 源码工程使用路径依赖，SDK 归档内带同级依赖源码。旧的 Windows Pillow GDI 后端已移除。独立库在 90 份主语料的每种输出上有 63 个完整结果、18 个部分结果和 9 个拒绝，部分结果有诊断。15 份主语料和两份额外尺寸样本的画面变化见[图元逐项核对](https://github.com/myhloli/metafile-render/blob/v1.0.0/tools/rust_port/viewport-macos-arm64.json)。

## 验收范围

回归目录为 `output/accepted/regression-inp34gzo`。25 个分组全部完成。下列统计来自不同层次的样本，不能相加为总文档数。

| 范围 | 验证结果 |
| --- | --- |
| M0–M1 固定参照与内核 | 重复运行同一批输入，检验故障注入。31 份 PDF 共 298 页核对原生对象与逐页像素。109 个文件与 11 份代码样本检查判型 |
| M2 协议与复用 | ModelJson 2.0、MiddleJson 2.1、Bundle 2.0 双向读写。保留原生产者和扩展，新产物登记实际版本。覆盖路径、字节和已打开的 PDF |
| M3 导出 | 104 份结果包分别生成 7 种格式，共 728 份。另回读 148 份 DOCX、120 份 EPUB。PDF 对照 1,292 页、1,737,583 个字符、623 个链接，详见[页面记录](pdf-visual-macos-arm64.json) |
| M4 网页、电子书和 LaTeX | HTML、MHTML、EPUB、TeX 的模型、资源与回读。1,059 篇 TeX 含 200 篇独立留出，2,118 次属性及分析调用，4,236 份文本产物。沿用基线的公式语义与引擎限制 |
| M5 Office | 二进制、OOXML、ODF、RTF、WPS 和 iWork。1,089 份去重 iWork 中 9 份拒绝，1,080 份进入七种导出，其中 1 次 DOCX 因 JPEG 签名拒绝，均与参照一致。[iWork 页面记录](iwork-visual-macos-arm64.json) |
| M6 OFD 和图像 | 检查 37 份真实 OFD、场景、字形、图像和[生成页面](ofd-visual-macos-arm64.json)。另测长图、宽页、单图 PDF、流式处理和裁片 |
| M7 PDF 原生分析 | 586 份文档，1,976 页和 24,775 个最终块。另验 1,938 次 SDK 分析或属性调用，包含自动判型及拒绝行为 |
| M8 包与调用方 | 21 种输入、28 个扩展名、7 个输出、6 个 WPS 组合，基本矩阵 147 格。CLI 52 份文档、534 份产物、2,752 个文件及 169 个参数用例。最小 SDK 示例和 13 个[独立消费程序](consumer-macos-arm64.json)在隔离环境复验 |

[接口清单](api-matrix.json)包括 45 个模块的 379 个登记项及 106 个类方法。去重后 449 个 Rust 路径通过外部编译正反对照。额外的 `filetypes` 接口另核对 23 个集合与字典、399 个名称与 29 个文件头。编译检查与行为测试分别统计。

主 PDF 回读集的 176 对文件中，565 页整页 RGB 字节全同。涉及实质差异的 148 页按画面去重，核对了 121 组。保留原文码点后有 72 处字符与旧版的空码或截断值不同，另有 36 处标题制表符不再绘成方块。逐页结果、标记和图像变化见[页面记录](pdf-visual-macos-arm64.json)及[决策记录](decisions.md)。

[实包补充核对](supplement-macos-arm64.json)保留每份报告的路径和摘要。可从验收目录复查这些结果。

- 重新用交付的 SDK 编译 6 个外部程序，核对 134 个表格质量判断、3 页引文和上下标、10 组生产者与素材记录，以及 2,562 个文件名、84 个文件头、54 份 MHTML 和 40 份实际路径。两套 SDK 中独立图元库的 45 个核心文件与其工作区逐字节相同。独立库的 Python wheel 与本地包内 13 个文件相符，公开清单保留 9 个名称。用套件中的 WMF 经 Python 绑定和独立 CLI 生成四种格式，逐字节相同。
- 7 份 HTML、18 份标记变体及 38 个带标点和空白的文件名与原版解析一致。30 组同时使用图片、样式和链接的网页分别测试直接转换、移走原件后使用新旧 Bundle 重导出，核对 630 份主文件、600 个旁文件以及 90 页 PDF 的 360 个链接。稳定书籍标识按输入的生产者版本复算。
- 用原项目的跨页表格和正文锚点输入再次验证 75 份导出。紧邻文字、行合并、重复与缺失目标均保留原版行为。两页有像素差异，已逐页核对表格边线和链接下划线。画面和对应复验方法见[决策记录](decisions.md)。
- 对 392 页《Draw Guide》另外从整本原件解析，两端直接转换的 900 个文件和读取 Bundle 后的 1,740 个文件各自逐字节相同。后一条路径每种导出多带 420 份按摘要命名的模型图片，均可在前一条路径的页内图片中找到相同字节。两代 Bundle 共 872 个文件，仅 Model 与 Middle 各有一个生产者版本差异。
- CLI 的 169 组共用参数退出码与原版一致。另测新增的 `--source-map`，旧命令报未知选项并退出 2，新命令在 Markdown 输出中报格式选项不适用并退出 1。损坏 PDF 的命令行错误保留核心消息和退出码，省去 Python 调用栈。
- 本地地址修正前后的 1,294 份 EPUB 核对 9,691 个条目，只观察到时间差异。364 本含插图的书籍经 WebKit 与 Firefox 实测 21,664 次图片位置，独立插图没有越界。MuPDF 四种窗口合计 7,529 页，回读结果与上次构建一致。详见[插图检查表](epub-figures-macos-arm64.json)。

另有[独立用例复核](cases-macos-arm64.json)覆盖跨栏、图层、PDF 表格及 OpenDocument 重复行列。232 个最终排版值相同。6.1 磅下有 5 处中间最小宽度相差一个浮点间隔，在该批次未改变排版。详见[观测范围](coverage.md#自动关联以外的检查)。

## 已核实的边界

- 扩展原版测试 16,957 通过、1 失败。Draw Guide 第 374 页的原断言把正文框用于包含图注的父框。两端实测父框、正文框和图注一致。开发适配实验另有 1 项依赖 Python 解释器锁的测试失败，Rust 生命周期由独立并发和进程试验覆盖。两次原始失败记录均保留。16,958 个测试编号中 15,414 个可追溯到提取输入或共用内核调用，1,544 个未建立此类关联。详见[覆盖统计](coverage.md)。
- 保留原版的 PDF OCR 拒绝行为。把表格中含相对路径图片的 HTML 当作新文档导入时，两端均可能在再存 Bundle 时报告素材缺失。保留原 Bundle 或使用 SDK 的 `embed_html_images` 可以独立传递。
- 缺少源字体的私用字符可能显示空框。EPUB 窄屏阅读时部分表格内宽图仍可能被裁，独立图片和表格内图片分别验收。HTML 离线生成不访问外网，浏览时外部脚本可能不可用。二进制按解包、回读与实际画面验收。
- 本轮仅验收 macOS ARM64。其他平台、DocVortex 的 Python 绑定和 MinerU 直接切换不在本轮范围。

## 性能与复验

在本机连续处理相同的 53 份输入，五轮中位耗时由 23.509 秒变为 8.262 秒（-64.85%），另起进程测得的进程树峰值中位数由 953.30 MiB 变为 690.16 MiB（-27.60%）。本轮 137 组，额外反序复测 1 组，共 690 对运行，核对 65,960 次文件内容。各项结果和回退解释见[性能记录](performance.md)和[分项表](performance-macos-arm64.md)。

按[本机复验步骤](../docs/validation.md)查阅或重放。已有本机证据时，在项目根目录运行 `output/oracle/venv/bin/python -IB dev/acceptance.py --check`。原版参照、开发工具和语料均无需放进产品运行目录。
