//! 通过公开入口对照原测试、多位深和随机图片操作，逐字节保留数值结果。
use base64::{Engine, engine::general_purpose::STANDARD};
use bytemuck::Pod;
use docvortex_image::*;
use docvortex_schema::{FormatException, Result};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

const BASE: &str = "output/native/image";

/// 按原 JSON 类型读取结构化选项。
fn parse<T: DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap()
}
/// 获取完整输入字节并检查其与固定摘要一致。
fn bytes(v: &Value) -> Vec<u8> {
    let key = v.as_str().unwrap();
    let b = fs::read(Path::new(BASE).join("blobs").join(key)).unwrap();
    assert_eq!(hex::encode(Sha256::digest(&b)), key);
    b
}
/// 对原生内存布局读取任意标量、行或坐标。
fn values<T: Pod>(v: &Value) -> Vec<T> {
    let data = bytes(&v["bytes"]);
    assert!(data.len().is_multiple_of(size_of::<T>()));
    bytemuck::pod_collect_to_vec(&data)
}
/// 将冻结的矩阵恢复为定长数组。
fn matrix<T: Pod, const N: usize>(v: &Value) -> [T; N] {
    values::<T>(v)
        .try_into()
        .unwrap_or_else(|_| panic!("unexpected matrix shape"))
}
/// 创建 Rust 独立像素数组，拒绝尺寸与内容不匹配。
fn array<T: Pod>(v: &Value) -> ImageArray<T> {
    let shape: Vec<usize> = parse(&v["shape"]);
    ImageArray::new(shape[1], shape[0], *shape.get(2).unwrap_or(&1), values(v)).unwrap()
}
/// 复用已固定的同摘要字节，仅保存有差异的结果。
fn hash(b: &[u8]) -> String {
    let h = hex::encode(Sha256::digest(b));
    let base = Path::new(BASE);
    if !base.join("blobs").join(&h).exists() {
        fs::write(base.join("rust").join(&h), b).unwrap()
    }
    h
}
/// 记录像素值及其类型和形状，禁止转类型后比较。
fn raw<T: Pod>(pixels: &[T], dtype: &str, shape: impl serde::Serialize) -> Value {
    json!({"dtype":dtype,"shape":shape,"bytes":hash(bytemuck::cast_slice(pixels))})
}
/// 读取唯一拥有的新图像。
fn img<T: Pod>(v: &ImageArray<T>, dtype: &str) -> Value {
    raw(v.pixels(), dtype, v.shape())
}
/// 按输入的标量类型调用形态学运算，保留所有原始字节。
fn morph<T: Pod + PartialOrd>(args: &Value, dtype: &str) -> Result<Value> {
    let image = array::<T>(&args["image"]);
    Ok(img(
        &morphology(&image, parse(&args["kernel"]), parse(&args["operation"]))?,
        dtype,
    ))
}
/// 保留浮点坐标或整数坐标的原始类型。
fn point_ops<T: Coordinate + Pod>(op: &str, a: &Value, kind: &str) -> Result<Value>
where
    [T; 2]: Pod,
{
    let p = values::<[T; 2]>(&a["points"]);
    Ok(match op {
        "minimum_rectangle" => json!(minimum_rectangle(&p)?),
        "transform_points" => raw(
            &transform_points(&p, matrix(&a["matrix"])),
            kind,
            &a["points"]["shape"],
        ),
        "contour_area" => json!(contour_area(&p)),
        "contour_length" => json!(contour_length(&p, parse(&a["closed"]))),
        "simplify_contour" => {
            let out = simplify_contour(&p, parse(&a["epsilon"]), parse(&a["closed"]))?;
            raw(
                &out,
                kind,
                if p.is_empty() {
                    vec![0, 2]
                } else {
                    vec![out.len(), 1, 2]
                },
            )
        }
        _ => panic!("{op}"),
    })
}
/// 按公开契约调用连续像素操作，显式区分仿射与透视。
fn pixels<T: Sample>(op: &str, a: &Value, v: &Value, dtype: &str) -> Result<Value> {
    let src = array::<T>(v);
    let out = |image: &ImageArray<T>| img(image, dtype);
    Ok(match op {
        "gray_image" => out(&gray_image(&src, parse(&a["color_order"]))?),
        "calculate_contrast" => json!(calculate_contrast(&src, parse(&a["img_mode"]))?),
        "rotate_image_to_upright" => {
            out(rotate_image_to_upright(&src, parse(&a["angle"]))?.as_ref())
        }
        "crop_pil_image" => out(&crop_pil_image(parse(&a["bbox"]), &src)?),
        "resize_image" => out(&resize_image(
            &src,
            parse(&a["size"]),
            parse(&a["interpolation"]),
            parse(&a["scale"]),
        )?),
        "warp_image" => {
            let (size, k, b, x) = (
                parse(&a["size"]),
                parse(&a["interpolation"]),
                parse(&a["border"]),
                parse(&a["value"]),
            );
            if a["matrix"]["shape"][0] == 2 {
                out(&warp_image(
                    &src,
                    matrix::<_, 2>(&a["matrix"]),
                    size,
                    k,
                    b,
                    x,
                )?)
            } else {
                out(&warp_image(
                    &src,
                    matrix::<_, 3>(&a["matrix"]),
                    size,
                    k,
                    b,
                    x,
                )?)
            }
        }
        "encode_crop_as_webp_data_uri" | "encode_crop_as_jpeg_data_uri" => {
            let f = if op.contains("webp") {
                encode_crop_as_webp_data_uri::<T>
            } else {
                encode_crop_as_jpeg_data_uri
            };
            let uri = f(&src, parse(&a["bbox"]), parse(&a["angle"]))?;
            match uri.split_once(";base64,") {
                Some((mime, b)) => json!({"uri":mime,"data":hash(&STANDARD.decode(b).unwrap())}),
                None => json!(uri),
            }
        }
        _ => panic!("{op}"),
    })
}

/// 分派全部数值和图像编解码入口。
fn compute(op: &str, a: &Value) -> Result<Value> {
    Ok(match op {
        "decode_image" => match decode_image(
            &bytes(&a["data"]["data"]),
            parse(&a["color"]),
            parse(&a["apply_orientation"]),
        ) {
            None => Value::Null,
            Some(DecodedImage::Bool(im)) => raw(
                &im.pixels().iter().map(|&v| v as u8).collect::<Vec<_>>(),
                "bool",
                im.shape(),
            ),
            Some(DecodedImage::U8(im)) => img(&im, "uint8"),
            Some(DecodedImage::U16(im)) => img(&im, "uint16"),
            Some(DecodedImage::F32(im)) => img(&im, "float32"),
        },
        "transcode_image" => {
            let im = transcode_image(&bytes(&a["data"]["data"]), parse(&a["image_format"]))?;
            json!({"data":hash(&im.data),"format":im.image_format,"size":[im.width,im.height],"mime":im.mime_type(),"extension":im.extension()})
        }
        "trace_contours" => Value::Array(
            trace_contours(&array::<u8>(&a["mask"]), parse(&a["external_only"]))?
                .iter()
                .map(|p| raw(p, "int32", [p.len(), 1, 2]))
                .collect(),
        ),
        "label_components" => {
            let (n, labels, stats) = label_components(&array::<u8>(&a["mask"]))?;
            json!([
                n,
                img(&labels, "int32"),
                raw(&stats, "int32", [stats.len(), 5])
            ])
        }
        "rasterize_polygons" => {
            let poly: Vec<Vec<[i32; 2]>> = a["polygons"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    if p["dtype"] == "float32" {
                        values::<[f32; 2]>(p)
                            .into_iter()
                            .map(|q| q.map(|x| x as i32))
                            .collect()
                    } else {
                        values(p)
                    }
                })
                .collect();
            img(
                &rasterize_polygons(parse(&a["shape"]), &poly, parse(&a["value"]))?,
                "uint8",
            )
        }
        "draw_line" | "draw_lines" => {
            let (src, k, w, aa) = (
                array(&a["image"]),
                parse(&a["value"]),
                parse(&a["width"]),
                parse(&a["antialias"]),
            );
            if op == "draw_line" {
                img(
                    &draw_line(&src, parse(&a["start"]), parse(&a["end"]), k, w, aa)?,
                    "uint8",
                )
            } else {
                let coords = if a["lines"]["dtype"] == "int64" {
                    values::<[i64; 4]>(&a["lines"])
                        .into_iter()
                        .map(|q| q.map(|x| x as i32))
                        .collect()
                } else {
                    values(&a["lines"])
                };
                img(&draw_lines(&src, &coords, k, w, aa)?, "uint8")
            }
        }
        "affine_matrix" => raw(
            &affine_matrix(matrix(&a["source"]), matrix(&a["target"]))?,
            "float64",
            [2, 3],
        ),
        "perspective_matrix" => raw(
            &perspective_matrix(matrix(&a["source"]), matrix(&a["target"]))?,
            "float64",
            [3, 3],
        ),
        "rotation_matrix" => raw(
            &rotation_matrix(parse(&a["center"]), parse(&a["angle"]), parse(&a["scale"])),
            "float64",
            [2, 3],
        ),
        "rectangle_corners" => raw(
            &rectangle_corners(parse(&a["rectangle"])),
            "float32",
            [4, 2],
        ),
        _ if a.get("points").is_some() => {
            let dtype = a["points"]["dtype"].as_str().unwrap();
            if dtype == "int32" {
                point_ops::<i32>(op, a, dtype)?
            } else {
                assert_eq!(dtype, "float32");
                point_ops::<f32>(op, a, dtype)?
            }
        }
        _ => {
            let v = a.get("image").unwrap_or(&a["img"]);
            let dtype = v["dtype"].as_str().unwrap();
            if op == "morphology" {
                match dtype {
                    "uint8" => morph::<u8>(a, dtype),
                    "uint16" => morph::<u16>(a, dtype),
                    "uint32" => morph::<u32>(a, dtype),
                    "uint64" => morph::<u64>(a, dtype),
                    "int8" => morph::<i8>(a, dtype),
                    "int16" => morph::<i16>(a, dtype),
                    "int32" => morph::<i32>(a, dtype),
                    "int64" => morph::<i64>(a, dtype),
                    "float16" => morph::<half::f16>(a, dtype),
                    "float32" => morph::<f32>(a, dtype),
                    "float64" => morph::<f64>(a, dtype),
                    _ => panic!("{dtype}"),
                }?
            } else {
                match dtype {
                    "uint8" => pixels::<u8>(op, a, v, dtype)?,
                    "uint16" => pixels::<u16>(op, a, v, dtype)?,
                    "float32" => pixels::<f32>(op, a, v, dtype)?,
                    _ => panic!("{dtype}"),
                }
            }
        }
    })
}
/// 数值计算只允许字节相等。容器编码差异保留两侧独立字节供读回验证。
fn main() {
    let p = Path::new(BASE);
    fs::create_dir_all(p.join("rust")).unwrap();
    let mut args = std::env::args().skip(1).peekable();
    let cmyk = args.peek().is_some_and(|s| s == "--cmyk");
    let input = if cmyk {
        args.next();
        "cmyk.json"
    } else {
        "index.json"
    };
    let cases: Vec<Value> = serde_json::from_slice(&fs::read(p.join(input)).unwrap()).unwrap();
    if cmyk {
        assert_eq!(cases.len(), 336);
    }
    let filters = args.collect::<Vec<_>>();
    let (mut counts, mut failed) = (BTreeMap::new(), BTreeMap::new());
    let mut differences = vec![];
    for (i, row) in cases.iter().enumerate() {
        let op = row["op"].as_str().unwrap();
        if !filters.is_empty() && !filters.iter().any(|v| v == op) {
            continue;
        }
        *counts.entry(op).or_insert(0) += 1;
        let (matched, result) = match compute(op, &row["args"]) {
            Ok(v) => (row.get("out") == Some(&v), v),
            Err(e) => {
                let error = &row["error"];
                let ok = if e.format == Some(FormatException::UnidentifiedImageError) {
                    error["kind"] == "UnidentifiedImageError"
                        && error["message"].as_str().unwrap().starts_with(&e.message)
                } else if e.kind == docvortex_schema::ErrorKind::Io {
                    error["kind"] == "OSError" && error["message"] == e.message
                } else {
                    error["kind"] == "ValueError" && error["message"] == e.message
                };
                (ok, json!({"error":e.message}))
            }
        };
        if !matched {
            *failed.entry(op).or_insert(0) += 1;
            differences.push(json!([i, result]))
        }
    }
    println!("{counts:?}\n{} differences {failed:?}", differences.len());
    let path = if cmyk && filters.is_empty() {
        "cmyk-report.json"
    } else if filters.is_empty() {
        "report.json"
    } else {
        "subset.json"
    };
    fs::write(
        p.join(path),
        serde_json::to_vec(&json!({"counts":counts,"differences":differences})).unwrap(),
    )
    .unwrap();
    if !differences.is_empty() {
        std::process::exit(1)
    }
}
