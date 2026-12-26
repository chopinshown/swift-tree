use crate::{git, move_selection, pointer, View};
use crossterm::event::{
    KeyCode as K, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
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

pub fn resolve(path: &Path) -> git::Result<PathBuf> {
    let expanded = match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(suffix), Some(home)) => PathBuf::from(home).join(suffix),
        _ => path.to_owned(),
    };
    git::root(&expanded).map_err(|e| format!("Cannot open {path:?}: {e}"))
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

pub struct Picker {
    pos: usize,
    input: Option<String>,
    error: String,
    viewport: pointer::Viewport,
}

impl Picker {
    pub fn new(current: usize, open: bool) -> Self {
        Self {
            pos: current,
            input: open.then(String::new),
            error: String::new(),
            viewport: Default::default(),
        }
    }

    pub fn input(&mut self, key: KeyEvent, count: usize) -> Option<Action> {
        self.error.clear();
        if let Some(path) = &mut self.input {
            match key.code {
                K::Esc => self.input = None,
                K::Enter if !path.is_empty() => match resolve(Path::new(path)) {
                    Ok(root) => return Some(Action::Open(root)),
                    Err(e) => self.error = e,
                },
                K::Backspace => {
                    path.pop();
                }
                K::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => path.clear(),
                K::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    path.push(c)
                }
                _ => {}
            }
            return None;
        }
        self.viewport.reset();
        match key.code {
            K::Up | K::Down => self.pos = move_selection(self.pos, count, key),
            K::Char('j') => self.pos = (self.pos + 1).min(count - 1),
            K::Char('k') => self.pos = self.pos.saturating_sub(1),
            K::Char('n') => self.input = Some(String::new()),
            K::Enter => return Some(Action::Switch(self.pos)),
            K::Char('w') => return Some(Action::Close(self.pos)),
            K::Char(c @ '1'..='9') if (c as usize - '0' as usize) <= count => {
                return Some(Action::Switch(c as usize - '1' as usize))
            }
            _ => {}
        }
        None
    }

    pub fn dismiss(&self, key: KeyEvent) -> bool {
        self.input.is_none() && matches!(key.code, K::Esc | K::Char('q'))
    }

    pub fn mouse(&mut self, mouse: MouseEvent, area: Rect, count: usize) -> Option<Action> {
        if self.input.is_some() {
            return None;
        }
        let [_, body, _] = pointer::sections(area);
        self.pos = self.viewport.select(mouse, body, self.pos, count)?;
        (mouse.kind == MouseEventKind::Down(MouseButton::Left)).then_some(Action::Switch(self.pos))
    }

    pub fn draw(&self, f: &mut Frame, paths: &[PathBuf], active: usize) {
        let [top, body, bottom] = pointer::sections(f.area());
        let header = if let Some(path) = &self.input {
            format!(" Open repository > {path}▏")
        } else {
            format!(" Open repositories · {}", paths.len())
        };
        f.render_widget(Paragraph::new(header).black().on_cyan(), top);
        let height = body.height.saturating_sub(2) as usize;
        let start = self.viewport.start(self.pos, paths.len(), height);
        let lines: Vec<Line> = paths
            .iter()
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(i, path)| {
                let marker = if i == active { "▶" } else { " " };
                let display: String = path
                    .to_string_lossy()
                    .chars()
                    .map(|c| if c.is_control() { '�' } else { c })
                    .collect();
                let line = Line::from(format!(
                    " {marker} {:>2}  {}   {display}",
                    i + 1,
                    git::label(path)
                ));
                if i == self.pos {
                    line.black().on_cyan()
                } else {
                    line
                }
            })
            .collect();
        f.render_widget(
            Paragraph::new(lines).block(Block::bordered().title(" Local worktrees ")),
            body,
        );
        let hint = if !self.error.is_empty() {
            self.error.as_str()
        } else if self.input.is_some() {
            " Enter open · Ctrl+U clear · Esc cancel · Paths relative to launch directory"
        } else {
            " ↑/↓ select · Enter switch · n open · w close · Esc back"
        };
        f.render_widget(Paragraph::new(hint).yellow(), bottom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
