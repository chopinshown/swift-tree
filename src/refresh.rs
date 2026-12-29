use crate::{
    finder::Finder,
    git::{
        self,
        browse::{self, Entry, Source},
        Item, Result,
    },
    tree, Reply, View,
};
use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const QUIET: Duration = Duration::from_millis(180);
const MAX_WAIT: Duration = Duration::from_secs(1);
const FALLBACK: Duration = Duration::from_secs(2);
const SAFETY_CHECK: Duration = Duration::from_secs(30);

// Watch only the active worktree. Directory traversal and watcher teardown happen
// off the UI thread, including when switching away from a very large repository.
pub struct Refresh {
    _stop: mpsc::Sender<()>,
    events: mpsc::Receiver<()>,
    first: Option<Instant>,
    last: Instant,
    checked: Instant,
}

impl Refresh {
    pub fn new(repo: &Path) -> Self {
        let (stop, lifetime) = mpsc::channel();
        let (tx, events) = mpsc::sync_channel(1);
        let repo = repo.to_owned();
        thread::spawn(move || {
            let notify = tx.clone();
            let watcher = RecommendedWatcher::new(
                move |event: notify::Result<notify::Event>| {
                    if !matches!(event, Ok(e) if matches!(e.kind, EventKind::Access(_))) {
                        let _ = notify.try_send(());
                    }
                },
                Config::default().with_follow_symlinks(false),
            );
            let Ok(mut watcher) = watcher else { return };
            if watcher.watch(&repo, RecursiveMode::Recursive).is_err() {
                return;
            }
            // Linked worktrees store their index, HEAD and refs outside the worktree.
            if !repo.join(".git").is_dir() {
                let Ok(dirs) = git::metadata_dirs(&repo) else {
                    return;
                };
                for dir in dirs {
                    if !dir.starts_with(&repo)
                        && watcher.watch(&dir, RecursiveMode::Recursive).is_err()
                    {
                        return;
                    }
                }
            }
            // Catch changes that arrived while the native watcher was starting.
            let _ = tx.try_send(());
            let _ = lifetime.recv();
        });
        let now = Instant::now();
        Self {
            _stop: stop,
            events,
            first: None,
            last: now,
            checked: now,
        }
    }

    pub fn request(&mut self) {
        self.last = Instant::now();
        self.first.get_or_insert(self.last);
    }

    pub fn due(&mut self) -> bool {
        let interval = match self.events.try_recv() {
            Ok(()) => {
                self.request();
                SAFETY_CHECK
            }
            Err(mpsc::TryRecvError::Disconnected) => FALLBACK,
            Err(mpsc::TryRecvError::Empty) => SAFETY_CHECK,
        };
        if self.checked.elapsed() >= interval
            || self
                .first
                .is_some_and(|start| start.elapsed() >= MAX_WAIT || self.last.elapsed() >= QUIET)
        {
            self.first = None;
            self.checked = Instant::now();
            return true;
        }
        false
    }
}

impl View {
    pub fn can_refresh(&self) -> bool {
        !self.loading
            && !self.writing
            && self.confirm.is_none()
            && self.message.is_none()
            && !self.selection.visual()
            && !self.browser.as_ref().is_some_and(|b| b.prompt_active())
    }
}

pub struct Snapshot {
    worktree: Vec<Item>,
    staged: Vec<Item>,
    head: String,
    entries: Option<(Source, Vec<Entry>)>,
    finder: Option<Finder>,
}

impl Snapshot {
    pub fn start(view: &View, generation: u64, send: mpsc::Sender<Reply>) {
        let repo = view.repo.clone();
        let source = view.browser.as_ref().map(|b| b.source().clone());
        let find = view.finder.is_some().then_some(view.staged);
        thread::spawn(move || {
            let result = Self::read(&repo, source, find);
            let _ = send.send(Reply::Auto(generation, result.map(Box::new)));
        });
    }

    fn read(repo: &Path, source: Option<Source>, find: Option<bool>) -> Result<Self> {
        let worktree = git::scan(repo, Path::new(""), false)?;
        let staged = git::scan(repo, Path::new(""), true)?;
        let head = browse::head(repo);
        let entries = source.and_then(|s| browse::list(repo, &s).ok().map(|rows| (s, rows)));
        let finder = find.map(|index| {
            let rows = if index { &staged } else { &worktree };
            Finder::new(
                rows.iter()
                    .filter(|i| !i.dir)
                    .map(|i| i.path.clone())
                    .collect(),
            )
        });
        Ok(Self {
            worktree,
            staged,
            head,
            entries,
            finder,
        })
    }

    // Apply folds and cursor choices as they are now, not as they were when Git started.
    pub fn apply(self, view: &mut View) -> bool {
        let (active, other) = if view.staged {
            (self.staged, self.worktree)
        } else {
            (self.worktree, self.staged)
        };
        let old = view.item().cloned();
        view.selection.reconcile(&active);
        let active = tree::visible(active, &view.active.collapsed);
        if view.active.refresh(active, view.staged) {
            view.selection.freeze();
        }
        let other = tree::visible(other, &view.other.collapsed);
        view.other.refresh(other, !view.staged);
        view.head = self.head;
        if let (Some(browser), Some((source, entries))) = (&mut view.browser, self.entries) {
            browser.refresh(&source, entries, &view.head);
        }
        if let (Some(finder), Some(index)) = (&mut view.finder, self.finder) {
            if finder.ready {
                finder.refresh(index);
            }
        }
        old.as_ref() != view.item()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_events_and_falls_back_if_watch_setup_fails() {
        let (tx, events) = mpsc::sync_channel(1);
        let now = Instant::now();
        let mut watch = Refresh {
            _stop: mpsc::channel().0,
            events,
            first: None,
            last: now,
            checked: now,
        };
        tx.send(()).unwrap();
        assert!(!watch.due());
        watch.last -= QUIET;
        assert!(watch.due());
        assert!(!watch.due());
        watch.first = Some(now - MAX_WAIT);
        tx.send(()).unwrap();
        assert!(watch.due());
        drop(tx);
        watch.checked -= FALLBACK;
        assert!(watch.due());
    }

    #[test]
    fn refresh_retains_cursor_and_marks_under_folded_folders() {
        let file = |name: &str| Item {
            path: name.into(),
            dir: false,
            code: b'M',
            count: 1,
        };
        let mut view = View::default();
        let folder = Item {
            dir: true,
            ..file("src")
        };
        view.active.rows = vec![folder.clone(), file("z")];
        view.active.pos = 1;
        view.active.collapsed.insert(folder.path.clone());
        view.selection.replace(&[file("src/hidden"), file("old")]);
        let snapshot = Snapshot {
            worktree: vec![file("a"), folder, file("src/hidden"), file("z")],
            staged: vec![file("old")],
            head: "topic".into(),
            entries: None,
            finder: None,
        };
        assert!(!snapshot.apply(&mut view));
        assert_eq!(view.active.rows.len(), 3);
        assert_eq!(view.active.pos, 2);
        assert_eq!(view.selection.targets(None), [file("src/hidden")]);
        assert_eq!(view.other.rows, [file("old")]);
        assert_eq!(view.head, "topic");
    }

    #[test]
    fn waits_for_input_and_writes_to_finish() {
        let mut view = View {
            message: Some("draft".into()),
            ..Default::default()
        };
        assert!(!view.can_refresh());
        view.message = None;
        view.writing = true;
        assert!(!view.can_refresh());
        view.writing = false;
        assert!(view.can_refresh());
    }
}
