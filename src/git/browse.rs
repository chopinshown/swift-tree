// Stash passes internal pathspecs to Git. Do not force literal pathspecs here.
use super::{base_command as command, diff_output, run, Result};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitInfo {
    pub author: String,
    pub committed: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub oid: String,
    pub summary: String,
    pub commit: Option<CommitInfo>,
    pub current: bool,
    pub remote: Option<std::sync::Arc<super::remote::Remote>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Branches,
    Remotes,
    History {
        tip: String,
        label: String,
        limit: usize,
    },
    Stashes,
}

pub enum Operation {
    Remote(super::remote::Operation),
    Switch(Entry),
    Create(String),
    Rename(Entry, String),
    Delete(Entry),
    Save { message: String, untracked: bool },
    Apply(Entry),
    Pop(Entry),
    Drop(Entry),
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn resolve(repo: &Path, reference: &str) -> Result<String> {
    run(command(repo).args(["rev-parse", "--verify", reference])).map(|b| text(b.trim_ascii_end()))
}

pub fn head(repo: &Path) -> String {
    match run(command(repo).args(["branch", "--show-current"])) {
        Ok(name) if !name.is_empty() => text(name.trim_ascii_end()),
        _ => run(command(repo).args(["rev-parse", "--short", "HEAD"]))
            .map(|id| format!("detached {}", text(id.trim_ascii_end())))
            .unwrap_or_else(|_| "HEAD".into()),
    }
}

pub fn list(repo: &Path, source: &Source) -> Result<Vec<Entry>> {
    let mut cmd = command(repo);
    match source {
        Source::Remotes => return super::remote::list(repo),
        Source::Branches => {
            cmd.args(["for-each-ref", "--sort=refname", "--format=%(objectname)%00%(refname:strip=2)%00%(HEAD)%00%(objectname:short) %(subject)", "refs/heads/"]);
        }
        Source::History { tip, limit, .. } => {
            if tip == "HEAD" && resolve(repo, "HEAD").is_err() {
                return Ok(Vec::new());
            }
            cmd.args([
                "log",
                "--no-show-signature",
                "--no-notes",
                "--format=%H%x00%h%x00 %x00%s%x00%an%x00%cd",
                "--date=format-local:%Y-%m-%d %H:%M",
                "-n",
            ])
            .arg(limit.to_string())
            .arg(tip)
            .arg("--");
        }
        Source::Stashes => {
            cmd.args([
                "stash",
                "list",
                "--no-show-signature",
                "--format=%H%x00%gd%x00 %x00%gs",
            ]);
        }
    }
    let data = run(&mut cmd)?;
    data.split(|&b| b == b'\n')
        .filter(|r| !r.is_empty())
        .map(|row| {
            let mut parts = row.splitn(6, |&b| b == 0);
            let oid = text(parts.next().unwrap());
            let name = std::str::from_utf8(parts.next().ok_or("Missing ref")?)
                .map_err(|_| "Non-UTF-8 ref name")?
                .to_owned();
            let current = parts.next() == Some(b"*");
            let summary = text(parts.next().ok_or("Missing summary")?);
            let commit = if matches!(source, Source::History { .. }) {
                Some(CommitInfo {
                    author: text(parts.next().ok_or("Missing author")?),
                    committed: text(parts.next().ok_or("Missing commit time")?),
                })
            } else {
                None
            };
            Ok(Entry {
                commit,
                remote: None,
                name,
                oid,
                summary,
                current,
            })
        })
        .collect()
}

pub fn preview(repo: &Path, entry: &Entry, stash: bool) -> Result<Vec<String>> {
    let flags = [
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        if entry.commit.is_some() {
            "--shortstat"
        } else {
            "--stat"
        },
        "--patch",
    ];
    if stash {
        // A stash's third parent holds untracked files saved with -u.
        let mut lines = diff_output(
            command(repo)
                .arg("diff")
                .args(flags)
                .arg(format!("{}^1", entry.oid))
                .arg(&entry.oid)
                .arg("--"),
        )?;
        if let Ok(third) = resolve(repo, &format!("{}^3", entry.oid)) {
            lines.push("Untracked files".into());
            lines.extend(diff_output(
                command(repo)
                    .args(["show", "--format=", "--root"])
                    .args(flags)
                    .arg(third)
                    .arg("--"),
            )?);
        }
        return Ok(lines);
    }
    let mut show = command(repo);
    show.args(["show", "--first-parent", "-m", "--no-show-signature"]);
    if entry.commit.is_some() {
        show.args([
            "--format=Author:    %an <%ae>%nCommitted: %cd%nCommit:    %H%n%w(0,4,4)%B",
            "--date=format-local:%Y-%m-%d %H:%M:%S %z",
        ]);
    } else {
        show.arg("--format=medium");
    }
    diff_output(show.args(flags).arg(&entry.oid).arg("--"))
}

fn check_name(repo: &Path, name: &str) -> Result<()> {
    if name.starts_with('-') || name.is_empty() {
        return Err("Invalid branch name".into());
    }
    run(command(repo).args(["check-ref-format", &format!("refs/heads/{name}")]))
        .map_err(|_| "Invalid branch name".to_string())?;
    Ok(())
}

fn check_entry(repo: &Path, entry: &Entry, branch: bool) -> Result<()> {
    let reference = if branch {
        format!("refs/heads/{}", entry.name)
    } else {
        entry.name.clone()
    };
    if resolve(repo, &reference).as_ref() != Ok(&entry.oid) {
        return Err(format!(
            "{} changed. Reopen the list and try again.",
            entry.name
        ));
    }
    Ok(())
}

pub fn execute(repo: &Path, action: Operation) -> Result<String> {
    use Operation::*;
    let mut cmd = command(repo);
    let message = match action {
        Remote(remote) => return super::remote::execute(repo, remote),
        Switch(entry) => {
            check_entry(repo, &entry, true)?;
            cmd.args([
                "switch",
                "--no-guess",
                "--no-overwrite-ignore",
                "--",
                &entry.name,
            ]);
            format!("Switched to {}", entry.name)
        }
        Create(name) => {
            check_name(repo, &name)?;
            cmd.args(["switch", "--no-overwrite-ignore", "-c", &name]);
            format!("Created and switched to {name}")
        }
        Rename(entry, name) => {
            check_name(repo, &name)?;
            check_entry(repo, &entry, true)?;
            cmd.args(["branch", "-m", "--", &entry.name, &name]);
            format!("Renamed {} to {name}", entry.name)
        }
        Delete(entry) => {
            check_entry(repo, &entry, true)?;
            if head(repo) == entry.name {
                return Err("Cannot delete the current branch".into());
            }
            if run(command(repo).args(["merge-base", "--is-ancestor", &entry.oid, "HEAD"])).is_err()
            {
                return Err(format!("{} is not merged into HEAD", entry.name));
            }
            cmd.args(["branch", "-d", "--", &entry.name]);
            format!("Deleted {}", entry.name)
        }
        Save { message, untracked } => {
            cmd.args(["stash", "push"]);
            if untracked {
                cmd.arg("--include-untracked");
            }
            if !message.trim().is_empty() {
                cmd.arg("-m").arg(message);
            }
            return run(&mut cmd).map(|out| text(out.trim_ascii_end()));
        }
        Apply(entry) => return stash_action(repo, "apply", &entry),
        Pop(entry) => return stash_action(repo, "pop", &entry),
        Drop(entry) => return stash_action(repo, "drop", &entry),
    };
    run(&mut cmd)?;
    Ok(message)
}

fn stash_action(repo: &Path, verb: &str, entry: &Entry) -> Result<String> {
    check_entry(repo, entry, false)?;
    let output = command(repo)
        .args(["stash", verb, &entry.name])
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(format!("Stash {verb} completed for {}", entry.name));
    }
    if verb != "drop"
        && run(command(repo).args(["ls-files", "--unmerged", "-z"]))
            .is_ok_and(|paths| !paths.is_empty())
    {
        let retained = if check_entry(repo, entry, false).is_ok() {
            "Stash kept."
        } else {
            "Check stash list."
        };
        return Err(format!(
            "Stash {verb} failed · {retained} Resolve conflicts before retrying."
        ));
    }
    let details = if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    Err(format!(
        "Stash {verb} failed · {}",
        text(details.trim_ascii_end())
    ))
}

#[cfg(test)]
pub(super) fn check_workflow(repo: &Path) {
    use Operation::*;
    let start = head(repo);
    let original = list(repo, &Source::Branches).unwrap().pop().unwrap();
    assert!(execute(repo, Delete(original.clone())).is_err());
    assert!(execute(repo, Create("-bad".into())).is_err());
    execute(repo, Create("test/topic".into())).unwrap();
    assert_eq!(head(repo), "test/topic");
    execute(
        repo,
        Rename(
            list(repo, &Source::Branches)
                .unwrap()
                .into_iter()
                .find(|b| b.current)
                .unwrap(),
            "renamed".into(),
        ),
    )
    .unwrap();
    let topic = list(repo, &Source::Branches)
        .unwrap()
        .into_iter()
        .find(|b| b.current)
        .unwrap();
    assert_eq!(head(repo), "renamed");
    execute(repo, Switch(original.clone())).unwrap();
    execute(repo, Delete(topic)).unwrap();
    assert_eq!(head(repo), start);
    let history = list(
        repo,
        &Source::History {
            tip: "HEAD".into(),
            label: start,
            limit: 100,
        },
    )
    .unwrap();
    assert!(preview(repo, &history[0], false)
        .unwrap()
        .iter()
        .any(|l| l.starts_with("+int a;")));
    let path = "SDK/file [1].c";
    std::fs::write(repo.join(path), "saved!\n").unwrap();
    std::fs::write(repo.join("new.txt"), "untracked data\n").unwrap();
    execute(
        repo,
        Save {
            message: "first".into(),
            untracked: true,
        },
    )
    .unwrap();
    assert!(!repo.join("new.txt").exists());
    let first = list(repo, &Source::Stashes).unwrap().remove(0);
    let lines = preview(repo, &first, true).unwrap();
    assert!(lines.iter().any(|s| s == "+saved!"));
    assert!(lines.iter().any(|s| s == "+untracked data"));
    execute(repo, Apply(first.clone())).unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.join(path)).unwrap(),
        "saved!\n"
    );
    execute(
        repo,
        Save {
            message: "second".into(),
            untracked: true,
        },
    )
    .unwrap();
    assert!(execute(repo, Drop(first)).is_err());
    execute(repo, Drop(list(repo, &Source::Stashes).unwrap().remove(0))).unwrap();
    execute(repo, Pop(list(repo, &Source::Stashes).unwrap().remove(0))).unwrap();
    assert!(list(repo, &Source::Stashes).unwrap().is_empty());
    std::fs::remove_file(repo.join("new.txt")).unwrap();
    std::fs::write(repo.join(path), "int a;\n").unwrap();
}

#[cfg(test)]
pub(super) fn check_conflicts(repo: &Path) {
    use Operation::*;
    let file = "conflict.txt";
    std::fs::write(repo.join(file), "base\n").unwrap();
    run(command(repo).args(["add", "--", file])).unwrap();
    run(command(repo).args(["commit", "-qm", "base for conflict test"])).unwrap();
    let original = list(repo, &Source::Branches)
        .unwrap()
        .into_iter()
        .find(|e| e.current)
        .unwrap();
    execute(repo, Create("unmerged".into())).unwrap();
    std::fs::write(repo.join(file), "branch change\n").unwrap();
    run(command(repo).args(["commit", "-qam", "branch change"])).unwrap();
    let topic = list(repo, &Source::Branches)
        .unwrap()
        .into_iter()
        .find(|e| e.current)
        .unwrap();
    execute(repo, Switch(original)).unwrap();
    assert!(execute(repo, Delete(topic))
        .unwrap_err()
        .contains("not merged"));

    std::fs::write(repo.join(file), "stash change\n").unwrap();
    execute(
        repo,
        Save {
            message: "test conflict".into(),
            untracked: false,
        },
    )
    .unwrap();
    let stash = list(repo, &Source::Stashes).unwrap().remove(0);
    std::fs::write(repo.join(file), "different change\n").unwrap();
    run(command(repo).args(["commit", "-qam", "force conflict"])).unwrap();
    assert!(execute(repo, Pop(stash.clone()))
        .unwrap_err()
        .contains("Stash kept"));
    assert_eq!(list(repo, &Source::Stashes).unwrap()[0].oid, stash.oid);
}

#[test]
fn history_uses_the_author_name_and_the_committer_timestamp() {
    let repo = std::env::temp_dir().join(format!("swiftree-dates-{}", std::process::id()));
    std::fs::create_dir(&repo).unwrap();
    super::init_test_repo(&repo);
    run(command(&repo)
        .env("GIT_AUTHOR_NAME", "Original Author")
        .env("GIT_AUTHOR_EMAIL", "author@example.org")
        .env("GIT_AUTHOR_DATE", "2020-06-01T12:00:00+00:00")
        .env("GIT_COMMITTER_NAME", "Other Committer")
        .env("GIT_COMMITTER_EMAIL", "other@example.org")
        .env("GIT_COMMITTER_DATE", "2026-07-05T14:32:19+00:00")
        .args([
            "commit",
            "--allow-empty",
            "-qm",
            "A subject · with a separator",
        ]))
    .unwrap();
    let rows = list(
        &repo,
        &Source::History {
            tip: "HEAD".into(),
            label: "test".into(),
            limit: 1,
        },
    )
    .unwrap();
    let info = rows[0].commit.as_ref().unwrap();
    assert_eq!(info.author, "Original Author");
    assert_eq!(rows[0].summary, "A subject · with a separator");
    assert!(info.committed.starts_with("2026-07-"));
    assert_eq!(info.committed.len(), 16);
    let details = preview(&repo, &rows[0], false).unwrap();
    assert!(details[0].contains("Original Author <author@example.org>"));
    assert!(details[1].contains(&format!("{}:19 ", info.committed)));
    std::fs::remove_dir_all(repo).unwrap();
}
