// Network operations are explicit. Listing remotes reads local configuration and refs only.
use super::{base_command as command, browse::Entry, run, Result};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Local {
    name: String,
    oid: String,
    upstream: Option<(String, String)>,
    comparison: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    fetch: String,
    push: String,
    local: Option<Local>,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sync {
    Fetch,
    Pull,
    Push,
}

pub enum Operation {
    Add(String, String),
    Rename(Arc<Remote>, String),
    Remove(Arc<Remote>),
    Track(Entry),
    Sync(Arc<Remote>, Sync),
}

impl Operation {
    pub fn progress(&self) -> &'static str {
        match self {
            Self::Sync(_, Sync::Fetch) => "Fetching remote branches…",
            Self::Sync(_, Sync::Push) => "Pushing current branch…",
            Self::Sync(_, Sync::Pull) => "Pulling current branch (fast-forward only)…",
            Self::Track(_) => "Checking out tracking branch…",
            _ => "Updating remote configuration…",
        }
    }
}

fn output(c: &mut Command) -> Result<String> {
    let bytes = run(c)?;
    String::from_utf8(bytes)
        .map(|s| s.trim_end_matches('\n').to_owned())
        .map_err(|_| "Invalid UTF-8 in Git metadata".into())
}

fn local(repo: &Path) -> Result<Option<Local>> {
    let refs = output(command(repo).args([
        "for-each-ref",
        concat!(
            "--format=%(HEAD)%00%(refname:strip=2)%00%(objectname)%00",
            "%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream:track,nobracket)"
        ),
        "refs/heads/",
    ]))?;
    for row in refs.lines() {
        let fields: Vec<_> = row.split('\0').collect();
        if let ["*", name, oid, remote, branch, comparison] = fields.as_slice() {
            return Ok(Some(Local {
                name: name.to_string(),
                oid: oid.to_string(),
                upstream: branch
                    .strip_prefix("refs/heads/")
                    .map(|b| (remote.to_string(), b.into())),
                comparison: comparison.to_string(),
            }));
        }
    }
    Ok(None)
}

fn endpoint(repo: &Path, name: &str, push: bool) -> Result<String> {
    let mut cmd = command(repo);
    cmd.args(["remote", "get-url"]);
    if push {
        cmd.arg("--push");
    }
    output(cmd.args(["--all", "--", name])).map_err(|_| format!("Cannot read URL for {name}"))
}

fn display_url(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or("");
    let display = if let Some((scheme, rest)) = url.split_once("://") {
        format!("{}://{}", scheme, rest.rsplit('@').next().unwrap_or(""))
    } else {
        url.to_owned()
    };
    display
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

pub fn validate_url(url: &str) -> Result<()> {
    if url.trim().is_empty()
        || url.starts_with('-')
        || url.contains("::")
        || url.chars().any(char::is_control)
    {
        return Err("Enter a Git URL or local path".into());
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(scheme, "ssh" | "git" | "https" | "http" | "file") {
            return Err("Use SSH, HTTPS, Git or a local path".into());
        }
        let host = rest.split('/').next().unwrap_or("");
        if (host.contains('@')
            && (scheme != "ssh" || host.split('@').next().unwrap().contains(':')))
            || rest.contains('?')
        {
            return Err("Use a URL without credentials and configure authentication in Git".into());
        }
    }
    Ok(())
}

impl Remote {
    pub fn url(&self) -> String {
        display_url(self.fetch.lines().next().unwrap_or(""))
    }
    fn target(&self) -> Result<(&Local, &str)> {
        let local = self
            .local
            .as_ref()
            .ok_or("Check out a local branch with a commit first")?;
        let dest = match &local.upstream {
            Some((remote, branch)) if remote == &self.name => branch,
            _ => &local.name,
        };
        Ok((local, dest))
    }

    pub fn info(&self) -> String {
        if let Some(local) = &self.local {
            if let Some((remote, branch)) = &local.upstream {
                let comparison = if local.comparison.is_empty() {
                    "in sync"
                } else {
                    &local.comparison
                };
                return format!("{} → {remote}/{branch} · {comparison}", local.name);
            }
            return format!("{} · no upstream", local.name);
        }
        "No current local branch".into()
    }

    pub fn confirm_sync(&self, sync: Sync, selected: &str) -> Result<String> {
        if sync != Sync::Fetch && selected != self.name {
            let (_, branch) = self.target()?;
            if selected != format!("{}/{branch}", self.name) {
                return Err(format!(
                    "Select {} to sync the current branch, or Enter to track {selected}",
                    self.name
                ));
            }
        }
        self.question(sync)
    }

    fn question(&self, sync: Sync) -> Result<String> {
        let name = &self.name;
        if sync == Sync::Fetch {
            return Ok(format!("Fetch {name} from {}?", self.url()));
        }
        let (local, dest) = self.target()?;
        if sync == Sync::Pull {
            return Ok(format!("Fast-forward {} from {name}/{dest}?", local.name));
        }
        if self.push.lines().count() != 1 {
            return Err("Multiple push URLs configured. Use Git CLI to push.".into());
        }
        let track = if local.upstream.is_none() {
            " + set upstream"
        } else {
            ""
        };
        Ok(format!(
            "Push {} → {name}/{dest}{track}? {}",
            local.name,
            display_url(&self.push)
        ))
    }

    fn check(&self, repo: &Path) -> Result<()> {
        if endpoint(repo, &self.name, false)? != self.fetch
            || endpoint(repo, &self.name, true)? != self.push
        {
            return Err("Remote configuration changed. Review and retry.".into());
        }
        Ok(())
    }
}

pub fn list(repo: &Path) -> Result<Vec<Entry>> {
    let names = output(command(repo).arg("remote"))?;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let local = local(repo)?;
    let refs = output(command(repo).args([
        "for-each-ref",
        "--format=%(refname:strip=2)%00%(objectname)%00%(symref)",
        "refs/remotes/",
    ]))?;
    let mut rows = Vec::new();
    for name in names.lines() {
        let remote = Arc::new(Remote {
            name: name.into(),
            fetch: endpoint(repo, name, false)?,
            push: endpoint(repo, name, true)?,
            local: local.clone(),
        });
        rows.push(Entry {
            name: name.into(),
            oid: String::new(),
            summary: remote.url(),
            commit: None,
            current: false,
            remote: Some(remote.clone()),
        });
        let prefix = format!("{name}/");
        for row in refs.lines() {
            let Some(rest) = row.strip_prefix(&prefix) else {
                continue;
            };
            let fields: Vec<_> = rest.split('\0').collect();
            if let [branch, oid, ""] = fields.as_slice() {
                let current = local
                    .as_ref()
                    .and_then(|l| l.upstream.as_ref())
                    .is_some_and(|(r, b)| r == name && b == branch);
                rows.push(Entry {
                    name: format!("{prefix}{branch}"),
                    oid: oid.to_string(),
                    summary: String::new(),
                    commit: None,
                    current,
                    remote: Some(remote.clone()),
                });
            }
        }
    }
    Ok(rows)
}

fn validate_name(repo: &Path, name: &str) -> Result<()> {
    if name.is_empty() || name.starts_with('-') || name.contains('/') {
        return Err("Use a simple remote name such as origin".into());
    }
    run(command(repo).args(["check-ref-format", &format!("refs/remotes/{name}/test")]))
        .map_err(|_| "Invalid remote name".to_string())?;
    Ok(())
}

fn network(repo: &Path) -> Command {
    let mut cmd = command(repo);
    cmd.env("GIT_HTTP_LOW_SPEED_LIMIT", "1")
        .env("GIT_HTTP_LOW_SPEED_TIME", "60");
    if std::env::var_os("GIT_SSH_COMMAND").is_none()
        && std::env::var_os("GIT_SSH").is_none()
        && run(command(repo).args(["config", "--get", "core.sshCommand"])).is_err()
    {
        cmd.env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o ConnectTimeout=15",
        );
    }
    if std::env::var_os("GIT_ALLOW_PROTOCOL").is_none() {
        cmd.env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file");
    }
    cmd
}

fn transfer(cmd: &mut Command) -> Result<()> {
    let out = cmd.env("LC_ALL", "C").output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let why = if err.contains("non-fast-forward")
        || err.contains("fetch first")
        || err.contains("fast-forward is not possible")
        || err.contains("Not possible to fast-forward")
    {
        "Divergent history or remote ahead. Fetch and reconcile before retrying."
    } else if err.contains("overwritten") || err.contains("unstaged changes") {
        "Local changes would be overwritten. Commit or stash them first."
    } else if err.contains("Permission denied")
        || err.contains("Authentication")
        || err.contains("Username")
    {
        "Authentication failed. Check your SSH agent or Git credential helper."
    } else if err.contains("couldn't find remote ref") {
        "Remote branch missing. Fetch and check the branch name."
    } else {
        "Git transfer failed. Check the URL, access and connection."
    };
    Err(why.into())
}

pub fn clone_into(url: &str, destination: &Path) -> Result<PathBuf> {
    validate_url(url)?;
    if destination.as_os_str().is_empty() || destination.try_exists().map_err(|e| e.to_string())? {
        return Err("Choose a new destination directory".into());
    }
    transfer(
        network(Path::new("."))
            .args(["clone", "--", url])
            .arg(destination),
    )?;
    super::root(destination)
}

pub fn execute(repo: &Path, action: Operation) -> Result<String> {
    use Operation::*;
    match action {
        Add(name, url) => {
            validate_name(repo, &name)?;
            validate_url(&url)?;
            run(command(repo).args(["remote", "add", "--", &name, &url]))
                .map_err(|_| "Could not add remote. Check the name and URL.")?;
            Ok(format!("Added {name}. Fetch to load branches."))
        }
        Rename(remote, new) => {
            remote.check(repo)?;
            validate_name(repo, &new)?;
            run(command(repo).args(["remote", "rename", "--", &remote.name, &new]))?;
            Ok(format!("Renamed {} to {new}", remote.name))
        }
        Remove(remote) => {
            remote.check(repo)?;
            run(command(repo).args(["remote", "remove", "--", &remote.name]))?;
            Ok(format!("Removed local remote {}", remote.name))
        }
        Track(entry) => {
            let reference = format!("refs/remotes/{}", entry.name);
            let name = entry.remote.as_ref().ok_or("No remote")?;
            name.check(repo)?;
            let branch = entry
                .name
                .strip_prefix(&format!("{}/", name.name))
                .ok_or("Select a remote branch")?;
            if output(command(repo).args(["rev-parse", "--verify", &reference]))? != entry.oid {
                return Err("Remote branch changed. Review and retry.".into());
            }
            run(command(repo).args([
                "switch",
                "--no-overwrite-ignore",
                "--track",
                "-c",
                branch,
                &reference,
            ]))?;
            Ok(format!("Tracking {}", entry.name))
        }
        Sync(remote, action) => {
            remote.check(repo)?;
            remote.question(action)?;
            let name = &remote.name;
            let mut cmd = network(repo);
            if action == self::Sync::Fetch {
                transfer(cmd.args(["fetch", "--no-prune", "--no-recurse-submodules", "--", name]))?;
                return Ok(format!("Fetched {name}"));
            }
            if local(repo)? != remote.local {
                return Err("Local branch changed. Review and retry.".into());
            }
            let (local, branch) = remote.target()?;
            let dest = format!("refs/heads/{branch}");
            if action == self::Sync::Pull {
                transfer(cmd.args([
                    "pull",
                    "--ff-only",
                    "--no-rebase",
                    "--no-autostash",
                    "--no-recurse-submodules",
                    "--",
                    name,
                    &dest,
                ]))?;
                Ok(format!("Updated {} from {name}/{branch}", local.name))
            } else {
                cmd.args([
                    "-c",
                    &format!("remote.{name}.mirror=false"),
                    "push",
                    "--no-force",
                    "--no-follow-tags",
                    "--recurse-submodules=no",
                ]);
                if local.upstream.is_none() {
                    cmd.arg("--set-upstream");
                }
                transfer(cmd.args(["--", name, &format!("refs/heads/{}:{dest}", local.name)]))?;
                Ok(format!("Pushed {} to {name}/{branch}", local.name))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(repo: &Path, args: &[&str]) -> String {
        output(
            command(repo)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
                .args(args),
        )
        .unwrap()
    }

    fn selected(repo: &Path) -> Arc<Remote> {
        list(repo).unwrap()[0].remote.clone().unwrap()
    }

    fn sync(repo: &Path, action: Sync) -> Result<String> {
        execute(repo, Operation::Sync(selected(repo), action))
    }

    #[test]
    fn sync_and_manage_a_local_bare_remote() {
        let dir = std::env::temp_dir().join(format!("swiftree-remotes-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "--bare", "-b", "main", "server.git"]);
        let server = dir.join("server.git");
        let repo = dir.join("my project");
        let peer = dir.join("second clone");
        git(&dir, &["init", "-q", "-b", "main", "my project"]);
        git(&repo, &["commit", "--allow-empty", "-qm", "base"]);
        assert!(list(&repo).unwrap().is_empty());
        execute(
            &repo,
            Operation::Add("origin".into(), server.display().to_string()),
        )
        .unwrap();
        assert_eq!(list(&repo).unwrap().len(), 1);
        let configured = selected(&repo);
        assert!(configured.confirm_sync(Sync::Push, "origin/other").is_err());
        assert!(configured
            .confirm_sync(Sync::Push, "origin")
            .unwrap()
            .contains("main → origin/main"));
        git(&repo, &["remote", "set-url", "origin", "changed-location"]);
        assert!(execute(&repo, Operation::Sync(configured, Sync::Push)).is_err());
        git(
            &repo,
            &["remote", "set-url", "origin", server.to_str().unwrap()],
        );
        sync(&repo, Sync::Push).unwrap();
        assert_eq!(
            git(&repo, &["rev-parse", "@{upstream}"]),
            git(&repo, &["rev-parse", "HEAD"])
        );
        assert_eq!(
            clone_into(server.to_str().unwrap(), &peer).unwrap(),
            peer.canonicalize().unwrap()
        );
        assert!(clone_into(server.to_str().unwrap(), &peer).is_err());
        git(&peer, &["commit", "--allow-empty", "-qm", "incoming"]);
        git(&peer, &["branch", "feature/demo"]);
        git(&peer, &["push", "-q", "origin", "main", "feature/demo"]);
        sync(&repo, Sync::Fetch).unwrap();
        assert_eq!(git(&repo, &["log", "-1", "--format=%s"]), "base");
        assert!(selected(&repo).info().contains("behind 1"));
        sync(&repo, Sync::Pull).unwrap();
        assert_eq!(git(&repo, &["log", "-1", "--format=%s"]), "incoming");
        let remote_branch = list(&repo)
            .unwrap()
            .into_iter()
            .find(|e| e.name == "origin/feature/demo")
            .unwrap();
        execute(&repo, Operation::Track(remote_branch)).unwrap();
        assert_eq!(git(&repo, &["branch", "--show-current"]), "feature/demo");
        assert_eq!(
            git(&repo, &["rev-parse", "--abbrev-ref", "@{u}"]),
            "origin/feature/demo"
        );
        git(&repo, &["switch", "-q", "main"]);
        let stale = selected(&repo);
        git(&repo, &["commit", "--allow-empty", "-qm", "outgoing"]);
        assert!(execute(&repo, Operation::Sync(stale, Sync::Push)).is_err());
        assert!(selected(&repo).info().contains("ahead 1"));
        git(&peer, &["commit", "--allow-empty", "-qm", "other"]);
        git(&peer, &["push", "-q"]);
        assert!(sync(&repo, Sync::Push).is_err());
        assert!(sync(&repo, Sync::Pull).is_err());
        assert_eq!(git(&repo, &["log", "-1", "--format=%s"]), "outgoing");
        assert_eq!(git(&server, &["log", "-1", "--format=%s"]), "other");
        execute(&repo, Operation::Rename(selected(&repo), "upstream".into())).unwrap();
        assert_eq!(selected(&repo).name, "upstream");
        execute(&repo, Operation::Remove(selected(&repo))).unwrap();
        assert!(list(&repo).unwrap().is_empty());
        assert_eq!(git(&server, &["log", "-1", "--format=%s"]), "other");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn redact_url_and_reject_credentials_and_remote_helpers() {
        assert_eq!(
            display_url("https://user:password@example.com/project.git?key=value"),
            "https://example.com/project.git"
        );
        assert!(validate_url("https://user:password@example.com/project.git").is_err());
        assert!(validate_url("ext::invalid").is_err());
        assert!(validate_url("git@github.com:org/repo.git").is_ok());
    }
}
