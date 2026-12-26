use std::{
    env, fs,
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

const LIMIT: usize = 20;

fn location() -> io::Result<PathBuf> {
    let state = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/state"))
        })
        .ok_or_else(|| io::Error::other("No local state directory"))?;
    Ok(state.join("swiftree/recent"))
}

fn read(file: &Path) -> io::Result<Vec<PathBuf>> {
    let bytes = match fs::read(file) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    // Git worktree names can contain newlines and non-UTF-8 bytes.
    Ok(bytes
        .split(|&b| b == 0)
        .map(|part| PathBuf::from(std::ffi::OsStr::from_bytes(part)))
        .filter(|p| p.is_absolute())
        .take(LIMIT)
        .collect())
}

pub fn list() -> io::Result<Vec<PathBuf>> {
    read(&location()?)
}

pub fn remember(paths: &[PathBuf]) -> io::Result<()> {
    update(&location()?, paths, None)
}

pub fn forget(path: &Path) -> io::Result<()> {
    update(&location()?, &[], Some(path))
}

fn update(file: &Path, opened: &[PathBuf], remove: Option<&Path>) -> io::Result<()> {
    let directory = file.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    // Merge the latest list under a lock so two running TUIs can share it.
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(file.with_extension("lock"))?;
    lock.lock()?;
    let old = read(file)?;
    let mut paths = Vec::new();
    for root in opened.iter().chain(&old) {
        if Some(root.as_path()) != remove && !paths.contains(&root) {
            paths.push(root);
            if paths.len() == LIMIT {
                break;
            }
        }
    }
    if paths.iter().copied().eq(old.iter()) {
        return Ok(());
    }

    let temp = file.with_extension(format!("tmp-{}", std::process::id()));
    let mut out = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| {
        for path in paths {
            out.write_all(path.as_os_str().as_bytes())?;
            out.write_all(&[0])?;
        }
        fs::rename(&temp, file)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[test]
fn recent_paths_round_trip_in_order_and_can_be_forgotten() {
    use std::os::unix::fs::PermissionsExt;
    let dir = env::temp_dir().join(format!("swiftree-recent-{}", std::process::id()));
    let file = dir.join("recent");
    let paths: Vec<_> = (0..25).map(|i| dir.join(format!("repo {i}"))).collect();
    update(&file, &paths, None).unwrap();
    assert_eq!(read(&file).unwrap(), paths[..LIMIT]);
    let odd = dir.join(std::ffi::OsStr::from_bytes(b"line\n\xff"));
    update(
        &file,
        &[paths[3].clone(), odd.clone(), paths[3].clone()],
        None,
    )
    .unwrap();
    let saved = read(&file).unwrap();
    assert_eq!(saved.len(), LIMIT);
    assert_eq!(
        &saved[..3],
        &[paths[3].clone(), odd.clone(), paths[0].clone()]
    );
    assert_eq!(saved.iter().filter(|p| **p == paths[3]).count(), 1);
    update(&file, &[], Some(&odd)).unwrap();
    assert!(!read(&file).unwrap().contains(&odd));
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o077, 0);
    fs::remove_dir_all(dir).unwrap();
}
