use crate::pointer;
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph},
};
use std::path::PathBuf;

struct Entry {
    path: PathBuf,
    key: String,
}

#[derive(Default)]
pub struct Finder {
    files: Vec<Entry>,
    matches: Vec<usize>,
    query: String,
    pos: usize,
    viewport: pointer::Viewport,
    pub ready: bool,
    pub submitted: bool,
}

impl Finder {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        let files = paths
            .into_iter()
            .map(|path| Entry {
                key: path.to_string_lossy().to_lowercase(),
                path,
            })
            .collect();
        Self {
            files,
            ready: true,
            ..Self::default()
        }
    }

    pub fn populate(&mut self, index: Self) {
        self.files = index.files;
        self.ready = true;
        self.filter();
    }

    pub fn refresh(&mut self, index: Self) {
        let selected = self.selected();
        self.populate(index);
        if let Some(path) = selected {
            self.pos = self
                .matches
                .iter()
                .position(|&i| self.files[i].path == path)
                .unwrap_or(0);
        }
    }

    fn filter(&mut self) {
        self.viewport.reset();
        self.pos = 0;
        self.matches.clear();
        let query = self.query.to_lowercase();
        let mut partial = Vec::new();
        let mut fuzzy = Vec::new();
        for (i, file) in self.files.iter().enumerate() {
            let name = file.key.rsplit('/').next().unwrap();
            if name == query {
                self.matches.push(i);
            } else if file.key.contains(&query) {
                partial.push(i);
            } else {
                let mut chars = file.key.chars();
                if query.chars().all(|c| chars.any(|ch| ch == c)) {
                    fuzzy.push(i);
                }
            }
        }
        self.matches.extend(partial);
        self.matches.extend(fuzzy);
    }

    pub fn input(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Down => {
                self.viewport.reset();
                self.pos = crate::move_selection(self.pos, self.matches.len(), key)
            }
            KeyCode::Char(c) => {
                self.query.push(c);
                self.filter();
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.filter();
            }
            KeyCode::Enter => self.submitted = true,
            _ => {}
        }
    }

    pub fn selected(&self) -> Option<PathBuf> {
        self.matches
            .get(self.pos)
            .map(|&i| self.files[i].path.clone())
    }

    pub fn mouse(&mut self, mouse: MouseEvent, body: Rect) {
        if let Some(pos) = self
            .viewport
            .select(mouse, body, self.pos, self.matches.len())
        {
            self.pos = pos;
            self.submitted = mouse.kind == MouseEventKind::Down(MouseButton::Left);
        }
    }

    pub fn draw(&self, f: &mut Frame) {
        let [header, body, footer] = pointer::sections(f.area());
        let title = format!(" Find file / {}▏", self.query);
        f.render_widget(Paragraph::new(title).black().on_cyan(), header);
        let status = if !self.ready {
            "Scanning changes…".into()
        } else if self.matches.is_empty() {
            "No matches".into()
        } else {
            format!("{} of {}", self.pos + 1, self.matches.len())
        };
        let height = body.height.saturating_sub(2) as usize;
        let start = self.viewport.start(self.pos, self.matches.len(), height);
        let lines: Vec<Line> = self
            .matches
            .iter()
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(i, &id)| {
                let path: String = self.files[id]
                    .path
                    .to_string_lossy()
                    .chars()
                    .map(|c| if c.is_control() { '�' } else { c })
                    .collect();
                let line = Line::from(path);
                if i == self.pos {
                    line.black().on_cyan()
                } else {
                    line
                }
            })
            .collect();
        f.render_widget(
            Paragraph::new(lines).block(Block::bordered().title(status)),
            body,
        );
        f.render_widget(
            Paragraph::new(" ↑/↓ select · Shift+↑/↓ move 10 · Enter/click jump · Esc cancel")
                .yellow(),
            footer,
        );
    }
}

#[test]
fn rank_exact_then_substring_then_fuzzy() {
    let mut finder = Finder::default();
    finder.populate(Finder::new(vec![
        "myfile.rs".into(),
        "dir/file".into(),
        "final_example".into(),
    ]));
    for c in "FILE".chars() {
        finder.input(KeyCode::Char(c).into());
    }
    assert_eq!(finder.selected(), Some("dir/file".into()));
    finder.input(KeyCode::Down.into());
    assert_eq!(finder.selected(), Some("myfile.rs".into()));
    finder.input(KeyCode::Down.into());
    assert_eq!(finder.selected(), Some("final_example".into()));
    finder.input(KeyCode::Char('z').into());
    assert_eq!(finder.selected(), None);
    finder.input(KeyCode::Backspace.into());
    assert_eq!(finder.selected(), Some("dir/file".into()));
}

#[test]
fn search_large_index_with_early_input() {
    let mut finder = Finder::default();
    for c in "f99999.h".chars() {
        finder.input(KeyCode::Char(c).into());
    }
    let paths = (0..100_000)
        .map(|i| PathBuf::from(format!("sdk/{}/f{i}.h", i / 100)))
        .collect();
    finder.populate(Finder::new(paths));
    assert_eq!(finder.selected(), Some("sdk/999/f99999.h".into()));
}
