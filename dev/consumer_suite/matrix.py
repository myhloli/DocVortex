"""编译纯字节调用方，在独立进程中删除临时输入，连续运行 21 种输入和 7 种输出。"""

from pathlib import Path
import os, sys, json, subprocess, shutil

root = Path(os.environ["PROJ"])
sys.path.insert(0, str(root / "dev"))
from offline import SDK, DIST, digest, sandbox, validate_guards

work = Path(os.environ["CLIENT_SPACE"])
base = work / SDK
assert (work / "sdk-hash").read_text() == digest(DIST / (SDK + ".tar.gz"))
app = work / "应用"
program = app / "target/release/matrix"
runtime = base / "runtime"
allowed = [program, runtime / "bin/docvortex-pdf-worker"]
folder = work / "matrix"
folder.mkdir()
validate_guards(folder, allowed)
source = folder / "source"
source.mkdir()
docs = {
    key[7:]: entry
    for key, entry in json.loads((root / "output/oracle/inputs.json").read_bytes()).items()
    if key.startswith("matrix-")
}
assert len(docs) == 21
for label, row in docs.items():
    file = source / row["path"]
    shutil.copy2(root / "output/oracle/inputs" / row["path"], file)
    assert digest(file) == row["sha256"]
(folder / "files.txt").write_text(
    "".join(f"{name}\t{item['path']}\n" for name, item in sorted(docs.items()))
)
subprocess.run(
    [*sandbox(allowed), program, runtime],
    cwd=folder,
    env={"PATH": "/nonexistent", "HOME": str(folder), "TMPDIR": str(folder)},
    check=True,
)
assert not any(source.iterdir())
target = Path("result")
shutil.copytree(folder / "products", target / "products")
result = dict(
    sdk=digest(DIST / (SDK + ".tar.gz")),
    binary=digest(program),
    worker=digest(allowed[1]),
    source=digest(app / "src/bin/matrix.rs"),
    inputs=docs,
    folder=target.name,
)
Path("app.json").write_text(json.dumps(result, indent=1) + "\n")
