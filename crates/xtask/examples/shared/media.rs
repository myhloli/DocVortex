//! 仅用于逐对回读过的二进制图片。URI 前缀、所有正文、顺序、路径与额外标记始终原样比较。
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Default)]
pub struct Media(HashSet<[String; 2]>);
impl Media {
    /// 仅加载本次回读报告许可的有序二元组，无许可表时回到严格字节比较。
    pub fn load(path: &str) -> anyhow::Result<Self> {
        if !std::path::Path::new(path).exists() {
            return Ok(Self::default());
        }
        Ok(Self(serde_json::from_slice(&std::fs::read(path)?)?))
    }
    /// 在下一个 URI 的 Base64 载荷处分割，原始正文、MIME 和分隔符保留在前一段。
    fn next(s: &str) -> Option<(&str, &str, &str)> {
        let i = s.find("data:image/")?;
        let start = i + s[i..].find(";base64,")? + 8;
        let rest = &s[start..];
        let len = rest
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
            .count();
        Some((&s[..start], &rest[..len], &rest[len..]))
    }
    /// 逐项核对编码差异，拒绝插入图片、类型变化和所有未经回读的文件。
    fn equivalent(&self, mut a: &str, mut b: &str) -> bool {
        while a != b {
            let (Some((x, u, l)), Some((y, v, r))) = (Self::next(a), Self::next(b)) else {
                return false;
            };
            if x != y {
                return false;
            }
            if u != v {
                let (Ok(p), Ok(q)) = (STANDARD.decode(u), STANDARD.decode(v)) else {
                    return false;
                };
                if !self
                    .0
                    .contains(&[p, q].map(|data| hex::encode(Sha256::digest(data))))
                {
                    return false;
                }
            }
            a = l;
            b = r;
        }
        true
    }
    /// 只在相同 JSON 指针消除已确认的二进制编码差异。资产摘要仅在指定资产清单内处理。
    pub fn align(&self, a: &mut Value, b: &Value, hash_map: bool) -> usize {
        if self.0.is_empty() {
            return 0;
        }
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => x
                .iter_mut()
                .map(|(k, v)| {
                    y.get(k).map_or(0, |w| {
                        self.align(
                            v,
                            w,
                            (hash_map && v.is_string()) || k == "assets" || k == "asset_sha256",
                        )
                    })
                })
                .sum(),
            (Value::Array(x), Value::Array(y)) => x
                .iter_mut()
                .zip(y)
                .map(|(l, r)| self.align(l, r, false))
                .sum(),
            (Value::String(x), Value::String(y))
                if x != y
                    && (self.equivalent(x, y)
                        || (hash_map
                            && x.len() == 64
                            && y.len() == 64
                            && self.0.contains(&[x.clone(), y.clone()]))) =>
            {
                x.clone_from(y);
                1
            }
            _ => 0,
        }
    }
}
