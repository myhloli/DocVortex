# cfb 0.17.0

取自 crates.io 的 cfb 0.17.0，MIT 许可见 LICENSE。只保留库和生产依赖。
src/internal/directory.rs 的两条兄弟项名称顺序约束仅在严格模式执行。
旧版 Office 写入的无序兄弟表与 olefile 一样支持只读访问。0.17.0 的查询按
父目录和名称索引定位流，遍历时仍校验下标、节点种类和环。DocVortex 不写回 OLE。
