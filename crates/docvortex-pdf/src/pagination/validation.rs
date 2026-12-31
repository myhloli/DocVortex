//! 回放上游测试中调整的预算，单独核对每个实际发生的中间步骤。
use super::*;
use serde_json::{Value, json};

/// 一次调用中所有受限参数和故障点只对当前值生效。
pub fn run(
    data: &[u8],
    o: LongPageOptions,
    l: Limits,
    probe: bool,
) -> Result<Option<PreparedLongPagePdf>> {
    preflight::run(data, o, l, probe)
}
/// 在原版实际分析过的网格上逐个检查保护区、RGB 和计划。
pub fn traces(data: &[u8], l: Limits, trace: &[Value]) -> Result<Vec<Value>> {
    if trace.is_empty() {
        return Ok(vec![]);
    }
    let doc = PdfDocument::open(data).map_err(read_error)?;
    let mut index = 0;
    let mut result = vec![];
    let mut protection = None;
    let mut pixels = vec![];
    for v in trace {
        let a = &v["args"];
        match v["op"].as_str().unwrap() {
            "_native_protection" => {
                index = a[0].as_u64().unwrap() as usize;
                let g = Grid {
                    scale: a[1].as_f64().unwrap(),
                    w: a[2].as_u64().unwrap() as usize,
                    h: a[3].as_u64().unwrap() as usize,
                };
                let p = protection::collect(&doc, index, g, a[4].as_f64().unwrap(), l.native)?;
                result.push(json!([p.hard, [p.padded, []]]));
                protection = Some(p);
            }
            "_render_rgb_array" => {
                let g = Grid {
                    scale: a[0].as_f64().unwrap(),
                    w: a[1].as_u64().unwrap() as usize,
                    h: a[2].as_u64().unwrap() as usize,
                };
                pixels = g.render(&doc.page(index).map_err(read_error)?, None)?;
                result.push(json!(digest(&pixels)));
            }
            "_plan_rendered_page" => {
                let p = protection.as_ref().unwrap();
                let mut ctx = PlanningContext::new(
                    serde_json::from_value(v["options"].clone()).unwrap(),
                    digest(data),
                );
                ctx.algorithm_version = v["value"]["plan"]["algorithm_version"].as_str().unwrap();
                ctx.protected_ranges = &p.hard;
                ctx.stage_guards = (&p.padded, &[]);
                let plan = plan_rgb_array(
                    &pixels,
                    v["geometry"][1].as_u64().unwrap() as usize,
                    v["geometry"][2].as_u64().unwrap() as usize,
                    ctx,
                )?;
                result.push(json!({"plan":plan.to_dict()?,"canonical":plan.to_json()?,"sha":plan.sha256()?,"rects":plan.source_rects()}))
            }
            _ => unreachable!(),
        }
    }
    Ok(result)
}
