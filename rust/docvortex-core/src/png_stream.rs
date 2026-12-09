//! 按行恢复 8 位 PNG 样本，批次之间仅传递最后一行的原始样本。

/// 选择最接近线性外推值的相邻样本，相同距离时优先左、上、左上。
fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let p = i16::from(left) + i16::from(up) - i16::from(corner);
    let a = (p - i16::from(left)).abs();
    let b = (p - i16::from(up)).abs();
    let c = (p - i16::from(corner)).abs();
    if a <= b && a <= c {
        left
    } else if b <= c {
        up
    } else {
        corner
    }
}

/// 将非预乘通道合成到白底，舍入方式与 Pillow 的 paste 一致。
fn matte(c: u8, alpha: u8) -> u8 {
    let a = u32::from(alpha);
    ((u32::from(c) * a + 255 * (255 - a) + 127) / 255) as u8
}

/// 核验完整扫描行、调色板和透明键，返回 RGB24 及下一批所需的上一行。
pub fn unfilter_to_rgb(
    scanlines: &[u8],
    prev_row: &[u8],
    width: usize,
    color_type: u8,
    palette: Option<&[u8]>,
    trns: Option<&[u8]>,
) -> Result<(Vec<u8>, Vec<u8>), &'static str> {
    let bpp = match color_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return Err("unsupported PNG color type"),
    };
    let stride = width.checked_mul(bpp).ok_or("PNG stride overflow")?;
    let packet = stride.checked_add(1).ok_or("PNG stride overflow")?;
    if width == 0 || prev_row.len() != stride || !scanlines.len().is_multiple_of(packet) {
        return Err("invalid PNG scanline length");
    }
    let palette = palette.unwrap_or_default();
    if color_type == 3
        && (palette.is_empty() || palette.len() > 768 || !palette.len().is_multiple_of(3))
    {
        return Err("invalid PNG palette");
    }
    if let Some(t) = trns {
        let valid = match color_type {
            0 => t.len() == 2,
            2 => t.len() == 6,
            3 => t.len() <= palette.len() / 3,
            _ => false,
        };
        if !valid {
            return Err("invalid PNG transparency");
        }
    }
    let gray_key = trns.filter(|t| color_type == 0 && t[0] == 0).map(|t| t[1]);
    let rgb_key = trns
        .filter(|t| color_type == 2 && t[0] == 0 && t[2] == 0 && t[4] == 0)
        .map(|t| [t[1], t[3], t[5]]);
    let alpha = trns.unwrap_or_default();
    let capacity = (scanlines.len() / packet)
        .checked_mul(width)
        .and_then(|n| n.checked_mul(3))
        .ok_or("PNG output length overflow")?;
    let mut rgb = Vec::with_capacity(capacity);
    let mut row = prev_row.to_vec();
    let mut prev = vec![0; stride];
    for scan in scanlines.chunks_exact(packet) {
        std::mem::swap(&mut row, &mut prev);
        row.copy_from_slice(&scan[1..]);
        match scan[0] {
            0 => (),
            1 => {
                for i in bpp..stride {
                    row[i] = row[i].wrapping_add(row[i - bpp]);
                }
            }
            2 => {
                for (v, p) in row.iter_mut().zip(&prev) {
                    *v = v.wrapping_add(*p);
                }
            }
            k @ (3 | 4) => {
                for i in 0..stride {
                    let left = if i < bpp { 0 } else { row[i - bpp] };
                    let up = prev[i];
                    let predict = if k == 3 {
                        ((u16::from(left) + u16::from(up)) / 2) as u8
                    } else {
                        paeth(left, up, if i < bpp { 0 } else { prev[i - bpp] })
                    };
                    row[i] = row[i].wrapping_add(predict);
                }
            }
            _ => return Err("invalid PNG scanline filter"),
        }
        match color_type {
            2 if rgb_key.is_none() => rgb.extend_from_slice(&row),
            2 => {
                for p in row.as_chunks::<3>().0 {
                    rgb.extend_from_slice(if Some(p) == rgb_key.as_ref() {
                        &[255; 3]
                    } else {
                        p
                    });
                }
            }
            0 => {
                for &g in &row {
                    rgb.extend_from_slice(&[if Some(g) == gray_key { 255 } else { g }; 3]);
                }
            }
            4 => {
                for p in row.as_chunks::<2>().0 {
                    rgb.extend_from_slice(&[matte(p[0], p[1]); 3]);
                }
            }
            6 => {
                for p in row.as_chunks::<4>().0 {
                    rgb.extend_from_slice(&[
                        matte(p[0], p[3]),
                        matte(p[1], p[3]),
                        matte(p[2], p[3]),
                    ]);
                }
            }
            _ => {
                for &index in &row {
                    let idx = usize::from(index);
                    let p = palette
                        .get(3 * idx..3 * idx + 3)
                        .ok_or("invalid PNG palette index")?;
                    let a = alpha.get(idx).copied().unwrap_or(255);
                    rgb.extend_from_slice(&[matte(p[0], a), matte(p[1], a), matte(p[2], a)]);
                }
            }
        }
    }
    Ok((rgb, row))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 五种滤波应跨批次恢复相同样本，且前一行保留透明合成前的值。
    #[test]
    fn filters_and_handoff() {
        let rows = [
            [0, 11, 200, 17],
            [1, 12, 190, 68],
            [2, 2, 3, 4],
            [3, 0, 1, 2],
            [4, 1, 2, 3],
        ];
        let mut prev = vec![0; 3];
        let mut expected = vec![];
        for (scan, want) in rows.iter().zip([
            [11, 200, 17],
            [12, 202, 14],
            [14, 205, 18],
            [7, 107, 64],
            [8, 109, 67],
        ]) {
            let (rgb, last) = unfilter_to_rgb(scan, &prev, 3, 0, None, None).unwrap();
            assert_eq!(last, want);
            expected.extend(rgb);
            prev = last;
        }
        assert_eq!(
            unfilter_to_rgb(&rows.concat(), &[0; 3], 3, 0, None, None).unwrap(),
            (expected, prev)
        );
    }

    /// 核验各种通道布局、透明键及不透明的缺省调色板项。
    #[test]
    fn colors_and_transparency() {
        for (kind, row, palette, trns, want) in [
            (
                0,
                vec![0, 7, 8],
                None,
                Some(vec![0, 7]),
                vec![255, 255, 255, 8, 8, 8],
            ),
            (
                2,
                vec![0, 1, 2, 3, 1, 2, 4],
                None,
                Some(vec![0, 1, 0, 2, 0, 3]),
                vec![255, 255, 255, 1, 2, 4],
            ),
            (
                3,
                vec![0, 0, 1],
                Some(vec![0, 2, 4, 1, 2, 3]),
                Some(vec![128]),
                vec![127, 128, 129, 1, 2, 3],
            ),
            (
                4,
                vec![0, 0, 128, 7, 255],
                None,
                None,
                vec![127, 127, 127, 7, 7, 7],
            ),
            (
                6,
                vec![0, 0, 2, 4, 128, 3, 5, 7, 0],
                None,
                None,
                vec![127, 128, 129, 255, 255, 255],
            ),
        ] {
            let prev = vec![0; row.len() - 1];
            assert_eq!(
                unfilter_to_rgb(&row, &prev, 2, kind, palette.as_deref(), trns.as_deref())
                    .unwrap()
                    .0,
                want
            );
        }
    }

    /// 损坏的行、色表、索引、滤波方法和长度溢出均应返回错误。
    #[test]
    fn invalid_parameters() {
        for (scan, prev, width, kind, pal, key) in [
            (&[0, 0][..], &[0][..], 1, 3, None, None),
            (&[0, 1], &[0], 1, 3, Some(&[1, 2, 3][..]), None),
            (&[0, 0], &[0], 1, 3, Some(&[0][..]), None),
            (&[0, 0], &[0], 1, 3, Some(&[1, 2, 3][..]), Some(&[0, 0][..])),
            (&[5, 0], &[0], 1, 0, None, None),
            (&[0], &[0], 1, 0, None, None),
            (&[0, 0], &[], 1, 0, None, None),
            (&[], &[], usize::MAX, 2, None, None),
            (&[], &[], 0, 0, None, None),
            (&[], &[], 1, 1, None, None),
        ] {
            assert!(unfilter_to_rgb(scan, prev, width, kind, pal, key).is_err());
        }
    }
}
