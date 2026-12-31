use docvortex_common::language::guess_code_language;

/// 验证常用语言、中文和空输入的判定结果。
fn main() {
    for line in include_str!("../../../tests/fixtures/m1/code.txt").lines() {
        println!("{}", guess_code_language(line));
    }
}
