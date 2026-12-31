use docvortex::image::{
    ImageArray, Sample, encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri,
};
const ANGLES: [i32; 6] = [-90, 0, 45, 90, 180, 270];
/// 用相同的透明与非透明像素构造裁片，比较两类编码器的二进制结果。
fn capture<T: Sample>(
    arr: &ImageArray<T>,
    angle: i32,
    out: &mut Vec<String>,
) -> docvortex::Result<()> {
    for encode in [encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri] {
        out.push(encode(arr, [0., 0., 23., 19.], angle)?);
    }
    Ok(())
}
/// 渐进添加一类位深的彩色与透明输入。
fn plain<T: Sample>(px: [T; 4], out: &mut Vec<String>) -> docvortex::Result<()> {
    for c in [3, 4] {
        let a = ImageArray::new(23, 19, c, px[..c].repeat(23 * 19))?;
        for angle in ANGLES {
            capture(&a, angle, out)?;
        }
    }
    Ok(())
}
/// 逐字节核验高位深裁片和包含特殊浮点值的裁片。
fn main() -> docvortex::Result<()> {
    let mut out = Vec::new();
    plain([1u8, 128, 255, 0], &mut out)?;
    plain([1u16, 128, 511, 0], &mut out)?;
    plain([1.5f32, 128.5, 511.5, 0.], &mut out)?;
    let values = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -1.5,
        0.5,
        1.5,
        2.5,
        3.5,
        254.5,
        255.5,
        511.,
        123.7,
        1e10,
    ];
    for c in [3, 4] {
        let a = ImageArray::new(
            23,
            19,
            c,
            values.into_iter().cycle().take(23 * 19 * c).collect(),
        )?;
        for angle in ANGLES {
            capture(&a, angle, &mut out)?;
        }
    }
    let expected = include_str!("codec.txt").lines().collect::<Vec<_>>();
    assert_eq!(out.len(), expected.len());
    let diffs = out
        .iter()
        .zip(expected)
        .enumerate()
        .filter_map(|(id, (s, t))| (s != t).then_some(id))
        .collect::<Vec<_>>();
    println!("{} encoded outputs, differences {:?}", out.len(), diffs);
    assert!(diffs.is_empty());
    Ok(())
}
