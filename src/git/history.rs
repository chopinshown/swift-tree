use super::{command, diff_output, run, Result};
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug)]
pub struct Change {
    pub status: char,
    pub path: PathBuf,
    pub previous: Option<PathBuf>,
    pub counts: Option<(usize, usize)>,
}

fn show(repo: &Path) -> Command {
    let mut cmd = command(repo);
    cmd.args([
        "show",
        "--format=",
        "--no-notes",
        "--no-show-signature",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--root",
        "--first-parent",
        "-m",
        "--find-renames",
    ]);
    cmd
}

pub fn changes(repo: &Path, oid: &str) -> Result<Vec<Change>> {
    let output = run(show(repo).args(["--raw", "--numstat", "-z", oid, "--"]))?;
    parse(&output)
}

pub fn folder_patch(repo: &Path, oid: &str, folder: &Path) -> Result<Vec<String>> {
    diff_output(
        show(repo)
            .args(["--stat", "--patch", oid, "--"])
            .arg(folder),
    )
}

pub fn patch(repo: &Path, oid: &str, change: &Change) -> Result<Vec<String>> {
    let mut cmd = show(repo);
    cmd.args(["--patch", oid, "--"]);
    if let Some(previous) = &change.previous {
        cmd.arg(previous);
    }
    diff_output(cmd.arg(&change.path))
}

// Git emits all raw records first, then the matching numstat records. Both
// sections are NUL-delimited, including both paths of a rename.
fn parse(output: &[u8]) -> Result<Vec<Change>> {
    let mut fields = output.split(|b| *b == 0).peekable();
    let mut files = Vec::new();
    while fields.peek().is_some_and(|field| field.starts_with(b":")) {
        let raw = fields.next().unwrap();
        let status = *raw
            .rsplit(|b| *b == b' ')
            .next()
            .and_then(|s| s.first())
            .ok_or("Missing change status")? as char;
        let mut next_path = || {
            fields
                .next()
                .filter(|p| !p.is_empty())
                .map(|p| PathBuf::from(OsStr::from_bytes(p)))
                .ok_or("Missing changed path")
        };
        let previous = if matches!(status, 'R' | 'C') {
            Some(next_path()?)
        } else {
            None
        };
        files.push(Change {
            status,
            previous,
            path: next_path()?,
            counts: None,
        });
    }
    for file in &mut files {
        let record = fields.next().ok_or("Missing file statistics")?;
        let mut parts = record.splitn(3, |b| *b == b'\t');
        let added = parts.next().unwrap();
        let deleted = parts.next().ok_or("Missing deletion count")?;
        let name = parts.next().ok_or("Missing statistics path")?;
        let path = if name.is_empty() {
            let old = fields.next().ok_or("Missing rename source")?;
            if file.previous.as_deref() != Some(Path::new(OsStr::from_bytes(old))) {
                return Err("Rename source mismatch".into());
            }
            fields.next().ok_or("Missing rename destination")?
        } else {
            name
        };
        if file.path.as_os_str().as_bytes() != path {
            return Err("File statistics mismatch".into());
        }
        if added != b"-" {
            let number = |s: &[u8]| {
                std::str::from_utf8(s)
                    .ok()
                    .and_then(|n| n.parse().ok())
                    .ok_or("Invalid line count")
            };
            file.counts = Some((number(added)?, number(deleted)?));
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_rename_and_binary_with_literal_paths() {
        let files = parse(b":100644 100644 a b R090\0old\0new\tname\0:000000 100644 0 a A\0img\xff\0\x32\t1\t\0old\0new\tname\0-\t-\timg\xff\0").unwrap();
        assert_eq!(files[0].status, 'R');
        assert_eq!(files[0].previous.as_deref(), Some(Path::new("old")));
        assert_eq!(files[0].path, Path::new("new\tname"));
        assert_eq!(files[0].counts, Some((2, 1)));
        assert_eq!(files[1].counts, None);
        assert_eq!(files[1].path.as_os_str().as_bytes(), b"img\xff");
        assert!(parse(b"").unwrap().is_empty());
    }
    #[test]
    fn history_uses_commit_objects_and_literal_paths() {
        let repo = std::env::temp_dir().join(format!("swiftree-history-{}", std::process::id()));
        std::fs::create_dir(&repo).unwrap();
        crate::git::init_test_repo(&repo);
        let git = |args: &[&str]| {
            run(command(&repo)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
                .args(args))
            .unwrap()
        };
        let literal = repo.join("a [1].txt");
        std::fs::write(&literal, "first line\n").unwrap();
        std::fs::write(repo.join("a 1.txt"), "unrelated\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "root"]);
        let root = changes(&repo, "HEAD").unwrap();
        assert_eq!(root.len(), 2);
        assert_eq!(root[1].status, 'A');
        assert_eq!(root[1].counts, Some((1, 0)));
        let diff = patch(&repo, "HEAD", &root[1]).unwrap().join("\n");
        assert!(diff.contains("+first line") && !diff.contains("unrelated"));

        git(&["mv", "a 1.txt", "renamed.txt"]);
        std::fs::remove_file(&literal).unwrap();
        git(&["commit", "-qam", "move and delete"]);
        std::fs::write(&literal, "uncommitted\n").unwrap();
        let files = changes(&repo, "HEAD").unwrap();
        let deleted = files.iter().find(|f| f.status == 'D').unwrap();
        assert_eq!(deleted.counts, Some((0, 1)));
        let diff = patch(&repo, "HEAD", deleted).unwrap().join("\n");
        assert!(diff.contains("-first line") && !diff.contains("uncommitted"));
        let renamed = files.iter().find(|f| f.status == 'R').unwrap();
        assert!(patch(&repo, "HEAD", renamed)
            .unwrap()
            .join("\n")
            .contains("rename from a 1.txt"));
        git(&["commit", "--allow-empty", "-qm", "empty"]);
        assert!(changes(&repo, "HEAD").unwrap().is_empty());
        std::fs::remove_dir_all(repo).unwrap();
    }
}
