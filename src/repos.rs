mod completion;
pub mod recent;
use crate::{git, move_selection, pointer, View};
use completion::PathInput;
use crossterm::event::{KeyCode as K, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph},
};
use std::path::{Path, PathBuf};

pub enum Action {
    Switch(usize),
    Open(PathBuf),
    Close(usize),
    Quit,
}

fn expand_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(suffix), Some(home)) => PathBuf::from(home).join(suffix),
        _ => path.to_owned(),
    }
}

pub fn resolve(path: &Path) -> git::Result<PathBuf> {
    git::root(&expand_home(path)).map_err(|e| format!("Cannot open {path:?}: {e}"))
}

pub fn roots(directories: &[PathBuf]) -> git::Result<Vec<PathBuf>> {
    let mut roots = Vec::new();
    for path in directories {
        let root = resolve(path)?;
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    Ok(roots)
}

pub struct Workspace {
    views: Vec<View>,
    active: usize,
}

impl Workspace {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        let views = roots
            .into_iter()
            .map(|repo| View {
                repo,
                ..View::default()
            })
            .collect();
        Self { views, active: 0 }
    }

    pub fn current(&mut self) -> (&mut View, Vec<PathBuf>, usize) {
        let paths = self.views.iter().map(|v| v.repo.clone()).collect();
        (&mut self.views[self.active], paths, self.active)
    }

    pub fn apply(&mut self, action: Action) -> bool {
        match action {
            Action::Quit => return false,
            Action::Switch(index) => self.active = index,
            Action::Open(repo) => {
                self.active = self
                    .views
                    .iter()
                    .position(|v| v.repo == repo)
                    .unwrap_or_else(|| {
                        self.views.push(View {
                            repo,
                            ..View::default()
                        });
                        self.views.len() - 1
                    });
            }
            Action::Close(index) => {
                self.views.remove(index);
                if self.views.is_empty() {
                    return false;
                }
                if index < self.active {
                    self.active -= 1;
                }
                self.active = self.active.min(self.views.len() - 1);
            }
        }
        true
    }
}

enum Input {
    Open(PathInput),
    Url(String),
    Destination(String, PathInput),
}

impl Input {
    fn path(&mut self) -> Option<&mut PathInput> {
        match self {
            Self::Open(path) | Self::Destination(_, path) => Some(path),
            _ => None,
        }
    }
}

pub struct Picker {
    pub clone_request: Option<(String, PathBuf)>,
    recent: Vec<PathBuf>,
    status: String,
    pos: usize,
    input: Option<Input>,
    paused_input: Option<Input>,
    viewport: pointer::Viewport,
}

impl Picker {
    pub fn new(current: usize, open: bool, paths: &[PathBuf]) -> Self {
        let mut status = String::new();
        let mut recent = recent::list().unwrap_or_else(|err| {
            status = format!(" Cannot read recent repositories: {err}");
            Vec::new()
        });
        recent.retain(|path| !paths.contains(path));
        Self {
            recent,
            status,
            pos: current,
            input: open.then(|| Input::Open(PathInput::new())),
            clone_request: None,
            paused_input: None,
            viewport: Default::default(),
        }
    }

    pub fn focus_recent(&mut self, current: usize, open: usize) {
        if let Some(input) = self.input.take() {
            self.paused_input = Some(input);
        }
        self.pos = if self.recent.is_empty() {
            current
        } else {
            open
        };
        self.viewport.reset();
    }

    pub fn poll(&mut self) -> bool {
        self.input
            .as_mut()
            .and_then(Input::path)
            .is_some_and(|input| input.poll(false))
    }

    pub fn busy(&self) -> bool {
        matches!(&self.input, Some(Input::Open(path) | Input::Destination(_,path)) if path.busy())
    }

    pub fn clone_failed(&mut self, error: String) {
        self.status = error;
    }

    fn activate(&mut self, open: usize) -> Option<Action> {
        if self.pos < open {
            return Some(Action::Switch(self.pos));
        }
        let path = self.recent.get(self.pos - open)?;
        match git::root(path) {
            Ok(root) if root == *path => Some(Action::Open(root)),
            _ => {
                // Never silently open a parent repository if this worktree was removed.
                self.status = " Worktree unavailable · x forget · n open a different path".into();
                None
            }
        }
    }

    pub fn input(&mut self, key: KeyEvent, open: usize) -> Option<Action> {
        self.status.clear();
        let count = open + self.recent.len();
        if let Some(input) = &mut self.input {
            if key.code == K::Esc {
                self.input = None;
                return None;
            }
            match input {
                Input::Open(path) => return path.input(key),
                Input::Url(url) => match key.code {
                    K::Enter => match git::remote::validate_url(url) {
                        Ok(()) => {
                            self.input =
                                Some(Input::Destination(std::mem::take(url), PathInput::new()))
                        }
                        Err(e) => self.status = e,
                    },
                    K::Char(c) if !c.is_control() => url.push(c),
                    K::Backspace => {
                        url.pop();
                    }
                    _ => {}
                },
                Input::Destination(url, path) => {
                    if key.code == K::Enter {
                        if path.text().is_empty() {
                            self.status = "Type a new destination directory".into();
                        } else {
                            self.clone_request =
                                Some((url.clone(), expand_home(Path::new(path.text()))));
                        }
                    } else {
                        path.input(key);
                    }
                }
            }
            return None;
        }
        self.viewport.reset();
        match key.code {
            K::Up | K::Down => self.pos = move_selection(self.pos, count, key),
            K::Char('j') => self.pos = (self.pos + 1).min(count.saturating_sub(1)),
            K::Char('k') => self.pos = self.pos.saturating_sub(1),
            K::Esc | K::Char('q') => self.input = self.paused_input.take(),
            K::Char('n') => self.input = Some(Input::Open(PathInput::new())),
            K::Char('c') => self.input = Some(Input::Url(String::new())),
            K::Enter => return self.activate(open),
            K::Char('w') if self.pos < open => return Some(Action::Close(self.pos)),
            K::Char('x') if self.pos >= open && self.pos < count => {
                let index = self.pos - open;
                match recent::forget(&self.recent[index]) {
                    Ok(()) => {
                        self.recent.remove(index);
                        self.pos = self.pos.min(count.saturating_sub(2));
                    }
                    Err(err) => self.status = format!(" Cannot update recent repositories: {err}"),
                }
            }
            K::Char(c @ '1'..='9') if (c as usize - '0' as usize) <= open => {
                return Some(Action::Switch(c as usize - '1' as usize))
            }
            _ => {}
        }
        None
    }

    pub fn dismiss(&self, key: KeyEvent) -> bool {
        self.input.is_none()
            && self.paused_input.is_none()
            && matches!(key.code, K::Esc | K::Char('q'))
    }

    pub fn mouse(&mut self, mouse: MouseEvent, area: Rect, count: usize) -> Option<Action> {
        let [_, body, _] = pointer::sections(area);
        if let Some(input) = &mut self.input {
            if let Some(path) = input.path() {
                path.mouse(mouse, body);
            }
            return None;
        }
        self.status.clear();
        self.pos = self
            .viewport
            .select(mouse, body, self.pos, count + self.recent.len())?;
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            return self.activate(count);
        }
        None
    }

    pub fn draw(&self, f: &mut Frame, paths: &[PathBuf], active: usize) {
        let [top, body, bottom] = pointer::sections(f.area());
        if let Some(input) = &self.input {
            match input {
                Input::Open(path) => path.draw(f, false),
                Input::Destination(_, path) => path.draw(f, true),
                Input::Url(url) => {
                    let line = Line::from(format!(" Clone URL or local path > {url}▏"));
                    let scroll = line.width().saturating_sub(top.width as usize) as u16;
                    f.render_widget(
                        Paragraph::new(line).scroll((0, scroll)).black().on_cyan(),
                        top,
                    );
                    f.render_widget(
                        Paragraph::new(
                            " Use an SSH or HTTPS URL without credentials, or a local Git path.",
                        ),
                        body,
                    );
                    f.render_widget(
                        Paragraph::new(" Enter choose destination · Esc cancel").yellow(),
                        bottom,
                    );
                }
            }
            if !self.status.is_empty() {
                f.render_widget(ratatui::widgets::Clear, bottom);
                f.render_widget(Paragraph::new(self.status.as_str()).yellow(), bottom);
            }
            return;
        }
        let header = format!(
            " {} / Open repositories · {}    Recent · {}",
            crate::APP_TITLE,
            paths.len(),
            self.recent.len()
        );
        f.render_widget(Paragraph::new(header).black().on_cyan(), top);
        let height = body.height.saturating_sub(2) as usize;
        let start = self
            .viewport
            .start(self.pos, paths.len() + self.recent.len(), height);
        let mut lines: Vec<Line> = paths
            .iter()
            .chain(&self.recent)
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(i, path)| {
                let marker = if i >= paths.len() {
                    "  Recent".to_owned()
                } else {
                    format!(" {} {:>2}   ", if i == active { "▶" } else { " " }, i + 1)
                };
                let display: String = path
                    .to_string_lossy()
                    .chars()
                    .map(|c| if c.is_control() { '�' } else { c })
                    .collect();
                let line = Line::from(format!("{marker}  {}   {display}", git::label(path)));
                if i == self.pos {
                    line.black().on_cyan()
                } else {
                    line
                }
            })
            .collect();
        if paths.is_empty() && self.recent.is_empty() {
            lines.push(" No recent repositories. Press n to open a path or c to clone.".into());
        }
        f.render_widget(
            Paragraph::new(lines).block(Block::bordered().title(" Local worktrees ")),
            body,
        );
        let hint = if !self.status.is_empty() {
            &self.status
        } else if self.pos < paths.len() {
            " ↑/↓ select · Enter switch · n open · c clone · w close · Esc back"
        } else {
            " ↑/↓ select · Enter reopen · n open · c clone · x forget · Esc back"
        };
        f.render_widget(Paragraph::new(hint).yellow(), bottom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_shortcut_focuses_first_recent_and_restores_path_input() {
        let mut picker = Picker {
            recent: vec!["one".into(), "two".into()],
            status: String::new(),
            pos: 1,
            input: Some(Input::Open(PathInput::default())),
            clone_request: None,
            paused_input: None,
            viewport: Default::default(),
        };
        picker.focus_recent(1, 3);
        assert_eq!(picker.pos, 3);
        assert!(picker.input.is_none());
        assert!(!picker.dismiss(K::Esc.into()));
        picker.input(K::Esc.into(), 3);
        assert!(picker.input.is_some());
        picker.input(K::Esc.into(), 3);
        picker.recent.clear();
        picker.focus_recent(1, 3);
        assert_eq!(picker.pos, 1);
        assert!(picker.dismiss(K::Esc.into()));
    }

    #[test]
    fn switch_reopen_and_close_keep_the_right_worktree() {
        let mut workspace = Workspace::new(vec!["one".into(), "two".into()]);
        workspace.current().0.focus(true);
        assert!(workspace.apply(Action::Open("three".into())));
        assert_eq!(workspace.current().2, 2);
        assert!(workspace.apply(Action::Open("one".into())));
        assert_eq!(workspace.current().1.len(), 3);
        assert!(workspace.current().0.staged);
        assert!(workspace.apply(Action::Switch(1)));
        assert!(!workspace.current().0.staged);
        assert!(workspace.apply(Action::Close(0)));
        assert_eq!(workspace.current().0.repo, Path::new("two"));
        assert!(workspace.apply(Action::Close(0)));
        assert_eq!(workspace.current().0.repo, Path::new("three"));
        assert!(!workspace.apply(Action::Close(0)));
    }

    #[test]
    fn same_relative_paths_in_separate_repositories_stay_isolated() {
        use std::fs;
        let base = std::env::temp_dir().join(format!("swiftree-isolation-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let first = base.join("one");
        let second = base.join("second repo");
        for path in [&first, &second] {
            fs::create_dir_all(path.join("src")).unwrap();
            git::init_test_repo(path);
            fs::write(path.join("src/file"), git::label(path)).unwrap();
        }
        let discovered = roots(&[first.clone(), first.join("src"), second.clone()]).unwrap();
        assert_eq!(discovered.len(), 2);
        let item = git::scan(&first, Path::new("src"), false)
            .unwrap()
            .remove(0);
        let items = std::slice::from_ref(&item);
        std::thread::scope(|scope| {
            let preview = scope.spawn(|| git::preview(&first, &item, false).unwrap());
            assert!(git::change_many(&second, items, false).failed.is_empty());
            assert_eq!(preview.join().unwrap(), ["one"]);
        });
        assert!(git::changed_paths(&first, true).unwrap().is_empty());
        assert_eq!(
            git::changed_paths(&second, true).unwrap(),
            [Path::new("src/file")]
        );
        let plan = git::discard_plan(&first, items).unwrap();
        assert!(git::discard(&first, items, &plan)
            .unwrap()
            .failed
            .is_empty());
        assert!(!first.join("src/file").exists());
        assert_eq!(
            fs::read_to_string(second.join("src/file")).unwrap(),
            "second repo"
        );
        fs::remove_dir_all(base).unwrap();
    }
}
