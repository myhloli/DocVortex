use serde_json::Value;
use std::{fs, path::Path};
/// 读取各组文档索引，数组顺序对应捕获时的物理页号。
pub fn load(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
/// 优先返回首个实际字段位置，避免长数组的错误淹没页号。
pub fn difference(a: &Value, b: &Value) -> String {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            for (i, (u, v)) in x.iter().zip(y).enumerate() {
                if u != v {
                    return format!("[{i}]{}", difference(u, v));
                }
            }
            format!(".len {} / {}", x.len(), y.len())
        }
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                if x.get(k) != y.get(k) {
                    return if x.contains_key(k) && y.contains_key(k) {
                        format!(".{k}{}", difference(&x[k], &y[k]))
                    } else {
                        format!(
                            ".{k} missing (expected {}, actual {})",
                            x.contains_key(k),
                            y.contains_key(k)
                        )
                    };
                }
            }
            "order".into()
        }
        _ => format!(
            " {} / {}",
            a.to_string().chars().take(80).collect::<String>(),
            b.to_string().chars().take(80).collect::<String>()
        ),
    }
}
