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
    path::{Component, Path},
    time::{SystemTime, UNIX_EPOCH},
};

// Never traverse a symlink or nested worktree when copying a path reported by Git.
fn check_path(repo: &Path, path: &Path) -> Result<()> {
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
        if repo.join(parent).is_symlink() || repo.join(parent).join(".git").exists() {
            return Err(format!("Cannot discard through {parent:?}"));
        }
    }
    Ok(())
}

fn check_file(repo: &Path, path: &Path, untracked: bool) -> Result<Option<fs::Metadata>> {
    check_path(repo, path)?;
    let meta = match fs::symlink_metadata(repo.join(path)) {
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

fn backup(repo: &Path, path: &Path, recovery: &Path, untracked: bool) -> Result<()> {
    let Some(meta) = check_file(repo, path, untracked)? else {
        return Ok(());
    };
    let dest = recovery.join(path);
    fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
    if untracked {
        fs::rename(repo.join(path), &dest)
    } else if meta.is_symlink() {
        fs::read_link(repo.join(path)).and_then(|target| symlink(target, &dest))
    } else {
        fs::copy(repo.join(path), &dest).map(|_| ())
    }
    .map_err(|e| format!("{path:?}: {e}"))
}

// Resolve folders into exact paths before confirmation. Never include ignored files.
pub fn discard_plan(repo: &Path, items: &[Item]) -> Result<Vec<Item>> {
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
        check_file(repo, path, code == b"?")?;
        files.insert(path.to_owned(), code[0]);
        Ok(())
    };
    // Large sets are cheaper to filter in memory than to pass as thousands of pathspecs.
    let mut diff = command(repo);
    let mut others = command(repo);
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

pub fn discard(repo: &Path, items: &[Item], plan: &[Item]) -> Result<Batch> {
    if discard_plan(repo, items)? != plan {
        return Err("Changes differ from the confirmation. Review and retry.".into());
    }
    let mut dir = run(command(repo).args(["rev-parse", "--git-dir"]))?;
    if dir.last() == Some(&b'\n') {
        dir.pop();
    }
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let recovery = repo
        .join(OsStr::from_bytes(&dir))
        .join(format!("swiftree-discard-{id}"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&recovery)
        .map_err(|e| e.to_string())?;

    let mut batch = Batch::new(format!("Discarded {} · Backup: {recovery:?}", plan.len()));
    let mut tracked = Vec::new();
    for item in plan.iter().filter(|i| i.code != b'?') {
        match backup(repo, &item.path, &recovery, false) {
            Ok(()) => tracked.push(item.clone()),
            Err(e) => batch.fail(item, e),
        }
    }
    for paths in tracked.chunks(64) {
        batch.apply(
            repo,
            paths,
            &["restore", "--worktree", "--no-recurse-submodules"],
        );
    }
    for item in plan.iter().filter(|i| i.code == b'?') {
        if let Err(e) = backup(repo, &item.path, &recovery, true) {
            batch.fail(item, e);
        }
    }
    if !batch.failed.is_empty() {
        batch.status = format!("Check {recovery:?}. {}", batch.status);
    }
    Ok(batch)
}

#[cfg(test)]
pub(super) fn check_workflow(repo: &Path, path: &Path) {
    use super::{change, scan};
    let discard = |repo: &Path, item: &Item| -> Result<()> {
        let items = std::slice::from_ref(item);
        let batch = discard(repo, items, &discard_plan(repo, items)?)?;
        assert!(batch.failed.is_empty(), "{}", batch.status);
        Ok(())
    };
    let sdk = Path::new("SDK");
    let root = Path::new("");
    let backups = || {
        fs::read_dir(repo.join(".git"))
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

    change(repo, path, false).unwrap();
    let index = run(command(repo).args(["write-tree"])).unwrap();
    fs::write(repo.join(path), "worktree").unwrap();
    fs::write(repo.join("SDK/file 1.c"), "other").unwrap();
    let item = scan(repo, sdk, false)
        .unwrap()
        .into_iter()
        .find(|i| i.path == path)
        .unwrap();
    discard(repo, &item).unwrap();
    assert_eq!(fs::read_to_string(repo.join(path)).unwrap(), "int b;\n");
    assert_eq!(
        fs::read_to_string(repo.join("SDK/file 1.c")).unwrap(),
        "other"
    );
    assert_eq!(
        fs::read_to_string(backups()[0].join(path)).unwrap(),
        "worktree"
    );

    fs::remove_file(repo.join(path)).unwrap();
    fs::write(repo.join(".git/info/exclude"), "*.ignored\n").unwrap();
    fs::write(repo.join("SDK/keep.ignored"), "ignored").unwrap();
    fs::write(repo.join("outside"), "untouched").unwrap();
    symlink("../outside", repo.join("SDK/link")).unwrap();
    let folder = scan(repo, root, false)
        .unwrap()
        .into_iter()
        .find(|i| i.path == sdk)
        .unwrap();
    discard(repo, &folder).unwrap();
    assert_eq!(fs::read_to_string(repo.join(path)).unwrap(), "int b;\n");
    assert_eq!(run(command(repo).args(["write-tree"])).unwrap(), index);
    assert_eq!(
        fs::read_to_string(repo.join("outside")).unwrap(),
        "untouched"
    );
    assert_eq!(
        fs::read_to_string(repo.join("SDK/keep.ignored")).unwrap(),
        "ignored"
    );
    assert!(!repo.join("SDK/file 1.c").exists());
    assert!(!repo.join("SDK/link").is_symlink());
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

    let stale = scan(repo, root, false)
        .unwrap()
        .into_iter()
        .find(|i| i.path == Path::new("outside"))
        .unwrap();
    change(repo, &stale.path, false).unwrap();
    fs::write(repo.join(&stale.path), "new changes").unwrap();
    assert!(discard(repo, &stale).is_err());
    assert_eq!(
        fs::read_to_string(repo.join(&stale.path)).unwrap(),
        "new changes"
    );
}
