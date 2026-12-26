use super::{command, run, Batch, Item, Result};
use std::collections::{BTreeMap, HashMap};
use std::{
    ffi::OsStr,
    fs,
    io::ErrorKind,
    os::unix::{
        ffi::OsStrExt,
        fs::{symlink, DirBuilderExt},
    },
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

// Never traverse a symlink or nested worktree when copying a path reported by Git.
fn check_path(path: &Path) -> Result<()> {
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(format!("Invalid path {path:?}"));
    }
    for parent in path
        .ancestors()
        .skip(1)
        .filter(|p| !p.as_os_str().is_empty())
    {
        if parent.is_symlink() || parent.join(".git").exists() {
            return Err(format!("Cannot discard through {parent:?}"));
        }
    }
    Ok(())
}

fn check_file(path: &Path, untracked: bool) -> Result<Option<fs::Metadata>> {
    check_path(path)?;
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if !untracked && e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{path:?}: {e}")),
    };
    if !meta.is_file() && !meta.is_symlink() {
        return Err(format!(
            "Refusing to replace directory or special file {path:?}"
        ));
    }
    Ok(Some(meta))
}

fn backup(path: &Path, recovery: &Path, untracked: bool) -> Result<()> {
    let Some(meta) = check_file(path, untracked)? else {
        return Ok(());
    };
    let dest = recovery.join(path);
    fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
    if untracked {
        fs::rename(path, &dest)
    } else if meta.is_symlink() {
        fs::read_link(path).and_then(|target| symlink(target, &dest))
    } else {
        fs::copy(path, &dest).map(|_| ())
    }
    .map_err(|e| format!("{path:?}: {e}"))
}

// Resolve folders into exact paths before confirmation. Never include ignored files.
pub fn discard_plan(items: &[Item]) -> Result<Vec<Item>> {
    let roots: HashMap<_, _> = items.iter().map(|i| (i.path.as_path(), i)).collect();
    let mut files = BTreeMap::new();
    let mut collect = |raw: &[u8], code: &[u8]| -> Result<()> {
        let path = Path::new(OsStr::from_bytes(raw));
        let Some(root) = path.ancestors().find_map(|p| roots.get(p)) else {
            return Ok(());
        };
        if (root.dir && path == root.path)
            || (!root.dir && (root.path != path || (root.code == b'?') != (code == b"?")))
        {
            return Err("Selection changed. Refresh and check the path again.".into());
        }
        if !matches!(code, b"M" | b"D" | b"T" | b"?") {
            return Err(format!(
                "Cannot discard conflicted or unsupported change {path:?}"
            ));
        }
        check_file(path, code == b"?")?;
        files.insert(path.to_owned(), code[0]);
        Ok(())
    };
    // Large sets are cheaper to filter in memory than to pass as thousands of pathspecs.
    let mut diff = command();
    let mut others = command();
    diff.args([
        "diff",
        "--no-renames",
        "--no-ext-diff",
        "--name-status",
        "-z",
        "--",
    ]);
    others.args(["ls-files", "--others", "--exclude-standard", "-z", "--"]);
    if items.len() <= 128 {
        for item in items {
            diff.arg(&item.path);
            others.arg(&item.path);
        }
    }
    let data = run(&mut diff)?;
    let mut fields = data.split(|&b| b == 0);
    while let Some(code) = fields.next().filter(|s| !s.is_empty()) {
        let raw = fields
            .next()
            .filter(|s| !s.is_empty())
            .ok_or("Invalid Git record")?;
        collect(raw, code)?;
    }
    for raw in run(&mut others)?
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
    {
        collect(raw, b"?")?;
    }
    if files.is_empty() {
        return Err("No unstaged changes to discard".into());
    }
    Ok(files
        .into_iter()
        .map(|(path, code)| Item {
            path,
            code,
            dir: false,
            count: 1,
        })
        .collect())
}

pub fn discard(items: &[Item], plan: &[Item]) -> Result<Batch> {
    if discard_plan(items)? != plan {
        return Err("Changes differ from the confirmation. Review and retry.".into());
    }
    let mut dir = run(command().args(["rev-parse", "--git-dir"]))?;
    if dir.last() == Some(&b'\n') {
        dir.pop();
    }
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let recovery = PathBuf::from(OsStr::from_bytes(&dir)).join(format!("swiftree-discard-{id}"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&recovery)
        .map_err(|e| e.to_string())?;

    let mut batch = Batch::new(format!("Discarded {} · Backup: {recovery:?}", plan.len()));
    let mut tracked = Vec::new();
    for item in plan.iter().filter(|i| i.code != b'?') {
        match backup(&item.path, &recovery, false) {
            Ok(()) => tracked.push(item.clone()),
            Err(e) => batch.fail(item, e),
        }
    }
    for paths in tracked.chunks(64) {
        batch.apply(paths, &["restore", "--worktree", "--no-recurse-submodules"]);
    }
    for item in plan.iter().filter(|i| i.code == b'?') {
        if let Err(e) = backup(&item.path, &recovery, true) {
            batch.fail(item, e);
        }
    }
    if !batch.failed.is_empty() {
        batch.status = format!("Check {recovery:?}. {}", batch.status);
    }
    Ok(batch)
}

#[cfg(test)]
pub(super) fn check_workflow(path: &Path) {
    use super::{change, scan};
    let discard = |item: &Item| -> Result<()> {
        let items = std::slice::from_ref(item);
        let batch = discard(items, &discard_plan(items)?)?;
        assert!(batch.failed.is_empty(), "{}", batch.status);
        Ok(())
    };
    let sdk = Path::new("SDK");
    let root = Path::new("");
    let backups = || {
        fs::read_dir(".git")
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("swiftree-discard-")
            })
            .map(|e| e.path())
            .collect::<Vec<_>>()
    };

    change(path, false).unwrap();
    let index = run(command().args(["write-tree"])).unwrap();
    fs::write(path, "worktree").unwrap();
    fs::write("SDK/file 1.c", "other").unwrap();
    let item = scan(sdk, false)
        .unwrap()
        .into_iter()
        .find(|i| i.path == path)
        .unwrap();
    discard(&item).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "int b;\n");
    assert_eq!(fs::read_to_string("SDK/file 1.c").unwrap(), "other");
    assert_eq!(
        fs::read_to_string(backups()[0].join(path)).unwrap(),
        "worktree"
    );

    fs::remove_file(path).unwrap();
    fs::write(".git/info/exclude", "*.ignored\n").unwrap();
    fs::write("SDK/keep.ignored", "ignored").unwrap();
    fs::write("outside", "untouched").unwrap();
    symlink("../outside", "SDK/link").unwrap();
    let folder = scan(root, false)
        .unwrap()
        .into_iter()
        .find(|i| i.path == sdk)
        .unwrap();
    discard(&folder).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "int b;\n");
    assert_eq!(run(command().args(["write-tree"])).unwrap(), index);
    assert_eq!(fs::read_to_string("outside").unwrap(), "untouched");
    assert_eq!(fs::read_to_string("SDK/keep.ignored").unwrap(), "ignored");
    assert!(!Path::new("SDK/file 1.c").exists());
    assert!(!Path::new("SDK/link").is_symlink());
    let saved = backups()
        .into_iter()
        .find(|p| p.join("SDK/link").is_symlink())
        .unwrap();
    assert_eq!(
        fs::read_to_string(saved.join("SDK/file 1.c")).unwrap(),
        "other"
    );
    assert_eq!(
        fs::read_link(saved.join("SDK/link")).unwrap(),
        Path::new("../outside")
    );

    let stale = scan(root, false)
        .unwrap()
        .into_iter()
        .find(|i| i.path == Path::new("outside"))
        .unwrap();
    change(&stale.path, false).unwrap();
    fs::write(&stale.path, "new changes").unwrap();
    assert!(discard(&stale).is_err());
    assert_eq!(fs::read_to_string(&stale.path).unwrap(), "new changes");
}
