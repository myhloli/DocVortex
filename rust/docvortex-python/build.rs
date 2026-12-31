/// macOS 扩展由宿主解释器提供稳定 ABI 符号，直接通过 Cargo 构建也走同一路径。
fn main() {
    pyo3_build_config::add_extension_module_link_args();
}
