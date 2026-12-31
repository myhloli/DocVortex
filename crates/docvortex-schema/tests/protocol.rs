//! 使用 v0.11.2 自身的最小合法样本，另行覆盖负面约束及序列化边界。
use docvortex_schema::*;
use serde_json::{Value, json};

/// 读取原始套件中每个公开判别类型的样本与完整输出。
fn cases() -> Vec<Value> {
    serde_json::from_str(include_str!("blocks-v0.11.2.json")).unwrap()
}

/// 最小合法文档，使用非当前生产者避免加载后篡改来源。
fn middle() -> Value {
    json!({"schema":"docvortex.middle","schema_version":"2.1","metadata":{"file_suffix":"html",
        "producer":{"name":"old","version":"1"}},"pages":[{"page_idx":2,"blocks":[
        {"type":"text","content":[{"type":"text","content":"中文"}],"index":1}
    ]}],"is_full_document":false})
}

/// 逐类型验证完整和精简输出，拒绝原始独有类型以及已经移除的属性。
#[test]
fn all_discriminators() {
    let cases = cases();
    assert_eq!(cases.len(), BLOCK_TYPES.len());
    assert_eq!(FileSuffix::ALL.len(), 21);
    let mut roots = 0;
    for case in cases {
        let mut value = case["input"].clone();
        let parsed = parse_block(value.clone()).unwrap();
        assert_eq!(parsed.to_dict(JsonOptions::FULL), case["expected"]);
        assert_eq!(parsed.to_dict(JsonOptions::default()), value);
        value["merge"] = json!(null);
        assert!(parse_block(value).is_err());
        let mut top = parsed.clone();
        top.index = Some(0);
        if let Some(body) = top.body_mut() {
            body.index = Some(0);
        }
        let legal = PageInfo::new(0, vec![top]).is_ok();
        assert_eq!(legal, PAGE_BLOCK_TYPES.contains(&parsed.kind));
        roots += usize::from(legal);
    }
    assert_eq!(roots, 16);
    for raw in RawBlockType::ALL {
        assert!(RAW_ONLY_BLOCK_TYPES.contains(&raw.as_str()));
        assert!(parse_block(json!({"type":raw,"content":[]})).is_err());
    }
}

/// 严格拒绝不规范的行内内容，并按固定顺序合并样式、文本和链接。
#[test]
fn inline_boundaries() {
    let spans = parse_inline_spans(json!([
        {"type":"text","content":" A","styles":["underline","bold","bold"]},
        {"type":"text","content":"\n","styles":["bold","underline"]},
        {"type":"hyperlink","url":"  #a  ","content":[{"type":"text","content":"<b>"}]},
        {"type":"hyperlink","url":"#a","content":[{"type":"text","content":"&amp;"}]},
        {"type":"equation_inline","content":" x "},{"type":"code_inline","content":"  "}
    ]))
    .unwrap();
    assert_eq!(spans.len(), 4);
    assert_eq!(inline_text(&spans), " A\n<b>&amp; x   ");
    assert_eq!(
        spans[1].to_dict(JsonOptions::default()),
        json!({"type":"hyperlink","url":"#a","content":[{"type":"text","content":"<b>&amp;"}]})
    );
    assert_eq!(
        spans[0].to_dict(JsonOptions::FULL)["styles"],
        json!(["bold", "underline"])
    );
    for bad in [
        json!({"type":"text","content":"x","styles":["subscript","superscript"]}),
        json!({"type":"text","content":""}),
        json!({"type":"text","content":false}),
        json!({"type":"equation_inline","content":"\n"}),
        json!({"type":"code_inline","content":"a","styles":[]}),
        json!({"type":"hyperlink","url":"a","content":[{"type":"hyperlink","content":[{"type":"text","content":"a"}],"url":"b"}]}),
        json!({"type":"hyperlink","url":"javascript:x","content":[{"type":"text","content":"a"}]}),
    ] {
        assert!(parse_inline_span(bad).is_err());
    }
}

/// 索引、页面编号和嵌套续段字段的存在性属于协议约束。
#[test]
fn page_tree() {
    let mut doc = middle();
    for (key, value) in [
        ("schema", json!("bad")),
        ("schema_version", json!(2.1)),
        ("extra", Value::Null),
    ] {
        let mut bad = doc.clone();
        bad[key] = value;
        assert!(load_middle(bad).is_err());
    }
    let page = doc["pages"][0].clone();
    doc["pages"] = json!([page, page]);
    assert!(
        load_middle(doc.clone())
            .unwrap_err()
            .message
            .contains("unique")
    );
    doc["pages"][1]["page_idx"] = json!(0);
    assert!(load_middle(doc).unwrap_err().message.contains("increasing"));
    let mut nested = json!({"type":"list","index":0,"content":[{"type":"list","content":[{"type":"text","content":[]}]}]});
    for marker in [json!(false), json!(true), Value::Null] {
        nested["content"][0]["content"][0]["continues_prev"] = marker;
        assert!(PageInfo::new(0, vec![parse_block(nested.clone()).unwrap()]).is_err());
    }
    for bad in [
        json!([1, 0, 0, 1]),
        json!([0, -1, 1, 1]),
        json!([false, 0, 1, 1]),
        json!([0, 1]),
        json!([0, 0, 0, 0]),
    ] {
        assert!(parse_block(json!({"type":"text","content":[],"bbox":bad})).is_err());
    }
    assert!(validate_bbox([0., 0., f64::NAN, 1.]).is_err());
}

/// 说明可在主体之前，固定版式必须按直接子块求同页外接框。
#[test]
fn visual_bounds() {
    let mut value = middle();
    value["metadata"]["file_suffix"] = json!("pdf");
    value["pages"][0]["blocks"][0] = json!({"type":"image","index":1,"bbox":[0,0,1,1],"content":[
        {"type":"image_caption","bbox":[0,0,1,0.1],"content":[]},
        {"type":"image_body","index":1,"bbox":[0,0.2,1,1],"content":""}]});
    let doc = load_middle(value.clone()).unwrap();
    assert_eq!(
        doc.pages[0].blocks[0].body().unwrap().kind,
        BlockType::ImageBody
    );
    for (path, v) in [
        ("/bbox", json!([0, 0, 1, 0.8])),
        ("/bbox", Value::Null),
        ("/content/1/bbox", Value::Null),
        ("/content/1/index", json!(0)),
        ("/content/0/type", json!("table_caption")),
        ("/content", json!([])),
    ] {
        let mut bad = value.clone();
        *bad["pages"][0]["blocks"][0].pointer_mut(path).unwrap() = v;
        assert!(load_middle(bad).is_err());
    }
}

/// 未识别扩展与原始页数据不丢字段，布局页尺寸只规范成对有效的浮点数。
#[test]
fn raw_and_extensions() {
    let mut model = json!({"schema":"docvortex.model","schema_version":"2.0","page_index_map":[2,4],
    "metadata":{"file_suffix":"csv","producer":{"name":"source","version":"orig"},
        "document":{"authors":[" one ","one","","two, three"]}},
    "pages":[[{"type":"list","content":[{"type":"text","content":"hi"}],"x":null}],[]],
    "extensions":{"custom":{"type":"text","index":null},"docvortex_layout":{"version":1,"pages":[
        {"width_pt":10.5,"height_pt":0.5},{"width_pt":10.5,"height_pt":0.2},{"width_pt":false,"height_pt":3.7}
    ]}}});
    let doc = load_model(model.clone()).unwrap();
    assert_eq!(doc.resolved_page_indices(), vec![2, 4]);
    assert!(!doc.is_full_document());
    let data = doc.to_dict(JsonOptions {
        exclude_none: true,
        exclude_block_fields: &["index"],
        ..Default::default()
    });
    assert_eq!(data["extensions"]["custom"], model["extensions"]["custom"]);
    assert_eq!(data["pages"], model["pages"]);
    assert_eq!(
        data["metadata"]["document"]["authors"],
        json!(["one", "two, three"])
    );
    assert_eq!(
        data["extensions"][LAYOUT_EXTENSION]["pages"],
        json!([{"width_pt":11,"height_pt":1},{"width_pt":false,"height_pt":3.7}])
    );
    for mapping in [
        json!([0]),
        json!([1, 1]),
        json!([2, 1]),
        json!([-1, 1]),
        json!([1, false]),
    ] {
        model["page_index_map"] = mapping;
        assert!(load_model(model.clone()).is_err());
    }
    model["page_index_map"] = json!([]);
    model["pages"][0][0]["content"] =
        json!([{"type":"text","content":[]},{"type":"text","content":"bad"}]);
    assert!(
        load_model(model)
            .unwrap_err()
            .message
            .contains("pages[0][0].content[1]")
    );
}

/// 不可信路径及远程 URL 不得绕过根目录或携带凭据。
#[test]
fn links_and_images() {
    assert_eq!(
        validate_image_sidecar_path("foo//./bar.png").unwrap(),
        "foo/bar.png"
    );
    for path in [
        "",
        "..",
        "../a",
        "a/../b",
        "/a",
        "//a",
        r"a\b",
        "c:evil",
        "https://host",
        "x\0",
    ] {
        assert!(validate_image_sidecar_path(path).is_err(), "{path}");
    }
    for val in [
        "ftp://x",
        "https://u:p@host",
        "javascript:alert(1)",
        "file:///a",
        "http:/x",
        "//host",
        "https://host:65536",
    ] {
        assert!(validate_remote_image_url(val).is_err(), "{val}");
    }
    assert_eq!(
        validate_remote_image_url(" https://example.com/image.png ").unwrap(),
        "https://example.com/image.png"
    );
    assert_eq!(
        sanitize_hyperlink_target("ftp://host", LinkPolicy::default()),
        None
    );
    assert_eq!(
        sanitize_hyperlink_target("ftp://host", LinkPolicy::INLINE),
        Some("ftp://host")
    );
    assert!(sanitize_hyperlink_target("/root", LinkPolicy::INLINE).is_none());
}

/// 经由公共接口验证两种文档的版本、来源和扩展，错误分类不泄漏到协议中。
#[test]
fn public_envelope() {
    /// 仅通过公共 trait 读取、过滤和序列化。
    fn check<T: DocumentModel>(value: Value) {
        let doc = T::from_dict(value).unwrap();
        let text = doc.to_json(Default::default()).unwrap();
        let restored = T::from_json(text).unwrap();
        assert_eq!(restored.metadata(), doc.metadata());
        assert_eq!(restored.extensions(), doc.extensions());
        assert_eq!(
            restored.to_dict(JsonOptions::FULL),
            doc.to_dict(JsonOptions::FULL)
        );
    }
    check::<MiddleJson>(middle());
    let mut model = middle();
    model
        .as_object_mut()
        .unwrap()
        .shift_remove("is_full_document");
    model["schema"] = json!(ModelJson::SCHEMA);
    model["schema_version"] = json!(ModelJson::VERSION);
    model["pages"] = json!([[]]);
    model["page_index_map"] = json!([2]);
    check::<ModelJson>(model);
    assert!(
        RawBlockType::ALL
            .iter()
            .map(|t| t.as_str())
            .eq(RAW_ONLY_BLOCK_TYPES.iter().copied())
    );
    for err in [
        DocumentError::new("broken", "源文件", None),
        DocumentError::request("range", "选页", Some("page_ranges")),
        DocumentError::limit("过大", Some("input")),
    ] {
        assert_eq!(
            serde_json::to_value(&err).unwrap(),
            json!({"code":err.code,"message":err.message,"param":err.param})
        );
    }
    assert_eq!(DocumentError::limit("bad", None).code, "resource_limit");
}

/// 顶层显式 null 与未填写的协议值相等，但二者进入嵌套位置时仍有不同的合法性。
#[test]
fn null_continuation_is_not_a_semantic_difference() {
    let plain = json!({"type":"text","index":0,"content":[{"type":"text","content":"test"}]});
    let mut explicit = plain.clone();
    explicit["continues_prev"] = Value::Null;
    let a = parse_block(plain).unwrap();
    let b = parse_block(explicit).unwrap();
    assert_eq!(a, b);
    for (item, legal) in [(a, true), (b, false)] {
        let mut list = Block::new(BlockType::List, BlockContent::Children(vec![item]));
        list.sub_type = Some("text".into());
        list.index = Some(0);
        assert_eq!(PageInfo::new(0, vec![list]).is_ok(), legal)
    }
}
