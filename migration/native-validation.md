# M1 验证记录

这里记录工程早期的测量和选型，保留当时的样本数和待办。最新语料范围、图元集成和验收结论见[数量说明](coverage.md)及[决策记录](decisions.md)。

在固定参照生成后运行 dev/runtime.sh、dev/verify_native.sh。Rust 样例进程只保留系统 PATH。前者提取经过独立摘要校验的 Mach-O 库，后者从 bin 相对查找资源，刻意离开项目工作目录，对缺失和损坏的运行库分别做负向检查。output/runtime/bin 下的检查程序仅为开发工具，M8 发行包仅选取产品文件。

- cargo test --locked --workspace 中 122 项通过，包括原 core 109 项。参照版本全量运行另录于 output/oracle/test-clean.log，16926 通过、32 跳过。原版通过数不能当作 Rust 测试数。
- Magika v1.1.0 与 ONNX Runtime 1.30.0 处理 109 份文件的内存和路径判型，11 个代码输入含空行，标签逐项相同。
- 同版本 PDFium 处理 31 份 298 页，每页码点、松紧字框、图像和矢量路径对象数、旋转角、0.5 倍整页 RGB 字节与参照一致。另验证无效文档、越界、无效缩放裁剪、多线程反复开关与重绘。结论限于采集与渲染，布局语义另验。
- PDF 样页 output/m1.pdf 由 krilla 写出。lopdf 回读页数及链接目标，PDFium 读出中文、23 个矢量对象与一个实际图片。用 Poppler 查看 output/m1.png，表格四条横线和三条竖线闭合，文字在单元格内，分式、根式和上标完整，含编号的原图在第三行内。
- mathema 对二次根式的 MathML、OMML 和真实 WIRIS MTEF 回读保留分式、根号及正负号，SVG 有轮廓无诊断。mitex-parser 可识别样本的环境及两处公式。语法树将环境边界转换成名称，其文本偏移不能用作原文偏移，M4 须按节点理解，另验宏与边界。
- 历史选型试验已从工作区依赖移除。f-office-emf 0.15.0 原版对两个 EMF+ Only 样本均无绘制对象。补充缺失图元和已确认近似策略后，WMF、几何和部分支持 EMF+ 分别有 4、8、4 项。最后一份保留三条代表色和一条纹理诊断。上游 159 项回归通过。M5 仍需核实图元转 SVG、位图回退、透明度、混合流、Office 视觉及异常占位行为。

## 独立图元库复验

用户要求的独立 metafile-render 改造已在其自身仓库完成本机验证。开发依赖通过 workspace 引用相邻仓库 rust/core，关闭默认特性。xtask 示例调用公开接口处理 basic.wmf、geometry-only.emf、fallback-only.emf 的 SVG 和 PNG，核实尺寸、四条诊断及 SVG 内嵌后备图，usvg 解析出实际图形。docvortex-rs 未引入图元绘制逻辑、Python 绑定或该项目的回归工具。测试日志见 output/writer-sdk.log。M5 继续按原 Office image.py 处理尺寸、限额、后备图与占位策略。
