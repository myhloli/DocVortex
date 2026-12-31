//! 分页协议的字段、验证和兼容序列化。哈希保留原始的整数与小数区别及历史省略字段。
use super::*;
use docvortex_schema::compact_json;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VERSION: &str = "image-pagination-v9";
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum PlanNumber {
    Integer(i64),
    Float(f64),
}
impl From<f64> for PlanNumber {
    /// 显式传入浮点数时，即使值没有小数也保留类型。
    fn from(v: f64) -> Self {
        Self::Float(v)
    }
}
impl From<i32> for PlanNumber {
    /// 显式整数 DPI 保留整数 JSON 表示。
    fn from(v: i32) -> Self {
        Self::Integer(i64::from(v))
    }
}
impl PlanNumber {
    /// 仅在进行几何计算时使用双精度。
    pub fn get(self) -> f64 {
        match self {
            Self::Integer(v) => v as f64,
            Self::Float(v) => v,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PaginationMode {
    #[default]
    Auto,
    None,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    #[default]
    Auto,
    Lossless,
    Jpeg,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PaginationStatus {
    #[default]
    NotNeeded,
    Partitioned,
    PartitionedWithTallRegions,
    NoSafePartition,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PixelEncoding {
    #[default]
    FlateRgb,
    LegacyJpeg,
    PassthroughJpeg,
    SliceJpeg,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    X,
    #[default]
    Y,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ImagePaginationOptions {
    pub mode: PaginationMode,
    pub target_aspect_ratio: PlanNumber,
    pub dpi: PlanNumber,
    pub max_source_pixels: usize,
    pub max_analysis_pixels: usize,
    pub max_candidates: usize,
    pub max_search_edges: usize,
    pub max_pages: usize,
    pub max_page_height_px: Option<usize>,
    pub encoding: Encoding,
}
impl Default for ImagePaginationOptions {
    /// 显式启用分页时采用原始自动规划默认值。调用方省略整个选项则走旧式单页。
    fn default() -> Self {
        Self {
            mode: PaginationMode::Auto,
            target_aspect_ratio: std::f64::consts::SQRT_2.into(),
            dpi: 200.0.into(),
            max_source_pixels: 320_000_000,
            max_analysis_pixels: 8_000_000,
            max_candidates: 20_000,
            max_search_edges: 2_000_000,
            max_pages: 1000,
            max_page_height_px: Some(3400),
            encoding: Encoding::Auto,
        }
    }
}
impl ImagePaginationOptions {
    /// 原生图像的最小页高是 64 像素。
    pub fn validate(&self) -> Result<()> {
        self.validate_grid(false)
    }
    /// 缩小的 PDF 规划网格允许更小的中间页高，实际输出仍按原比例裁切。
    pub fn validate_grid(&self, grid: bool) -> Result<()> {
        for (name, v) in [
            ("target_aspect_ratio", self.target_aspect_ratio.get()),
            ("dpi", self.dpi.get()),
        ] {
            if !v.is_finite() || v <= 0. {
                return Err(invalid(format!("{name} must be a finite positive number")));
            }
        }
        if self.target_aspect_ratio.get() < 1. {
            return Err(invalid("target_aspect_ratio must describe a portrait page"));
        }
        for (name, v) in [
            ("max_source_pixels", self.max_source_pixels),
            ("max_analysis_pixels", self.max_analysis_pixels),
            ("max_candidates", self.max_candidates),
            ("max_search_edges", self.max_search_edges),
            ("max_pages", self.max_pages),
        ] {
            if v == 0 {
                return Err(invalid(format!("{name} must be a positive integer")));
            }
        }
        let min = if grid { 1 } else { 64 };
        if self.max_page_height_px.is_some_and(|h| h < min) {
            return Err(invalid(format!(
                "max_page_height_px must be None or an integer >= {min}"
            )));
        }
        if self.max_candidates < 2 {
            return Err(invalid("max_candidates must allow both source endpoints"));
        }
        Ok(())
    }
    /// 先判断比例再检查上限，正常页面不受自动切片高度影响。
    pub fn should_paginate(&self, width: usize, height: usize) -> bool {
        self.mode == PaginationMode::Auto
            && height as f64 / width as f64 > self.target_aspect_ratio.get() * 1.5
    }
    /// 转换 PDF 计划网格，输出页高上限向下取整并保留最小一行。
    pub fn at_scale(&self, plan_scale: f64, output_scale: f64) -> Result<Self> {
        let o = Self {
            dpi: (plan_scale * 72.).into(),
            max_page_height_px: self
                .max_page_height_px
                .map(|n| ((n as f64 * (plan_scale / output_scale)).floor() as usize).max(1)),
            ..*self
        };
        o.validate_grid(true)?;
        Ok(o)
    }
    /// 从外部配置加载，同时检查模式、编码和正整数约束。
    pub fn from_dict(value: Value) -> Result<Self> {
        Self::parse(value, false)
    }
    /// 同时服务独立配置与已保存 PDF 网格，严格拒绝浮点或布尔计数。
    fn parse(v: Value, grid: bool) -> Result<Self> {
        let Some(obj) = v.as_object() else {
            return Err(invalid("Plan options must use ImagePaginationOptions"));
        };
        if let Some(s) = obj.get("mode")
            && !matches!(s.as_str(), Some("auto" | "none"))
        {
            return Err(invalid("Pagination mode must be auto or none"));
        }
        for name in ["target_aspect_ratio", "dpi"] {
            if obj.get(name).is_some_and(|n| !n.is_number()) {
                return Err(invalid(format!("{name} must be a finite positive number")));
            }
        }
        for name in [
            "max_source_pixels",
            "max_analysis_pixels",
            "max_candidates",
            "max_search_edges",
            "max_pages",
        ] {
            if obj.get(name).is_some_and(|n| !n.is_u64()) {
                return Err(invalid(format!("{name} must be a positive integer")));
            }
        }
        if obj
            .get("max_page_height_px")
            .is_some_and(|n| !n.is_null() && !n.is_u64())
        {
            return Err(invalid(format!(
                "max_page_height_px must be None or an integer >= {}",
                if grid { 1 } else { 64 }
            )));
        }
        if let Some(s) = obj.get("encoding")
            && !matches!(s.as_str(), Some("auto" | "lossless" | "jpeg"))
        {
            return Err(invalid("encoding must be auto, lossless or jpeg"));
        }
        let options: Self = serde_json::from_value(v).map_err(|e| invalid(e.to_string()))?;
        options.validate_grid(grid)?;
        Ok(options)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PaginationDiagnostic {
    pub code: String,
    pub message: String,
    pub source_y_range: Option<[usize; 2]>,
}
impl PaginationDiagnostic {
    /// 保存原始代码、文本和可选的左闭右开源行区间。
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        source_y_range: Option<[usize; 2]>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            source_y_range,
        }
    }
    /// 检查诊断自身的取值范围，不依赖原图。
    pub fn validate(&self) -> Result<()> {
        if self.code.is_empty() {
            return Err(invalid("Diagnostic code and message must be strings"));
        }
        if self.source_y_range.is_some_and(|[l, r]| l >= r) {
            return Err(invalid(
                "Diagnostic source range must be a non-empty integer interval",
            ));
        }
        Ok(())
    }
}

/// 为早期未标模式的计划恢复默认 RGB。
fn rgb() -> String {
    "RGB".into()
}
/// 缺少版本字段时采用当前图像分页算法标识。
fn version() -> String {
    VERSION.into()
}
/// 默认方向与原始 JPEG 一致。
fn orientation() -> i32 {
    1
}
/// 默认第一版协议按纵轴分页。
fn schema() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct ImagePaginationPlan {
    pub source_sha256: String,
    pub normalized_sha256: String,
    pub width_px: usize,
    pub height_px: usize,
    pub cuts: Vec<usize>,
    pub options: ImagePaginationOptions,
    pub status: PaginationStatus,
    #[serde(default)]
    pub diagnostics: Vec<PaginationDiagnostic>,
    #[serde(default = "rgb")]
    pub source_mode: String,
    #[serde(default = "orientation")]
    pub source_orientation: i32,
    #[serde(default = "schema")]
    pub schema_version: u32,
    #[serde(default = "version")]
    pub algorithm_version: String,
    #[serde(default)]
    pub pixel_encoding: PixelEncoding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized_icc_sha256: Option<String>,
    #[serde(default)]
    pub axis: Axis,
    #[serde(skip)]
    pub(crate) omitted: Vec<&'static str>,
}
impl Serialize for ImagePaginationPlan {
    /// 让 SDK 的通用 serde 输出也遵守历史省略规则。
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.to_dict()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for ImagePaginationPlan {
    /// 通用 serde 输入走同一版本和切点校验，记录旧计划的字段存在性。
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        let v = Value::deserialize(de)?;
        Self::from_dict(v).map_err(serde::de::Error::custom)
    }
}
impl ImagePaginationPlan {
    /// 页数由完整覆盖源轴的相邻切点对确定。
    pub fn page_count(&self) -> usize {
        self.cuts.len().saturating_sub(1)
    }
    /// 每页在方向归一后原图的像素矩形，横向折页按从左到右排列。
    pub fn source_rects(&self) -> Vec<[usize; 4]> {
        self.cuts
            .windows(2)
            .map(|s| match self.axis {
                Axis::Y => [0, s[0], self.width_px, s[1]],
                Axis::X => [s[0], 0, s[1], self.height_px],
            })
            .collect()
    }
    /// 在新建、载入和重放前检查身份、轴、覆盖、状态、预算和诊断。
    pub fn validate(&self) -> Result<()> {
        self.options.validate_grid(matches!(
            self.algorithm_version.as_str(),
            "pdf-vector-pagination-v1" | "pdf-raster-pagination-v1"
        ))?;
        if !matches!(
            (self.schema_version, self.axis),
            (1, Axis::Y) | (2, Axis::X)
        ) {
            return Err(invalid("Unsupported image pagination plan schema"));
        }
        if self.axis == Axis::X
            && (self.status != PaginationStatus::Partitioned
                || self.options.mode != PaginationMode::Auto)
        {
            return Err(invalid(
                "Horizontal pagination requires a partitioned image",
            ));
        }
        if self.algorithm_version.is_empty() {
            return Err(invalid("algorithm_version must be a non-empty string"));
        }
        if self.source_mode.is_empty() {
            return Err(invalid("source_mode must be a non-empty string"));
        }
        if self.width_px == 0 || self.height_px == 0 {
            return Err(invalid("Plan dimensions must be positive integers"));
        }
        for d in &self.diagnostics {
            d.validate()?;
            if d.source_y_range.is_some_and(|r| r[1] > self.height_px) {
                return Err(invalid("Diagnostic range exceeds source height"));
            }
        }
        let extent = if self.axis == Axis::X {
            self.width_px
        } else {
            self.height_px
        };
        if self.cuts.len() < 2 || self.cuts[0] != 0 || self.cuts.last() != Some(&extent) {
            return Err(invalid("Plan cuts must cover the full source axis"));
        }
        if self.cuts.windows(2).any(|w| w[0] >= w[1]) {
            return Err(invalid("Plan cuts must be strictly increasing integers"));
        }
        if self.width_px > self.options.max_source_pixels / self.height_px
            || self.page_count() > self.options.max_pages
        {
            return Err(limit("Plan exceeds source pixel or page budget"));
        }
        let one = matches!(
            self.status,
            PaginationStatus::NotNeeded | PaginationStatus::NoSafePartition
        );
        if one && self.page_count() != 1 {
            return Err(invalid(
                "Single-page statuses cannot contain multiple pages",
            ));
        }
        if !one && self.page_count() < 2 {
            return Err(invalid("Partitioned statuses require multiple pages"));
        }
        if self.pixel_encoding == PixelEncoding::PassthroughJpeg
            && self.status != PaginationStatus::NotNeeded
        {
            return Err(invalid(
                "JPEG passthrough requires a single unpartitioned page",
            ));
        }
        for id in [&self.source_sha256, &self.normalized_sha256]
            .into_iter()
            .chain(&self.normalized_icc_sha256)
        {
            if id.len() != 64
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            {
                return Err(invalid("Plan identities must be lowercase SHA-256 hashes"));
            }
        }
        Ok(())
    }
    /// 输出计划时对早期未声明的选项维持原始缺省状态。
    pub fn to_dict(&self) -> Result<Value> {
        self.validate()?;
        let mut v = Self::serialize(self, serde_json::value::Serializer)
            .map_err(|e| invalid(e.to_string()))?;
        if self.schema_version == 1 {
            v.as_object_mut().unwrap().remove("axis");
        }
        for k in &self.omitted {
            v["options"].as_object_mut().unwrap().remove(*k);
        }
        Ok(v)
    }
    /// 使用紧凑、递归按键排序的 UTF-8 JSON 作为可复验的计划标识。
    pub fn to_json(&self) -> Result<String> {
        let mut v = self.to_dict()?;
        v.sort_all_objects();
        compact_json(&v)
    }
    /// 以完整规范 JSON 计算计划身份。
    pub fn sha256(&self) -> Result<String> {
        Ok(digest(self.to_json()?.as_bytes()))
    }
    /// 从已保存的计划恢复精确选项，不重新执行版面检测。
    pub fn from_dict(v: Value) -> Result<Self> {
        let grid = matches!(
            v["algorithm_version"].as_str(),
            Some("pdf-vector-pagination-v1" | "pdf-raster-pagination-v1")
        );
        ImagePaginationOptions::parse(v["options"].clone(), grid)?;
        let omitted = ["max_page_height_px", "encoding"]
            .into_iter()
            .filter(|&k| v["options"].get(k).is_none())
            .collect();
        for (key, msg) in [
            (
                "algorithm_version",
                "algorithm_version must be a non-empty string",
            ),
            ("source_mode", "source_mode must be a non-empty string"),
            ("pixel_encoding", "Unsupported pagination pixel encoding"),
            ("axis", "Unsupported image pagination plan schema"),
            ("status", "Invalid pagination status"),
        ] {
            if let Some(value) = v.get(key)
                && !value.is_string()
            {
                return Err(invalid(msg));
            }
        }
        if v.get("schema_version").is_some_and(|n| !n.is_u64())
            || !matches!(
                v.get("axis").map(Value::as_str),
                None | Some(Some("x" | "y"))
            )
        {
            return Err(invalid("Unsupported image pagination plan schema"));
        }
        if v.get("source_orientation").is_some_and(|n| !n.is_i64()) {
            return Err(invalid("source_orientation must be an integer"));
        }
        if v.get("pixel_encoding")
            .is_some_and(|p| serde_json::from_value::<PixelEncoding>(p.clone()).is_err())
        {
            return Err(invalid("Unsupported pagination pixel encoding"));
        }
        if serde_json::from_value::<PaginationStatus>(v["status"].clone()).is_err() {
            return Err(invalid("Invalid pagination status"));
        }
        if !v["width_px"].is_u64() || !v["height_px"].is_u64() {
            return Err(invalid("Plan dimensions must be positive integers"));
        }
        if let Some(c) = v["cuts"].as_array()
            && c.iter().any(|n| !n.is_u64())
        {
            return Err(invalid("Plan cuts must be strictly increasing integers"));
        }
        let mut plan: Self = Self::deserialize(v).map_err(|e| invalid(e.to_string()))?;
        plan.omitted = omitted;
        plan.validate()?;
        Ok(plan)
    }
    /// 从字节载入保存的计划，再执行版本、区间和资源检查。
    pub fn from_json(data: impl AsRef<[u8]>) -> Result<Self> {
        Self::from_dict(serde_json::from_slice(data.as_ref()).map_err(|e| invalid(e.to_string()))?)
    }
}

#[derive(Clone, Debug)]
pub struct PreparedImagePdf {
    pub pdf_bytes: Vec<u8>,
    pub plan: ImagePaginationPlan,
}
impl PreparedImagePdf {
    /// 对最终文件字节计算身份，独立于分页计划。
    pub fn pdf_sha256(&self) -> String {
        digest(&self.pdf_bytes)
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SingleImageStatus {
    Prepared,
    NotApplicable,
}
#[derive(Clone, Debug)]
pub struct PreparedSingleImagePdf {
    pub status: SingleImageStatus,
    pub pdf_bytes: Vec<u8>,
    pub source_pdf_sha256: String,
    pub plan: Option<ImagePaginationPlan>,
    pub source_image_sha256: Option<String>,
    pub source_image_bytes: Option<Vec<u8>>,
    pub source_matrix: Option<[f64; 6]>,
    pub reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    /// 无需语料即可验证负担上限、非法覆盖及缺省字段的历史序列化行为。
    fn legacy_options_and_ranges() {
        let mut v = serde_json::json!({"source_sha256":"1".repeat(64),"normalized_sha256":"a".repeat(64),"options":{"dpi":72},"cuts":[0,5,9],"status":"partitioned","width_px":10,"height_px":9,"algorithm_version":"image-pagination-v1"});
        let plan = ImagePaginationPlan::from_dict(v.clone()).unwrap();
        let obj = plan.to_dict().unwrap();
        assert!(obj.get("axis").is_none());
        assert!(obj["options"].get("encoding").is_none());
        assert!(obj["options"].get("max_page_height_px").is_none());
        assert_eq!(obj["options"]["dpi"], 72);
        assert_eq!(serde_json::to_value(&plan).unwrap(), obj);
        assert_eq!(
            serde_json::from_value::<ImagePaginationPlan>(obj).unwrap(),
            plan
        );
        assert_eq!(plan.source_rects(), [[0, 0, 10, 5], [0, 5, 10, 9]]);
        for cuts in [
            serde_json::json!([0, 9, 9]),
            serde_json::json!([0, false, 9]),
            serde_json::json!([1, 9]),
            serde_json::json!([0, 1.5, 9]),
        ] {
            v["cuts"] = cuts;
            assert!(ImagePaginationPlan::from_dict(v.clone()).is_err())
        }
        assert!(
            ImagePaginationOptions::from_dict(serde_json::json!({"max_candidates":1})).is_err()
        );
        assert!(
            PaginationDiagnostic::new("x", "", Some([1, 1]))
                .validate()
                .is_err()
        );
    }
    #[test]
    #[ignore = "需要 v0.11.2 完整的图像与单图 PDF 计划"]
    /// 独立还原所有已保存计划，核验坐标、规范 JSON、摘要和再次加载语义。
    fn replay_plans() {
        let p = Path::new("../../output/native/pagination");
        let mut n = 0;
        for name in ["tests", "real"] {
            let rows: Vec<Value> =
                serde_json::from_slice(&fs::read(p.join(format!("{name}.json"))).unwrap()).unwrap();
            for (i, row) in rows.iter().enumerate() {
                if row["out"]["plan"].is_null() {
                    continue;
                }
                let expected = &row["out"];
                let plan = ImagePaginationPlan::from_dict(expected["plan"].clone()).unwrap();
                assert_eq!(expected["canonical"], plan.to_json().unwrap(), "{name} {i}");
                assert_eq!(expected["sha"], plan.sha256().unwrap());
                assert_eq!(expected["rects"], serde_json::json!(plan.source_rects()));
                assert_eq!(
                    ImagePaginationPlan::from_json(plan.to_json().unwrap()).unwrap(),
                    plan
                );
                n += 1;
            }
        }
        println!("{n} plans");
        assert!(n >= 228);
    }
}
