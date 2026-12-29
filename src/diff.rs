use crate::syntax::{Patch, Source, Tokens};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph},
};
use std::ops::Range;

#[derive(Clone, Copy)]
enum Row {
    Metadata,
    Header,
    // Git line numbers start at one. Zero leaves that side blank.
    Body(u32, u32),
}

struct Hunk {
    old: Range<u32>,
    new: Range<u32>,
}

fn range(text: &str) -> Option<Range<u32>> {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    let start: u32 = start.parse().ok()?;
    Some(start..start.checked_add(count.parse().ok()?)?)
}

impl Hunk {
    fn parse(header: &str) -> Option<Self> {
        let (old, rest) = header.strip_prefix("@@ -")?.split_once(" +")?;
        let (new, _) = rest.split_once(" @@")?;
        Some(Self {
            old: range(old)?,
            new: range(new)?,
        })
    }

    fn row(&mut self, text: &str) -> Option<Row> {
        match text.as_bytes().first() {
            Some(b'-') => Some(Row::Body(self.old.next()?, 0)),
            Some(b'+') => Some(Row::Body(0, self.new.next()?)),
            Some(b' ') | None => Some(Row::Body(self.old.next()?, self.new.next()?)),
            // Git's "No newline at end of file" marker consumes neither side.
            Some(b'\\') => Some(Row::Metadata),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Diff {
    pub lines: Vec<String>,
    rows: Vec<Row>,
    tokens: Vec<Tokens>,
    digits: usize,
}

impl Diff {
    pub fn plain(lines: Vec<String>) -> Self {
        Self {
            lines,
            ..Self::default()
        }
    }

    pub fn source(lines: Vec<String>, path: &std::path::Path) -> Self {
        let mut source = Source::new(path);
        let tokens = lines
            .iter()
            .enumerate()
            .map(|(i, line)| source.line(line, i == 0))
            .collect();
        Self {
            lines,
            tokens,
            ..Self::default()
        }
    }

    // Index the original coordinates once so scrolling can start anywhere in a hunk.
    pub fn new(lines: Vec<String>) -> Self {
        let mut hunk = None;
        let mut patch = Patch::default();
        let mut tokens = Vec::with_capacity(lines.len());
        let mut max = 0;
        let mut rows = Vec::with_capacity(lines.len());
        for line in &lines {
            let row = if let Some(next) = Hunk::parse(line) {
                hunk = Some(next);
                Row::Header
            } else if let Some(row) = hunk.as_mut().and_then(|h| h.row(line)) {
                row
            } else {
                hunk = None;
                patch.metadata(line);
                Row::Metadata
            };
            rows.push(row);
            tokens.push(match row {
                Row::Header => {
                    patch.hunk();
                    Tokens::default()
                }
                Row::Body(old, new) => {
                    max = max.max(old).max(new);
                    patch.line(line, old, new)
                }
                Row::Metadata => Tokens::default(),
            });
        }
        Self {
            lines,
            rows,
            tokens,
            digits: max.to_string().len().max(3),
        }
    }

    pub fn hunk(&self, offset: usize, forward: bool) -> Option<usize> {
        let mut headers = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| matches!(row, Row::Header).then_some(i));
        if forward {
            headers.find(|&i| i > offset)
        } else {
            headers.rev().find(|&i| i < offset)
        }
    }

    pub fn draw(&self, f: &mut Frame, area: Rect, title: &str, offset: usize, column: u16) {
        let block = Block::bordered().title(title);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let width = self.digits;
        let gutter = (2 * width + 4) as u16;
        for (y, text) in self
            .lines
            .iter()
            .skip(offset)
            .take(inner.height as usize)
            .enumerate()
        {
            let mut rect = Rect::new(inner.x, inner.y + y as u16, inner.width, 1);
            let row = self.rows.get(offset + y).copied().unwrap_or(Row::Metadata);
            if !matches!(row, Row::Metadata) && inner.width > gutter {
                let labels = match row {
                    Row::Header => format!("{:>width$} {:>width$} │ ", "old", "new"),
                    Row::Body(old, new) => {
                        let number = |n: u32| if n == 0 { String::new() } else { n.to_string() };
                        format!("{:>width$} {:>width$} │ ", number(old), number(new))
                    }
                    Row::Metadata => unreachable!(),
                };
                let gutter_color = match row {
                    Row::Body(0, _) => Color::Green,
                    Row::Body(_, 0) => Color::Red,
                    _ => Color::DarkGray,
                };
                f.render_widget(Line::from(labels).fg(gutter_color), rect);
                rect.x += gutter;
                rect.width -= gutter;
            }
            let content = self
                .tokens
                .get(offset + y)
                .and_then(|tokens| tokens.render(text, matches!(row, Row::Body(..))))
                .unwrap_or_else(|| {
                    let line = Line::from(text.as_str());
                    if self.rows.is_empty() {
                        return line;
                    }
                    match text.as_bytes().first() {
                        Some(b'+') => line.green(),
                        Some(b'-') => line.red(),
                        Some(b'@') => line.cyan(),
                        _ => line,
                    }
                });
            f.render_widget(Paragraph::new(content).scroll((0, column)), rect);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn diff(text: &str) -> Diff {
        Diff::new(text.lines().map(str::to_owned).collect())
    }

    #[test]
    fn count_both_sides_and_reset_at_each_hunk() {
        use Row::*;
        let patch = diff("--- a/f\n+++ b/f\n@@ -9,3 +12,4 @@ fn\n before\n---deleted\n\\ No newline at end of file\n+++added\n+extra\n after\n@@ -100 +202 @@\n-old\n+new");
        assert!(matches!(
            patch.rows.as_slice(),
            [
                Metadata,
                Metadata,
                Header,
                Body(9, 12),
                Body(10, 0),
                Metadata,
                Body(0, 13),
                Body(0, 14),
                Body(11, 15),
                Header,
                Body(100, 0),
                Body(0, 202)
            ]
        ));
        assert_eq!(patch.hunk(2, true), Some(9));
        assert_eq!(patch.hunk(9, false), Some(2));
    }

    #[test]
    fn empty_ranges_and_metadata_do_not_consume_numbers() {
        use Row::*;
        let patch = diff("@@ -0,0 +1 @@\n+created\n--- a/f\n+++ /dev/null\n@@ -42 +0,0 @@\n-removed\n[preview truncated]");
        assert!(matches!(
            patch.rows.as_slice(),
            [
                Header,
                Body(0, 1),
                Metadata,
                Metadata,
                Header,
                Body(42, 0),
                Metadata
            ]
        ));
        let plain = Diff::plain(patch.lines);
        assert_eq!(plain.hunk(0, true), None);
    }

    #[test]
    fn scrolling_keeps_line_numbers_in_place() {
        let patch = diff("@@ -20000,2 +321,2 @@\n first\n second");
        let mut term = Terminal::new(TestBackend::new(45, 4)).unwrap();
        let frame = term
            .draw(|f| patch.draw(f, f.area(), "Preview", 2, 2))
            .unwrap();
        let screen: String = frame
            .buffer
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("20001   322 │ econd"), "{screen}");
    }
    #[test]
    fn syntax_and_git_markers_survive_mixed_file_scrolling() {
        let patch = diff("diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -2 +2 @@\n-fn old() {}\n+fn new() {}\ndiff --git a/my code.py b/my code.py\n--- /dev/null\n+++ b/my code.py\t\n@@ -0,0 +1 @@\n+def greeting():");
        let mut term = Terminal::new(TestBackend::new(60, 12)).unwrap();
        let frame = term
            .draw(|f| patch.draw(f, f.area(), "Preview", 4, 0))
            .unwrap();
        let cell = |x, y| &frame.buffer[(x, y)];
        assert_eq!(cell(11, 1).fg, Color::Red);
        assert_eq!(cell(11, 2).fg, Color::Green);
        assert_eq!(cell(12, 2).symbol(), "f");
        assert_ne!(cell(12, 2).fg, cell(15, 2).fg);
        assert_eq!(cell(11, 7).fg, Color::Green);
        assert_ne!(cell(12, 7).fg, cell(16, 7).fg);
        let frame = term
            .draw(|f| patch.draw(f, f.area(), "Preview", 10, 5))
            .unwrap();
        assert_eq!(frame.buffer[(11, 1)].symbol(), "g");
        assert_eq!(frame.buffer[(7, 1)].symbol(), "1");
    }

    #[test]
    fn untracked_source_is_not_treated_as_patch_metadata() {
        let lines = vec![
            "fn main() {".into(),
            "    println!(\"你好\");".into(),
            "}".into(),
        ];
        let source = Diff::source(lines, std::path::Path::new("demo.rs"));
        assert!(source.rows.is_empty());
        let line = source.tokens[1].render(&source.lines[1], false).unwrap();
        assert_eq!(line.to_string(), source.lines[1]);
        assert!(line.spans.len() > 1);
    }
}
