//! 主文件和关联素材共享的预检与回滚事务。临时文件与目标位于同一目录。
use docvortex_schema::{DocumentError, Result, invalid, validate_image_sidecar_path};
use indexmap::IndexMap;
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportResult {
    pub path: PathBuf,
    pub asset_paths: Vec<PathBuf>,
}

/// 检查根目录、逐级父目录和最终目标，禁止通过符号链接绕开路径约束。
pub fn resolve_export_target(root: &Path, relative_path: &str) -> Result<PathBuf> {
    checked_target(root, relative_path).map(|(path, _)| path)
}

/// 同一次检查仅读一次不跟随链接的元数据。只有确实不存在时才允许后续创建。
fn export_entry(path: &Path) -> Result<Option<fs::FileType>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta.file_type())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// 在创建目录前确定实际的输出根。已有目录按文件系统处理上级引用，缺失的目录不应因 x/.. 被创建。
fn export_root(root: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(root.components().as_path())?;
    if !absolute
        .components()
        .any(|part| part == Component::ParentDir)
    {
        return Ok(absolute);
    }
    let mut resolved = PathBuf::new();
    for part in absolute.components() {
        if part != Component::ParentDir {
            resolved.push(part);
        } else if export_entry(&resolved)?.is_some() {
            resolved = resolved.join(part).canonicalize()?;
        } else {
            resolved.pop();
        }
    }
    Ok(resolved)
}

/// 预检可以复用末级类型，写临时文件与安装前仍分别从根重新检查所有分量。
fn checked_target(root: &Path, relative_path: &str) -> Result<(PathBuf, Option<fs::FileType>)> {
    let safe = validate_image_sidecar_path(relative_path)?;
    let mut path = export_root(root)?;
    let dir = export_entry(&path)?;
    if dir.is_some_and(|kind| kind.is_symlink()) {
        return Err(invalid(format!(
            "Export directory must not be a symlink: {}",
            root.display()
        )));
    }
    if dir.is_some_and(|kind| !kind.is_dir()) {
        return Err(invalid(format!(
            "Export directory must be a directory: {}",
            root.display()
        )));
    }
    let mut parts = safe.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_none() {
            break;
        }
        let parent = export_entry(&path)?;
        if parent.is_some_and(|kind| kind.is_symlink()) {
            return Err(invalid(format!(
                "Export path contains a symlink: {relative_path}"
            )));
        }
        if parent.is_some_and(|kind| !kind.is_dir()) {
            return Err(invalid(format!(
                "Export path parent is not a directory: {relative_path}"
            )));
        }
    }
    let file = export_entry(&path)?;
    if file.is_some_and(|kind| kind.is_symlink()) {
        return Err(invalid(format!(
            "Export target must not be a symlink: {}",
            path.display()
        )));
    }
    Ok((path, file))
}

/// 只比较严格父子关系，原始登记顺序决定冲突消息中的父项和子项。
fn validate_components(paths: &[(&str, Vec<&str>)]) -> Result<()> {
    let mut descendants = HashMap::new();
    for (path, parts) in paths {
        for n in 0..parts.len() {
            descendants.entry(&parts[..n]).or_insert(path);
        }
    }
    for (path, parts) in paths {
        if let Some(other) = descendants.get(parts.as_slice()) {
            return Err(invalid(format!(
                "Export file path conflicts with a required directory: {path} -> {other}"
            )));
        }
    }
    Ok(())
}

/// POSIX 词法检查保留上级分量和双斜线根。别名与重复项本身不构成父子关系。
fn path_parts(path: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    if path.starts_with('/') {
        parts.push(if path.starts_with("//") && !path.starts_with("///") {
            "//"
        } else {
            "/"
        });
    }
    parts.extend(path.split('/').filter(|p| !p.is_empty() && *p != "."));
    parts
}

/// 单独判断文件是否占用另一项的目录。实际写出还要校验路径安全性和重名。
pub fn validate_export_path_relationships<'a>(
    paths: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    let listed = paths
        .into_iter()
        .map(|path| (path, path_parts(path)))
        .collect::<Vec<_>>();
    validate_components(&listed)
}

/// 所有文件必须位于目标目录内，两个不同的键也不得在规范化后指向同一文件。
fn validate_targets(files: &IndexMap<String, &[u8]>) -> Result<()> {
    let mut names = HashMap::with_capacity(files.len());
    for path in files.keys() {
        let safe = validate_image_sidecar_path(path)?;
        if let Some(other) = names.insert(safe, path) {
            return Err(invalid(format!(
                "Export file path conflicts with another file: {other} -> {path}"
            )));
        }
    }
    validate_export_path_relationships(files.keys().map(String::as_str))
}

/// 同目录先写临时副本，直到完整写入才进入可安装状态。
fn staged(parent: &Path, data: &[u8]) -> Result<NamedTempFile> {
    let mut temp = tempfile::Builder::new()
        .prefix(".docvortex-export-")
        .tempfile_in(parent)?;
    temp.write_all(data)?;
    temp.flush()?;
    Ok(temp)
}

/// 反序恢复先前写入的文件，恢复失败时保留唯一的备份供恢复。
fn rollback(
    committed: Vec<(PathBuf, Option<NamedTempFile>)>,
    failure: DocumentError,
) -> DocumentError {
    let mut issues = vec![];
    for (path, backup) in committed.into_iter().rev() {
        if let Some(file) = backup {
            if let Err(err) = file.persist(&path) {
                let message = err.error.to_string();
                let recovery = err.file.into_temp_path();
                let display = recovery.display().to_string();
                let _ = recovery.keep();
                issues.push(format!("{} ({message}, backup {display})", path.display()));
            }
        } else if let Err(err) = fs::remove_file(&path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            issues.push(format!("{} ({err})", path.display()));
        }
    }
    if issues.is_empty() {
        failure
    } else {
        DocumentError {
            message: format!(
                "{}; rollback failed: {}",
                failure.message,
                issues.join(", ")
            ),
            ..failure
        }
    }
}

/// 全部冲突检查完成后再建立临时文件，使用同目录原子替换并支持失败恢复。
fn commit(
    root: &Path,
    files: &IndexMap<String, &[u8]>,
    overwrite: bool,
    mut before: impl FnMut(usize, &Path) -> Result<()>,
) -> Result<()> {
    validate_targets(files)?;
    let mut changes = vec![];
    for (name, &data) in files {
        let (path, entry) = checked_target(root, name)?;
        let original = if let Some(kind) = entry {
            if !kind.is_file() {
                return Err(invalid(format!(
                    "Export target is not a regular file: {}",
                    path.display()
                )));
            }
            let current = fs::read(&path)?;
            if current == data {
                continue;
            }
            if !overwrite {
                return Err(DocumentError::exists(format!(
                    "Export target already exists with different content: {}",
                    path.display()
                )));
            }
            Some(current)
        } else {
            None
        };
        changes.push((name, path, data, original));
    }
    let mut prepared = Vec::with_capacity(changes.len());
    for (name, path, data, original) in changes {
        let parent = path.parent().expect("relative file below output root");
        fs::create_dir_all(parent)?;
        resolve_export_target(root, name)?;
        let temp = staged(parent, data)?;
        let backup = original.as_deref().map(|v| staged(parent, v)).transpose()?;
        prepared.push((name, path, temp, backup));
    }
    let mut committed = Vec::with_capacity(prepared.len());
    for (i, (name, path, temp, backup)) in prepared.into_iter().enumerate() {
        let operation = || -> Result<()> {
            before(i, &path)?;
            resolve_export_target(root, name)?;
            if backup.is_some() {
                temp.persist(&path).map_err(|e| e.error)?;
            } else {
                temp.persist_noclobber(&path).map_err(|e| e.error)?;
            }
            Ok(())
        };
        if let Err(e) = operation() {
            return Err(rollback(committed, e));
        }
        committed.push((path, backup));
    }
    Ok(())
}

/// 在不更改原始文档和素材的前提下一次写出多个文件。
pub fn commit_export_files(
    root: &Path,
    files: &IndexMap<String, &[u8]>,
    overwrite: bool,
) -> Result<()> {
    commit(root, files, overwrite, |_, _| Ok(()))
}

/// 将主文件及所有素材写至目标路径，重名时拒绝覆盖。
pub fn write_artifact(
    path: &Path,
    content: &[u8],
    assets: &crate::assets::AssetStore,
    overwrite: bool,
) -> Result<ExportResult> {
    let path = std::path::absolute(path)?;
    let root = path
        .parent()
        .ok_or_else(|| invalid("Output file name is required"))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("Output file name is required"))?;
    if assets.get(name)?.is_some() {
        return Err(invalid("Main file conflicts with an asset"));
    }
    let mut files = IndexMap::from([(name.to_owned(), content)]);
    files.extend(assets.iter().map(|(name, data)| (name.to_owned(), data)));
    commit_export_files(root, &files, overwrite)?;
    let asset_paths = assets.paths().map(|name| root.join(name)).collect();
    // 使用实际安装的文件名，避免返回保留末尾斜杠、无法再次打开的路径。
    Ok(ExportResult {
        path: root.join(name),
        asset_paths,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不存在的路径带尾部分隔符时仍按文件写入，返回值必须能实际打开。
    #[test]
    fn returned_path_reopens_after_trailing_separator() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("report.md");
        let result = write_artifact(
            &output.join(""),
            b"ready",
            &crate::assets::AssetStore::new(),
            false,
        )
        .unwrap();
        assert_eq!(result.path.as_os_str(), output.as_os_str());
        assert_eq!(fs::read(result.path).unwrap(), b"ready");
    }

    /// 前面的目录不存在时也应看到真正的已有目标，保持同内容复用与覆盖规则。
    #[test]
    fn parent_segments_resolve_before_conflict_check() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("missing/../report.md");
        let file = folder.path().join("report.md");
        let assets = crate::assets::AssetStore::new();
        fs::write(&file, b"original").unwrap();
        write_artifact(&path, b"original", &assets, false).unwrap();
        let err = write_artifact(&path, b"updated", &assets, false).unwrap_err();
        assert!(
            err.message
                .contains("already exists with different content")
        );
        assert_eq!(fs::read(&file).unwrap(), b"original");
        write_artifact(&path, b"updated", &assets, true).unwrap();
        assert_eq!(fs::read(file).unwrap(), b"updated");
        assert!(!folder.path().join("missing").exists());
    }

    /// 首次检查、临时文件准备和实际安装之间出现新的符号链接时必须拒绝，且恢复已写出的主文件。
    #[cfg(unix)]
    #[test]
    fn recheck_before_installation() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("export");
        let external = tmp.path().join("external");
        let main = root.join("doc");
        fs::create_dir(&root).unwrap();
        fs::write(&main, b"old").unwrap();
        fs::write(&external, b"external").unwrap();
        let files = IndexMap::from([
            ("doc".into(), &b"updated"[..]),
            ("images/one".into(), &b"new"[..]),
        ]);
        let error = commit(&root, &files, true, |i, path| {
            if i == 1 {
                symlink(&external, path)?
            }
            Ok(())
        })
        .unwrap_err();
        assert!(
            error
                .message
                .contains("Export target must not be a symlink")
        );
        assert_eq!(fs::read(main).unwrap(), b"old");
        assert_eq!(fs::read(&external).unwrap(), b"external");
        assert_eq!(fs::read_dir(root.join("images")).unwrap().count(), 1);
        for (name, link, message) in [
            ("folder/item", "folder", "Export path contains a symlink"),
            ("absent", "absent", "Export target must not be a symlink"),
        ] {
            symlink(tmp.path().join("missing"), root.join(link)).unwrap();
            assert!(
                resolve_export_target(&root, name)
                    .unwrap_err()
                    .message
                    .contains(message)
            );
        }
        let alias = tmp.path().join("alias");
        symlink(&root, &alias).unwrap();
        for parent in [alias.join(""), tmp.path().join("missing/../alias")] {
            assert!(
                resolve_export_target(&parent, "file")
                    .unwrap_err()
                    .message
                    .contains("Export directory must not be a symlink")
            );
        }
        // 链接指向另一子目录时，不能把 link/.. 当作词法上链接所在的目录。
        let nested = root.join("sub");
        fs::create_dir(&nested).unwrap();
        let linked = tmp.path().join("subdir-link");
        symlink(&nested, &linked).unwrap();
        let actual = resolve_export_target(&linked.join(".."), "file").unwrap();
        assert_eq!(actual, root.canonicalize().unwrap().join("file"));
        assert!(
            resolve_export_target(&alias, "file")
                .unwrap_err()
                .message
                .contains("Export directory must not be a symlink")
        );
    }

    /// 模拟第三份文件写入前的 I/O 异常，已替换文件恢复，新文件和临时文件清除。
    #[test]
    fn rollback_existing_and_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("first"), b"old").unwrap();
        let files = IndexMap::from([
            ("first".to_owned(), &b"updated"[..]),
            ("second".to_owned(), &b"new"[..]),
            ("last".to_owned(), &b"x"[..]),
        ]);
        let error = commit(root, &files, true, |i, _| {
            if i == 2 {
                Err(invalid("fixture"))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error.message, "fixture");
        assert_eq!(fs::read(root.join("first")).unwrap(), b"old");
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    }

    /// 不同键规范到同一目标时必须在创建目录之前失败，词法比较不能替代写入安全检查。
    #[test]
    fn invalid_targets_are_rejected_before_creation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("result");
        for name in ["./x", "folder/../x", "/", r"a\b", "C:/x", "//server/x", "."] {
            let files = IndexMap::from([
                ("x".to_owned(), b"1".as_slice()),
                (name.to_owned(), b"2".as_slice()),
            ]);
            let e = commit_export_files(&root, &files, true).unwrap_err();
            assert!(e.message.contains(if name == "./x" {
                "another file"
            } else {
                "Unsafe image sidecar path"
            }));
            assert!(!root.exists());
        }
    }

    /// 本机从原始路径重算每个分量。上游在测试内切换到 Windows 的部分按原始分量检验次序和消息。
    #[test]
    #[ignore = "依赖冻结原版的词法测试输入"]
    fn observed_paths() {
        use serde_json::{Value, json};
        let root = Path::new("../../output/input-cases");
        let data: Vec<Value> =
            serde_json::from_slice(&fs::read(root.join("paths.json")).unwrap()).unwrap();
        let mut differences = Vec::new();
        for (i, row) in data.iter().enumerate() {
            let entries = row["input"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| {
                    (
                        v[0].as_str().unwrap(),
                        v[1].as_array()
                            .unwrap()
                            .iter()
                            .map(|p| p.as_str().unwrap())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>();
            let result = match row["op"].as_str().unwrap() {
                "posix" => {
                    for (path, parts) in &entries {
                        assert_eq!(path_parts(path), *parts);
                    }
                    validate_export_path_relationships(entries.iter().map(|e| e.0))
                }
                "windows" => validate_components(&entries),
                _ => panic!("未登记路径平台"),
            };
            let error = result.err().map(|e| e.message);
            if json!(error) != row["error"] {
                differences.push(json!({"i":i,"error":error}));
            }
        }
        fs::write(
            root.join("paths-report.json"),
            serde_json::to_vec_pretty(&json!({"count":data.len(),"differences":differences}))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(data.len(), 462);
        assert!(differences.is_empty(), "{differences:?}");
    }
}
