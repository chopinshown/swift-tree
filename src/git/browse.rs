// Stash passes internal pathspecs to Git. Do not force literal pathspecs here.
use super::{base_command as command, diff_output, run, Result};

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub oid: String,
    pub summary: String,
    pub current: bool,
}

#[derive(Clone, Debug)]
pub enum Source {
    Branches,
    History {
        tip: String,
        label: String,
        limit: usize,
    },
    Stashes,
}

pub enum Operation {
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

fn resolve(reference: &str) -> Result<String> {
    run(command().args(["rev-parse", "--verify", reference])).map(|b| text(b.trim_ascii_end()))
}

pub fn head() -> String {
    match run(command().args(["branch", "--show-current"])) {
        Ok(name) if !name.is_empty() => text(name.trim_ascii_end()),
        _ => run(command().args(["rev-parse", "--short", "HEAD"]))
            .map(|id| format!("detached {}", text(id.trim_ascii_end())))
            .unwrap_or_else(|_| "HEAD".into()),
    }
}

pub fn list(source: &Source) -> Result<Vec<Entry>> {
    let mut cmd = command();
    match source {
        Source::Branches => {
            cmd.args(["for-each-ref", "--sort=refname", "--format=%(objectname)%00%(refname:strip=2)%00%(HEAD)%00%(objectname:short) %(subject)", "refs/heads/"]);
        }
        Source::History { tip, limit, .. } => {
            if tip == "HEAD" && resolve("HEAD").is_err() {
                return Ok(Vec::new());
            }
            cmd.args([
                "log",
                "--no-show-signature",
                "--no-notes",
                "--format=%H%x00%h%x00 %x00%s  ·  %an  %ad",
                "--date=short",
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
            let mut parts = row.splitn(4, |&b| b == 0);
            let oid = text(parts.next().unwrap());
            let name = std::str::from_utf8(parts.next().ok_or("Missing ref")?)
                .map_err(|_| "Non-UTF-8 ref name")?
                .to_owned();
            let current = parts.next() == Some(b"*");
            let summary = text(parts.next().ok_or("Missing summary")?);
            Ok(Entry {
                name,
                oid,
                summary,
                current,
            })
        })
        .collect()
}

pub fn preview(entry: &Entry, stash: bool) -> Result<Vec<String>> {
    let flags = [
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--stat",
        "--patch",
    ];
    if stash {
        // A stash's third parent holds untracked files saved with -u.
        let mut lines = diff_output(
            command()
                .arg("diff")
                .args(flags)
                .arg(format!("{}^1", entry.oid))
                .arg(&entry.oid)
                .arg("--"),
        )?;
        if let Ok(third) = resolve(&format!("{}^3", entry.oid)) {
            lines.push("Untracked files".into());
            lines.extend(diff_output(
                command()
                    .args(["show", "--format=", "--root"])
                    .args(flags)
                    .arg(third)
                    .arg("--"),
            )?);
        }
        return Ok(lines);
    }
    diff_output(
        command()
            .args([
                "show",
                "--first-parent",
                "-m",
                "--no-show-signature",
                "--format=medium",
            ])
            .args(flags)
            .arg(&entry.oid)
            .arg("--"),
    )
}

fn check_name(name: &str) -> Result<()> {
    if name.starts_with('-') || name.is_empty() {
        return Err("Invalid branch name".into());
    }
    run(command().args(["check-ref-format", &format!("refs/heads/{name}")]))
        .map_err(|_| "Invalid branch name".to_string())?;
    Ok(())
}

fn check_entry(entry: &Entry, branch: bool) -> Result<()> {
    let reference = if branch {
        format!("refs/heads/{}", entry.name)
    } else {
        entry.name.clone()
    };
    if resolve(&reference).as_ref() != Ok(&entry.oid) {
        return Err(format!(
            "{} changed. Reopen the list and try again.",
            entry.name
        ));
    }
    Ok(())
}

pub fn execute(action: Operation) -> Result<String> {
    use Operation::*;
    let mut cmd = command();
    let message = match action {
        Switch(entry) => {
            check_entry(&entry, true)?;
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
            check_name(&name)?;
            cmd.args(["switch", "--no-overwrite-ignore", "-c", &name]);
            format!("Created and switched to {name}")
        }
        Rename(entry, name) => {
            check_name(&name)?;
            check_entry(&entry, true)?;
            cmd.args(["branch", "-m", "--", &entry.name, &name]);
            format!("Renamed {} to {name}", entry.name)
        }
        Delete(entry) => {
            check_entry(&entry, true)?;
            if head() == entry.name {
                return Err("Cannot delete the current branch".into());
            }
            if run(command().args(["merge-base", "--is-ancestor", &entry.oid, "HEAD"])).is_err() {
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
        Apply(entry) => return stash_action("apply", &entry),
        Pop(entry) => return stash_action("pop", &entry),
        Drop(entry) => return stash_action("drop", &entry),
    };
    run(&mut cmd)?;
    Ok(message)
}

fn stash_action(verb: &str, entry: &Entry) -> Result<String> {
    check_entry(entry, false)?;
    let output = command()
        .args(["stash", verb, &entry.name])
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(format!("Stash {verb} completed for {}", entry.name));
    }
    if verb != "drop"
        && run(command().args(["ls-files", "--unmerged", "-z"]))
            .is_ok_and(|paths| !paths.is_empty())
    {
        let retained = if check_entry(entry, false).is_ok() {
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
pub(super) fn check_workflow() {
    use Operation::*;
    let start = head();
    let original = list(&Source::Branches).unwrap().pop().unwrap();
    assert!(execute(Delete(original.clone())).is_err());
    assert!(execute(Create("-bad".into())).is_err());
    execute(Create("test/topic".into())).unwrap();
    assert_eq!(head(), "test/topic");
    execute(Rename(
        list(&Source::Branches)
            .unwrap()
            .into_iter()
            .find(|b| b.current)
            .unwrap(),
        "renamed".into(),
    ))
    .unwrap();
    let topic = list(&Source::Branches)
        .unwrap()
        .into_iter()
        .find(|b| b.current)
        .unwrap();
    assert_eq!(head(), "renamed");
    execute(Switch(original.clone())).unwrap();
    execute(Delete(topic)).unwrap();
    assert_eq!(head(), start);
    let history = list(&Source::History {
        tip: "HEAD".into(),
        label: start,
        limit: 100,
    })
    .unwrap();
    assert!(preview(&history[0], false)
        .unwrap()
        .iter()
        .any(|l| l.starts_with("+int a;")));
    let path = "SDK/file [1].c";
    std::fs::write(path, "saved!\n").unwrap();
    std::fs::write("new.txt", "untracked data\n").unwrap();
    execute(Save {
        message: "first".into(),
        untracked: true,
    })
    .unwrap();
    assert!(!std::path::Path::new("new.txt").exists());
    let first = list(&Source::Stashes).unwrap().remove(0);
    let lines = preview(&first, true).unwrap();
    assert!(lines.iter().any(|s| s == "+saved!"));
    assert!(lines.iter().any(|s| s == "+untracked data"));
    execute(Apply(first.clone())).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "saved!\n");
    execute(Save {
        message: "second".into(),
        untracked: true,
    })
    .unwrap();
    assert!(execute(Drop(first)).is_err());
    execute(Drop(list(&Source::Stashes).unwrap().remove(0))).unwrap();
    execute(Pop(list(&Source::Stashes).unwrap().remove(0))).unwrap();
    assert!(list(&Source::Stashes).unwrap().is_empty());
    std::fs::remove_file("new.txt").unwrap();
    std::fs::write(path, "int a;\n").unwrap();
}

#[cfg(test)]
pub(super) fn check_conflicts() {
    use Operation::*;
    let file = "conflict.txt";
    std::fs::write(file, "base\n").unwrap();
    run(command().args(["add", "--", file])).unwrap();
    run(command().args(["commit", "-qm", "base for conflict test"])).unwrap();
    let original = list(&Source::Branches)
        .unwrap()
        .into_iter()
        .find(|e| e.current)
        .unwrap();
    execute(Create("unmerged".into())).unwrap();
    std::fs::write(file, "branch change\n").unwrap();
    run(command().args(["commit", "-qam", "branch change"])).unwrap();
    let topic = list(&Source::Branches)
        .unwrap()
        .into_iter()
        .find(|e| e.current)
        .unwrap();
    execute(Switch(original)).unwrap();
    assert!(execute(Delete(topic)).unwrap_err().contains("not merged"));

    std::fs::write(file, "stash change\n").unwrap();
    execute(Save {
        message: "test conflict".into(),
        untracked: false,
    })
    .unwrap();
    let stash = list(&Source::Stashes).unwrap().remove(0);
    std::fs::write(file, "different change\n").unwrap();
    run(command().args(["commit", "-qam", "force conflict"])).unwrap();
    assert!(execute(Pop(stash.clone()))
        .unwrap_err()
        .contains("Stash kept"));
    assert_eq!(list(&Source::Stashes).unwrap()[0].oid, stash.oid);
}
