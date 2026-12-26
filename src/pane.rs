use crate::{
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
    pub expanded: tree::Expanded,
    pub rows: Vec<Item>,
    pub pos: usize,
    pub viewport: pointer::Viewport,
    error: Option<String>,
    staged_count: usize,
}

impl Pane {
    pub fn update(&mut self, result: git::Result<Vec<Item>>, staged: bool) {
        let rows = match result {
            Ok(rows) => rows,
            Err(error) => {
                self.error = Some(error);
                self.expanded.clear();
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
                let depth = r.path.components().count().saturating_sub(1);
                let marker = if !r.dir {
                    " "
                } else if self.expanded.contains(&r.path) {
                    "▾"
                } else {
                    "▸"
                };
                let guide = if depth == 0 {
                    String::new()
                } else {
                    let last = self
                        .rows
                        .get(i + 1)
                        .is_none_or(|next| next.path.components().count() <= depth);
                    let branch = if last { "└─" } else { "├─" };
                    format!("{}{branch}", "│ ".repeat(depth - 1))
                };
                let mark = if selection.is_some_and(|s| s.marked(r)) {
                    if focused && i == self.pos {
                        "✓".green().on_black()
                    } else {
                        "✓".green()
                    }
                } else if selection.is_some_and(|s| s.has_marked_children(r)) {
                    "◐".yellow()
                } else {
                    " ".into()
                };
                let line = Line::from(vec![
                    mark,
                    Span::raw(format!(
                        " {guide}{marker} {} {}{}",
                        r.code as char,
                        git::label(&r.path),
                        suffix
                    )),
                ]);
                if focused && i == self.pos {
                    line.black().bg(accent)
                } else if r.dir {
                    line.cyan()
                } else {
                    line
                }
            })
            .collect();
        f.render_widget(Paragraph::new(rows).block(block), area);
    }
}
