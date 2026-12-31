"""在干净的 Linux x86-64 或 Apple Silicon 机器上仅使用随仓库分发的样本验收归档。"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from offline import unpack
from package import ROOT, NAME, SDK, VERSION, digest


def smoke(work):
    """校验包内摘要、双向转换、工作进程和从空缓存使用 SDK 的能力。"""
    runtime = unpack(work, NAME)
    sdk = unpack(work, SDK)
    assert digest(runtime / "SHA256SUMS") == digest(sdk / "runtime/SHA256SUMS")
    info = json.loads((runtime / "BUILD.json").read_bytes())
    assert info["version"] == VERSION and info["metafile_render"]["version"] == "1.0.0"
    if os.environ.get("GITHUB_SHA"):
        assert info["revision"] == os.environ["GITHUB_SHA"]
    binary = runtime / "bin/docvortex-rs"
    isolated = {"PATH": "/nonexistent", "HOME": str(work), "TMPDIR": str(work)}

    def cli(*args):
        """禁止使用开发环境的运行库路径和脚本解释器。"""
        return subprocess.check_output([binary, *args], cwd=work, env=isolated, text=True).strip()

    assert cli("--version") == f"docvortex-rs {VERSION}"
    src = work / "原始 示例.csv"
    src.write_text("city,value\nShanghai,42\n")
    cli("bundle", src, "--legacy-bundle", "-o", "analysis")
    src.unlink()
    formats = "markdown,html,structured_content,docx,epub,latex,pdf"
    assert len(cli("export", "analysis", "--formats", formats, "-o", "exports").splitlines()) == 7
    out = work / "exports"
    assert "Shanghai" in (out / "document.md").read_text()
    for suffix in ("docx", "epub"):
        with ZipFile(out / f"document.{suffix}") as archive:
            assert archive.testzip() is None
    pdf = work / "示例 文档.pdf"
    shutil.copyfile(ROOT / "crates/docvortex-flash/tests/fixtures/filled.pdf", pdf)
    cli("convert", pdf, "--format", "html", "-o", "table.html")
    assert (work / "table.html").read_text().count("<table") == 8
    home = work / "empty"
    home.mkdir()
    env = dict(os.environ, CARGO_HOME=str(home), CARGO_NET_OFFLINE="true",
               RUSTUP_TOOLCHAIN="1.100.0",
               CARGO_TARGET_DIR=str(work / "target"))
    env.pop("DOCVORTEX_RUNTIME_DIR", None)
    # 单独验证一个从未生成锁文件的消费方，避免仅靠示例已有的锁文件通过测试。
    app = work / "consumer"
    (app / "src").mkdir(parents=True)
    deps = (sdk / "README.md").read_text().split("```toml\n", 1)[1].split("```", 1)[0]
    (app / "Cargo.toml").write_text('[package]\nname="consumer"\nversion="0.0.1"\nedition="2024"\n' + deps)
    (app / "src/lib.rs").touch()
    subprocess.run(["cargo", "metadata", "--offline", "--format-version=1", "--config",
                    sdk / ".cargo/config.toml"], cwd=app, env=env, check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["cargo", "build", "--offline", "--locked", "--manifest-path",
                    "docvortex-rs/examples/sdk/Cargo.toml"], cwd=sdk, env=env, check=True)
    result = subprocess.check_output([work / "target/debug/docvortex-example", sdk / "runtime",
                                      pdf, work / "result"], cwd=work, env=isolated, text=True)
    assert "首页预览" in result and (work / "result/analysis/model.json").is_file()
    print("Verified", VERSION, info["revision"], flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="DocVortex 归档 ") as tmp:
        smoke(Path(tmp).resolve())
