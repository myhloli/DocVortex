/// 保留独立 Rust 入口，参数由共用的命令行实现处理。
fn main() -> std::process::ExitCode {
    docvortex_cli::run(std::env::args_os().collect()).into()
}
