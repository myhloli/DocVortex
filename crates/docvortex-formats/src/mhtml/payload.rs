//! MIME 主文档和可选部件共享同一套严格的传输编码检查。
use base64::{
    DecodeError, Engine,
    alphabet::STANDARD,
    engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig},
};
use mail_parser::MessagePart;
use std::sync::Arc;

/// 只忽略协议允许的折行与水平空白，兼容基线对末字节未使用位的处理。
fn binary(raw: &[u8]) -> Result<Arc<[u8]>, String> {
    let data = raw
        .iter()
        .copied()
        .filter(|b| !matches!(*b, b' ' | b'\t' | b'\r' | b'\n'))
        .collect::<Vec<_>>();
    let engine = GeneralPurpose::new(
        &STANDARD,
        GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    );
    engine.decode(&data).map(Arc::from).map_err(|e|{
        match e{
            DecodeError::InvalidByte(0,b'=')=>"Leading padding not allowed".into(),
            DecodeError::InvalidByte(_,b'=')=>{
                let i=data.iter().position(|b|*b==b'=').unwrap_or(0);
                if i%4>=2&&data.len()>i.next_multiple_of(4){"Excess data after padding".into()}else{"Discontinuous padding not allowed".into()}
            }
            DecodeError::InvalidByte(..)=>"Only base64 data is allowed".into(),
            DecodeError::InvalidLength(n) if n%4==1=>format!("Invalid base64-encoded string: number of data characters ({n}) cannot be 1 more than a multiple of 4"),
            _=>"Incorrect padding".into(),
        }
    })
}
/// 逐个检查转义及软换行，保留 MIME Body 字节而不做文本字符集替换。
pub(super) fn decode(part: MessagePart<'_>) -> Result<Arc<[u8]>, String> {
    let raw = part.raw_body();
    let bytes = match part
        .content_transfer_encoding()
        .unwrap_or("7bit")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "7bit" | "8bit" | "binary" => Arc::from(raw),
        "base64" => binary(raw)?,
        "quoted-printable" => {
            for (i, b) in raw.iter().enumerate() {
                if *b == b'=' {
                    let tail = &raw[i + 1..];
                    if !(tail.starts_with(b"\n")
                        || tail.starts_with(b"\r\n")
                        || tail
                            .get(..2)
                            .is_some_and(|v| v.iter().all(u8::is_ascii_hexdigit)))
                    {
                        return Err("Invalid quoted-printable escape".into());
                    }
                }
            }
            Arc::from(part.decoded().as_ref())
        }
        other => return Err(format!("Unsupported transfer encoding: {other}")),
    };
    if part.has_problems() {
        return Err("Malformed MIME part".into());
    }
    Ok(bytes)
}
