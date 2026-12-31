//! 按调用现场恢复局部度量阶段的独立入参和可核对字段。
use super::*;
use crate::validation::{decode, rows};

/// 采集时字形已转正，保留原件与转正坐标两份数据，不重新计算字框。
pub(crate) fn local_metrics(q: &Value) -> Value {
    let by_line = q["by_line"].as_array().unwrap();
    let mut plan = Plan::default();
    let mut doc = Document::default();
    let mut runs = Runs::default();
    let mut original = BTreeMap::new();
    let ls = rows(&mut json!(
        by_line
            .iter()
            .map(|pair| &pair[1][0]["line"])
            .collect::<Vec<_>>()
    ));
    let chars = by_line
        .iter()
        .flat_map(|r| r[1].as_array().unwrap())
        .map(|v| Char {
            char_idx: decode(&v["char_idx"]),
            text: decode(&v["text"]),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let mut frames = vec![];
    for (pair, l) in by_line.iter().zip(&ls) {
        let mut records = vec![];
        let [page, source]: [i64; 2] = decode(&pair[0]);
        assert_eq!(source, l.source_index);
        for v in pair[1].as_array().unwrap() {
            let c = &chars[frames.len()];
            let key = &v["run_key"];
            let label = script(&c.text);
            assert_eq!(label, key[5].as_str().unwrap());
            // 模拟测试可直接传入非四分之一字号。对内部键做一一映射，检查没有两个原始键映到同一段。
            let run = Run(
                decode(&key[0]),
                (decode::<f64>(&key[1]) * 4.).round_ties_even() as i64,
                decode(&key[2]),
                decode(&key[3]),
                decode(&key[4]),
                label,
            );
            let token = run.value().to_string();
            assert_eq!(original.entry(token).or_insert(key), &key);
            let run = runs.keys.insert_full(run).0;
            frames.push(Frame {
                page: decode(&v["page_index"]),
                line: l,
                c,
                source: decode(&v["source_bbox"]),
                tight: decode(&v["tight_bbox"]),
                origin: decode(&v["origin"]),
            });
            records.push(Sample {
                run,
                position: decode(&v["position"]),
                source: decode(&v["local_source_bbox"]),
                tight: decode(&v["local_tight_bbox"]),
                origin: decode(&v["local_origin"]),
                size: decode(&v["font_size"]),
                anchor: decode(&v["is_anchor"]),
            });
        }
        doc.append(page, source, l.effective_height, records);
    }
    let p = doc.prepare(&runs.families(), None).unwrap();
    let layout = Layout {
        p,
        frames,
        keys: runs.keys,
        sizes: decode(&q["page_sizes"]),
    };
    local::repair(&layout, &mut plan);
    let repairs = plan
        .chars
        .iter()
        .map(|(id, c)| {
            // 旧协议保留两个由紧框和绘制原点直接提供的冗余字段。
            let mut v = json!(c);
            v["ink_bbox"] = json!(c.tight_bbox);
            v["baseline"] = json!(c.origin[1]);
            (id, v)
        })
        .collect::<Vec<_>>();
    let line_repairs = plan
        .lines
        .iter()
        .map(|(id, r)| {
            let mut v = json!(r);
            v["run_key"] = original[&r.run_key.to_string()].clone();
            (id, v)
        })
        .collect::<Vec<_>>();
    let scales = plan.scales.iter().collect::<BTreeMap<_, _>>();
    let local = plan.local.iter().collect::<std::collections::BTreeSet<_>>();
    let mut out = json!({"char_repairs":{},"line_repairs":{},"line_style_scales":{},"local_metric_repair_sources":[],
        "line_ink_bboxes":{},"line_baselines":{},"style_inflated_runs":[],"run_diagnostics":[],"document_style_anomaly":false});
    assert_eq!(out, q["plan"], "局部度量测试必须从真实的空修复计划开始");
    if !repairs.is_empty() {
        out["char_repairs"] = json!(repairs)
    }
    if !line_repairs.is_empty() {
        out["line_repairs"] = json!(line_repairs)
    }
    if !scales.is_empty() {
        out["line_style_scales"] = json!(scales.into_iter().collect::<Vec<_>>())
    }
    out["local_metric_repair_sources"] = json!(local);
    out
}
