//! 沿绘图与 VML 的包内关系获取图片、数学公式及图表引用，绝不读取外部目标。
use super::*;
#[derive(Default)]
pub(super) struct Drawing {
    pub ids: HashMap<String, (Option<Position>, Option<String>)>,
    pub math_ids: HashSet<String>,
    pub images: Vec<(Position, String)>,
    math: usize,
    charts: usize,
}
/// 复现固定版首次读取连接角度的分支。数值越界会触发整包修复，非数值则使该绘图的图表不可用。
/// 图片和公式另从包内关系恢复，不能随图表一起跳过。
fn chart_layer_available(root: Node<'_, '_>) -> bool {
    for n in root
        .descendants()
        .filter(|n| n.has_tag_name((opc::DRAW, "cxn")))
    {
        let Some(list) = n
            .parent_element()
            .filter(|v| v.has_tag_name((opc::DRAW, "cxnLst")))
        else {
            continue;
        };
        if !list
            .parent_element()
            .is_some_and(|v| v.has_tag_name((opc::DRAW, "custGeom")))
        {
            continue;
        }
        let Ok(angle) = n.attr_s("ang").trim().parse::<f64>() else {
            return false;
        };
        if !angle.is_nan() && !(0.0..=360.0).contains(&angle) {
            return true;
        }
    }
    true
}

/// 解析非负的行列标记。
fn marker(n: Node<'_, '_>, row: &str, col: &str) -> Option<Position> {
    let index = |key: &str| {
        n.find(key)?
            .text()?
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|i| *i >= 0)
    };
    Some((index(row)?, index(col)?))
}
/// 使用绘图起始单元格作为锚点，绝对坐标保留未定位状态。
pub(super) fn anchor(n: Node<'_, '_>) -> Option<Position> {
    math_anchor(n).filter(|(r, c)| *r >= 0 && *c >= 0)
}
/// OMML 可在表格之外独立显示，超出整数范围的坐标只保留其排序方向。
fn math_anchor(n: Node<'_, '_>) -> Option<Position> {
    use std::num::IntErrorKind;
    let start = n.child("from")?;
    let index = |key: &str| match start.child(key)?.text()?.trim().parse::<i64>() {
        Ok(n) => Some(n),
        Err(e) => match e.kind() {
            IntErrorKind::PosOverflow => Some(i64::MAX),
            IntErrorKind::NegOverflow => Some(i64::MIN),
            _ => None,
        },
    };
    Some((index("row")?, index("col")?))
}
/// VML 锚点按列、列偏移、行、行偏移排列。
fn vml(n: Node<'_, '_>) -> Option<Position> {
    let client = n.find("ClientData")?;
    if let Some(s) = client.child("Anchor").and_then(|v| v.text())
        && let Ok(values) = s
            .split(',')
            .map(|s| s.trim().parse::<i64>())
            .collect::<std::result::Result<Vec<_>, _>>()
        && values.len() >= 4
        && values[0] >= 0
        && values[2] >= 0
    {
        return Some((values[2], values[0]));
    }
    marker(client, "Row", "Column")
}
impl Drawing {
    /// 形状 ID 允许 VML 的 _x0000_s 前缀，优先保留首次命中的 DrawingML 对象。
    fn record(&mut self, id: &str, pos: Option<Position>, preview: Option<&str>) {
        if id.is_empty() || pos.is_none() && preview.is_none() {
            return;
        }
        self.ids
            .entry(id.to_string())
            .or_insert_with(|| (pos, preview.map(String::from)));
        if let Some((_, digits)) = id.rsplit_once(['s', '_'])
            && !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            self.ids
                .entry(digits.to_string())
                .or_insert_with(|| (pos, preview.map(String::from)));
        }
    }
    /// 分别扫描绘图和旧式 VML，同一锚点可包含多个公式或位图。
    pub fn load(pkg: &Package<'_>, part: &Part, sheet: &Sheet, out: &mut Visuals) -> Result<Self> {
        let mut result = Self::default();
        let mut workbook_pictures = vec![];
        for kind in ["drawing", "vmlDrawing"] {
            for (idx, rel) in part
                .rels
                .iter()
                .filter(|r| !r.external && r.kind.eq_ignore_ascii_case(kind))
                .enumerate()
            {
                let path = &rel.target;
                if !pkg.contains(path) {
                    continue;
                }
                let xml = pkg.xml(path, MAX_PART)?;
                let Ok(doc) = opc::parse(&xml) else { continue };
                let drawing = Part::load(pkg, path, false)?;
                if kind == "vmlDrawing" {
                    for n in doc.descendants().filter(|n| n.name() == "shape") {
                        let image = n
                            .find("imagedata")
                            .and_then(opc::relation_id)
                            .and_then(|id| drawing.path(id));
                        result.record(n.attr_s("id"), vml(n), image)
                    }
                    continue;
                }
                if idx == 0 {
                    for tag in ["twoCellAnchor", "oneCellAnchor"] {
                        for n in doc.descendants().filter(|n| n.name() == tag) {
                            let Some(pos) = math_anchor(n) else { continue };
                            let start = result.math;
                            for eq in n
                                .descendants()
                                .filter(|e| e.has_tag_name((opc::MATH, "oMath")))
                            {
                                if let Ok(latex) = equation::omml_latex(eq)
                                    && !latex.trim().is_empty()
                                {
                                    out.equation(
                                        pos,
                                        15000 + result.math,
                                        latex.trim().into(),
                                        false,
                                    );
                                    result.math += 1
                                }
                            }
                            if start != result.math {
                                result.math_ids.extend(
                                    n.descendants()
                                        .filter(|v| v.name() == "cNvPr")
                                        .filter_map(|v| v.attr("id").map(String::from)),
                                )
                            }
                        }
                    }
                }
                let charts = chart_layer_available(doc.root_element());
                if !charts {
                    log::warn!(
                        "Skipping XLSX chart layer with a non-numeric connection angle in {path}"
                    );
                }
                for n in doc.root_element().children().filter(|n| {
                    matches!(
                        n.name(),
                        "twoCellAnchor" | "oneCellAnchor" | "absoluteAnchor"
                    )
                }) {
                    let pos = anchor(n);
                    let mut preview = None;
                    for elem in n.descendants() {
                        if elem.name() == "blip"
                            && let Some(path) = drawing.path(elem.attr_s("embed"))
                        {
                            preview.get_or_insert(path);
                            result.images.push((pos.unwrap_or(END), path.to_string()));
                            // 包级读取器把负坐标当成未定位，工作表内的图片列表仍保留原锚点。
                            if charts
                                && pos.is_none()
                                && let Some(p) = math_anchor(n)
                                && elem.ancestors().any(|v| v.name() == "pic")
                            {
                                workbook_pictures.push((p, path.to_owned()))
                            }
                        } else if charts
                            && elem.name() == "chart"
                            && let Some(path) =
                                opc::relation_id(elem).and_then(|id| drawing.path(id))
                        {
                            if let Some(chart) = chart(
                                pkg,
                                path,
                                &sheet.title,
                                pos.unwrap_or(END),
                                10000 + result.charts,
                            ) {
                                out.charts.push(chart)
                            }
                            result.charts += 1
                        }
                    }
                    for id in n
                        .descendants()
                        .filter(|v| v.name() == "cNvPr")
                        .filter_map(|v| v.attr("id"))
                    {
                        result.record(id, pos, preview);
                    }
                }
            }
        }
        result.images.extend(workbook_pictures);
        Ok(result)
    }
}

/// 只有图表系列的全部引用都可在本工作表内定位时，才投影其行列选区。
fn chart(
    pkg: &Package<'_>,
    path: &str,
    title: &str,
    position: Position,
    order: usize,
) -> Option<Chart> {
    let xml = pkg.xml(path, MAX_PART).ok()?;
    let doc = opc::parse(&xml).ok()?;
    let mut rows = vec![];
    let mut cols = vec![];
    for ser in doc.descendants().filter(|n| n.name() == "ser") {
        for key in ["cat", "val", "xVal", "yVal", "bubbleSize", "tx"] {
            let Some(node) = ser.child(key) else { continue };
            let Some(formula) = ["numRef", "strRef", "multiLvlStrRef"]
                .into_iter()
                .find_map(|k| node.path(&[k, "f"]).and_then(|f| f.text()))
            else {
                continue;
            };
            let (name, r) = ss::reference_parts(formula)?;
            if name != title || r.bottom >= 1048576 || r.right >= 16384 {
                return None;
            }
            rows.push((r.top, r.bottom));
            cols.push((r.left, r.right));
        }
    }
    (!rows.is_empty()).then_some(Chart {
        position,
        order,
        rows,
        cols,
        image: None,
    })
}
