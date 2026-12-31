//! 从原版实际发起的读操作回放证据。逐次检查参数、次序和总次数，不以最终结果反推输入。
use super::*;
use docvortex_pdf::Span;
use serde_json::json;
use std::cell::{Cell, OnceCell};
/// 测试里的简化行仅包含所需字段；产品路径直接使用完整 PDF 记录。
fn lines(v: &Value) -> Result<Vec<Line>> {
    if let Ok(rows) = serde_json::from_value(v.clone()) {
        return Ok(rows);
    }
    let mut rows = vec![];
    for l in v
        .as_array()
        .ok_or_else(|| invalid("Expected source lines"))?
    {
        let mut spans = vec![];
        for s in l["spans"].as_array().into_iter().flatten() {
            let span = Span {
                bbox: bounds(&s["bbox"]).unwrap_or_default().into(),
                text: s["text"].as_str().unwrap_or_default().into(),
                rotation: s["rotation"].as_f64().unwrap_or(0.),
                chars: validation::characters(&mut s["chars"].clone()),
                ..Default::default()
            };
            spans.push(span)
        }
        rows.push(Line {
            bbox: bounds(&l["bbox"]).unwrap_or_default().into(),
            spans,
            rotation: l["rotation"].as_f64().unwrap_or(0.),
        })
    }
    Ok(rows)
}
/// 保留真实路径的绘制属性，仅为测试构造的最简矩形对象补齐未指定字段。
fn vectors(v: &Value) -> Result<Vectors> {
    if let Ok(g) = serde_json::from_value(v.clone()) {
        return Ok(g);
    }
    let drawing_lines = serde_json::from_value(v["drawing_lines"].clone())
        .unwrap_or_else(|_| validation::drawings(&v["drawing_lines"]));
    let mut paths = vec![];
    for p in v["path_infos"].as_array().into_iter().flatten() {
        let mut item = json!({"bbox":[0,0,0,0],"segment_count":0,"fill_visible":false,"stroke_visible":false,"form_depth":0,"source_index":0,"fill_rgba":null,"rectangle_bboxes":[]});
        item.as_object_mut().unwrap().extend(
            p.as_object()
                .ok_or_else(|| invalid("Expected vector path"))?
                .clone(),
        );
        paths.push(serde_json::from_value(item)?);
    }
    Ok(Vectors {
        drawing_lines,
        path_infos: paths,
    })
}
struct Event<'a> {
    data: &'a Value,
    lines: OnceCell<Vec<Line>>,
    vectors: OnceCell<Vectors>,
}
struct Log<'a> {
    q: &'a Value,
    events: Vec<Event<'a>>,
    pos: Cell<usize>,
}
impl<'a> Log<'a> {
    /// 不预解码回调，避免遗漏读操作时被错误输出掩盖。
    fn new(q: &'a Value) -> Self {
        let events = q["events"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|data| Event {
                data,
                lines: OnceCell::new(),
                vectors: OnceCell::new(),
            })
            .collect();
        Self {
            q,
            events,
            pos: Cell::new(0),
        }
    }
    /// 只有整页评分会缓存同页的回调结果；单独判定器按调用次数逐次取证。
    fn reader(&self, page: Option<usize>) -> Reader<'_> {
        Reader {
            log: self,
            page,
            lines: Cell::new(None),
            vector: Cell::new(None),
        }
    }
    /// 即使输出匹配也要拒绝未消费的读取记录。
    fn finish(&self) -> Result<()> {
        if self.pos.get() != self.events.len() {
            return Err(invalid(format!(
                "Observed only {} of {} callbacks",
                self.pos.get(),
                self.events.len()
            )));
        }
        Ok(())
    }
}
struct Reader<'a> {
    log: &'a Log<'a>,
    page: Option<usize>,
    lines: Cell<Option<usize>>,
    vector: Cell<Option<usize>>,
}
impl Reader<'_> {
    /// 按源记录中存在的函数名验证是否允许调用。
    fn callback(&self, key: &str) -> bool {
        self.log.q[key]["callback"] == true
    }
    /// 核实回调类型、页码、位置实参与关键字实参。
    fn read(&self, key: &str, cache: Option<&Cell<Option<usize>>>) -> Result<&Event<'_>> {
        if let Some(i) = cache.and_then(Cell::get) {
            return Ok(&self.log.events[i]);
        }
        let i = self.log.pos.get();
        let Some(event) = self.log.events.get(i) else {
            return Err(invalid(format!(
                "Unexpected callback {key}, page {:?}",
                self.page
            )));
        };
        if event.data["key"] != key
            || event.data["args"] != json!(self.page.into_iter().collect::<Vec<_>>())
            || event.data["kwargs"] != json!({})
        {
            return Err(invalid(format!(
                "Expected {:?} {:?}, got {key} {:?}",
                event.data["key"], event.data["args"], self.page
            )));
        }
        self.log.pos.set(i + 1);
        if self.page.is_some()
            && let Some(cache) = cache
        {
            cache.set(Some(i))
        }
        Ok(event)
    }
}
impl Evidence for Reader<'_> {
    /// 直接构造的绘图夹具可以传入整数端点，保留来源数字类型。运算产生的新坐标始终按浮点显示。
    fn vector_region(&self, b: Box4, rail: Option<(usize, usize)>) -> String {
        let g = self.vector.get().map_or(&self.log.q["geometry"], |i| {
            &self.log.events[i].data["result"][1]
        });
        let raw = if let Some((index, _)) = rail {
            &g["drawing_lines"][index]["bbox"]
        } else {
            let Some(path) = g["path_infos"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| bounds(&p["bbox"]) == Some(b))
            else {
                return tuple(b);
            };
            &path["bbox"]
        };
        let parts = (0..4)
            .map(|i| {
                if rail.is_none_or(|(_, axis)| i % 2 == axis)
                    && raw[i].is_i64()
                    && raw[i].as_f64() == Some(b[i])
                {
                    raw[i].to_string()
                } else {
                    docvortex_schema::json_string(&b[i], None).unwrap()
                }
            })
            .collect::<Vec<_>>();
        format!("({})", parts.join(", "))
    }
    /// 回调只在原请求提供时可用。
    fn has_lines(&self) -> bool {
        self.callback("read_lines") || self.callback("source_lines")
    }
    /// 确认原始请求提供矢量接口。
    fn has_vector(&self) -> bool {
        self.callback("vector_geometry")
    }
    /// 检查独立的尺寸和通过矢量读取尺寸的通道。
    fn has_size(&self) -> bool {
        self.has_vector() || self.callback("read_size") || self.callback("page_size")
    }
    /// 分离整页与局部操作的不同回调名称。
    fn lines(&self) -> Result<&[Line]> {
        let e = self.read(
            if self.callback("read_lines") {
                "read_lines"
            } else {
                "source_lines"
            },
            Some(&self.lines),
        )?;
        if let Some(v) = e.lines.get() {
            return Ok(v);
        }
        let v = lines(&e.data["result"])?;
        Ok(e.lines.get_or_init(|| v))
    }
    /// 没有独立尺寸回调时按原约定取缓存的矢量尺寸。
    fn size(&self) -> Result<Size> {
        let key = if self.callback("read_size") {
            "read_size"
        } else if self.callback("page_size") {
            "page_size"
        } else {
            return Ok(self.vector()?.0);
        };
        Ok(serde_json::from_value(
            self.read(key, None)?.data["result"].clone(),
        )?)
    }
    /// 还原当前页的尺寸与矢量绘制对象。
    fn vector(&self) -> Result<(Size, &Vectors)> {
        let e = self.read("vector_geometry", Some(&self.vector))?;
        let p = &e.data["result"];
        let size = serde_json::from_value(p[0].clone())?;
        if let Some(v) = e.vectors.get() {
            return Ok((size, v));
        }
        let v = vectors(&p[1])?;
        Ok((size, e.vectors.get_or_init(|| v)))
    }
}

/// 从实际记录的模型块单独调用每个风险判定器。
pub(crate) fn direct(op: &str, q: Value) -> Result<Value> {
    let log = Log::new(&q);
    if op == "assess_layout_pages" {
        return assessments(&q, &log);
    }
    let reader = log.reader(None);
    let raw: Vec<RawBlock> = serde_json::from_value(q["blocks"].clone())?;
    let mut blocks = project(&raw);
    let bs = &blocks;
    let output = match op {
        "table_container_risk" | "table_row_integrity_risk" => {
            let g = q
                .get("geometry")
                .filter(|v| !v.is_null())
                .map(vectors)
                .transpose()?;
            let size = serde_json::from_value(q["size"].clone())?;
            let rows = lines(&q["lines"])?;
            let check = if op == "table_container_risk" {
                tables::container::risk
            } else {
                tables::integrity::risk
            };
            json!(check(bs, size, &rows, g.as_ref()))
        }
        "unowned_grid_risk" => json!(if q["geometry"].is_null() {
            None
        } else {
            grid::unowned(
                bs,
                serde_json::from_value(q["size"].clone())?,
                &vectors(&q["geometry"])?,
            )
        }),
        "image_prose_absorption_risk" => json!(image::absorption(
            bs,
            serde_json::from_value(q["size"].clone())?,
            &reader
        )?),
        "wants_vectors" => json!(vector::wants(bs)),
        "vector_conflict" => json!(vector::conflict(
            bs,
            serde_json::from_value(q["size"].clone())?,
            &vectors(&q["geometry"])?,
            &reader
        )?),
        "grouping_loss_risk" => json!(grouping::loss(bs, Some(&reader))?),
        "displaced_note_points" => json!(grouping::displaced(bs)),
        "collapsed_column_risk" => json!(gutter::risk(bs, &reader)?),
        "with_body_note_lines" => {
            let mut result = raw.clone();
            for i in source::note_lines(&mut blocks, &reader)? {
                result[i].insert(
                    "lines".into(),
                    json!(
                        blocks[i]
                            .lines
                            .iter()
                            .map(|b| json!({"bbox":b}))
                            .collect::<Vec<_>>()
                    ),
                );
            }
            json!(result)
        }
        "extract_layout_risk" => json!(extract_layout_risk(&raw, q["separate_severe"] == true)),
        "extract_scored_layout_risk" => json!(scored(bs)),
        "fragmented_region" => json!(fragment::fragmented(bs)),
        "shattered_math_risk" => json!(shards::shattered(bs)),
        "spatial_fragmentation" => json!(spatial::fragmentation(bs)),
        "nested_block_risk" => json!(nested::nested(bs)),
        "overlap_risk" => json!(overlap::collision(bs)),
        "dense_equation_cluster" => json!(overlap::dense(bs)),
        "fragmented_marginal_equation" => json!(bands::marginal(bs)),
        "shattered_display_bands" => json!(bands::shattered(bs)),
        "table_structure_risk" => json!(tables::structure(bs)),
        "paragraph_boundary_risk" => json!(paragraph(bs)),
        "program_equation_conflict" => json!(program(
            bs,
            &serde_json::from_value::<Vec<_>>(q["controls"].clone())?
        )),
        _ => return Err(invalid(format!("unknown evidence operation {op}"))),
    };
    log.finish()?;
    Ok(output)
}

/// 逐页走和产品相同的风险域合并，使用来源真实的按页参数、回调及跳过标记。
fn assessments(q: &Value, log: &Log) -> Result<Value> {
    let pages: Vec<Vec<RawBlock>> = serde_json::from_value(q["pages"].clone())?;
    let diagnostics: Vec<docvortex_schema::Diagnostic> =
        serde_json::from_value::<Option<_>>(q["diagnostics"].clone())?.unwrap_or_default();
    let checks = Injected {
        data: &q["injected"],
        pos: Cell::default(),
    };
    let mut result = vec![];
    for (i, page) in pages.iter().enumerate() {
        let key = i.to_string();
        let controls: Vec<Box4> =
            serde_json::from_value::<Option<_>>(q["program_controls"][&key].clone())?
                .unwrap_or_default();
        let skip = |k: &str| q[k].as_array().is_some_and(|a| a.iter().any(|v| *v == i));
        let ctx = score::Context {
            index: i,
            controls: &controls,
            diagnostics: &diagnostics,
            major: q["major_missing_visuals"][&key].as_str(),
            skip_vector: skip("skip_vector_conflict"),
            skip_grid: skip("skip_grid_risk"),
        };
        let reader = log.reader(Some(i));
        result.push(score::assess(page, ctx, Some(&reader), &checks)?);
    }
    log.finish()?;
    checks.finish();
    Ok(json!(result))
}

/// 原版测试显式替换的分项作为依赖输入，不读取实际评分输出；未替换的分项仍执行原生判定。
struct Injected<'a> {
    data: &'a Value,
    pos: Cell<usize>,
}
impl Injected<'_> {
    /// 逐次检查原测试实际声明的替身调用和次序。
    fn get(&self, k: &str) -> Option<&Value> {
        if !self.data["names"].as_array()?.iter().any(|v| v == k) {
            return None;
        }
        let i = self.pos.get();
        let pair = &self.data["sequence"][i];
        assert_eq!(pair[0], k, "unexpected dependency call");
        self.pos.set(i + 1);
        Some(&pair[1])
    }
    /// 被跳过的依赖也必须确实未调用。
    fn finish(&self) {
        assert_eq!(
            self.pos.get(),
            self.data["sequence"].as_array().map_or(0, Vec::len)
        );
    }
}
impl score::Checks for Injected<'_> {
    /// 按输入保留停用风险族，验证计分不会吸收这些弱证据。
    fn factors(&self, bs: &[Block]) -> indexmap::IndexMap<&str, Risk> {
        let Some(v) = self.get("extract_scored_layout_risk") else {
            return scored(bs);
        };
        v.as_object()
            .unwrap()
            .iter()
            .map(|(k, value)| (k.as_str(), serde_json::from_value(value.clone()).unwrap()))
            .collect()
    }
    /// 物理碎裂的模拟分值可用于验证域内取最大值。
    fn spatial(&self, bs: &[Block]) -> Option<Risk> {
        self.get("spatial_fragmentation").map_or_else(
            || spatial::fragmentation(bs),
            |v| serde_json::from_value(v.clone()).unwrap(),
        )
    }
    /// 测试可指定是否存在矢量候选，仍须经过整页跳过条件。
    fn wants(&self, bs: &[Block]) -> bool {
        self.get("wants_vectors")
            .map_or_else(|| vector::wants(bs), |v| v.as_bool().unwrap())
    }
    /// 矢量冲突替换只覆盖这一步；几何回读和后续风险合成均照常执行。
    fn conflict(
        &self,
        bs: &[Block],
        size: Size,
        g: &Vectors,
        r: &dyn Evidence,
    ) -> Result<Option<(&str, String)>> {
        let Some(v) = self.get("vector_conflict") else {
            return vector::conflict(bs, size, g, r);
        };
        Ok((!v.is_null()).then(|| (v[0].as_str().unwrap(), v[1].as_str().unwrap().to_owned())))
    }
    /// 容器依赖的替换发生在读取可见源行之后。
    fn container(&self, bs: &[Block], size: Size, lines: &[Line], g: &Vectors) -> Option<Risk> {
        self.get("table_container_risk").map_or_else(
            || tables::container::risk(bs, size, lines, Some(g)),
            |v| serde_json::from_value(v.clone()).unwrap(),
        )
    }
}
