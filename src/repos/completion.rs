use super::{expand_home, resolve, Action};
use crate::pointer;
use crossterm::event::{
    KeyCode as K, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

fn directories(parent: &Path) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(parent)?.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() && !(kind.is_symlink() && entry.path().is_dir()) {
            continue;
        }
        if let Ok(name) = entry.file_name().into_string() {
            if !name.chars().any(char::is_control) {
                names.push(name);
            }
        }
    }
    names.sort_unstable();
    Ok(names)
}

#[derive(Default)]
pub(super) struct PathInput {
    text: String,
    parent: PathBuf,
    names: Vec<String>,
    matches: Vec<usize>,
    selected: Option<usize>,
    viewport: pointer::Viewport,
    scan: Option<mpsc::Receiver<io::Result<Vec<String>>>>,
    error: String,
}

impl PathInput {
    pub fn new() -> Self {
        let mut input = Self::default();
        input.refresh();
        input
    }

    fn split(&self) -> (&str, &str) {
        self.text
            .split_at(self.text.rfind('/').map_or(0, |i| i + 1))
    }

    fn refresh(&mut self) {
        self.selected = None;
        self.viewport.reset();
        self.matches.clear();
        let (prefix, _) = self.split();
        let parent = expand_home(Path::new(if prefix.is_empty() { "." } else { prefix }));
        if self.parent != parent {
            self.parent = parent.clone();
            self.names.clear();
            // Dropping the old receiver prevents stale suggestions after a path change.
            let (tx, rx) = mpsc::channel();
            self.scan = Some(rx);
            thread::spawn(move || {
                let _ = tx.send(directories(&parent));
            });
        } else if self.scan.is_none() {
            self.filter();
        }
    }

    fn filter(&mut self) {
        let prefix = self.split().1;
        let first = self.names.partition_point(|name| name.as_str() < prefix);
        self.matches = (first..self.names.len())
            .take_while(|&i| self.names[i].starts_with(prefix))
            .filter(|&i| !prefix.is_empty() || !self.names[i].starts_with('.'))
            .collect();
    }

    pub fn busy(&self) -> bool {
        self.scan.is_some()
    }

    pub fn poll(&mut self, wait: bool) -> bool {
        let Some(rx) = &self.scan else {
            return false;
        };
        let result = if wait {
            match rx.recv_timeout(Duration::from_millis(75)) {
                Err(mpsc::RecvTimeoutError::Timeout) => return false,
                other => other.ok(),
            }
        } else {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return false,
                other => other.ok(),
            }
        };
        self.scan = None;
        match result {
            Some(Ok(names)) => {
                self.names = names;
                self.filter();
            }
            other => {
                self.parent.clear();
                self.error = match other {
                    Some(Err(e)) => format!(" Cannot list folders: {e}"),
                    _ => " Cannot list folders".into(),
                };
            }
        }
        true
    }

    fn candidate(&self, pos: usize) -> String {
        format!("{}{}/", self.split().0, self.names[self.matches[pos]])
    }

    fn complete(&mut self) {
        if let Some(pos) = self.selected {
            self.text = self.candidate(pos);
        } else if self.text == "~" || matches!(self.split().1, "." | "..") {
            self.text.push('/');
        } else if self.matches.len() == 1 {
            self.text = self.candidate(0);
        } else if let (Some(&a), Some(&b)) = (self.matches.first(), self.matches.last()) {
            // The first and last sorted matches delimit the shared prefix.
            let common: String = self.names[a]
                .chars()
                .zip(self.names[b].chars())
                .take_while(|(a, b)| a == b)
                .map(|(c, _)| c)
                .collect();
            let typed = self.split().1.len();
            if common.len() == typed {
                self.selected = Some(0);
                return;
            }
            self.text.push_str(&common[typed..]);
        } else {
            self.error = " No matching directories".into();
            self.parent.clear();
        }
        self.refresh();
    }

    pub fn input(&mut self, key: KeyEvent) -> Option<Action> {
        self.error.clear();
        if matches!(key.code, K::Tab | K::BackTab | K::Up | K::Down) {
            // A completion key can arrive before the first listing is ready.
            self.poll(true);
            if self.busy() {
                self.error = " Still reading this folder. Try again when the list appears.".into();
                return None;
            }
        }
        match key.code {
            K::Tab => {
                self.complete();
                return None;
            }
            K::BackTab | K::Up | K::Down => {
                let count = self.matches.len();
                if count > 0 {
                    let next = match (self.selected, key.code) {
                        (None, K::Down) => 0,
                        (Some(pos), K::Down) => (pos + 1) % count,
                        (Some(pos), _) if pos > 0 => pos - 1,
                        _ => count - 1,
                    };
                    self.selected = Some(next);
                    self.viewport.reset();
                }
                return None;
            }
            K::Enter => {
                let path = self
                    .selected
                    .map(|pos| self.candidate(pos))
                    .unwrap_or_else(|| self.text.clone());
                if !path.is_empty() {
                    match resolve(Path::new(&path)) {
                        Ok(root) => return Some(Action::Open(root)),
                        Err(e) => self.error = e,
                    }
                }
                return None;
            }
            K::Backspace => {
                self.text.pop();
            }
            K::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => self.text.clear(),
            K::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control() =>
            {
                self.text.push(c)
            }
            _ => return None,
        }
        self.refresh();
        None
    }

    pub fn mouse(&mut self, mouse: MouseEvent, body: Rect) {
        if let Some(pos) =
            self.viewport
                .select(mouse, body, self.selected.unwrap_or(0), self.matches.len())
        {
            self.selected = Some(pos);
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                self.error.clear();
                self.complete();
            }
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn draw(&self, f: &mut Frame, cloning: bool) {
        let [top, body, bottom] = pointer::sections(f.area());
        let label = if cloning {
            "Clone into new directory"
        } else {
            "Open repository"
        };
        let header = Line::from(format!(" {label} > {}▏", self.text));
        let scroll = header.width().saturating_sub(top.width as usize) as u16;
        f.render_widget(
            Paragraph::new(header).scroll((0, scroll)).black().on_cyan(),
            top,
        );
        let height = body.height.saturating_sub(2) as usize;
        let start = self
            .viewport
            .start(self.selected.unwrap_or(0), self.matches.len(), height);
        let lines: Vec<Line> = self
            .matches
            .iter()
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(i, &idx)| {
                let line = Line::from(format!(" {}/", self.names[idx]));
                if self.selected == Some(i) {
                    line.black().on_cyan()
                } else {
                    line
                }
            })
            .collect();
        let title = if self.busy() {
            " Loading folders… ".into()
        } else {
            format!(" {} matching folders ", self.matches.len())
        };
        f.render_widget(
            Paragraph::new(lines).block(Block::bordered().title(title)),
            body,
        );
        let hint = if cloning && self.error.is_empty() {
            " Tab complete parent · Enter clone into typed path · Esc cancel"
        } else if self.error.is_empty() {
            " Tab complete · ↑/↓ select · Enter open · Ctrl+U clear · Esc cancel"
        } else {
            &self.error
        };
        f.render_widget(Paragraph::new(hint).yellow(), bottom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(text: &str) -> PathInput {
        let mut input = PathInput {
            text: text.to_owned(),
            names: vec![
                ".hidden".into(),
                "alpha one".into(),
                "alpha two".into(),
                "开发".into(),
            ],
            parent: PathBuf::from("."),
            ..PathInput::default()
        };
        input.refresh();
        input
    }

    #[test]
    fn shared_prefix_and_selection_preserve_spaces() {
        let mut input = prompt("al");
        input.input(K::Tab.into());
        assert_eq!(input.text, "alpha ");
        input.input(K::Down.into());
        input.input(K::Down.into());
        input.input(K::Tab.into());
        assert_eq!(input.text, "alpha two/");
    }

    #[test]
    fn editing_clears_selection_and_dot_reveals_hidden_folders() {
        let mut input = prompt("");
        assert_eq!(input.matches.len(), 3);
        input.input(K::Up.into());
        assert_eq!(input.selected, Some(2));
        input.input(K::Char('.').into());
        assert_eq!(input.selected, None);
        assert_eq!(input.candidate(0), ".hidden/");
        input.input(K::Backspace.into());
        input.input(K::Char('开').into());
        input.input(K::Tab.into());
        assert_eq!(input.text, "开发/");
    }

    #[test]
    fn list_only_directories_and_follow_symlinks() {
        let base = std::env::temp_dir().join(format!("swiftree-complete-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        fs::create_dir(base.join("folder")).unwrap();
        fs::write(base.join("file"), "").unwrap();
        std::os::unix::fs::symlink("folder", base.join("link")).unwrap();
        assert_eq!(directories(&base).unwrap(), ["folder", "link"]);
        fs::remove_dir_all(base).unwrap();
    }
}
