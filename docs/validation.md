# 如何核验一项迁移结果

[在 0.12 上运行回归测试与语料基准](../tests/benchmarks/README.md)可直接使用本仓库的样本和当前源码构建的 wheel。下文保留全量迁移时的差分验证流程。

建议先查具体入口或文件名。公开路径、输入输出、历史用例和本机运行记录是四类不同的证据。

| 想确认的事 | 从这里开始 | 检查内容 |
| --- | --- | --- |
| 原有调用如何在 Rust 使用 | [公开接口清单](../migration/api-matrix.json) 和 [SDK 示例](sdk.md) | 原模块、符号、方法、默认值及 Rust 路径。开发工具另行编译外部调用者 |
| 某种格式能否实际转换 | [格式清单](../migration/format-matrix.json) 和 [产物索引](../migration/format-evidence.json) | 解析、保存结果包、回读、重复导出，以及正文和资源 |
| 原用例如何验证 | [测试清单](../migration/test-matrix.json)和[数量说明](../migration/coverage.md) | 文件、执行结果、关联输入、触发 Rust 函数的用例数、所属模块。各统计有交集 |
| 某次差异如何处理 | [决策记录](../migration/decisions.md) 和 [进度](../migration/progress.json) | 实际输入、复现方式、修改、例外及本机 evidence 文件 |

## 0.12 发布验收

在 macOS ARM64 的全新仓库上按 [CI](../.github/workflows/ci.yml) 运行。准备 Rust 1.100.0 的 rustfmt、clippy 和 rust-docs（打包收集许可用），以及开发用 Python 3.14。先执行 `cargo fetch --locked`、`dev/runtime.sh`，之后可以离线构建。使用 `dev/build_release.sh`、`python3 -IB dev/package.py` 和 `python3 -IB dev/smoke_release.py` 打包和回装。冒烟测试在含中文和空格的路径解压，检查两个文件清单、七种导出、PDF 表格、空缓存和独立 SDK。公开 CI 只使用随仓库分发的样本。

完整差分需要保存的语料、原始参照、工具链和历史输出。安装 0.11.5 正式 wheel、pypdf 和 lxml 后运行 `python -IB dev/release_regression.py`。CLI 选项和错误与已发布 0.11.5 比较。该脚本在 macOS 沙箱中比较 0.12 与已同步 v0.11.5 的历史 Rust 归档，检查原始输入、删除原件后的导出和读取 Python 2.0 包。EPUB 的 UUID 由包含生产者版本的内容计算。文档内部条目、PDF 内容流和渲染像素单独比较。图元测试另需在 `output/metafile-1.0.0` 放置上游同版 macOS ARM64 的 CLI 归档和 wheel。

下文的 0.1.0 包、同级目录、M0 到 M8 阶段编号、批次编号和性能记录均对应当时开发环境。完整历史记录不能当成正式归档的指纹。固定标签从本仓库获取，独立开发区可设置 `DOCVORTEX_HISTORY` 指向含 v0.11.5 的克隆。早期 M8 逐字节用例只用于重放相应历史快照。

## v0.11.5 增量验收

迁移母本仍是 v0.11.2。增量使用 v0.11.5 的提交 `6fb751d6a10ea9717252df7baf899c6420a66562`。当前构建的归档摘要、图片回读和反序测量见[增量记录](../migration/sync-0.11.5-macos-arm64.json)。同一份表格分别经区域恢复和公开接口检查，覆盖表格跨度、文字位置、字号、列宽、底色缺失和边界穿字。八页 PDF 来自该标签的 `test_native_pdf_table_fill_boundary.py`，四组正例在前，四组反例在后。

本机工作区保留旧 CLI、Draw Guide 7.5 的 2.1 Bundle 和隔离验收解释器。以下命令写入新目录，基准包含进程启动、加载、四种导出和写盘。最后一步从相邻只读仓库提取固定 Git 对象，使用固定环境的原生扩展，不导入开发树。复验时要使用与记录对应的 CLI。独立运行最后一条命令时可以省略 `--bench`，此时不比较两版四种整书导出。

```sh
PY=output/oracle/venv/bin/python
OLD=output/sync-0115/baseline/runtime/bin/docvortex-rs
NEW=dist/docvortex-rs-0.1.0-macos-arm64/bin/docvortex-rs
RUN=$(mktemp -d output/replay-0115-XXXXXX)
cargo test --offline --locked --workspace --no-fail-fast -- --include-ignored
"$PY" -IB dev/bench_webp.py "$OLD" "$NEW" "$RUN/bench"
"$PY" -IB dev/verify_sync_0115.py "$NEW" "$RUN/verify" --bench "$RUN/bench"
```

缓存单项对照使用当前 SDK 源码的独立副本，只在 `raster::webp` 中禁用缓存分支。对照程序和单行差异保存在 `output/sync-0115/ab/`。将上面的 `OLD` 换为该目录下的 `no-cache`，另建 `RUN` 目录，即可反序计时。此比较的两侧都采用 JPEG。本地交付的库没有该测试开关。

## M8 后的五项改动

[新增行为](../migration/decisions.md#m8-后续改动素材去重多格式共享与三个错误修复)单独保留当时的验收数据。旧版的逐文件回放仍描述当时的 M8 构建，不能把它当作新版别名清单和三处错误修复的预期结果。该历史构建的摘要与实测值见[本机记录](../migration/compact-exports-macos-arm64.json)。

在保有原始验收目录的 macOS ARM64 工作区执行以下命令。前两项只使用 Rust，第三项需要预先采集的测试数据，最后一项仅在开发环境读取原版归档、对照文件和测量命令行进程。

```sh
cargo fmt --all -- --check
cargo clippy --offline --locked --workspace --all-targets -- -D warnings
cargo test --offline --locked --workspace --no-fail-fast -- --include-ignored
output/oracle/venv/bin/python -IB dev/compact_exports.py dist/docvortex-rs-0.1.0-macos-arm64/bin/docvortex-rs --bench
```

这次对 21 份 HTML 各生成七种格式，检查所有文件非空、DOCX 和 EPUB 的 ZIP 条目完整性以及 PDF 可回读。对 Draw 的三种文本输出另做逐文件比对，单独核验协议、图片和旧版加载。没有为全部 147 份导出重新做逐页视觉验收。

## 参照和边界

固定参照为 DocVortex v0.11.2，提交 `f92089f75d120f42763d81d5b61a071288025e72`。原仓库工作目录中的本地改动及后续提交不参与比较。参照解释器只在开发目录运行。Rust SDK、CLI、PDF 工作进程均不得借用参照环境。`../metafile-render/rust/core` 是独立的 Rust 依赖，图元库的 Python 绑定另行测试。

开发验收需要本机保存的 `output/`，其中有独立参照安装、固定语料、真实文件、人工标注、软件工具和逐轮产物。原文件可能来自外部语料集，未随发行包分发。不要在已冻结的目录上重新初始化。要新建参照时，在另一个干净目录中准备同级源码、原始语料和开发工具，按 `dev/bootstrap.sh`、`dev/oracle.py` 的 setup 和 replay 流程生成，再对照 [基线指纹](../migration/baseline.json)。生成时间和压缩容器可能影响摘要。复现原轮次需要保留当时的输入字节。各组的 `--capture` 用于补采对应参照，常规复验直接读取已冻结结果。

## 本机重放与续跑

在源码根目录执行。开发机另需 Rust 工具链、Apple 开发工具、Poppler、测试用 TeX、排版和浏览器工具，以及 `output/oracle/venv`。产品使用者只需[离线工具](offline.md)。不要用 `-O` 关闭开发脚本中的断言。

```sh
PY="$PWD/output/oracle/venv/bin/python"
export DOCVORTEX_RUNTIME_DIR="$PWD/output/runtime"
export ORT_DISABLE_TELEMETRY=1
"$PY" -IB dev/verify_all.py
```

首行输出检查点目录。若仅因外部原因中断，将下方路径改为实际目录即可续跑。工具重新校验源码、依赖、脚本、基线、模型库、工具版本和已通过组的日志摘要。中断或失败的组会保留原日志并重新执行。源码有变化时开新轮次。

```sh
"$PY" -IB dev/verify_all.py --resume output/accepted/regression-xxxxxxxx
"$PY" -IB dev/verify_all.py --only pdf_sdk history
```

`status.json` 中 `complete` 表示所选组全部成功，`full` 表示执行了全部组。只跑一组不会产生全量通过标记。单独查找差异时从失败组的日志进入实际语料编号，再对照相应的 `dev/verify_*.sh`。原版测试、视觉质量裁决、独立包验收和性能测量各自保留证据。

- `dev/verify_upstream.py` 执行上游测试。`--expanded` 使用额外原件与工具。`dev/legacy_core.py` 只在开发环境中接入测试适配器，以观察原调用是否触发迁入的 Rust 内核。保留 pytest 的原始退出码和失败信息。`dev/map_tests.py --check` 核对原测试清单和已经逐项核实的例外。任何新失败、漏项或跳过均需单独检查。
- `dev/public_probe.py --final` 从外部使用者角度编译调用路径。`dev/test_links.py` 按真实采集记录关联原测试和差分输入。原测试执行成功、命中共享函数、独立 Rust 断言与整份输出通过，分别计数。
- `dev/verify_m2.sh` 检查协议和双向 Bundle。`dev/verify_m3.sh` 检查七种导出。`dev/verify_m4.sh`、`dev/verify_m5.sh` 和 `dev/verify_ofd.sh` 从原始文件重走非 PDF 路径。图像、分页、PDF 底层、分类、长页、结构、表格和全文另有专项。`dev/verify_history.sh` 使用原测试的实际输入、原断言和离线包补验历史问题。
- `dev/verify_metadata.sh` 补验声明日期、周历与页数。`dev/web_extras.py` 在 M4 的采集步骤中取得 33 份跨项目输入，优先读取已校验的本机副本，缺失时按[文件清单](../migration/format-cross-inputs.json)读取同级项目里的固定 Git 对象。常规回归只读采样记录。
- `dev/verify_history.sh` 中的 `dev/formula_evidence.py` 先核实公开输出的公式为空，再用验收专用的阅读顺序快照复验检测值。`dev/asset_assertions.py` 运行原测试，`dev/payload_cases.py` 另行对照图像协议和拒绝路径。可在 `output/native/pdf/formula-evidence`、`output/asset-assertions` 和 `output/payload-cases` 中找到输入和结果。

### 补充文档与 PDF 回读

- 新建参照时，M4 的采集步骤在补充输入就绪后执行 `dev/format_chain.py --capture`。已有参照可用 `"$PY" -IB dev/format_chain.py` 重新运行，按本次打印的目录查看 `compare.json`、`results.json` 和 `readback.json`。逐页结果必须符合[核实过的清单](../migration/format-cross-macos-arm64.json)。每次都重新生成完整的 Rust Bundle。
- `dev/verify_history.sh` 运行 `dev/link_boxes.py`，比较 120 组链接的目标、几何位置和文字。`output/link-boxes/` 保留成对的原版与 Rust PDF。
- 所有相关成品存在后可用 `"$PY" -IB dev/verify_all.py --only glyphs` 复核[嵌入字形](../migration/glyph-macos-arm64.json)。该步骤依赖 M3、M4、M5、OFD 与历史回归的本机产物、`check_semantics` 以及开发环境中的 FontTools、pypdf、PDFium 和 Poppler 的 `pdftotext`。`output/glyph-check/index.json` 保存 1,536 个成品编号及摘要，`mixed.json` 保存 97 份混排文档的复制结果。出现未知缺字或原有裁决页面变化时，需要先检查涉及的成品。

## 怎样判断差异

1. 从同一输入字节、文件名或显式文件类型、页码范围和选项开始。核对模型、中间结果、元数据、诊断、错误类别、参数、顺序和资源引用。对包含时间戳等可变字段的试验保留基线多次运行记录。
2. 直接解析得到的资源与结果包外置后的资源分开核对。分别从原版和 Rust 保存的 Bundle 重新导出，确认离开原文件仍有正文、素材及关联。逐文件回读正文和旁文件。若图片编码不同，保留两端摘要并按解码内容和对应位置检查。
3. DOCX 回读文本、段落、表格、OMML、关系与图片，配合排版后的页面检查。EPUB 回读包结构、导航、章节、公式、链接和素材。PDF 逐页检查文字、坐标、链接、图片、页面尺寸和光栅图。压缩流、内部编号和子集字体字节可以不同。缺字、遮挡、错位和丢素材必须追查。
4. 对需人工确认的页面保存配对图片和指纹。`migration/*-macos-arm64.json` 中的视觉记录对应本机已检查产物。输入、页面或渲染变化时重新看原图与裁剪图，不要直接以当前输出覆盖已有裁决。

## 离线交付与性能

在打包完成后，先核对发行文件摘要，再从归档实际解压。验收使用 macOS 沙箱限制联网和源码目录访问。SDK 示例在空 Cargo 缓存中使用随包提供的依赖离线编译。

```sh
(cd dist && shasum -a 256 -c *.sha256)
"$PY" -IB dev/check_delivery.py
"$PY" -IB dev/check_consumer.py
"$PY" -IB dev/metafile_delivery.py
"$PY" -IB dev/metafile_exports.py
```

`dev/check_consumer.py` 从实包 README 提取两段 Rust 代码。第一段在 SDK 目录外编译，核对外部应用的 EPUB 回读。第二段结合 `dev/table_client.rs` 检查单页多区域的真实调用。只依赖公开的 `docvortex`。`dev/table_client.py` 从固定版的结果取候选框，逐项校验页尺寸、HTML、来源、分数、诊断、异常和裁片。应用在禁网的独立临时目录里执行，交付证据保留在 `output/m8-consumer.json` 的 `regions` 项。

`dev/check_delivery.py` 还会在独立的中文路径中重建相同输入，对照固定版 CLI 的 169 组参数、环境变量、退出码、诊断、路径和实际写入的文件。用法错误比较状态和原有选项校验消息。帮助、版本及框架生成的语法提示按各自的命令行工具检查。三个 LaTeX 导出中的 PNG 比较解码后像素。损坏 PDF 导致 PDFium 抛错时，核对末行的错误内容和退出码，Rust CLI 不打印 Python 调用栈。

### 独立应用与异常恢复

先完成离线目录、SDK 实包测试和主回归的 `sdk` 组。第一条命令会输出新建的 `consumers-` 目录，第二条命令使用该目录，并与最近一次完整格式回归重新对照。最后一条只读复查，核对所有原始文件的摘要。

```sh
"$PY" -IB dev/check_extended.py --run
"$PY" -IB dev/check_extended.py --record output/accepted/consumers-xxxxxxxx
"$PY" -IB dev/check_extended.py --check
```

`dev/consumer_suite` 用固定版生成测试输入，解压 SDK 后在另一个新目录中从空 Cargo 缓存离线编译 13 个应用。固定版只在开发端生成参照或回读产物。应用运行时仅允许测试程序及需要的工作进程，PATH 不含可执行文件。覆盖逐像素裁片、区域表格、工作进程中断与恢复、输入类型与错误参数、字节导出、Bundle 重用、HTML 内嵌图片和安装回滚。原始证据按批次保存在 `output/accepted/`。其中 `inputs`、`reopen`、`html` 子目录同时保留两端完整协议和错误。`migration/consumer-macos-arm64.json` 绑定消费方源码、实包、工作进程和运行记录。重新构建实包或修改测试后重新运行三条命令。

最小消费项目只依赖 `docvortex`。扩展测试另外用 `serde_json` 传递原始模型和输入样本。其中 `visual` 逐一比较 357 次已有页图调用和 51 次 PDF 调用，检查成功图像、失败前已经修改的块、原始坐标、拒绝文字以及会话失效后的行为。切换 SDK 版本时应同时使用同一归档的工作进程。工作进程验收还会主动发送过期协议帧，确认不会误读旧数据。

`filetypes` 对比固定版 23 个分类集合与字典、399 组名称和 29 组 RTF、MHTML 文件头。文件查询覆盖真实路径后缀、短扩展名、大小写、连续点号、Office 锁文件、可扫描后缀和 MIME 映射。判断某次转换时，另查同一输入的属性、分析和错误记录。

独立应用 `inputs` 写入含空格、括号、加号、@ 和字面 `%20` 的文件名。HTML 标题标识取决于完整来源 URI。比较两次解析时须用同一条真实路径，或者给两端传入相同的 `HtmlSourceContext`。仅移动已保存的 Bundle 不会重算标题标识。用 `cargo test --locked --offline -p docvortex --test sdk source_context` 可单独检查地址编码及显式上下文。

图元验收使用同级仓库中[独立库的参照与实包](https://github.com/myhloli/metafile-render/blob/v1.0.0/docs/rust-migration.md)。先在该仓库核实 90 份主语料和 647 份旧测试生成的输入、候选记录、`local-macos-arm64` 目录下的 CLI 和 ABI3 wheel。`dev/metafile_delivery.py` 在独立工作目录对照库、Python 绑定与发行包的实际结果，以原版作为参照，真实 DOC 另验脱离原件的导出。该脚本只在开发验收时启动 Python。`output/m8-metafiles/result.json` 保存逐项指纹、输入容器、MIME、嵌套状态和结果类型。

`dev/metafile_exports.py` 在上一步成功后使用同一发行包，重新打包六份各有 15 个图元的 DOCX。删除原件后，逐份导出七种格式。对每份新 Bundle 同时使用固定版写入器，分开核对图元改进与导出器本身的差异。`output/m8-metafiles/exports.json` 指向该次产物和 PDF 逐页记录。检查页面宽高、文字、阅读顺序、像素及[逐页差异摘要](../migration/metafile-pages-macos-arm64.json)。缺页、漏格式、指纹变更或旧报告与新包混用都会导致验收失败。

手动复验入门步骤时，按根目录与包内 README 逐行运行示例。保存 Bundle 后先移走原件，再把解压目录移到包含空格的中文路径。核对 Markdown 及旁文件、HTML 源位置、EPUB 内容，另取一份至少三页的文字 PDF，确认 `--pages 1-3` 只在 Bundle 中保留前三页。重排后的输出页数可以变化。

### Word 与 EPUB 独立阅读器

`dev/verify_m3.sh` 中的 `dev/word_visual.py` 调用与系统安装隔离的 LibreOffice。首次建立本机副本时可通过 `DOCVORTEX_TEST_LO_APP` 指定对应的 LibreOfficeDev.app。M3 核对 72 份、187 页，`dev/metafile_exports.py` 再核对 6 份、30 页。打开 `output/exports/word-cjk/pages.json` 和本轮图元产物下的 `word/pages.json`，按页对照两侧原文档、PDF、PNG 和[表格差异记录](../migration/docx-geometry-macos-arm64.json)。若某个输出发生未登记变化，先查看原图和两端版面。

在 M3、iWork、OFD、格式矩阵和图元导出都完成后，核对 EPUB 分页。开发机使用 `playwright-cli` 0.1.25 及其匹配的 WebKit、Firefox，可用 `PWCLI` 指向本机可执行文件。运行时仅向回环地址提供从验收文件中提取的页面和素材，退出后移除临时目录。再次复核已有记录只需第二条命令。

```sh
"$PY" -IB dev/epub_figures.py --run
"$PY" -IB dev/epub_figures.py --check
```

检查器核对每本书的正文、图像指纹和引用数，逐批保存尺寸与越界结果。记录见 `output/playwright/epub-figures.json` 和[样式及阅读器统计](../migration/epub-figures-macos-arm64.json)。详细的适用范围和 MuPDF 内嵌表格局限见[决策记录](../migration/decisions.md)。

### 性能测量

性能实验与编译、批量回归错开。`dev/bench_prepare.py` 先核对 53 个输入及两端应写出的正文、素材。`dev/bench_build.sh` 建立隔离的发行配置。`dev/bench_pair.py` 对每个配对单独落盘，使用相同运行目录重复命令可续跑。程序或数据变化后须保留旧轮次并用新目录开始。`dev/bench_report.py --check` 从原始配对记录重建报告，检查超过 5% 的耗时和内存回退是否已反序复测。诊断跟踪的数字单独记录，不计入正式结果。

已有完整测量时直接复核，保留原始环境、配对记录和已验收的报告。第一条要求当时的程序、工作进程和资源仍与本机测量目录相符。

```sh
"$PY" -IB dev/bench_report.py --check
"$PY" -IB dev/bench_tables.py --check
"$PY" -IB dev/bench_tables.py --initial --check
"$PY" -IB output/m8-final/perf_deltas.py --check
"$PY" -IB output/m8-write/check.py --check
```

需要测量新版本时，先独立保存上一轮 `output/M8-benchmark`、`output/M8-performance` 和 `migration/performance-macos-arm64.*`。以新的程序、输入和期望摘要重新开始。使用中断恢复功能时跳过准备和构建，直接重复配对命令。复测期间不要同时构建或运行大批量语料。用同一个 macOS 沙箱关闭两端所有子进程的网络访问，固定版继续用冻结的原生库，新版使用交付目录中的库。

```sh
cargo build --release --locked --offline -p xtask --bin xtask --example replay --example check_chain
"$PY" -IB dev/bench_prepare.py output/M8-benchmark
dev/bench_build.sh
/usr/bin/sandbox-exec -p '(version 1)(allow default)(deny network*)' "$PY" -IB dev/bench_pair.py output/M8-performance
"$PY" -IB dev/bench_report.py
"$PY" -IB dev/bench_tables.py
```

## 核对本机交付

用 `dev/verify_all.py` 返回的完整回归目录核对本轮的源码、逐组日志、公开接口、真实语料、离线包、SDK 及配对性能记录。生成前须完成全部分组、成品回读、独立消费者测试和反序复测。只检查已有索引时使用第二条命令。

```sh
"$PY" -IB dev/acceptance.py --regression output/accepted/regression-xxxxxxxx
"$PY" -IB dev/acceptance.py --check
```

本机索引保留每个分组的日志摘要、输入与交付物身份和性能明细的摘要。变更任何原始记录、参照、工具或绑定文件后，应重新执行受影响的检查并生成完整索引。离线包的使用者可直接核对包旁边的 SHA-256 文件，无需本机回归产物。

### 本轮额外对照

[实包补充记录](../migration/supplement-macos-arm64.json)中保留独立实包、图元核心文件、命令行参数、带特殊字符的来源路径、《Draw Guide》及跨页表格的实测信息。`records` 列出对应本机记录的 SHA-256。[原用例补充记录](../migration/cases-macos-arm64.json)同时检查分栏、PDF 图层、表格最终几何和重复的行列。以下命令在保留本轮 `output/` 的情况下使用，直接核对现有文件。普通用户无需这些开发产物。

```sh
"$PY" -IB output/m8-final/draw_compare.py uri --check
"$PY" -IB output/m8-final/extra.py uri
"$PY" -IB output/m8-cases/verify.py --check
"$PY" -IB output/m8-final/readers.py --check
```

在新目录重建时，可使用以上常规分组、`dev/check_delivery.py`、`dev/check_consumer.py`、`dev/check_extended.py`。额外实验及其对照文件仅保留在本机，重建后的发行包须产生新的校验记录。

## 0.12.0 的版本差异

对照冻结样本的测试需区分原版引用的所有素材和本次实际写出的旁文件。SANDAG 地图用例从保留 12 个逻辑名称的 2.0 Bundle 导出，Markdown 和 HTML 各写出 6 份唯一素材。正文逐字节比较，每条引用都必须落在实际文件上，图片内容集合保持一致。PDF 历史组仅允许省略未在正文中出现、且仍保留在整份原始素材库中的文件。

书签和 CJK 的两份逐页记录保留原参照文件、页数和可视化摘要。更新 16 份 Rust 侧 PDF 指纹前，逐份对照 0.1.0 的已缓存回读结果，页面记录完全相等，文档元数据只变更了 Producer 版本。新版本的 PDF 文件摘要和依赖生产者版本的 EPUB 标识符会改变。EPUB 打包时间同样独立检查。
