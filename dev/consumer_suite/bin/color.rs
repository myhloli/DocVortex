use docvortex::{
    assets::{ImageArray, crop_pil_image},
    pdf::images::{crop_img, get_crop_img, get_crop_np_img},
};
/// 独立读取期望原始像素。无需额外图片解码器，含空图也验证通道数。
fn verify(row: usize, id: usize, a: ImageArray, input: &mut &[u8]) {
    let sizes = [a.width(), a.height(), a.channels()];
    for dim in sizes {
        let expected = u32::from_le_bytes(input[..4].try_into().unwrap()) as usize;
        assert_eq!(dim, expected, "row={row} id={id}");
        *input = &input[4..];
    }
    let (bytes, rest) = input.split_at(a.pixels().len());
    assert!(a.pixels() == bytes, "pixel difference row={row} id={id}");
    *input = rest;
}
/// 对照相同像素输入的四种裁剪规则，并保留模型贴回参数。
fn main() -> docvortex::Result<()> {
    let mut reference = &include_bytes!("color.bin")[..];
    let mut count = 0;
    for (i, line) in include_str!("color.txt").lines().enumerate() {
        let args = line
            .split_ascii_whitespace()
            .map(|s| s.parse::<f64>().unwrap())
            .collect::<Vec<_>>();
        let c = args[0] as usize;
        let b: [f64; 4] = args[1..5].try_into().unwrap();
        let scale = args[5];
        let pad = [args[6] as usize, args[7] as usize];
        let source = ImageArray::new(
            17,
            11,
            c,
            (0..17 * 11 * c).map(|v| (v * 17 + 3) as u8).collect(),
        )?;
        verify(i, 0, get_crop_img(b, &source, scale)?, &mut reference);
        verify(i, 1, get_crop_np_img(b, &source, scale)?, &mut reference);
        let unit = std::array::from_fn(|j| b[j] / [17., 11.][j % 2]);
        verify(i, 2, crop_pil_image(unit, &source)?, &mut reference);
        if args[8] == 4. {
            let (a, p) = crop_img(b, &source, pad)?;
            assert_eq!(
                p,
                [
                    pad[0] as i64,
                    pad[1] as i64,
                    b[0].floor() as i64,
                    b[1].floor() as i64,
                    b[2].ceil() as i64,
                    b[3].ceil() as i64,
                    a.width() as i64,
                    a.height() as i64
                ]
            );
            verify(i, 3, a, &mut reference);
        }
        count += args[8] as usize;
    }
    assert!(reference.is_empty());
    println!("{count} crops both shapes and pixels verified");
    Ok(())
}
