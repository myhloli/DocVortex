//! 只在验收时反序列化独立路径分量、转正文字行及候选归属。
use super::*;
use crate::validation::{
    decode,
    details::{local, paired},
    rows,
};

/// 按采集时的分量归集路径，保留 PDF 绘制序号以供跨行合并。
fn components<'a>(inputs: &[Value], paths: &'a [Vec<PdfPathInfo>]) -> Vec<Component<'a>> {
    inputs
        .iter()
        .zip(paths)
        .map(|(v, ps)| Component {
            lane: decode(&v["lane_index"]),
            paths: ps.iter().collect(),
            b: decode(&v["bbox"]),
            hosts: Default::default(),
        })
        .collect()
}

/// 检查向量公式正文排除、编号归属和同栏续行，逐行核对最终关联的原始路径集。
pub(crate) fn vector_context(op: &str, q: &Value) -> Value {
    let raw = if op == "inline_vector_formula_prose_sources" {
        std::slice::from_ref(&q["component"])
    } else {
        q["components"].as_array().map_or(&[][..], |v| v.as_slice())
    };
    let paths = raw
        .iter()
        .map(|v| decode(&v["path_infos"]))
        .collect::<Vec<_>>();
    let parts = components(raw, &paths);
    let groups = if op == "inline_vector_formula_prose_sources" {
        std::slice::from_ref(&q["lane"])
    } else {
        q["lanes"].as_array().map_or(&[][..], |v| v.as_slice())
    };
    let lines = groups
        .iter()
        .map(|lane| paired(&lane["lines"]))
        .collect::<Vec<_>>();
    let lanes = groups
        .iter()
        .zip(&lines)
        .map(|(v, data)| Lane {
            left: decode(&v["left"]),
            right: decode(&v["right"]),
            span: v["is_span"] == true,
            rows: local(data),
        })
        .collect::<Vec<_>>();
    if op == "inline_vector_formula_prose_sources" {
        return json!(evidence::inline(
            &parts[0],
            &lanes[0],
            decode(&q["em"]),
            &decode::<Vec<Box4>>(&q["containers"])
        ));
    }
    let mut candidates = q["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            assert!(v["text_number"].is_null());
            Candidate {
                lane: decode(&v["lane_index"]),
                b: decode(&v["bbox"]),
                ids: decode(&v["path_source_indices"]),
                numbered: decode(&v["has_number"]),
                label: None,
            }
        })
        .collect::<Vec<_>>();
    let value = if op == "join_open_vector_equation_rows" {
        let ls = rows(&mut q["text_lines"].clone());
        let boxes = ls.iter().map(|l| l.bbox).collect::<Vec<_>>();
        join(
            &mut candidates,
            &parts,
            &local(&(ls, boxes)),
            decode(&q["em"]),
        );
        Value::Null
    } else {
        json!(numbers::attach(
            &mut candidates,
            &parts,
            &lanes,
            decode(&q["median_height"]),
            &decode(&q["claimed_line_indices"])
        ))
    };
    let result=candidates.iter().map(|c|{
        let label=c.label.map(|line|{
            let i=lines[c.lane].0.iter().position(|l|std::ptr::eq(l,line)).unwrap();
            &groups[c.lane]["lines"][i][0]
        });
        json!({"lane_index":c.lane,"bbox":c.b,"path_source_indices":c.ids.iter().copied().collect::<BTreeSet<_>>(),"has_number":c.numbered,"text_number":label})
    }).collect::<Vec<_>>();
    json!({"value":value,"candidates":result})
}
