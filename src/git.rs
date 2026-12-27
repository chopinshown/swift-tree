pub mod browse;
mod discard;
pub mod history;
pub use discard::{discard, discard_plan};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
pub type Result<T> = std::result::Result<T, String>;
fn base_command(repo: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(repo);
    // Do not inherit a shell or hook's repository and index overrides.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        c.env_remove(key);
    }
    #[cfg(test)]
    c.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    c.arg("--no-pager")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    c
}
fn command(repo: &Path) -> Command {
    let mut c = base_command(repo);
    c.arg("--literal-pathspecs");
    c
}
fn run(c: &mut Command) -> Result<Vec<u8>> {
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}
pub fn root(repo: &Path) -> Result<PathBuf> {
    let mut b = run(command(repo).args(["rev-parse", "--show-toplevel"]))?;
    if b.last() == Some(&10) {
        b.pop();
    }
    Path::new(OsStr::from_bytes(&b))
        .canonicalize()
        .map_err(|e| e.to_string())
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    pub dir: bool,
    pub code: u8,
    pub count: usize,
}
pub fn label(p: &Path) -> String {
    p.file_name()
        .unwrap_or(p.as_os_str())
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect()
}
fn insert(map: &mut BTreeMap<PathBuf, Item>, base: &Path, raw: &[u8], code: u8) {
    let end = raw.iter().position(|&c| c == b'/').unwrap_or(raw.len());
    let path = base.join(OsStr::from_bytes(&raw[..end]));
    let dir = end < raw.len();
    let item = map.entry(path.clone()).or_insert(Item {
        path,
        dir,
        code,
        count: 0,
    });
    item.dir |= dir;
    if item.code != code {
        item.code = b'*';
    }
    if end + 1 != raw.len() {
        item.count += 1;
    }
}
// Scope each listing to the current directory.
pub fn scan(repo: &Path, base: &Path, staged: bool) -> Result<Vec<Item>> {
    let cwd = if base.as_os_str().is_empty() {
        Path::new(".")
    } else {
        base
    };
    if repo.join(cwd).join(".git").exists() && cwd != Path::new(".") {
        return Err("Nested repository: open separately".into());
    }
    let mut map = BTreeMap::new();
    let mut diff = command(repo);
    diff.args([
        "--no-optional-locks",
        "diff",
        "--name-status",
        "--no-renames",
        "--no-ext-diff",
        "-z",
    ]);
    if staged {
        diff.arg("--cached");
    }
    let data = run(diff.arg("--").arg(cwd))?;
    let mut fields = data.split(|&x| x == 0);
    while let Some(code) = fields.next() {
        if code.is_empty() {
            break;
        }
        let raw = fields.next().ok_or("invalid diff record")?;
        let local = Path::new(OsStr::from_bytes(raw))
            .strip_prefix(base)
            .map_err(|e| e.to_string())?;
        insert(&mut map, base, local.as_os_str().as_bytes(), code[0]);
    }
    if !staged && repo.join(cwd).is_dir() {
        let data = run(command(repo).arg("-C").arg(cwd).args([
            "ls-files",
            "-zo",
            "--exclude-standard",
            "--directory",
            "--no-empty-directory",
            "--",
            ".",
        ]))?;
        let data = if data == b"./\0" {
            run(command(repo).arg("-C").arg(cwd).args([
                "ls-files",
                "-zo",
                "--exclude-standard",
                "--",
                ".",
            ]))?
        } else {
            data
        };
        for raw in data.split(|&x| x == 0).filter(|r| !r.is_empty()) {
            insert(&mut map, base, raw, b'?');
        }
    }
    Ok(map.into_values().collect())
}
pub struct Batch {
    pub failed: Vec<Item>,
    pub status: String,
}

impl Batch {
    fn new(status: String) -> Self {
        Self {
            failed: Vec::new(),
            status,
        }
    }
    fn fail(&mut self, item: &Item, error: String) {
        if self.failed.is_empty() {
            self.status = error;
        }
        self.failed.push(item.clone());
    }

    // Keep normal writes batched. Split rejected groups to isolate the failing paths.
    fn apply(&mut self, repo: &Path, items: &[Item], args: &[&str]) {
        if items.is_empty() {
            return;
        }
        let result = run(command(repo)
            .args(args)
            .arg("--")
            .args(items.iter().map(|i| &i.path)));
        if let Err(e) = result {
            if items.len() == 1 {
                self.fail(&items[0], e);
            } else {
                let (left, right) = items.split_at(items.len() / 2);
                self.apply(repo, left, args);
                self.apply(repo, right, args);
            }
        }
    }
}

pub fn change_many(repo: &Path, items: &[Item], staged: bool) -> Batch {
    let args: &[&str] = if !staged {
        &["add"]
    } else if run(command(repo).args(["rev-parse", "--verify", "HEAD"])).is_ok() {
        &["restore", "--staged"]
    } else {
        &["rm", "--cached", "-r", "--quiet"]
    };
    let mut result = Batch::new(format!("Index updated · {} paths", items.len()));
    for group in items.chunks(128) {
        result.apply(repo, group, args);
    }
    result
}

#[cfg(test)]
fn change(repo: &Path, path: &Path, staged: bool) -> Result<()> {
    let item = Item {
        path: path.to_owned(),
        dir: repo.join(path).is_dir(),
        code: b'?',
        count: 1,
    };
    let batch = change_many(repo, &[item], staged);
    if batch.failed.is_empty() {
        Ok(())
    } else {
        Err(batch.status)
    }
}

pub fn commit(repo: &Path, message: &str) -> Result<String> {
    let data = run(command(repo).args(["commit", "-m", message]))?;
    Ok(String::from_utf8_lossy(&data)
        .lines()
        .next()
        .unwrap_or("Committed")
        .into())
}
pub fn preview(repo: &Path, item: &Item, staged: bool) -> Result<Vec<String>> {
    let mut buf = Vec::new();
    if item.code == b'?' {
        let meta = std::fs::symlink_metadata(repo.join(&item.path)).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Ok(vec!["Non-regular file".into()]);
        }
        std::fs::File::open(repo.join(&item.path))
            .and_then(|f| f.take(LIMIT).read_to_end(&mut buf))
            .map_err(|e| e.to_string())?;
    } else {
        let mut c = command(repo);
        c.args([
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
        ]);
        if staged {
            c.arg("--cached");
        }
        return diff_output(c.arg("--").arg(&item.path));
    }
    Ok(preview_lines(buf))
}

const LIMIT: u64 = 128 * 1024;

fn diff_output(c: &mut Command) -> Result<Vec<String>> {
    let mut buf = Vec::new();
    let mut child = c
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let r = child
        .stdout
        .take()
        .unwrap()
        .take(LIMIT)
        .read_to_end(&mut buf);
    if buf.len() >= LIMIT as usize || r.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    r.map_err(|e| e.to_string())?;
    if !status.success() && buf.len() < LIMIT as usize {
        return Err("Diff failed".into());
    }
    Ok(preview_lines(buf))
}

fn preview_lines(buf: Vec<u8>) -> Vec<String> {
    if buf.contains(&0) {
        return vec!["Binary file".into()];
    }
    let mut lines: Vec<String> = String::from_utf8_lossy(&buf)
        .lines()
        .map(|s| {
            s.chars()
                .take(600)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect()
        })
        .collect();
    if buf.len() == LIMIT as usize {
        lines.push("[preview truncated]".into());
    }
    lines
}
#[test]
fn aggregate() {
    let mut m = BTreeMap::new();
    for n in 0..100000 {
        insert(&mut m, Path::new(""), format!("sdk/{n}").as_bytes(), b'A');
    }
    assert_eq!(m.len(), 1);
    assert_eq!(m.values().next().unwrap().count, 100000);
}

#[cfg(test)]
pub fn init_test_repo(repo: &Path) {
    run(command(repo).args(["init", "-q"])).unwrap();
}

#[test]
fn workflow_in_temporary_repo() {
    let base = std::env::temp_dir().join(format!("swiftree-test-{}", std::process::id()));
    std::fs::create_dir(&base).unwrap();
    let repo = base.as_path();
    init_test_repo(repo);
    run(command(repo).args(["config", "user.name", "test"])).unwrap();
    run(command(repo).args(["config", "user.email", "test@example.com"])).unwrap();
    std::fs::create_dir(repo.join("SDK")).unwrap();
    let path = Path::new("SDK/file [1].c");
    std::fs::write(repo.join(path), "int a;\n").unwrap();
    assert!(scan(repo, Path::new(""), false).unwrap()[0].dir);
    let row = scan(repo, Path::new("SDK"), false).unwrap().remove(0);
    assert_eq!(row.path, path);
    assert_eq!(preview(repo, &row, false).unwrap()[0], "int a;");
    change(repo, path, false).unwrap();
    assert_eq!(scan(repo, Path::new("SDK"), true).unwrap()[0].code, b'A');
    change(repo, path, true).unwrap();
    assert!(repo.join(path).exists());
    change(repo, Path::new("SDK"), false).unwrap();
    commit(repo, "base").unwrap();
    browse::check_workflow(repo);
    std::fs::write(repo.join(path), "int b;\n").unwrap();
    let item = scan(repo, Path::new("SDK"), false).unwrap().remove(0);
    assert!(preview(repo, &item, false)
        .unwrap()
        .iter()
        .any(|s| s == "+int b;"));
    change(repo, path, false).unwrap();
    change(repo, path, true).unwrap();
    assert!(scan(repo, Path::new(""), true).unwrap().is_empty());
    discard::check_workflow(repo, path);
    check_batch_workflow(repo);
    browse::check_conflicts(repo);
    std::fs::remove_dir_all(base).unwrap();
}

pub fn changed_paths(repo: &Path, staged: bool) -> Result<Vec<PathBuf>> {
    let mut diff = command(repo);
    diff.args(["diff", "--name-only", "--no-renames", "--no-ext-diff", "-z"]);
    if staged {
        diff.arg("--cached");
    }
    let mut data = run(&mut diff)?;
    if !staged {
        data.extend(run(command(repo).args([
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
        ]))?);
    }
    Ok(data
        .split(|&b| b == 0)
        .filter(|raw| !raw.is_empty() && !raw.ends_with(b"/"))
        .map(|raw| PathBuf::from(OsStr::from_bytes(raw)))
        .collect())
}

#[cfg(test)]
fn check_batch_workflow(repo: &Path) {
    let paths = ["batch/one", "batch/two", "batch/three"];
    std::fs::create_dir(repo.join("batch")).unwrap();
    for path in paths {
        std::fs::write(repo.join(path), "new").unwrap();
    }
    let items = scan(repo, Path::new("batch"), false).unwrap();
    std::fs::remove_file(repo.join(&items[1].path)).unwrap();
    let result = change_many(repo, &items, false);
    assert_eq!(result.failed, items[1..2]);
    let staged = scan(repo, Path::new("batch"), true).unwrap();
    assert_eq!(staged.len(), 2);
    assert!(change_many(repo, &staged, true).failed.is_empty());

    let folder = scan(repo, Path::new(""), false)
        .unwrap()
        .into_iter()
        .find(|i| i.path == Path::new("batch"))
        .unwrap();
    let selected = [folder, items[0].clone()];
    let plan = discard_plan(repo, &selected).unwrap();
    assert_eq!(plan.len(), 2);
    std::fs::write(repo.join(&items[1].path), "changed after confirmation").unwrap();
    assert!(discard(repo, &selected, &plan).is_err());
    assert!(items.iter().all(|i| repo.join(&i.path).exists()));
    let plan = discard_plan(repo, &selected).unwrap();
    assert_eq!(plan.len(), 3);
    assert!(discard(repo, &selected, &plan).unwrap().failed.is_empty());
    assert!(items.iter().all(|i| !repo.join(&i.path).exists()));
}
