mod browser;
mod diff;
use browser::{Action, Browser};
use diff::Diff;
use git::browse::{self, Source};
mod file_style;
mod finder;
mod git;
mod pane;
mod pointer;
mod refresh;
mod repos;
use pane::Pane;
mod selection;
mod syntax;
mod tree;
use crossterm::event::{self, Event, KeyCode as K, KeyEvent, KeyEventKind, KeyModifiers as Mod};
use crossterm::{
    event::{DisableMouseCapture, EnableMouseCapture, MouseButton, MouseEvent, MouseEventKind},
    execute,
};
use finder::Finder;
use git::{Item, Result};
use ratatui::{
    backend::TestBackend,
    prelude::*,
    widgets::{Block, Paragraph},
};
use selection::Selection;
use std::{
    io,
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const APP_TITLE: &str = concat!("SWIFTREE v", env!("CARGO_PKG_VERSION"));

// Give the checked-out branch priority over the app and repository labels.
fn title_bar(width: u16, head: &str, repo: &str, mode: &str) -> Line<'static> {
    let branch = if head.is_empty() {
        "HEAD …".to_owned()
    } else if head.starts_with("detached ") {
        head.to_owned()
    } else {
        format!("BRANCH {head}")
    };
    let mode = file_style::clipped(mode, (width / 2).min(width.saturating_sub(17)));
    let available = (width as usize).saturating_sub(Span::raw(&mode).width() + 5);
    let label = file_style::clipped(&branch, available as u16);
    let mut line = Line::from(vec![
        format!(" {label} ").black().on_green().bold(),
        format!(" / {mode}").bold(),
    ]);
    let room = (width as usize).saturating_sub(line.width());
    let name = format!(" / {repo}");
    let version = format!(" / {APP_TITLE}");
    if Span::raw(&name).width() + version.len() <= room {
        line.push_span(name);
        line.push_span(version);
    } else if room > 6 {
        line.push_span(file_style::clipped(&name, room as u16));
    }
    line
}

fn move_selection(pos: usize, len: usize, key: KeyEvent) -> usize {
    let step = if key.modifiers.contains(Mod::SHIFT) {
        10
    } else {
        1
    };
    match key.code {
        K::Up => pos.saturating_sub(step),
        K::Down => pos.saturating_add(step).min(len.saturating_sub(1)),
        _ => pos,
    }
}

#[test]
fn arrow_keys_move_by_one_or_ten_without_wrapping() {
    let down = KeyEvent::new(K::Down, Mod::SHIFT);
    let up = KeyEvent::new(K::Up, Mod::SHIFT);
    assert_eq!(move_selection(3, 20, down), 13);
    assert_eq!(move_selection(13, 20, up), 3);
    assert_eq!(move_selection(13, 20, down), 19);
    assert_eq!(move_selection(3, 20, up), 0);
    assert_eq!(move_selection(0, 0, down), 0);
    assert_eq!(move_selection(3, 20, K::Down.into()), 4);
    assert_eq!(move_selection(3, 20, K::Up.into()), 2);
}

enum Confirmation {
    Change(Vec<Item>),
    Discard(Vec<Item>, Vec<Item>),
}

#[derive(Default)]
struct View {
    repo: PathBuf,
    repo_label: String,
    history: Vec<(tree::Collapsed, bool, Option<PathBuf>)>,
    head: String,
    browser: Option<Browser>,
    selection: Selection,
    finder: Option<Finder>,
    help: bool,
    active: Pane,
    other: Pane,
    staged: bool,
    diff: Diff,
    offset: usize,
    status: String,
    loading: bool,
    writing: bool,
    confirm: Option<Confirmation>,
    message: Option<String>,
}
impl View {
    fn browse(&mut self, action: Action, tx: &mpsc::Sender<Reply>) {
        let send = tx.clone();
        match action {
            Action::Close => self.browser = None,
            Action::Load(source) => {
                self.loading = true;
                let repo = self.repo.clone();
                thread::spawn(move || {
                    let result = browse::list(&repo, &source);
                    let _ = send.send(Reply::Entries(source, result));
                });
            }
            Action::Run(browse::Operation::Remote(operation)) => {
                self.writing = true;
                self.status = operation.progress().into();
                let repo = self.repo.clone();
                thread::spawn(move || {
                    let result = git::remote::execute(&repo, operation);
                    let entries = git::remote::list(&repo);
                    let _ = send.send(Reply::Remote(result, entries));
                });
            }
            Action::Run(operation) => {
                self.browser = None;
                self.writing = true;
                let repo = self.repo.clone();
                thread::spawn(move || {
                    let _ = send.send(Reply::Operation(browse::execute(&repo, operation)));
                });
            }
        }
    }

    fn focus(&mut self, staged: bool) {
        if self.staged != staged {
            std::mem::swap(&mut self.active, &mut self.other);
            self.staged = staged;
            self.selection = Selection::default();
            self.status.clear();
        }
    }

    // Keep the two sections in fixed order, even when focus changes.
    fn tree_areas(&self, left: Rect) -> [Rect; 2] {
        let (worktree, staged) = if self.staged {
            (&self.other, &self.active)
        } else {
            (&self.active, &self.other)
        };
        let constraints = match (worktree.rows.is_empty(), staged.rows.is_empty()) {
            (false, true) if left.height >= 6 => [Constraint::Min(3), Constraint::Length(3)],
            (true, false) if left.height >= 6 => [Constraint::Length(3), Constraint::Min(3)],
            _ => [Constraint::Percentage(50), Constraint::Percentage(50)],
        };
        Layout::vertical(constraints).areas(left)
    }

    fn draw_trees(&self, f: &mut Frame, left: Rect) {
        let areas = self.tree_areas(left);
        self.active.draw(
            f,
            areas[usize::from(self.staged)],
            self.staged,
            Some(&self.selection),
        );
        self.other
            .draw(f, areas[usize::from(!self.staged)], !self.staged, None);
    }

    fn item(&self) -> Option<&Item> {
        self.active.rows.get(self.active.pos)
    }
    fn write(&mut self, action: Confirmation, tx: &mpsc::Sender<Reply>) {
        let (send, staged) = (tx.clone(), self.staged);
        self.writing = true;
        let repo = self.repo.clone();
        thread::spawn(move || {
            let result = match action {
                Confirmation::Change(items) => Ok(git::change_many(&repo, &items, staged)),
                Confirmation::Discard(items, plan) => git::discard(&repo, &items, &plan),
            };
            let _ = send.send(Reply::Batch(result));
        });
    }

    fn open_folder(&mut self, toggle: bool, tx: &mpsc::Sender<Reply>) {
        let Some(item) = self.item().filter(|i| i.dir) else {
            return;
        };
        let item = item.clone();
        self.selection.freeze();
        if self.active.is_open(self.active.pos) {
            if toggle {
                tree::collapse(
                    &mut self.active.rows,
                    self.active.pos,
                    &mut self.active.collapsed,
                );
            } else if self
                .active
                .rows
                .get(self.active.pos + 1)
                .is_some_and(|r| r.path.starts_with(&item.path))
            {
                self.active.pos += 1;
            }
        } else {
            let (send, path, staged) = (tx.clone(), item.path.clone(), self.staged);
            let folds = self.active.collapsed.clone();
            self.loading = true;
            let repo = self.repo.clone();
            thread::spawn(move || {
                let _ = send.send(Reply::Children(tree::scan(&repo, &path, &folds, staged)));
            });
        }
    }

    fn mouse(&mut self, mouse: MouseEvent, area: Rect, tx: &mpsc::Sender<Reply>) {
        if self.help
            || self.message.is_some()
            || self.confirm.is_some()
            || self.writing
            || self.loading
        {
            return;
        }
        if let Some(browser) = &mut self.browser {
            return browser.mouse(mouse, area);
        }
        let [_, body, _] = pointer::sections(area);
        if let Some(finder) = &mut self.finder {
            return finder.mouse(mouse, body);
        }
        let [left, right] = pointer::panes(body);
        if right.contains(Position::new(mouse.column, mouse.row)) {
            let height = right.height.saturating_sub(2) as usize;
            if let Some(offset) = pointer::wheel(
                mouse.kind,
                self.offset,
                self.diff.lines.len().saturating_sub(height),
            ) {
                self.offset = offset;
            }
            return;
        }
        let point = Position::new(mouse.column, mouse.row);
        let areas = self.tree_areas(left);
        let Some(index) = areas.iter().position(|area| area.contains(point)) else {
            return;
        };
        let area = areas[index];
        let staged = index == 1;
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            self.focus(staged);
        } else if staged != self.staged {
            // Scrolling the inactive tree must not change the keyboard target or marks.
            if let Some(pos) =
                self.other
                    .viewport
                    .select(mouse, area, self.other.pos, self.other.rows.len())
            {
                self.other.pos = pos;
            }
            return;
        }
        if let Some(pos) =
            self.active
                .viewport
                .select(mouse, area, self.active.pos, self.active.rows.len())
        {
            self.status.clear();
            let old = self.active.pos;
            self.active.pos = pos;
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                if mouse.modifiers.contains(Mod::CONTROL) {
                    self.selection.toggle(&self.active.rows, pos);
                } else {
                    let shift = mouse.modifiers.contains(Mod::SHIFT);
                    self.selection.click(&self.active.rows, old, pos, shift);
                    if !shift {
                        self.open_folder(true, tx);
                    }
                }
            } else {
                self.selection.extend(&self.active.rows, pos);
            }
        }
    }

    fn header(&self, width: u16) -> Line<'static> {
        let mode = if self.staged { "STAGED" } else { "WORKTREE" };
        let state = if self.writing {
            "WRITING"
        } else if self.loading {
            "SCANNING"
        } else {
            ""
        };
        let label = if state.is_empty() {
            mode.to_owned()
        } else {
            format!("{mode} · {state}")
        };
        let mut title = title_bar(width, &self.head, &self.repo_label, &label);
        let counts = format!(
            " / {} visible  {} selected",
            self.active.rows.len(),
            self.selection.len()
        );
        let available = (width as usize).saturating_sub(title.width());
        if counts.len() <= available {
            title.push_span(counts);
        } else if self.selection.len() > 0 {
            let selected = format!(" / {} selected", self.selection.len());
            if selected.len() <= available {
                title.push_span(selected);
            }
        }
        title
    }

    fn shortcuts(&self, width: u16) -> String {
        let action = if self.staged {
            "Space unstage"
        } else {
            "Space stage"
        };
        let marked = self.selection.len() > 0;
        let mut hint = if marked {
            let mode = if self.selection.visual() {
                "VISUAL"
            } else {
                "MARKED"
            };
            format!(" {mode} · {} selected · Esc clear", self.selection.len())
        } else {
            " ? help · q quit".into()
        };
        let keys: &[&str] = if marked {
            &[action, "d discard", "v range", "x toggle", "? help"]
        } else {
            &[
                action,
                "Tab switch",
                "/ find",
                "c commit",
                "R remotes",
                "g log",
                "o repos",
                "x mark",
                "v range",
                "b branches",
                "s stash",
            ]
        };
        for &key in keys {
            if self.staged && key == "d discard" {
                continue;
            }
            if hint.chars().count() + 3 + key.len() > width as usize {
                break;
            }
            hint.push_str(" · ");
            hint.push_str(key);
        }
        hint
    }

    fn draw(&self, f: &mut Frame) {
        if self.help {
            let guide = [
                " o · n · 1–9   Repositories · Open path · Switch by number",
                " Ctrl+W        Close repository (last one quits)",
                " b · R · g · s Branches · Remotes · History · Stashes",
                " / or Ctrl+P   Find changed files in this view",
                " ↑/↓ · Enter   Select a match and jump",
                " Ctrl+O        Recent repositories from any view",
                " Ctrl+T        Return to the previous search location",
                " j/k or ↓/↑    Move selection",
                " Shift+↑/↓     Move 10 rows in the tree or finder",
                " Enter toggles · →/l expand or child · ←/h collapse or parent",
                " Left click    Select file, toggle folder or open match",
                " Wheel         Scroll tree, preview or finder under pointer",
                " x · v         Toggle mark · Start or finish a range",
                " Ctrl+A · Esc  Mark all rows and folders · Clear marks",
                " Ctrl+click    Toggle mark     Shift+click   Extend range",
                " Tab or click  Change focus and clear marks",
                " PgUp/PgDn     Scroll preview  [ / ]   Previous / next hunk",
                " Space         Stage / unstage (y confirms a folder)",
                " d             Discard unstaged changes (y confirms, Esc cancels)",
                " c             Commit all staged changes (Enter submits)",
                " r             Refresh now (auto-refresh on)     q   Quit",
            ];
            f.render_widget(
                Paragraph::new(guide.join("\n"))
                    .block(Block::bordered().title(" Keyboard shortcuts · ? or Esc to close ")),
                f.area(),
            );
            return;
        }
        if let Some(browser) = &self.browser {
            browser.draw(f, &self.repo_label, &self.head);
            if !self.status.is_empty() {
                let [_, _, bottom] = pointer::sections(f.area());
                f.render_widget(ratatui::widgets::Clear, bottom);
                f.render_widget(Paragraph::new(self.status.as_str()).yellow(), bottom);
            }
            return;
        }
        if let Some(finder) = &self.finder {
            return finder.draw(f);
        }
        let [top, body, bottom] = pointer::sections(f.area());
        let [left, right] = pointer::panes(body);
        let title = self.header(top.width);
        f.render_widget(Paragraph::new(title).black().on_cyan(), top);
        self.draw_trees(f, left);
        let preview = self
            .item()
            .filter(|item| !item.dir)
            .map(|item| file_style::preview_title(&item.path, right.width))
            .unwrap_or_else(|| " Preview · PgUp/PgDn ".into());
        self.diff.draw(f, right, &preview, self.offset, 0);
        let hint = if let Some(m) = &self.message {
            format!("Commit ALL staged | Enter submit · Esc cancel > {m}")
        } else if let Some(action) = &self.confirm {
            match action {
                Confirmation::Change(items) => {
                    let verb = if self.staged { "Unstage" } else { "Stage" };
                    if items.len() == 1 {
                        format!(
                            "{verb} entire directory {:?} including hidden changes? y/N",
                            items[0].path
                        )
                    } else {
                        format!(
                            "y/N · {verb} {} paths including all folder contents?",
                            items.len()
                        )
                    }
                }
                Confirmation::Discard(items, plan) => {
                    if items.len() > 1 {
                        format!("y/N · Discard {} files across {} selected paths, including hidden changes?", plan.len(), items.len())
                    } else {
                        let item = &items[0];
                        let scope = if item.dir {
                            "ALL unstaged changes under"
                        } else if item.code == b'?' {
                            "untracked file"
                        } else {
                            "unstaged changes to"
                        };
                        if item.dir {
                            format!(
                                "y/N · {} files · Discard {scope} {:?}?",
                                plan.len(),
                                item.path
                            )
                        } else {
                            format!("y/N · Discard {scope} {:?}?", item.path)
                        }
                    }
                }
            }
        } else if !self.status.is_empty() {
            self.status.clone()
        } else {
            self.shortcuts(bottom.width)
        };
        let bar = Paragraph::new(hint);
        let visual = self.selection.visual() && self.confirm.is_none() && self.message.is_none();
        f.render_widget(
            if visual {
                bar.black().on_yellow()
            } else {
                bar.yellow()
            },
            bottom,
        );
    }
}
enum Reply {
    Auto(u64, Result<Box<refresh::Snapshot>>),
    Children(Result<Vec<Item>>),
    Files(u64, Result<Finder>),
    List(Result<Vec<Item>>, Result<Vec<Item>>, String),
    Entries(Source, Result<Vec<browse::Entry>>),
    Operation(Result<String>),
    Cloned(Result<PathBuf>),
    Remote(Result<String>, Result<Vec<browse::Entry>>),
    Preview(u64, Diff),
    Write(Result<String>),
    Plan(Vec<Item>, Result<Vec<Item>>),
    Batch(Result<git::Batch>),
}
fn ui(term: &mut ratatui::DefaultTerminal, mut roots: Vec<PathBuf>) -> io::Result<()> {
    if roots.is_empty() {
        match session(term, &mut View::default(), &[], 0)? {
            repos::Action::Open(root) => roots.push(root),
            _ => return Ok(()),
        }
    }
    let mut save = repos::recent::remember(&roots);
    let mut workspace = repos::Workspace::new(roots);
    loop {
        let (view, paths, index) = workspace.current();
        view.repo_label = format!("{}/{} {}", index + 1, paths.len(), git::label(&view.repo));
        if let Err(error) = save {
            view.status = format!("Cannot save recent repositories: {error}");
        }
        let action = session(term, view, &paths, index)?;
        save = match &action {
            repos::Action::Open(path) => repos::recent::remember(std::slice::from_ref(path)),
            repos::Action::Switch(target) => {
                repos::recent::remember(std::slice::from_ref(&paths[*target]))
            }
            _ => Ok(()),
        };
        // Retain only the cursor path and manual folds for inactive trees.
        for pane in [&mut view.active, &mut view.other] {
            pane.rows = pane.rows.get(pane.pos).cloned().into_iter().collect();
            pane.pos = 0;
        }
        // A new session has a different reply channel. Never resume a pending
        // lookup or a destructive confirmation after switching repositories.
        view.finder = None;
        view.browser = None;
        view.confirm = None;
        view.help = false;
        view.diff = Diff::default();
        view.selection = Selection::default();
        view.status.clear();
        if !workspace.apply(action) {
            return Ok(());
        }
    }
}

// A fresh channel per activation keeps old background reads out of the new view.
fn session(
    term: &mut ratatui::DefaultTerminal,
    v: &mut View,
    paths: &[PathBuf],
    index: usize,
) -> io::Result<repos::Action> {
    let (tx, rx) = mpsc::channel();
    let mut picker = paths
        .is_empty()
        .then(|| repos::Picker::new(index, false, paths));
    let (mut refresh, mut dirty, mut generation) = (!paths.is_empty(), true, 0u64);
    let mut pending = None;
    let mut reading = false;
    let mut search_id = 0;
    let mut jump = None;
    let mut watch = (!paths.is_empty()).then(|| refresh::Refresh::new(&v.repo));
    let mut auto_busy = false;
    let mut cloning = false;

    loop {
        if refresh && !v.loading && !v.writing {
            refresh = false;
            v.loading = true;
            v.confirm = None;
            v.selection.freeze();
            generation += 1;
            pending = None;
            v.diff = Diff::default();
            let (send, folds, other, stage) = (
                tx.clone(),
                v.active.collapsed.clone(),
                v.other.collapsed.clone(),
                v.staged,
            );
            let repo = v.repo.clone();
            thread::spawn(move || {
                let current = tree::scan(&repo, std::path::Path::new(""), &folds, stage);
                let opposite = tree::scan(&repo, std::path::Path::new(""), &other, !stage);
                let _ = send.send(Reply::List(current, opposite, browse::head(&repo)));
            });
            dirty = true;
        }
        if let Some(watch) = watch.as_mut() {
            if !auto_busy && v.can_refresh() && picker.is_none() && watch.due() {
                auto_busy = true;
                refresh::Snapshot::start(v, generation, tx.clone());
            }
        }
        let mut changed = false;
        while let Ok(msg) = rx.try_recv() {
            dirty = true;
            match msg {
                Reply::Auto(id, result) => {
                    auto_busy = false;
                    if id != generation || !v.can_refresh() || refresh || picker.is_some() {
                        if let Some(watch) = watch.as_mut() {
                            watch.request();
                        }
                        continue;
                    }
                    match result {
                        Ok(snapshot) => {
                            if snapshot.apply(v) {
                                changed = true;
                            } else if v.item().is_some_and(|item| !item.dir) {
                                // An edit can change the preview without changing the Git status.
                                generation += 1;
                                pending = Some(Instant::now());
                            }
                        }
                        Err(error) => v.status = format!("Auto-refresh failed · {error}"),
                    }
                }
                Reply::Files(id, result) => {
                    if id == search_id {
                        if let Some(finder) = &mut v.finder {
                            match result {
                                Ok(index) => finder.populate(index),
                                Err(e) => {
                                    v.finder = None;
                                    v.status = e;
                                }
                            }
                        }
                    }
                }
                Reply::Children(result) => {
                    v.loading = false;
                    match result {
                        Ok(children) if !children.is_empty() => {
                            v.active.collapsed.remove(&v.active.rows[v.active.pos].path);
                            let at = v.active.pos + 1;
                            v.active.rows.splice(at..at, children);
                        }
                        Ok(_) => v.status = "No changes in this folder".into(),
                        Err(e) => v.status = e,
                    }
                }
                Reply::Entries(source, result) => {
                    v.loading = false;
                    match result {
                        Ok(rows) => {
                            let pos = v.browser.as_ref().map_or(0, |b| b.load_position(&source));
                            let from_remotes = matches!(source, Source::History { .. })
                                && v.browser.as_ref().is_some_and(Browser::is_remote_view);
                            let mut browser = Browser::new(source, rows, pos);
                            browser.from_remotes = from_remotes;
                            v.browser = Some(browser);
                        }
                        Err(e) => {
                            v.browser = None;
                            v.status = e;
                        }
                    }
                }
                Reply::Remote(result, entries) => {
                    v.writing = false;
                    v.status = result.unwrap_or_else(|e| {
                        e.lines()
                            .next()
                            .unwrap_or("Git operation failed")
                            .to_owned()
                    });
                    if let (Some(browser), Ok(rows)) = (&mut v.browser, entries) {
                        browser.refresh(&Source::Remotes, rows, &v.head);
                    }
                    v.selection = Selection::default();
                    v.history.clear();
                    refresh = true;
                }
                Reply::Cloned(result) => {
                    v.writing = false;
                    cloning = false;
                    match result {
                        Ok(path) => return Ok(repos::Action::Open(path)),
                        Err(error) => {
                            if let Some(menu) = &mut picker {
                                menu.clone_failed(error);
                            }
                        }
                    }
                }
                Reply::Operation(result) => {
                    v.writing = false;
                    v.status = result.unwrap_or_else(|e| {
                        e.lines()
                            .next()
                            .unwrap_or("Git operation failed")
                            .to_owned()
                    });
                    v.selection = Selection::default();
                    v.history.clear();
                    refresh = true;
                }
                Reply::List(current, opposite, head) => {
                    v.head = head;
                    v.loading = false;
                    v.active.update(current, v.staged);
                    v.other.update(opposite, !v.staged);
                    if let Some(path) = jump.take() {
                        if let Some(pos) = v.active.rows.iter().position(|item| item.path == path) {
                            v.active.pos = pos;
                        } else {
                            v.status = "File no longer listed. Press r to refresh.".into();
                        }
                    }
                    changed = true;
                }
                Reply::Preview(id, diff) => {
                    reading = false;
                    if id == generation {
                        v.diff = diff;
                        v.offset = v.offset.min(v.diff.lines.len().saturating_sub(1));
                    }
                }
                Reply::Plan(items, result) => {
                    v.loading = false;
                    match result {
                        Ok(plan) => v.confirm = Some(Confirmation::Discard(items, plan)),
                        Err(e) => v.status = e,
                    }
                }
                Reply::Batch(res) => {
                    v.writing = false;
                    match res {
                        Ok(batch) => {
                            v.selection.replace(&batch.failed);
                            v.status = if batch.failed.is_empty() {
                                batch.status
                            } else {
                                format!("{} failed · {}", batch.failed.len(), batch.status)
                            };
                        }
                        Err(e) => v.status = e,
                    }
                    refresh = true;
                }
                Reply::Write(res) => {
                    if v.staged && res.is_ok() {
                        v.selection = Selection::default();
                    }
                    v.writing = false;
                    v.status = res.unwrap_or_else(|e| e);
                    refresh = true;
                    continue;
                }
            }
        }
        if let Some(finder) = &mut v.finder {
            if finder.ready && finder.submitted {
                finder.submitted = false;
                if let Some(path) = finder.selected() {
                    v.history.push((
                        v.active.collapsed.clone(),
                        v.staged,
                        v.item().map(|i| i.path.clone()),
                    ));
                    tree::reveal(&mut v.active.collapsed, &path);
                    jump = Some(path);
                    v.finder = None;
                    refresh = true;
                }
            }
        }
        if refresh && !v.writing {
            continue;
        }
        if let Some(browser) = &mut v.browser {
            dirty |= browser.poll(&v.repo);
        }
        dirty |= picker.as_mut().is_some_and(repos::Picker::poll);
        if dirty {
            term.draw(|f| match &picker {
                Some(menu) => {
                    menu.draw(f, paths, index);
                    if v.writing {
                        let [_, _, bottom] = pointer::sections(f.area());
                        f.render_widget(
                            Paragraph::new(if cloning {
                                " Cloning repository…"
                            } else {
                                " Waiting for Git before switching · Esc back"
                            })
                            .yellow(),
                            bottom,
                        );
                    }
                }
                None => v.draw(f),
            })?;
            dirty = false;
        }
        // Leave keystrokes queued until the new tree can handle them in order.
        if v.loading {
            thread::sleep(Duration::from_millis(8));
            continue;
        }
        if !changed
            && event::poll(Duration::from_millis(
                if picker.as_ref().is_some_and(repos::Picker::busy)
                    || v.browser.as_ref().is_some_and(Browser::busy)
                    || v.finder.as_ref().is_some_and(|f| !f.ready)
                    || auto_busy
                    || reading
                    || pending.is_some()
                    || v.writing
                {
                    12
                } else {
                    300
                },
            ))?
        {
            let old = v.active.pos;
            let was_staged = v.staged;
            match event::read()? {
                Event::Resize(..) => dirty = true,
                Event::Mouse(mouse)
                    if matches!(
                        mouse.kind,
                        MouseEventKind::Down(MouseButton::Left)
                            | MouseEventKind::ScrollUp
                            | MouseEventKind::ScrollDown
                    ) =>
                {
                    dirty = true;
                    let area = term.get_frame().area();
                    if let Some(menu) = &mut picker {
                        if v.writing {
                            continue;
                        }
                        if let Some(action) = menu.mouse(mouse, area, paths.len()) {
                            return Ok(action);
                        }
                    } else if mouse.row == 0
                        && mouse.kind == MouseEventKind::Down(MouseButton::Left)
                        && !v.writing
                        && !v.help
                        && v.browser.is_none()
                        && v.finder.is_none()
                        && v.message.is_none()
                        && v.confirm.is_none()
                    {
                        picker = Some(repos::Picker::new(index, false, paths));
                    } else {
                        v.mouse(mouse, area, &tx);
                    }
                }
                Event::Key(key) => {
                    dirty = true;
                    if key.kind == KeyEventKind::Release {
                        continue;
                    }
                    if key.code == K::Char('c') && key.modifiers.contains(Mod::CONTROL) {
                        if !v.writing {
                            break;
                        } else {
                            continue;
                        }
                    }
                    if cloning {
                        continue;
                    }
                    // Handle this before any mode or text field can consume the key.
                    if key.code == K::Char('o') && key.modifiers == Mod::CONTROL {
                        picker
                            .get_or_insert_with(|| repos::Picker::new(index, false, paths))
                            .focus_recent(index, paths.len());
                        continue;
                    }
                    if let Some(menu) = &mut picker {
                        if menu.dismiss(key) {
                            if paths.is_empty() {
                                return Ok(repos::Action::Quit);
                            }
                            picker = None;
                        } else if !v.writing {
                            if let Some(action) = menu.input(key, paths.len()) {
                                return Ok(action);
                            }
                            if let Some((url, destination)) = menu.clone_request.take() {
                                v.writing = true;
                                cloning = true;
                                let send = tx.clone();
                                thread::spawn(move || {
                                    let _ = send.send(Reply::Cloned(git::remote::clone_into(
                                        &url,
                                        &destination,
                                    )));
                                });
                            }
                        }
                        continue;
                    }
                    if v.writing && v.browser.is_some() {
                        continue;
                    }
                    if v.help {
                        if matches!(key.code, K::Esc | K::Char('?')) {
                            v.help = false;
                        }
                        continue;
                    }
                    v.status.clear();
                    if let Some(browser) = &mut v.browser {
                        if let Some(action) = browser.input(key) {
                            v.browse(action, &tx);
                        }
                        continue;
                    }
                    if let Some(finder) = &mut v.finder {
                        if key.code == K::Esc {
                            v.finder = None;
                        } else {
                            finder.input(key);
                        }
                        continue;
                    }
                    if let Some(m) = v.message.as_mut() {
                        match key.code {
                            K::Esc => v.message = None,
                            K::Backspace => {
                                m.pop();
                            }
                            K::Char(c) => m.push(c),
                            K::Enter if !m.trim().is_empty() => {
                                let msg = v.message.take().unwrap();
                                v.writing = true;
                                let send = tx.clone();
                                let repo = v.repo.clone();
                                thread::spawn(move || {
                                    let _ = send.send(Reply::Write(git::commit(&repo, &msg)));
                                });
                            }
                            _ => {}
                        }
                        continue;
                    }
                    if let Some(action) = v.confirm.take() {
                        if key.code == K::Char('y') && key.modifiers.is_empty() {
                            v.write(action, &tx);
                        } else {
                            v.status = "Cancelled".into();
                        }
                        continue;
                    }

                    match key.code {
                        K::Char('q') if !v.writing => break,
                        K::PageDown => {
                            v.offset = (v.offset + 12).min(v.diff.lines.len().saturating_sub(1))
                        }
                        K::PageUp => v.offset = v.offset.saturating_sub(12),
                        K::Up | K::Down => {
                            v.active.pos = move_selection(v.active.pos, v.active.rows.len(), key)
                        }
                        K::Char('j') => {
                            v.active.pos =
                                (v.active.pos + 1).min(v.active.rows.len().saturating_sub(1))
                        }
                        K::Char('k') => v.active.pos = v.active.pos.saturating_sub(1),
                        K::Home => v.active.pos = 0,
                        K::End => v.active.pos = v.active.rows.len().saturating_sub(1),
                        _ if v.writing => v.status = "Waiting for Git".into(),
                        K::Esc => v.selection = Selection::default(),
                        K::Char('o' | 'n') if key.modifiers.is_empty() => {
                            picker =
                                Some(repos::Picker::new(index, key.code == K::Char('n'), paths));
                        }
                        K::Char('w') if key.modifiers.contains(Mod::CONTROL) => {
                            return Ok(repos::Action::Close(index));
                        }
                        K::Char(c @ '1'..='9') if key.modifiers.is_empty() => {
                            let target = c as usize - '1' as usize;
                            if target < paths.len() && target != index {
                                return Ok(repos::Action::Switch(target));
                            }
                        }
                        K::Char('v') if key.modifiers.is_empty() => {
                            v.selection.toggle_visual(&v.active.rows, v.active.pos)
                        }
                        K::Char('x') if key.modifiers.is_empty() => {
                            v.selection.toggle(&v.active.rows, v.active.pos)
                        }
                        K::Char('a') if key.modifiers.contains(Mod::CONTROL) => {
                            v.selection.replace(&v.active.rows)
                        }
                        K::Char('?') => v.help = true,
                        K::Char('R') => v.browse(Action::Load(Source::Remotes), &tx),
                        K::Char('b') if key.modifiers.is_empty() => {
                            v.browse(Action::Load(Source::Branches), &tx)
                        }
                        K::Char('s') if key.modifiers.is_empty() => {
                            v.browse(Action::Load(Source::Stashes), &tx)
                        }
                        K::Char('g') if key.modifiers.is_empty() => v.browse(
                            Action::Load(Source::History {
                                tip: "HEAD".into(),
                                label: v.head.clone(),
                                limit: 100,
                            }),
                            &tx,
                        ),
                        K::Char('t') if key.modifiers == Mod::CONTROL => {
                            if let Some((base, staged, selected)) = v.history.pop() {
                                v.focus(staged);
                                v.active.collapsed = base;
                                jump = selected;
                                refresh = true;
                            } else {
                                v.status = "No previous search location".into();
                            }
                        }
                        K::Char('[' | ']') => {
                            let forward = key.code == K::Char(']');
                            if let Some(offset) = v.diff.hunk(v.offset, forward) {
                                v.offset = offset;
                            } else {
                                v.status = if forward {
                                    "No next hunk"
                                } else {
                                    "No previous hunk"
                                }
                                .into();
                            }
                        }
                        K::Char('/') | K::Char('p')
                            if key.code == K::Char('/') || key.modifiers.contains(Mod::CONTROL) =>
                        {
                            search_id += 1;
                            v.finder = Some(Finder::default());
                            let (send, staged, id) = (tx.clone(), v.staged, search_id);
                            let repo = v.repo.clone();
                            thread::spawn(move || {
                                let result = git::changed_paths(&repo, staged).map(Finder::new);
                                let _ = send.send(Reply::Files(id, result));
                            });
                        }
                        K::Tab | K::BackTab => v.focus(!v.staged),
                        K::Char('r') => {
                            jump = v.item().map(|i| i.path.clone());
                            refresh = true;
                        }
                        K::Left | K::Backspace | K::Char('h') => {
                            if v.active.is_open(v.active.pos) {
                                v.selection.freeze();
                                tree::collapse(
                                    &mut v.active.rows,
                                    v.active.pos,
                                    &mut v.active.collapsed,
                                );
                            } else if let Some(parent) = tree::parent(&v.active.rows, v.active.pos)
                            {
                                v.active.pos = parent;
                            }
                        }
                        K::Right | K::Enter | K::Char('l') => {
                            v.open_folder(key.code == K::Enter, &tx)
                        }
                        K::Char('c') => v.message = Some(String::new()),
                        K::Char('d') if key.modifiers.is_empty() => {
                            if v.staged {
                                v.status = "Discard is for unstaged changes. Tab switches to the worktree.".into();
                            } else {
                                let items = v.selection.targets(v.item());
                                if !items.is_empty() {
                                    v.loading = true;
                                    let send = tx.clone();
                                    let repo = v.repo.clone();
                                    thread::spawn(move || {
                                        let plan = git::discard_plan(&repo, &items);
                                        let _ = send.send(Reply::Plan(items, plan));
                                    });
                                }
                            }
                        }
                        K::Char(' ') => {
                            let items = v.selection.targets(v.item());
                            if items.iter().any(|i| i.dir) {
                                v.confirm = Some(Confirmation::Change(items));
                            } else if !items.is_empty() {
                                v.write(Confirmation::Change(items), &tx);
                            }
                        }
                        _ => {}
                    }
                    if was_staged == v.staged && old != v.active.pos {
                        if !v.writing && !refresh {
                            v.selection.extend(&v.active.rows, v.active.pos);
                        }
                        v.active.viewport.reset();
                    }
                }
                _ => {}
            }
            changed = was_staged != v.staged || old != v.active.pos;
        }
        if changed {
            generation += 1;
            v.offset = 0;
            v.diff = Diff::default();
            pending = v
                .item()
                .filter(|x| !x.dir)
                .map(|_| Instant::now() + Duration::from_millis(75));
        }
        if !reading && pending.is_some_and(|t| t <= Instant::now()) {
            pending = None;
            if let Some(item) = v.item().cloned() {
                reading = true;
                let (send, stage, id) = (tx.clone(), v.staged, generation);
                let repo = v.repo.clone();
                thread::spawn(move || {
                    let diff = match git::preview(&repo, &item, stage) {
                        Ok(lines) if item.code == b'?' => Diff::source(lines, &item.path),
                        Ok(lines) => Diff::new(lines),
                        Err(error) => Diff::plain(vec![error]),
                    };
                    let _ = send.send(Reply::Preview(id, diff));
                });
            }
        }
    }
    Ok(repos::Action::Quit)
}

fn bench(repo: &std::path::Path) -> Result<()> {
    let mut term = Terminal::new(TestBackend::new(120, 40)).map_err(|e| e.to_string())?;
    for staged in [false, true] {
        let mut v = View {
            staged,
            ..View::default()
        };
        let mut base = PathBuf::new();
        for _ in 0..4 {
            let t = Instant::now();
            let rows = git::scan(repo, &base, staged)?;
            v.active.update(Ok(rows), staged);
            let load = t.elapsed();
            if v.active.rows.is_empty() {
                break;
            }
            term.draw(|f| v.draw(f)).map_err(|e| e.to_string())?;
            let first = t.elapsed();
            let mut frames = Vec::new();
            for i in 0..500 {
                v.active.pos = i % v.active.rows.len();
                let now = Instant::now();
                term.draw(|f| v.draw(f)).map_err(|e| e.to_string())?;
                frames.push(now.elapsed());
            }
            frames.sort();
            println!(
                "staged={staged} {:?} rows={} model={load:?} first={first:?} render_p95={:?}",
                base,
                v.active.rows.len(),
                frames[474]
            );
            if !v.active.rows[0].dir {
                break;
            }
            base = v.active.rows[0].path.clone();
            v.active.pos = 0;
        }
    }
    Ok(())
}
struct MouseCapture;

impl Drop for MouseCapture {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture);
    }
}

fn main() -> Result<()> {
    const USAGE: &str = "Usage: gtui [--] [DIRECTORY ...]\n       gtui --bench [--] [DIRECTORY]";
    let mut directories = Vec::new();
    let mut benchmark = false;
    let mut options = true;
    for arg in std::env::args_os().skip(1) {
        if options && arg == "--" {
            options = false;
        } else if options && arg == "--bench" {
            benchmark = true;
        } else if options && arg == "--syntax-licenses" {
            print!("{}", two_face::acknowledgement::listing().to_md());
            return Ok(());
        } else if options && (arg == "--version" || arg == "-V") {
            println!("Swiftree {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        } else if options && (arg == "--help" || arg == "-h") {
            println!("{APP_TITLE}\n{USAGE}\n       gtui --version | -V | --syntax-licenses\nOpen Git worktrees, defaulting to the current repository or the recent list.\nCtrl+O  repositories (c to clone)    R  remotes    n  open path    Ctrl+W  close");
            return Ok(());
        } else if options && arg.as_encoded_bytes().starts_with(b"-") {
            return Err(format!(
                "Unknown option: {}. {USAGE}",
                arg.to_string_lossy()
            ));
        } else {
            directories.push(PathBuf::from(arg));
        }
    }
    if benchmark && directories.len() > 1 {
        return Err(USAGE.into());
    }
    let roots = if directories.is_empty() {
        use std::io::IsTerminal;
        match git::root(std::path::Path::new(".")) {
            Ok(root) => vec![root],
            Err(_) if !benchmark && io::stdin().is_terminal() && io::stdout().is_terminal() => {
                Vec::new()
            }
            Err(error) => return Err(error),
        }
    } else {
        repos::roots(&directories)?
    };
    if benchmark {
        return bench(&roots[0]);
    }
    let mut terminal = ratatui::init();
    let result = {
        let _capture = MouseCapture;
        execute!(io::stdout(), EnableMouseCapture).and_then(|_| ui(&mut terminal, roots))
    };
    ratatui::restore();
    result.map_err(|e| e.to_string())
}

#[cfg(test)]
mod pane_tests {
    use super::*;

    fn file(name: &str) -> Item {
        Item {
            path: name.into(),
            code: b'M',
            dir: false,
            count: 1,
        }
    }

    #[test]
    fn staged_count_includes_collapsed_files_without_double_counting_children() {
        let mut view = View::default();
        view.active.update(Ok(vec![file("pending.rs")]), false);
        let folder = Item {
            dir: true,
            count: 2,
            ..file("src")
        };
        view.other.update(Ok(vec![folder, file("README.md")]), true);
        let mut term = Terminal::new(TestBackend::new(92, 18)).unwrap();
        for expanded in [false, true] {
            if expanded {
                view.focus(true);

                view.active
                    .rows
                    .splice(1..1, [file("src/a.rs"), file("src/b.rs")]);
            }
            let frame = term.draw(|f| view.draw(f)).unwrap();
            let screen: String = frame
                .buffer
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(screen.contains(APP_TITLE));
            assert!(screen.contains("Staged (3)"));
            assert!(screen.contains("pending.rs"));
            assert!(screen.contains("README.md"));
            assert_eq!(screen.contains("a.rs"), expanded);
            assert_eq!(screen.contains("▶ Staged"), expanded);
        }
    }

    #[test]
    fn inactive_scroll_preserves_marks_and_click_switches_context() {
        let mut view = View::default();
        view.active
            .update(Ok(vec![file("one"), file("two")]), false);
        view.active.pos = 1;
        view.selection.toggle(&view.active.rows, 1);
        view.other.update(
            Ok((0..20).map(|n| file(&format!("file-{n}"))).collect()),
            true,
        );
        let (tx, _) = mpsc::channel();
        let area = Rect::new(0, 0, 100, 24);
        let mut mouse = MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 3,
            row: 13,
            modifiers: Mod::NONE,
        };
        view.mouse(mouse, area, &tx);
        assert!(!view.staged);
        assert_eq!(view.selection.len(), 1);
        mouse.kind = MouseEventKind::Down(MouseButton::Left);
        view.mouse(mouse, area, &tx);
        assert!(view.staged);
        assert_eq!(view.item().unwrap().path, PathBuf::from("file-3"));
        assert_eq!(view.selection.len(), 0);
        view.focus(false);
        assert_eq!(view.item().unwrap().path, PathBuf::from("two"));
    }
    #[test]
    fn narrow_shortcuts_and_preview_follow_the_active_pane() {
        let mut v = View::default();
        v.active.update(
            Ok(vec![file(
                "project/非常长的文件夹名称/deeply/nested/src/main.rs",
            )]),
            false,
        );
        v.other.update(Ok(vec![file("lib.rs")]), true);
        v.repo_label = "1/2 long-repository-name".to_owned();
        v.head = "feature/very-long-branch-name".to_owned();
        v.writing = true;
        for width in [48, 60, 80, 120] {
            let header = v.header(width);
            assert!(header.to_string().contains("WORKTREE · WRITING"));
            assert!(header.to_string().contains("BRANCH feature"));
            assert!(header.width() <= width as usize);
        }
        v.writing = false;
        let mut term = Terminal::new(TestBackend::new(60, 16)).unwrap();
        for (action, filename) in [("Space stage", "src/main.rs"), ("Space unstage", "lib.rs")] {
            let frame = term.draw(|f| v.draw(f)).unwrap();
            let screen: String = frame
                .buffer
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(screen.contains(filename));
            assert!(screen.contains("? help · q quit"));
            assert!(screen.contains(action));
            assert!(v.shortcuts(60).chars().count() <= 60);
            v.focus(true);
        }
    }
}
