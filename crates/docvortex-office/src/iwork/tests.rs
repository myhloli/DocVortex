//! 只用合成的 IWA 索引验证清晰可复现的布局、文字、图表和拒绝规则。
use super::*;
use crate::tests::package;

/// 暴露入口与真实转换使用同一画布，不为测试替换组件。
fn project(index: &Value, pkg: &Package<'_>) -> Value {
    let mut c = Canvas::new(pkg, index);
    let result = match string(&index["suffix"]) {
        "pages" => c.pages_document(),
        "key" => c.keynote_pages(),
        _ => c.numbers_pages(),
    };
    match result {
        Ok(pages) => json!({"pages":pages,"diagnostics":c.diagnostics}),
        Err(e) => json!({"code":e.code,"message":e.message}),
    }
}
#[test]
/// UTF-16 代理对内部事件忽略，超链接内部的普通文本保留空样式数组。
fn utf16_boundaries() {
    let input = package(&[("empty", "")]);
    let pkg = Package::open(&input).unwrap();
    let index = json!({"suffix":"pages","elements":{},"text":{"layout":false,"body":1,"styles":{"7":{"bold":1}},"links":{"8":"https://example.net"},"storages":{"1":{"text":"🧪甲乙\u{2028}丙\u{2029}丁","character":[[1,7],[3,7]],"link":[[2,8],[3,null]]}}}});
    let out = project(&index, &pkg);
    let text = &out["pages"][0][0]["content"];
    assert_eq!(text[0], json!({"type":"text","content":"🧪"}));
    assert_eq!(text[1]["content"][0]["styles"], json!([]));
    assert_eq!(text[2]["content"], "乙\n丙");
    assert_eq!(out["pages"][0][1]["content"][0]["styles"], json!(["bold"]));
}
#[test]
/// 附件及脚注只访问一次，两个连续的分节与分页标识保留中间空页。
fn anchored_content() {
    let input = package(&[("empty", "")]);
    let pkg = Package::open(&input).unwrap();
    let index = json!({"suffix":"pages","elements":{"7":{"kind":"group","children":[7,8,8]},"8":{"kind":"chart"}},"charts":{"8":{"columns":["A & B"],"labels":["<One>"],"rows":[["42"]]}},"text":{"body":1,"contents":{"50":6},"storages":{"1":{"text":"🧪\u{fffc}文\u{e}\u{4}\u{c}\u{fffc}","attachments":[[2,7],[7,50]],"notes":[[4,2]]},"2":{"text":"\u{fffc} 注释"},"3":{"text":"隐藏正文"},"6":{"text":"第一章\t1\n第二章\t5"}}}});
    let out = project(&index, &pkg);
    assert_eq!(
        out["pages"][0][1]["content"],
        "<table><tr><th></th><th>A &amp; B</th></tr><tr><th>&lt;One&gt;</th><td>42</td></tr></table>"
    );
    assert_eq!(out["pages"][0][3]["type"], "page_footnote");
    assert_eq!(out["pages"][1], json!([]));
    assert_eq!(out["pages"][2][0]["type"], "index");
    assert!(!out.to_string().contains("隐藏正文"));
    assert_eq!(out["diagnostics"], json!([]))
}
#[test]
/// 金额不经二进制浮点，隐藏行列裁剪跨度，溢出的日期产生单独诊断。
fn merged_currency() {
    let mut t = json!({"name":"费用","rows":4,"columns":4,"hidden_rows":[1],"hidden_columns":[1],"merges":[[0,0,3,3]],"header_rows":1,"header_columns":0,"cells":[[0,0,"总计"],[0,3,"备注"],[1,3,"隐藏"],[3,0,"123456789012345678.235","CNY",2],[3,2,-1,"date"],[2,3,1e14,"date"],[3,3,"0.125","%",1]]});
    let mut d = vec![];
    let blocks = tables::blocks(&t, &mut d).unwrap();
    assert_eq!(d[0].code, "iwork_invalid_date");
    let html = string(&blocks[0]["content"]);
    assert!(html.contains(r#"<th rowspan="2" colspan="2">总计</th><th>备注</th>"#));
    assert!(html.contains(
        "<tr><td>123456789012345678.24 CNY</td><td>2000-12-31 23:59:59</td><td>12.5%</td></tr>"
    ));
    t["merges"] = json!([[0, 0, 3, 3], [2, 2, 1, 1]]);
    assert!(
        tables::blocks(&t, &mut d)
            .unwrap_err()
            .message
            .contains("Overlapping")
    );
    t["rows"] = json!(2_000_000);
    assert_eq!(
        tables::blocks(&t, &mut d).unwrap_err().code,
        "resource_limit"
    );
}
#[test]
/// 只读根流与读取所有 IWA 均拒绝实际解压量超过声明值，原目录数据不能被调用污染。
fn actual_expansion() {
    let data = package(&[(iwa::ROOT, "index"), ("Data/a.png", "image")]);
    let mut pkg = Package::open(&data).unwrap();
    for entry in pkg.entries.values_mut() {
        entry.size = 4;
    }
    for meta in [true, false] {
        let e = iwa::read_index(&pkg, meta).unwrap_err();
        assert_eq!(e.code, "resource_limit");
        assert!(e.message.contains("declared size"));
    }
    let idx = json!({"media":{"1":"Data/a.png"}});
    let mut c = Canvas::new(&pkg, &idx);
    assert_eq!(
        c.image(&json!({"data":1})).unwrap_err().code,
        "resource_limit"
    );
    assert!(pkg.entries.values().all(|m| m.size == 4));
}
#[test]
#[ignore = "需 dev/iwork_components.py 生成隔离参照"]
/// 混合索引差分覆盖三种宿主下的重叠合并、样式、删除、分组、附件和错误行为。
fn projection_corpus() {
    use std::io::BufRead;
    let input = package(&[("empty", "")]);
    let pkg = Package::open(&input).unwrap();
    let folder = std::path::Path::new("../../output/native");
    let file = std::fs::File::open(folder.join("iwork-projection.jsonl")).unwrap();
    let mut failures = vec![];
    let mut count = 0;
    for (i, line) in std::io::BufReader::new(file).lines().enumerate() {
        let (index, old): (Value, Value) = serde_json::from_str(&line.unwrap()).unwrap();
        let new = project(&index, &pkg);
        if new != old {
            failures.push((i, new))
        }
        count += 1;
    }
    assert_eq!(count, 1200);
    std::fs::write(
        folder.join("iwork-projection-diff.json"),
        serde_json::to_vec(&failures).unwrap(),
    )
    .unwrap();
    assert_eq!(failures.len(), 0)
}
