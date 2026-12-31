//! 跨进程验证真实 CLI，不共享任何进程内模型、环境路径或文件句柄。
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

/// 使用受控环境执行安装命令，PATH 不提供解释器或其他外部工具。
fn run(root: &Path, params: &[&str], level: Option<&str>, code: i32) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_docvortex-rs"));
    cmd.current_dir(root)
        .env_clear()
        .env("PATH", "/nonexistent")
        .args(params);
    if let Some(runtime) = std::env::var_os("DOCVORTEX_RUNTIME_DIR") {
        cmd.env("DOCVORTEX_RUNTIME_DIR", runtime);
    }
    if let Some(value) = level {
        cmd.env("DOCVORTEX_LOG_LEVEL", value);
    }
    let out = cmd.output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{params:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}
/// 同一源文件的直接导出和跨进程删源重导须逐字节一致，输入目录含中文和空格。
#[test]
fn convert_bundle_remove_export() {
    for (filename, separator) in [("中文 表.csv", ","), ("中文 表.tsv", "\t")] {
        let root = tempdir().unwrap();
        let dir = root.path();
        fs::write(
            dir.join(filename),
            format!("name{separator}value\nalpha{separator}1\nbeta{separator}2\n"),
        )
        .unwrap();
        let formats = ["markdown", "structured_content", "html"];
        for format in formats {
            run(
                dir,
                &["convert", filename, "-o", format, "--format", format],
                None,
                0,
            );
            assert!(
                fs::read_to_string(dir.join(format))
                    .unwrap()
                    .contains("alpha")
            )
        }
        let out = run(dir, &["bundle", filename, "-o", "包"], None, 0);
        assert!(
            String::from_utf8_lossy(&out.stdout)
                .trim_end()
                .ends_with("包/manifest.json")
        );
        assert!(dir.join("包/model.json").is_file());
        run(
            dir,
            &["bundle", filename, "-o", "compact", "--without-model"],
            None,
            0,
        );
        assert!(!dir.join("compact/model.json").exists());
        fs::remove_file(dir.join(filename)).unwrap();
        for bundle in ["包", "compact"] {
            for format in formats {
                let path = format!("derived/{bundle}/{format}");
                run(
                    dir,
                    &["export", bundle, "-o", &path, "--format", format],
                    None,
                    0,
                );
                assert_eq!(
                    fs::read(dir.join(path)).unwrap(),
                    fs::read(dir.join(format)).unwrap()
                )
            }
        }
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join("structured_content")).unwrap()).unwrap();
        assert_eq!(json["metadata"]["producer"]["version"], docvortex::VERSION);
        assert_eq!(
            json["pages"][0]["blocks"][0]["content"],
            "| name | value |\n| --- | --- |\n| alpha | 1 |\n| beta | 2 |"
        );
        run(
            dir,
            &[
                "export",
                "包",
                "--full",
                "--source-map",
                "--fragment",
                "-o",
                "full.html",
                "--format",
                "html",
            ],
            None,
            0,
        );
        assert!(
            fs::read_to_string(dir.join("full.html"))
                .unwrap()
                .starts_with("<article class=\"docvortex-document docvortex-document--full\"")
        );
    }
}
/// 参数错误优先于转换，禁止覆盖时保持旧文件的全部字节。
#[test]
fn failures_and_overwrite() {
    let root = tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("a.csv"), "name,value\nalpha,1\nbeta,2\n").unwrap();
    fs::write(dir.join("out.md"), "original").unwrap();
    let args = ["convert", "a.csv", "-o", "out.md"];
    run(dir, &args, None, 1);
    for (opt, value, code) in [
        ("--format", "xlsx", 2),
        ("--pdf-layout", "original", 1),
        ("--parse-mode", "txt", 1),
        ("--pages", "1-2", 1),
        ("--pdf-structure", "off", 1),
    ] {
        let out = run(dir, &[&args[..], &[opt, value]].concat(), None, code);
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
        assert_eq!(fs::read(dir.join("out.md")).unwrap(), b"original");
    }
    run(dir, &["convert", "missing.csv", "-o", "out.md"], None, 2);
    run(
        dir,
        &["convert", "a.csv", "-o", "out.md", "--overwrite"],
        None,
        0,
    );
    assert!(
        fs::read_to_string(dir.join("out.md"))
            .unwrap()
            .contains("alpha")
    );
}
/// 选项优先于环境变量，全局日志参数不能放到子命令之后。
#[test]
fn logger_thresholds() {
    let root = tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("a.csv"), "name,value\nalpha,1\nbeta,2\n").unwrap();
    let args = ["convert", "a.csv", "-o", "out.md", "--overwrite"];
    for level in [None, Some("warning"), Some("critical"), Some("ERROR")] {
        let out = run(dir, &args, level, 0);
        assert!(!String::from_utf8_lossy(&out.stderr).contains("DEBUG"));
    }
    run(dir, &args, Some("verbose"), 2);
    let out = run(
        dir,
        &[&["--log-level", "Debug"][..], &args].concat(),
        Some("warning"),
        0,
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("DEBUG"));
    run(
        dir,
        &[&args[..], &["--log-level", "debug"]].concat(),
        None,
        2,
    );
}

/// 直接转换与删除原件后从旧版结果包批量导出一致，重复格式和冲突选项不产生输出。
#[test]
fn batch_convert_and_export() {
    let root = tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("source.csv"), "a,b\n1,2").unwrap();
    let formats = "markdown,html,structured_content,latex";
    let direct = run(
        dir,
        &[
            "convert",
            "source.csv",
            "-o",
            "direct",
            "--formats",
            formats,
        ],
        None,
        0,
    );
    assert_eq!(String::from_utf8(direct.stdout).unwrap().lines().count(), 4);
    run(
        dir,
        &[
            "convert",
            "source.csv",
            "-o",
            "invalid",
            "--formats",
            "markdown,markdown",
        ],
        None,
        2,
    );
    run(
        dir,
        &[
            "convert",
            "source.csv",
            "-o",
            "invalid",
            "--formats",
            formats,
            "--format",
            "html",
        ],
        None,
        2,
    );
    run(
        dir,
        &[
            "convert",
            "source.csv",
            "-o",
            "invalid",
            "--formats",
            formats,
            "--fragment",
        ],
        None,
        2,
    );
    assert!(!dir.join("invalid").exists());
    run(
        dir,
        &["bundle", "source.csv", "--legacy-bundle", "-o", "old"],
        None,
        0,
    );
    fs::remove_file(dir.join("source.csv")).unwrap();
    run(
        dir,
        &[
            "export",
            "old/manifest.json",
            "--formats",
            formats,
            "-o",
            "restored",
        ],
        None,
        0,
    );
    for ext in ["md", "html", "json", "tex"] {
        assert_eq!(
            fs::read(dir.join(format!("direct/document.{ext}"))).unwrap(),
            fs::read(dir.join(format!("restored/document.{ext}"))).unwrap()
        );
    }
}
