# DocVortex 0.12 回归与性能基准

从仓库根目录运行。使用独立虚拟环境安装当前源码和测试依赖。需要仓库指定版本的 Rust 工具链。首次构建会下载原生库和编译依赖。日常用户安装的 wheel 不带测试语料。

```sh
python -m pip install '.[test]'
python -IB -m pytest -q tests
```

## 选用测试

| 目标 | 命令 |
| --- | --- |
| 检查已安装的 wheel、运行库、CLI 和模型 | `python -IB tools/verify_installation.py` |
| 安装回归与图像数值真值 | `python -IB -m pytest -q tests/python tests/test_image_numeric.py` |
| 用 21 种输入逐一验证七种导出 | `python -IB -m pytest -q tests/test_format_matrix.py` |
| 复验分页、加密和裁剪 | `python -IB -m pytest -q tests/test_pdf_pagination.py tests/test_image_pagination.py` |
| 检查人工标注、图文归属与跨页上下文 | `python -IB -m pytest -q tests/unittest/test_flash_manual_annotations.py` |
| 写出带框 PDF、模型和几何检查记录 | `python -IB tools/review_flash_annotations.py --output output/annotations` |
| 校验完整标注文件的结构和关联 | `python -IB tools/verify_flash_layout_gt.py` |

LaTeX 生成和协议测试无需外部工具。真实文档编译用例需要安装 TeX Live、XeLaTeX 和 latexmk。在完整的 TeX 环境中设置 `MINERU_REQUIRE_TEXLIVE=1` 可将缺少组件视为失败。

执行 Rust 测试前按 [SDK 指南](../../docs/sdk.md) 准备运行目录。下面的独立表格回归读取本仓库的 PDF，在常规 Cargo 测试中标记为忽略，由 Ubuntu CI 单独调用。

```sh
dev/runtime.sh
cargo test --locked --workspace
cargo test --locked -p docvortex-flash --lib frozen_table_manifest -- --ignored --nocapture
```

- [电子表格](../../crates/docvortex-office/tests/spreadsheet_regions.rs)对照 115 个输入，每个输入检查六档固定间隔、三档自动候选、选择结果和区域成员。数据取自 v0.11.5 的 `tests/test_native_spreadsheet_regions.py` 中的 `_CASES`，与 `native_nonpdf_54.json.gz` 的 `regions` 按名称合并。JSON 内每项依次为去掉名称的输入、选择真值和固定间隔真值。
- [PDF 表格](../../crates/docvortex-flash/src/table/regression.rs)沿用原评估器的普通字符输入和整数页面尺寸。12 份文件包含 133 项原始记录和 6 处额外表框，逐项核对行列、合并跨度和单元格文本摘要。原始记录中的 42 项经过人工核实，另外 91 项用于历史回归。测试打印的 p95 覆盖当前构建中的恢复过程，不能与旧版单独预热过的发布阈值直接比较。

## 批量回放

每次使用新的报告路径和重放目录。以 [0.12.1 清单](../fixtures/regression_manifest.json)核对文件集合、原始 SHA-256、成功页数和预期的 `pdf_ocr_unsupported`。清单含 32 个示例和 201 个测试 PDF 路径，部分文件内容重复。修改样本时请单独核实新旧内容和预期，不要从待测输出批量覆盖真值。

```sh
python -IB tests/benchmarks/pipeline.py --path demo/pdfs/demo1.pdf --runs 3 --output output/example.json
python -IB tests/benchmarks/pipeline.py --suite demo --output output/demo.json
python -IB tests/benchmarks/pipeline.py --output output/all.json --replay output/replay
python -B tools/score_repository.py output/replay --output output/layout.json
```

- `--suite pdf` 只跑测试目录下的 PDF。默认执行全部输入。每个文件每轮使用独立进程。成功文档须能导出非空 Markdown，Bundle 回读后核对正文、模型、语义数据和素材。对外置的内嵌图片比较字节。失败保留文件名和原因，以非零退出码结束。
- 报告按文件记录解析、Markdown 写出、Bundle 保存及复验耗时，单位为毫秒。峰值为执行该文档的进程驻留内存，单位为字节，包含验证开销。多轮记录各项中位数。性能对比使用同一机器、解释器、文件和轮数，关闭其他重负载。耗时或内存回退超过 5% 时交换版本顺序复测，并单列原因。
- 仓库内可用原件覆盖 120 页标注中的 8 页。按原件 SHA-256 定位，报告逐页指标，缺少重放记录或页数不符时退出。指标用于人工检查，未把剩余标注计作通过。如已有全量原件和两次完整重放，使用 `python -m tools.score_flash_layout_gt --help` 查看配对评分参数。图文归属、图形区域、图题关联另见 `tools/score_flash_*.py`。
- 版面分数与可视化检查互补。定位异常时先查 `layout.json` 的路径和物理页，再对照原件、标注和 `documents/<文档标识>/middle.json.gz`。重放目录可能含原文，CI 仅上传摘要和评分。

两份历史几何摘要可用 `python tools/diff_history_geometry.py reference.json candidate.json --output output/geometry.json` 逐坐标比较。检查差异后，`tools/apply_history_bbox_tolerances.py` 支持依据来源明确的报告更新指定副本。该工具会直接写入传入的夹具文件，CI 只在测试临时目录验证写入行为。

## CI 与历史范围

五个平台的安装验证覆盖 CPython 3.11 和 3.15。Linux x86-64 的 3.11 环境执行完整 Python 套件，其他组合执行安装与数值回归。独立的 [Document corpus](../../.github/workflows/corpus.yml) 每周日北京时间 03:17 或手动在 Ubuntu 执行。优先使用同提交、同分支已通过的 Linux wheel。没有可用产物时仅在当前 Linux 环境构建。

[0.11.5 原测试](https://github.com/myhloli/DocVortex/tree/v0.11.5/tests)和[迁移对照表](../../migration/test-matrix.json)用于查找原始断言。当前套件按公开行为选取，未复建 Python 内部函数、Click 测试入口和旧环境探针。部分旧断言的适配边界如下。

- PDF 分页比较返回字节和实际像素。快照在关闭后读取，内部打开页数和 Python 对象身份不作约束。
- LaTeX 等导出检查实际引用的素材，同时验证同名原件未被改写。没有正文引用的输入图片可仅保留在原素材库。
- HTML 回归覆盖控制字符。未配对 UTF-16 代理字符在 Python 与 Rust 交界处仍可触发编码错误，未承诺支持这类非法输入。
- 坏元数据及深层 PDF 检查可见像素、页数、表单和目录。旧 Python 实现发出的特定 RuntimeWarning 没有作为新接口保证。
