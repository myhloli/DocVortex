# lopdf 0.48.0

源自 crates.io 的 lopdf 0.48.0，保留上游 MIT 许可、库源码和说明，省略测试及示例目标、开发依赖。集成回归使用冻结的 DocVortex 输入。

pypdf 在同一个资源字典中重复引用同一图像时可以直接嵌入流。上游的直接对象只接受字典，遇到紧随其后的 stream 会丢掉整页。src/parser/mod.rs 的 direct_dictionary 复用上游字典、空白、流头和结束符解析，只为图像且 Length 是直接非负整数的情况读取给定长度。无法确认边界时保持解析失败。原始文档不重写。对应 test_single_image_pdf_pagination 的 second_image 用例，必须报告 image_object_count 并保留原件。

M7 长页矢量分页沿用上游的流式语法解析器。Dictionary 在源文件解析阶段记住重复键，普通模式仍保留最后一次赋值。严格适配器可在读取当前字典时保留原件。ContentOperations::remaining 提供未读切片，按原始字节分配绘制操作。公开已有的有界 ASCII85 解码，避免复制解码算法。保留上游 rustfmt.toml。运行 dev/verify_long.sh 对照损坏页树、悬空资源、绘制顺序、流预算、文本和像素。
