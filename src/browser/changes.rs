use crate::file_style::{self, clipped, path_label};
use crate::git::{self, history::Change};
use ratatui::prelude::*;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

#[derive(Default)]
struct Folder {
    folders: BTreeMap<OsString, Folder>,
    files: Vec<Change>,
    count: usize,
}

#[derive(Clone)]
pub(super) enum Node {
    Folder {
        path: PathBuf,
        count: usize,
        open: bool,
        end: usize,
    },
    File(Change),
}

impl Node {
    pub fn path(&self) -> &Path {
        match self {
            Self::Folder { path, .. } => path,
            Self::File(file) => &file.path,
        }
    }
}

struct Row {
    node: Node,
    parent: Option<usize>,
    last: bool,
}

// Store one depth-first layout per commit. Folding only changes visible indices.
#[derive(Default)]
pub(super) struct Tree {
    rows: Vec<Row>,
    visible: Vec<usize>,
    pub count: usize,
}

impl Tree {
    pub fn new(files: Vec<Change>) -> Self {
        let mut root = Folder::default();
        let count = files.len();
        for file in files {
            let mut folder = &mut root;
            if let Some(parent) = file.path.parent() {
                for part in parent.iter() {
                    folder = folder.folders.entry(part.to_owned()).or_default();
                    folder.count += 1;
                }
            }
            folder.files.push(file);
        }
        let mut tree = Self {
            count,
            ..Self::default()
        };
        tree.append(root, Path::new(""), None);
        tree.visible.extend(0..tree.rows.len());
        tree
    }

    fn append(&mut self, folder: Folder, path: &Path, parent: Option<usize>) {
        let mut remaining = folder.folders.len() + folder.files.len();
        for (name, child) in folder.folders {
            remaining -= 1;
            let path = path.join(name);
            let index = self.rows.len();
            let node = Node::Folder {
                path: path.clone(),
                count: child.count,
                open: true,
                end: 0,
            };
            self.rows.push(Row {
                node,
                parent,
                last: remaining == 0,
            });
            self.append(child, &path, Some(index));
            let next = self.rows.len();
            if let Node::Folder { end, .. } = &mut self.rows[index].node {
                *end = next;
            }
        }
        for file in folder.files {
            remaining -= 1;
            self.rows.push(Row {
                node: Node::File(file),
                parent,
                last: remaining == 0,
            });
        }
    }

    pub fn len(&self) -> usize {
        self.visible.len()
    }
    pub fn is_empty(&self) -> bool {
        self.visible.is_empty()
    }
    pub fn get(&self, pos: usize) -> Option<&Node> {
        self.visible.get(pos).map(|&i| &self.rows[i].node)
    }
    pub fn first_file(&self) -> usize {
        self.visible
            .iter()
            .position(|&i| matches!(self.rows[i].node, Node::File(_)))
            .unwrap_or(0)
    }
    pub fn parent(&self, pos: usize) -> Option<usize> {
        let index = self.rows[*self.visible.get(pos)?].parent?;
        self.visible.binary_search(&index).ok()
    }

    pub fn toggle(&mut self, pos: usize) {
        let Some(&index) = self.visible.get(pos) else {
            return;
        };
        let Node::Folder { open, end, .. } = &mut self.rows[index].node else {
            return;
        };
        *open = !*open;
        let end = *end;
        if !*open {
            let after = self.visible.partition_point(|&i| i < end);
            self.visible.drain(pos + 1..after);
        } else {
            let mut i = index + 1;
            let descendants = std::iter::from_fn(|| {
                if i >= end {
                    return None;
                }
                let row = i;
                i = match self.rows[row].node {
                    Node::Folder {
                        open: false, end, ..
                    } => end,
                    _ => i + 1,
                };
                Some(row)
            });
            self.visible.splice(pos + 1..pos + 1, descendants);
        }
    }

    fn guides(&self, row: &Row) -> String {
        let mut parts = Vec::new();
        let mut cursor = row;
        while let Some(parent) = cursor.parent {
            parts.push(match (parts.is_empty(), cursor.last) {
                (true, true) => "└─",
                (true, false) => "├─",
                (false, true) => "  ",
                (false, false) => "│ ",
            });
            cursor = &self.rows[parent];
        }
        parts.into_iter().rev().collect()
    }

    pub fn line(&self, pos: usize, width: u16, selected: bool) -> Line<'static> {
        let row = &self.rows[self.visible[pos]];
        let guide = self.guides(row);
        let mut spans = vec![
            if selected {
                "▶".white().bold()
            } else {
                " ".into()
            },
            guide.dark_gray(),
        ];
        match &row.node {
            Node::Folder {
                path, open, count, ..
            } => {
                let arrow = if *open { "▾" } else { "▸" };
                spans.push(format!("{arrow} {}/", git::label(path)).light_blue().bold());
                spans.push(format!("  {count}").gray());
            }
            Node::File(file) => {
                let color = file_style::color(file.status);
                spans.push(format!("{} ", file.status).fg(color).bold());
                let mut name = git::label(&file.path);
                if let Some(old) = &file.previous {
                    name.push_str(&format!(" ← {}", path_label(old)));
                }
                let stats = match file.counts {
                    Some((added, deleted)) => {
                        vec![format!("+{added} ").green(), format!("-{deleted}").red()]
                    }
                    None => vec!["bin".magenta()],
                };
                let available =
                    (width as usize).saturating_sub(spans.iter().map(Span::width).sum());
                let stats_width = stats.iter().map(Span::width).sum::<usize>();
                let show_stats = available >= stats_width + 9;
                let space = if show_stats {
                    available - stats_width
                } else {
                    available
                };
                let label =
                    clipped(&name, space.saturating_sub(show_stats as usize) as u16).fg(color);
                let padding = space.saturating_sub(label.width());
                spans.push(label);
                if show_stats {
                    spans.push(" ".repeat(padding).into());
                    spans.extend(stats);
                }
            }
        }
        file_style::highlight(Line::from(spans), selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, status: char) -> Change {
        Change {
            path: path.into(),
            status,
            previous: None,
            counts: Some((2, 1)),
        }
    }

    #[test]
    fn fold_and_reopen_preserve_subfolders_and_file_identity() {
        let mut tree = Tree::new(vec![
            file("src/main.rs", 'M'),
            file("src/ui/view.rs", 'A'),
            file("src2/main.rs", 'D'),
            file("README.md", 'M'),
        ]);
        assert_eq!(tree.count, 4);
        assert_eq!(tree.first_file(), 2);
        assert_eq!(tree.get(2).unwrap().path(), Path::new("src/ui/view.rs"));
        assert_eq!(tree.parent(2), Some(1));
        assert!(matches!(tree.get(0), Some(Node::Folder { count: 2, .. })));
        tree.toggle(1);
        tree.toggle(0);
        assert_eq!(tree.len(), 4);
        assert_eq!(tree.get(2).unwrap().path(), Path::new("src2/main.rs"));
        assert_eq!(tree.parent(2), Some(1));
        tree.toggle(0);
        assert!(matches!(
            tree.get(1),
            Some(Node::Folder { open: false, .. })
        ));
        assert_eq!(tree.get(2).unwrap().path(), Path::new("src/main.rs"));
        tree.toggle(1);
        assert_eq!(tree.len(), 7);
        assert_eq!(tree.get(2).unwrap().path(), Path::new("src/ui/view.rs"));
    }

    #[test]
    fn filenames_and_status_letters_keep_their_colors_when_selected() {
        use ratatui::backend::TestBackend;
        for (status, color) in [
            ('A', Color::Green),
            ('M', Color::Yellow),
            ('D', Color::Red),
            ('R', Color::Cyan),
            ('T', Color::Magenta),
        ] {
            let tree = Tree::new(vec![file("nested/example.rs", status)]);
            let mut term = Terminal::new(TestBackend::new(36, 2)).unwrap();
            let frame = term
                .draw(|f| {
                    for y in 0..2 {
                        f.render_widget(tree.line(1, 36, y == 1), Rect::new(0, y, 36, 1));
                    }
                })
                .unwrap();
            for y in 0..2 {
                let cell = &frame.buffer[(3, y)];
                assert_eq!(cell.symbol(), status.to_string());
                assert_eq!(cell.fg, color);
                assert_eq!(frame.buffer[(5, y)].symbol(), "e");
                assert_eq!(frame.buffer[(5, y)].fg, color);
            }
            assert_ne!(frame.buffer[(5, 0)].bg, frame.buffer[(5, 1)].bg);
        }
    }
}
