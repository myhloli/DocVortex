use docvortex::{
    image::{ImageArray, Sample},
    pdf::images::crop_np_img,
};
/// 用独立 SDK 的公开入口保留数组位深，在赋值阶段才进入八位 RGB。
fn call<T: Sample>(
    c: usize,
    values: impl Iterator<Item = T>,
    b: [f64; 4],
    pad: [usize; 2],
) -> docvortex::Result<(ImageArray, [i64; 8])> {
    let img = ImageArray::new(17, 11, c, values.collect())?;
    crop_np_img(b, &img, pad)
}
/// 逐项校验坐标、通道、像素和基线拒绝分支，按消息核对所有广播错误。
fn main() {
    let mut source = &include_bytes!("array.bin")[..];
    let (mut ok, mut rejected, mut mismatch) = (0, 0, 0);
    for (idx, line) in include_str!("array.txt").lines().enumerate() {
        let f = line.split('\t').collect::<Vec<_>>();
        let c: usize = f[1].parse().unwrap();
        let b = std::array::from_fn(|i| f[2 + i].parse().unwrap());
        let pad = std::array::from_fn(|i| f[6 + i].parse().unwrap());
        let values = (0..(11 * 17 * c)).map(|i| (i * 17 + 3) as u8);
        let r = match f[0] {
            "0" => call(c, values, b, pad),
            "1" => call(c, values.map(|x| (x as u16) * 13), b, pad),
            "2" => call(c, values.map(|x| x as f32 * 2.5 - 103.25), b, pad),
            _ => unreachable!(),
        };
        if f[8] == "ok" {
            let loc: [i64; 8] = std::array::from_fn(|i| {
                i64::from_le_bytes(source[i * 8..i * 8 + 8].try_into().unwrap())
            });
            let n = (loc[6] * loc[7] * 3) as usize;
            let (bytes, remaining) = source[64..].split_at(n);
            source = remaining;
            ok += 1;
            let (image, position) = r.unwrap_or_else(|e| panic!("{idx} {line} {e}"));
            assert_eq!(position, loc, "{idx}");
            assert_eq!(image.size(), [loc[6] as usize, loc[7] as usize]);
            assert_eq!(image.channels(), 3);
            assert!(image.pixels() == bytes, "{idx} {line} {loc:?}");
        } else {
            let err = r.unwrap_err();
            assert_eq!(err.code, "invalid_data");
            rejected += 1;
            if err.message != f[8] {
                mismatch += 1;
                if mismatch <= 5 {
                    println!("{idx} {line}\n{}", err.message);
                }
            }
        }
    }
    assert!(source.is_empty());
    println!("accepted={ok} rejected={rejected} mismatch={mismatch}");
    assert_eq!((ok, rejected, mismatch), (207, 1713, 0));
}
