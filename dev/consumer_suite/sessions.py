"""验证独立进程里的 PDF 渲染会话和故障后的工作进程回收。"""

from pathlib import Path
import os, sys, json, subprocess, shutil

root = Path(os.environ["PROJ"])
sys.path.insert(0, str(root / "dev"))
from offline import SDK, DIST, digest, sandbox, validate_guards

work = Path(os.environ["CLIENT_SPACE"])
base = work / SDK
assert (work / "sdk-hash").read_text() == digest(DIST / (SDK + ".tar.gz"))
app = work / "应用"
program = app / "target/release/stress"
runtime = base / "runtime"
allowed = [program, runtime / "bin/docvortex-pdf-worker"]
folder = work / "stress"
folder.mkdir()
validate_guards(folder, allowed)
import collections, psutil, time

index = {row["key"]: row for row in json.loads((root / "output/native/pdf/fixed/index.json").read_bytes())}
keys = ["pdf-002", "pdf-012", "pdf-014", "pdf-003", "pdf-022", "pdf-006", "pdf-013", "pdf-005", "pdf-027"]
report = dict(
    binary=digest(program),
    worker=digest(allowed[1]),
    source=digest(app / "src/bin/stress.rs"),
    sdk=digest(DIST / (SDK + ".tar.gz")),
    files={},
    observations=[],
)
for backend, threads in [("session", 1), ("session", 3), ("legacy", 3)]:
    names = keys[:1] if threads == 1 else keys
    (folder / "inputs.txt").write_text("".join(k + ".pdf\n" for k in names))
    for k in names:
        f = folder / (k + ".pdf")
        shutil.copy2(root / index[k]["path"], f)
        report["files"][k] = digest(f)
        assert report["files"][k] == index[k]["sha"]
    settings = {
        "PATH": "/nonexistent",
        "HOME": str(folder),
        "TMPDIR": str(folder),
        "DOCVORTEX_PDF_RENDER_THREADS": str(threads),
        "DOCVORTEX_PDF_RENDER_BACKEND": backend,
    }
    start = time.monotonic()
    p = subprocess.Popen(
        [*sandbox(allowed), program, runtime],
        cwd=folder,
        env=settings,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    owner = psutil.Process(p.pid)
    counts = collections.Counter()
    seen = []
    print(backend, threads, flush=True)
    try:
        for line in p.stdout:
            req = line.strip().split()
            if req[0] == "action":
                cmd, pid = req[1], int(req[2])
                if cmd == "empty":
                    assert pid == 0 and not owner.children(recursive=True)
                    counts["empty"] += 1
                else:
                    child = psutil.Process(pid)
                    assert (
                        child.ppid() == p.pid
                        and child.parent() == owner
                        and Path(child.exe()).samefile(allowed[1])
                    )
                    seen.append(child)
                    if cmd == "pause":
                        child.suspend()
                        for _ in range(100):
                            if child.status() == psutil.STATUS_STOPPED:
                                break
                            time.sleep(0.005)
                        assert child.status() == psutil.STATUS_STOPPED
                    elif cmd == "resume":
                        child.resume()
                    elif cmd == "crash":
                        child.kill()
                    else:
                        raise AssertionError(req)
                p.stdin.write("done\n")
                p.stdin.flush()
            elif req[0] == "recovered":
                counts[req[1]] += 1
                print(*req, flush=True)
            elif req[0] == "matched":
                assert req[2] == "pages"
                counts["pages"] += int(req[1])
                print(*req, flush=True)
            else:
                raise AssertionError(req)
        assert p.wait(timeout=6) == 0
        assert not any(ch.is_running() for ch in seen)
    finally:
        for ch in seen:
            if ch.is_running() and ch.ppid() == p.pid and Path(ch.exe()).samefile(allowed[1]):
                ch.kill()
        if p.poll() is None:
            p.kill()
            p.wait()
    if threads == 1:
        assert counts == dict(resume=3, cancel=3, crash=3, timeout=3, shutdown=3, empty=15)
    else:
        sizes = [index[k]["page_count"] for k in names]
        assert counts == dict(pages=sum(sizes) + 25 * sum(min(n, 14) for n in sizes), empty=2), counts
    report["observations"].append(
        dict(backend=backend, threads=threads, counts=dict(counts), time=round(time.monotonic() - start, 3))
    )
    print(backend, threads, report["observations"][-1], flush=True)
Path("verified.json").write_text(json.dumps(report, indent=1) + "\n")
