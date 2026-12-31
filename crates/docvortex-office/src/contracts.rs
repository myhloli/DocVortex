//! 开发差分仅使用本机冻结记录。被测入口只接受二进制和预先约定的资源参数。
use super::*;
use crate::officeart::{Budget, Images, Picture, Record};
use docvortex_formats::validation::with_limits;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, collections::BTreeMap, fs, path::Path};

/// 将输入指纹和采集端约定的小写十六进制逐一核对。
fn digest(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(64);
    for b in Sha256::digest(data) {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

struct Capture;
thread_local! {static MESSAGES:RefCell<Vec<String>>=const{RefCell::new(Vec::new())};}
impl log::Log for Capture {
    /// 只核验告警级别，不将测试运行器的输出计入文档日志。
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() == log::Level::Warn
    }
    /// 原测试在当前线程调用，隔离并发运行的其他用例日志。
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            MESSAGES.with_borrow_mut(|items| items.push(r.args().to_string()))
        }
    }
    /// 内存记录无需刷新缓冲区。
    fn flush(&self) {}
}

/// 读取本条记录触发的所有告警，防止相邻样本之间互相抵消。
fn logs() -> Vec<String> {
    MESSAGES.take()
}

/// 同时比较字节和限额原因，区分损坏、可恢复超限和有效零长图片。
fn picture(p: &Picture) -> Value {
    json!({"bytes":p.data.as_ref(),"reason":p.limit_reason})
}

/// 分别调用共享 OfficeArt 和 PPT 路径，序号由输入中每个 BSE 的实际位置决定。
fn collect(data: &[u8], ppt: bool) -> Value {
    let mut b = Budget::default();
    let items = if ppt {
        ppt::contract_images(data).unwrap()
    } else {
        let mut images = Images::new("legacy.officeart.MAX_ASSET_TOTAL_BYTES");
        officeart::bstore(data, None, &mut images, &mut b).unwrap()
    };
    let entries = items.into_iter().collect::<BTreeMap<_, _>>();
    for (i, p) in &entries {
        if let Some(older) = entries
            .range(..*i)
            .map(|(_, x)| x)
            .find(|x| !p.data.is_empty() && x.data == p.data)
        {
            assert!(std::sync::Arc::ptr_eq(&older.data, &p.data))
        }
    }
    json!({"items":entries.iter().map(|(n,p)|json!([n,picture(p)])).collect::<Vec<_>>(),"warnings":logs()})
}

/// 将原测试主动设置的预算送到隔离的验证特性，普通产品始终使用正式限额。
fn replay(op: &str, q: &Value, data: &[u8]) -> Value {
    let key = match op {
        "shared" => "legacy.officeart.MAX_ASSET_TOTAL_BYTES",
        "ppt" => "ppt.parser.MAX_ASSET_TOTAL_BYTES",
        "blip" => "legacy.officeart.MAX_ENTRY_BYTES",
        "records" => "xls.records.MAX_RECORDS",
        _ => "",
    };
    let limits = if key.is_empty() {
        q.get("limits")
            .cloned()
            .map(|v| serde_json::from_value(v).unwrap())
            .unwrap_or_default()
    } else {
        BTreeMap::from([(key.to_string(), q["max"].as_u64().unwrap() as usize)])
    };
    logs();
    with_limits(limits, || match op {
        "shared" | "ppt" => collect(data, op == "ppt"),
        "blip" => officeart::blip(Record {
            data,
            kind: serde_json::from_value(q["kind"].clone()).unwrap(),
            instance: serde_json::from_value(q["instance"].clone()).unwrap(),
            ..Default::default()
        })
        .as_ref()
        .map_or(Value::Null, picture),
        "doc" => {
            let (item, total) =
                doc::contract_image(data, q["offset"].as_u64().unwrap() as usize).unwrap();
            json!({"item":item.as_ref().map(picture),"total":total})
        }
        "merges" => {
            let archive = Package::probe(data).unwrap().unwrap();
            archive.validate_ooxml().unwrap();
            match xlsx::book::load(&archive, false) {
                Ok(_) => Value::Null,
                Err(e) => json!([e.code, e.message]),
            }
        }
        "number" => json!(xls::number::number(
            q["value"].as_f64().unwrap(),
            q["code"].as_str(),
            q["mac"] == true
        )),
        "target" => json!(rich::target(q["text"].as_str().unwrap())),
        "records" => {
            let mut v = xls::contract_records(
                data,
                q["start"].as_u64().unwrap() as usize,
                q["stop"] == true,
            );
            let warnings = logs();
            assert!(warnings.len() <= 1);
            v["warning"] = json!(warnings.first().map(|msg| {
                msg.strip_prefix("XLS_TRUNCATED_RECORD: workbook stream ends mid-record at byte ")
                    .unwrap()
                    .parse::<usize>()
                    .unwrap()
            }));
            v
        }
        other => panic!("未知测试类型 {other}"),
    })
}

/// 从原始字节重放全部调用。逐项比较计费、错误、限额、告警、序号、内容和合并范围的预检结果。
#[test]
#[ignore = "使用固定版本脱机采集的 Office 二进制与工作簿"]
fn office_contracts() {
    log::set_logger(&Capture).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/native/office-contracts");
    let index = fs::read(root.join("index.json")).unwrap();
    let rows: Vec<Value> = serde_json::from_slice(&index).unwrap();
    let mut counts = BTreeMap::new();
    let mut failures = vec![];
    for (i, case) in rows.iter().enumerate() {
        let q = &case["request"];
        let data = q["file"]
            .as_str()
            .map(|name| {
                let data = fs::read(root.join(name)).unwrap();
                assert_eq!(digest(&data), name);
                data
            })
            .unwrap_or_default();
        let op = case["op"].as_str().unwrap();
        *counts.entry(op).or_insert(0usize) += 1;
        let result = replay(op, q, &data);
        if result != case["result"] {
            failures.push(json!([i, op, result]))
        }
    }
    let report = json!({"sha256":digest(&index),"counts":counts,"differences":failures});
    fs::write(
        root.join("report.json"),
        serde_json::to_vec(&report).unwrap(),
    )
    .unwrap();
    println!("{counts:?} differences {}", failures.len());
    assert_eq!(rows.len(), 73);
    assert!(failures.is_empty())
}
