use crate::{
    file_style,
    git::{self, Item},
    pointer,
    selection::Selection,
    tree,
};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph},
};

#[derive(Default)]
pub struct Pane {
    pub collapsed: tree::Collapsed,
    pub rows: Vec<Item>,
    pub pos: usize,
    pub viewport: pointer::Viewport,
    error: Option<String>,
    staged_count: usize,
}

impl Pane {
    pub fn is_open(&self, pos: usize) -> bool {
        self.rows.get(pos).is_some_and(|item| {
            item.dir
                && self
                    .rows
                    .get(pos + 1)
                    .is_some_and(|child| child.path.starts_with(&item.path))
        })
    }

    // A folder's next sibling follows its entire subtree, not its first child.
    fn guide(&self, pos: usize) -> String {
        let mut parts = Vec::new();
        let tail = &self.rows[pos + 1..];
        for path in self.rows[pos].path.ancestors() {
            let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
                break;
            };
            let next = tail.partition_point(|r| r.path.starts_with(path));
            let sibling = tail
                .get(next)
                .is_some_and(|row| row.path.starts_with(parent));
            parts.push(match (parts.is_empty(), sibling) {
                (true, true) => "├─",
                (true, false) => "└─",
                (false, true) => "│ ",
                (false, false) => "  ",
            });
        }
        parts.into_iter().rev().collect()
    }

    pub fn refresh(&mut self, rows: Vec<Item>, staged: bool) -> bool {
        if self.error.is_none() && self.rows == rows {
            return false;
        }
        self.update(Ok(rows), staged);
        true
    }

    pub fn update(&mut self, result: git::Result<Vec<Item>>, staged: bool) {
        let rows = match result {
            Ok(rows) => rows,
            Err(error) => {
                self.error = Some(error);
                self.rows.clear();
                self.pos = 0;
                self.staged_count = 0;
                return;
            }
        };
        self.error = None;
        // Root entries already include the files in their subtrees.
        if staged {
            self.staged_count = rows
                .iter()
                .filter(|row| row.path.components().count() == 1)
                .map(|row| row.count)
                .sum();
        }
        self.pos = self
            .rows
            .get(self.pos)
            .and_then(|old| rows.iter().position(|i| i.path == old.path))
            .unwrap_or_else(|| self.pos.min(rows.len().saturating_sub(1)));
        self.rows = rows;
        self.viewport.reset();
    }

    pub fn draw(&self, f: &mut Frame, area: Rect, staged: bool, selection: Option<&Selection>) {
        let focused = selection.is_some();
        let accent = if staged { Color::Green } else { Color::Cyan };
        let label = if staged && self.error.is_some() {
            "Staged".to_owned()
        } else if staged {
            format!("Staged ({})", self.staged_count)
        } else {
            "Worktree".to_owned()
        };
        let heading = if focused {
            format!(" ▶ {label} ")
        } else {
            format!(" {label} ")
        };
        let block = Block::bordered()
            .title(heading.fg(accent).bold())
            .border_style(Style::new().fg(if focused { accent } else { Color::DarkGray }));
        if self.rows.is_empty() {
            let message = match &self.error {
                Some(error) => error.as_str().red(),
                None if staged => " Nothing staged".dark_gray(),
                None => " No unstaged changes".dark_gray(),
            };
            f.render_widget(Paragraph::new(message).block(block), area);
            return;
        }
        let height = area.height.saturating_sub(2) as usize;
        let start = self.viewport.start(self.pos, self.rows.len(), height);
        let rows: Vec<Line> = self
            .rows
            .iter()
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(i, r)| {
                let suffix = if !r.dir {
                    String::new()
                } else if r.count == 0 {
                    "/".into()
                } else {
                    format!("/  {}", r.count)
                };
                let marker = if !r.dir {
                    " "
                } else if self.is_open(i) {
                    "▾ "
                } else {
                    "▸ "
                };
                let guide = self.guide(i);
                let selected = focused && i == self.pos;
                let cursor = if selected {
                    "▶".white().bold()
                } else {
                    " ".into()
                };
                let mark = if selection.is_some_and(|s| s.marked(r)) {
                    "✓".green()
                } else if selection.is_some_and(|s| s.has_marked_children(r)) {
                    "◐".yellow()
                } else {
                    " ".into()
                };
                let code = r.code as char;
                let color = file_style::color(code);
                let line = Line::from(vec![
                    cursor,
                    mark,
                    guide.dark_gray(),
                    marker.light_blue(),
                    format!("{code} ").fg(color).bold(),
                    git::label(&r.path).fg(if r.dir { Color::LightBlue } else { color }),
                    suffix.gray(),
                ]);
                file_style::highlight(line, selected)
            })
            .collect();
        f.render_widget(Paragraph::new(rows).block(block), area);
    }
}

#[test]
fn file_status_survives_focus_and_marks_in_both_trees() {
    use ratatui::backend::TestBackend;
    let mut term = Terminal::new(TestBackend::new(42, 4)).unwrap();
    for (code, color) in [
        (b'A', Color::Green),
        (b'M', Color::Yellow),
        (b'D', Color::Red),
        (b'?', Color::LightBlue),
        (b'U', Color::LightRed),
        (b'T', Color::Magenta),
    ] {
        let mut pane = Pane::default();
        pane.rows.push(Item {
            path: "sample.rs".into(),
            dir: false,
            code,
            count: 1,
        });
        let mut marks = Selection::default();
        marks.toggle(&pane.rows, 0);
        for staged in [false, true] {
            for selection in [None, Some(&marks)] {
                let frame = term
                    .draw(|f| pane.draw(f, f.area(), staged, selection))
                    .unwrap();
                let status = &frame.buffer[(4, 1)];
                let filename = &frame.buffer[(6, 1)];
                assert_eq!(status.symbol(), (code as char).to_string());
                assert_eq!(filename.symbol(), "s");
                assert_eq!(status.fg, color);
                assert_eq!(filename.fg, color);
                if selection.is_some() {
                    assert_eq!(frame.buffer[(1, 1)].symbol(), "▶");
                    assert_eq!(frame.buffer[(2, 1)].symbol(), "✓");
                    assert_ne!(filename.bg, color);
                }
            }
        }
    }
}

#[test]
fn guide_only_draws_connectors_to_real_siblings() {
    let mut pane = Pane::default();
    for path in ["src", "src/ui", "src/ui/a", "src/ui/b", "src/z", "src2"] {
        pane.rows.push(Item {
            path: path.into(),
            dir: matches!(path, "src" | "src/ui"),
            code: b'M',
            count: 1,
        });
    }
    assert_eq!(pane.guide(1), "├─");
    assert_eq!(pane.guide(2), "│ ├─");
    assert_eq!(pane.guide(3), "│ └─");
    pane.rows.remove(4);
    assert_eq!(pane.guide(1), "└─");
    assert_eq!(pane.guide(3), "  └─");
}
