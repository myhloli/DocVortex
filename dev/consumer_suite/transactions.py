"""从实包演练覆盖、冲突、同内容重放和最终安装失败，所有文件都在新建的临时目录内。"""

from pathlib import Path
from hashlib import sha256
import os, json, sys, shutil, subprocess, tempfile

root = Path(os.environ["PROJ"])
sys.path.insert(0, str(root / "dev"))
from offline import DIST, NAME, unpack, digest, validate_guards, sandbox
from docvortex import load_bundle


def tree(folder):
    """逐个检查测试目录的普通文件、链接和额外目录，链接仅读取目标名。"""
    return {
        str(f.relative_to(folder)): (
            "link " + str(f.readlink()) if f.is_symlink() else digest(f) if f.is_file() else "directory"
        )
        for f in sorted(folder.rglob("*"))
    }


def call(label, args, target, expected=0, deny=None):
    """只允许交付的两个程序运行，通过系统对指定最终文件拒绝写入来验证提交阶段回滚。"""
    config = sandbox(programs)
    if deny is not None:
        assert deny.is_relative_to(case) and not deny.is_symlink()
        config[-1] += "(deny file-write* (literal " + json.dumps(str(deny), ensure_ascii=False) + "))"
    env = dict(PATH="/nonexistent", HOME=str(parent), TMPDIR=str(parent))
    p = subprocess.run([*config, exe, *args], cwd=parent, capture_output=True, env=env)
    assert p.returncode == expected, (label, p.returncode, p.stderr[-360:])
    if expected:
        assert not p.stdout and p.stderr
    else:
        assert p.stdout.strip().decode() == str(target)
    err = p.stderr.decode().replace(str(parent), "$TMP").strip()
    report["cases"][label] = dict(
        code=expected, error=err, tree=sha256(json.dumps(tree(case), sort_keys=True).encode()).hexdigest()
    )
    print(label, expected, err[:144], flush=True)
    return err


report = dict(archive=digest(DIST / (NAME + ".tar.gz")), cases={})
assert not sys.flags.optimize
with tempfile.TemporaryDirectory(prefix="事务验收 测试 ") as scratch:
    parent = Path(scratch).resolve()
    kit = unpack(parent, NAME)
    exe = kit / "bin/docvortex-rs"
    programs = [exe, kit / "bin/docvortex-pdf-worker"]
    validate_guards(parent, programs)
    case = parent / "文档 试验"
    case.mkdir()
    doc = case / "原件.docx"
    shutil.copy2(root / "output/oracle/inputs/matrix-docx.docx", doc)
    bundle = case / "已有结果"
    main = bundle / "manifest.json"
    params = ["bundle", doc, "-o", bundle]
    call("fixture", params, main)
    clean = tree(bundle)
    assert len(load_bundle(bundle).assets) > 4
    m = json.loads(main.read_bytes())
    chosen = bundle / m["assets"][-1]["path"]
    before = tree(case)
    ino = chosen.stat().st_ino
    call("repeated", params, main)
    assert tree(case) == before and chosen.stat().st_ino == ino
    tmp = chosen.read_bytes()
    chosen.write_bytes(b"different asset")
    changed = tree(case)
    assert "already exists" in call("conflict", params, main, 1)
    assert tree(case) == changed
    call("replace", params + ["--overwrite"], main)
    assert chosen.read_bytes() == tmp and tree(case) == before
    for mode in ["new", "replace", "mixed"]:
        folder = case / ("测试 " + mode)
        (folder / "images").mkdir(parents=True)
        old = folder / "middle.json"
        if mode != "new":
            old.write_bytes(b"original middle")
        if mode == "replace":
            for k, v in clean.items():
                if v != "directory":
                    (folder / k).write_bytes(("old " + k).encode())
        first = tree(case)
        original = old.stat().st_ino if old.exists() else None
        dest = folder / "manifest.json"
        args = ["bundle", doc, "-o", folder, "--overwrite"]
        err = call(mode + "-rollback", args, dest, 1, dest)
        assert "not permitted" in err.lower() and "rollback failed" not in err.lower(), err
        assert tree(case) == first, mode
        if original is not None:
            assert old.stat().st_ino != original, "没有进入实际安装阶段"
        call(mode + "-retry", args, dest)
        assert tree(folder) == clean
    outdir = case / "导出文件"
    outdir.mkdir()
    plain = outdir / "文件.md"
    params = ["export", bundle, "--format", "markdown", "-o", plain]
    call("export", params, plain)
    clean_export = tree(outdir)
    plain.write_bytes(b"previous main")
    pic = outdir / m["assets"][-1]["path"]
    assert pic.is_file()
    pic.write_bytes(b"previous image")
    first = tree(case)
    inode = plain.stat().st_ino
    err = call("export-rollback", params + ["--overwrite"], plain, 1, pic)
    assert "not permitted" in err.lower() and "rollback failed" not in err.lower(), err
    assert tree(case) == first and inode != plain.stat().st_ino
    call("export-retry", params + ["--overwrite"], plain)
    assert tree(outdir) == clean_export
    for variant in ("main", "images", "asset", "directory", "parent", "regular"):
        check = case / variant
        check.mkdir()
        dummy = case / (variant + "-other")
        dummy.mkdir()
        f = check / "文件.md"
        if variant == "main":
            f.symlink_to(dummy / "readme")
        if variant == "images":
            (check / "images").symlink_to(dummy, target_is_directory=True)
        if variant == "asset":
            (check / "images").mkdir()
            (check / m["assets"][0]["path"]).symlink_to(dummy / "file")
        if variant == "directory":
            check.rmdir()
            check.symlink_to(dummy, target_is_directory=True)
        if variant == "parent":
            (check / "images").write_bytes(b"not a directory")
        if variant == "regular":
            f.mkdir()
        snap = tree(case)
        call("reject-" + variant, ["export", bundle, "--format", "markdown", "--overwrite", "-o", f], f, 1)
        assert snap == tree(case) and not list(dummy.iterdir())
    assert tree(bundle) == clean
    report["bundle"] = clean
    report["export"] = clean_export
Path("verified.json").write_text(json.dumps(report, ensure_ascii=False, indent=1) + "\n")
print(len(report["cases"]), "transactions verified")
