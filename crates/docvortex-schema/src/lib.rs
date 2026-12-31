//! DocVortex Model 2.0 和 Middle 2.1 的公开类型、校验和序列化。
#![forbid(unsafe_code)]
mod error;
mod links;
pub use error::*;
pub use links::*;

/// 为公开协议枚举生成唯一、大小写严格的线格式值和字符串转换。
macro_rules! wire_enum {
    ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        #[derive(Debug,Clone,Copy,PartialEq,Eq,Hash,PartialOrd,Ord,serde::Serialize,serde::Deserialize)]
        pub enum $name {
            $(#[serde(rename=$label)] $variant),+
        }
        impl $name {
            pub const ALL:&'static [Self]=&[$(Self::$variant),+];
            /// 取得与协议判别字段完全一致的名称。
            pub const fn as_str(self)->&'static str{
                match self { $(Self::$variant => $label),+ }
            }
        }
        impl std::fmt::Display for $name{
            /// 输出稳定的协议字面量，便于错误和导出使用。
            fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{
                f.write_str(self.as_str())
            }
        }
        impl std::str::FromStr for $name {
            type Err=$crate::DocumentError;
            /// 只接受声明的线格式，格式别名在输入准备层处理。
            fn from_str(value:&str)->$crate::Result<Self>{
                match value { $($label=>Ok(Self::$variant),)+ _=>Err($crate::invalid(format!("Unknown {}: {value}",stringify!($name)))) }
            }
        }
    }
}
mod block;
mod document;
mod inline;
pub use block::*;
pub use document::*;
pub use inline::*;

pub const MODEL_SCHEMA: &str = include_str!("../../../schemas/model-2.0.json");
pub const MIDDLE_SCHEMA: &str = include_str!("../../../schemas/middle-2.1.json");
mod wire;
pub use wire::*;
