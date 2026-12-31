"""在无项目源码、无原有 Cargo 缓存及网络的子进程中构建 SDK 示例，解压包以外只使用本地工具链。"""

from pathlib import Path
import json
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from offline import ROOT, SDK, unpack, sandbox, validate_guards, run
from package import DIST, digest


def external_example(path, base, cmd, env, target):
    """从解压包说明提取真实依赖声明与样例，在同级目录创建只依赖 SDK 的外部应用。"""
    import docvortex as dv
    import check_epub
    import table_client

    readme = (base / "README.md").read_text()
    dependencies = readme.split("```toml\n", 1)[1].split("```", 1)[0]
    source = readme.split("```rust\n", 1)[1].split("```", 1)[0]
    app = path / "外部 应用"
    (app / "src").mkdir(parents=True)
    (app / "Cargo.toml").write_text(
        '[package]\nname="external-report"\nversion="0.1.0"\nedition="2024"\n' + dependencies
    )
    (app / "src/main.rs").write_text(
        source + "\n/// 直接执行说明文档中提供的公开接口示例。\nfn main() { convert_report().unwrap() }\n"
    )
    config = f"../{base.name}/.cargo/config.toml"
    assert f"cargo build --release --offline --config {config}" in readme
    subprocess.run([*cmd, "build", "--release", "--offline", "--config", config], cwd=app, env=env, check=True)
    assert (app / "Cargo.lock").is_file()
    binary = target / "release/external-report"
    runtime = app / "runtime"
    shutil.copytree(base / "runtime", runtime)
    worker = runtime / "bin/docvortex-pdf-worker"
    sample = app / "sample.pdf"
    shutil.copyfile(ROOT / "output/oracle/inputs/matrix-pdf.pdf", sample)
    validate_guards(app, [binary, worker])
    run(app, binary, worker)
    sample.unlink()
    output = app / "output"
    loaded = dv.load_bundle(output / "analysis")
    reference = app / "reference.epub"
    reference.write_bytes(dv.render_artifact(loaded.middle_json, "epub", assets=loaded.assets).content)
    result = check_epub.check(("external", reference, output / "report.epub", {}))
    assert not result["differences"] and not result.get("error") and not result.get("formulas"), result
    print("external consumer and EPUB readback verified", result["readback"], flush=True)
    return result, table_client.check(base, app, cmd, env, target, config)


def check(path):
    """编译阶段禁止网络及开发源文件，运行只准启动新应用和解压后的工作进程。"""
    base = unpack(path, SDK)
    runtime = base / "runtime"
    target = path / "target"
    cargo = path / "cargo-empty"
    cargo.mkdir()
    tools = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()) / "bin"
    env = dict(
        PATH=str(tools) + ":/usr/bin:/bin",
        CARGO_TARGET_DIR=str(target),
        CARGO_HOME=str(cargo),
        CARGO_NET_OFFLINE="true",
        HOME=str(path),
        TMPDIR=str(path),
        CARGO_BUILD_JOBS="6",
    )
    assert not list(cargo.iterdir())
    # 直接执行工具链 cargo 时，补入 rustup 通常为 rust-objcopy 配置的同版 LLVM 搜索路径。
    cmd = [
        *sandbox(),
        "/usr/bin/env",
        "DYLD_FALLBACK_LIBRARY_PATH=" + str(tools.parent / "lib"),
        tools / "cargo",
    ]
    subprocess.run(
        [
            *cmd,
            "build",
            "--manifest-path",
            "docvortex-rs/examples/sdk/Cargo.toml",
            "--offline",
            "--locked",
            "--release",
        ],
        env=env,
        cwd=base,
        check=True,
    )
    external, regions = external_example(path, base, cmd, env, target)
    subprocess.run(
        [
            *cmd,
            "check",
            "--manifest-path",
            "docvortex-rs/Cargo.toml",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--offline",
            "--locked",
        ],
        env=env,
        cwd=base,
        check=True,
    )
    caches = [str(f.relative_to(cargo)) for f in (cargo / "registry").rglob("*") if f.is_file()]
    assert set(caches) <= {"registry/CACHEDIR.TAG"}, caches
    binary = target / "release/docvortex-example"
    worker = runtime / "bin/docvortex-pdf-worker"
    validate_guards(path, [binary, worker])
    linked = subprocess.check_output(["otool", "-L", binary], text=True)
    assert "python" not in linked.lower()
    report = dict(
        archive=digest(DIST / (SDK + ".tar.gz")),
        registry_files=caches,
        external=external,
        regions=regions,
        all_targets=True,
        cases={},
    )
    for key, suffix in [
        ("matrix-pdf", "pdf"),
        ("matrix-docx", "docx"),
        ("matrix-csv", "csv"),
        ("real-doc", "doc"),
    ]:
        original = ROOT / "output/oracle/inputs" / f"{key}.{suffix}"
        sample = path / f"原始 文件.{suffix}"
        shutil.copyfile(original, sample)
        out = path / key
        message = run(path, binary, worker, runtime, sample, out)
        sample.unlink()
        if suffix == "pdf":
            assert "首页预览缩放比例" in message
        assert (out / "analysis/model.json").is_file()
        import docvortex as dv

        assert dv.__version__ == "0.11.2"
        doc = dv.load_bundle(out / "analysis")
        assets = json.loads((ROOT / "output/oracle/reference" / key / "record.json").read_bytes())["assets"]
        result = {}
        for fmt, ext in [("markdown", "md"), ("html", "html")]:
            include = doc.assets if fmt == "html" else {k: doc.assets[k] for k in assets}
            rendered = dv.render_artifact(doc.middle_json, fmt, assets=include)
            name = "report." + ext
            files = {
                f.relative_to(out / fmt).as_posix(): f.read_bytes()
                for f in (out / fmt).rglob("*")
                if f.is_file()
            }
            assert files == {name: rendered.content, **rendered.assets}, (
                key,
                fmt,
                len(files),
                len(rendered.assets),
            )
            result[fmt] = len(files)
        report["cases"][key] = result
        print(key, message.splitlines()[0], result, flush=True)
    return report


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="独立 SDK 验收 ") as d:
        evidence = check(Path(d).resolve())
    (ROOT / "output/m8-consumer.json").write_text(json.dumps(evidence, indent=2))
