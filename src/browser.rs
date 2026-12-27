use crate::{
    git::{
        browse::{self, Entry, Operation, Source},
        history::{self, Change},
        Result,
    },
    move_selection, pointer,
};
use crossterm::event::{KeyCode as K, KeyEvent, MouseEvent};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph},
};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub enum Action {
    Close,
    Load(Source),
    Run(Operation),
}

enum Prompt {
    Create,
    Rename(Entry),
    Save(bool),
    Confirm(String, Operation),
}

enum Preview {
    Overview(Vec<String>, Result<Vec<Change>>),
    Patch(Vec<String>),
}

#[derive(Default)]
struct Files {
    rows: Vec<Change>,
    pos: usize,
    focused: bool,
    viewport: pointer::Viewport,
    error: Option<String>,
    overview: Vec<String>,
}

fn path_label(path: &std::path::Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect()
}

impl Files {
    fn draw(&self, f: &mut Frame, area: Rect, busy: bool) {
        let height = area.height.saturating_sub(2) as usize;
        let start = self.viewport.start(self.pos, self.rows.len(), height);
        let mut lines: Vec<Line> = self
            .rows
            .iter()
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(i, file)| {
                let color = match file.status {
                    'A' => Color::Green,
                    'D' => Color::Red,
                    'R' => Color::Cyan,
                    _ => Color::Yellow,
                };
                let name = path_label(&file.path);
                let mut spans = vec![format!(" {} ", file.status).fg(color)];
                if let Some((added, deleted)) = file.counts {
                    spans.push(format!("+{added} ").green());
                    spans.push(format!("-{deleted} ").red());
                } else {
                    spans.push("bin ".magenta());
                }
                spans.push(Span::raw(name));
                if let Some(old) = &file.previous {
                    spans.push(format!(" ← {}", path_label(old)).dim());
                }
                if self.focused && self.pos == i {
                    for span in &mut spans {
                        span.style = Style::new().black().on_cyan();
                    }
                }
                Line::from(spans)
            })
            .collect();
        if lines.is_empty() {
            lines.push(match &self.error {
                Some(error) => error.as_str().red().into(),
                None if busy => " Loading files…".dark_gray().into(),
                None => " No changed files".dark_gray().into(),
            });
        }
        let marker = if self.focused { "▶ " } else { "" };
        let title = format!(" {marker}Changed files ({}) ", self.rows.len());
        let border = if self.focused {
            Color::Cyan
        } else {
            Color::DarkGray
        };
        f.render_widget(
            Paragraph::new(lines).block(
                Block::bordered()
                    .title(title.white())
                    .border_style(Style::new().fg(border)),
            ),
            area,
        );
    }
}

pub struct Browser {
    source: Source,
    rows: Vec<Entry>,
    pos: usize,
    viewport: pointer::Viewport,
    prompt: Option<Prompt>,
    input: String,
    full: bool,
    offset: usize,
    column: u16,
    lines: Vec<String>,
    pending: Option<Instant>,
    files: Files,
    reading: Option<mpsc::Receiver<Preview>>,
}

impl Browser {
    pub fn new(source: Source, rows: Vec<Entry>, old_pos: usize) -> Self {
        let pos = rows
            .iter()
            .position(|e| e.current)
            .unwrap_or(old_pos.min(rows.len().saturating_sub(1)));
        let mut view = Self {
            source,
            rows,
            pos,
            viewport: Default::default(),
            prompt: None,
            input: String::new(),
            full: false,
            offset: 0,
            column: 0,
            lines: Vec::new(),
            pending: None,
            files: Files::default(),
            reading: None,
        };
        view.select(pos);
        view
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.reading.is_some()
    }

    fn select(&mut self, pos: usize) {
        self.pos = pos;
        self.files = Files::default();
        self.lines.clear();
        self.offset = 0;
        self.column = 0;
        if !self.rows.is_empty() {
            self.pending = Some(Instant::now() + Duration::from_millis(75));
        }
    }

    fn select_file(&mut self, pos: usize) {
        if !self.files.focused {
            self.files.overview = std::mem::take(&mut self.lines);
        }
        self.files.focused = true;
        self.files.pos = pos;
        self.lines.clear();
        self.offset = 0;
        self.column = 0;
        self.pending = Some(Instant::now() + Duration::from_millis(75));
    }

    fn show_overview(&mut self) {
        self.files.focused = false;
        if !self.files.rows.is_empty() {
            self.pending = None;
            self.lines = std::mem::take(&mut self.files.overview);
            self.offset = 0;
            self.column = 0;
        }
    }

    // A pending request supersedes any preview still running.
    pub fn poll(&mut self, repo: &std::path::Path) -> bool {
        let mut dirty = false;
        if let Some(rx) = &self.reading {
            let result = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return false,
                result => result,
            };
            self.reading = None;
            if self.pending.is_none() {
                match result {
                    Ok(Preview::Overview(lines, files)) => {
                        self.lines = lines;
                        match files {
                            Ok(rows) => self.files.rows = rows,
                            Err(e) => self.files.error = Some(e),
                        }
                        if std::mem::take(&mut self.files.focused) && !self.files.rows.is_empty() {
                            self.select_file(0);
                        }
                    }
                    Ok(Preview::Patch(lines)) if self.files.focused => self.lines = lines,
                    Ok(Preview::Patch(_)) => {}
                    Err(_) => self.lines = vec!["Preview unavailable".into()],
                }
                dirty = true;
            }
        }
        if self.pending.is_some_and(|t| Instant::now() >= t) {
            self.pending = None;
            let (tx, rx) = mpsc::channel();
            let entry = self.rows[self.pos].clone();
            let stash = matches!(self.source, Source::Stashes);
            let history = matches!(self.source, Source::History { .. });
            let file = self
                .files
                .rows
                .get(self.files.pos)
                .filter(|_| self.files.focused)
                .cloned();
            let repo = repo.to_path_buf();
            thread::spawn(move || {
                let preview = if let Some(file) = file {
                    Preview::Patch(
                        history::patch(&repo, &entry.oid, &file).unwrap_or_else(|e| vec![e]),
                    )
                } else {
                    let files = if history {
                        history::changes(&repo, &entry.oid)
                    } else {
                        Ok(Vec::new())
                    };
                    let lines = browse::preview(&repo, &entry, stash).unwrap_or_else(|e| vec![e]);
                    Preview::Overview(lines, files)
                };
                let _ = tx.send(preview);
            });
            self.reading = Some(rx);
        }
        dirty
    }

    pub fn input(&mut self, key: KeyEvent) -> Option<Action> {
        use Operation::*;
        if let Some(prompt) = self.prompt.take() {
            if let Prompt::Confirm(_, action) = prompt {
                return (key.code == K::Char('y') && key.modifiers.is_empty())
                    .then_some(Action::Run(action));
            }
            match key.code {
                K::Esc => {
                    self.input.clear();
                    return None;
                }
                K::Enter => {
                    let text = std::mem::take(&mut self.input);
                    return Some(Action::Run(match prompt {
                        Prompt::Create => Create(text),
                        Prompt::Rename(e) => Rename(e, text),
                        Prompt::Save(untracked) => Save {
                            message: text,
                            untracked,
                        },
                        Prompt::Confirm(..) => unreachable!(),
                    }));
                }
                K::Backspace => {
                    self.input.pop();
                }
                K::Char(c) => self.input.push(c),
                _ => {}
            }
            self.prompt = Some(prompt);
            return None;
        }
        if matches!(self.source, Source::History { .. }) && matches!(key.code, K::Tab | K::BackTab)
        {
            if self.files.focused {
                self.show_overview();
            } else if !self.files.rows.is_empty() {
                self.select_file(self.files.pos);
            } else if self.busy() {
                self.files.focused = true;
            }
            return None;
        }
        let entry = self.rows.get(self.pos);
        let (pos, len) = if self.files.focused {
            (self.files.pos, self.files.rows.len())
        } else {
            (self.pos, self.rows.len())
        };
        let last = len.saturating_sub(1);
        let next = match key.code {
            K::Up | K::Down => move_selection(pos, len, key),
            K::Char('j') => (pos + 1).min(last),
            K::Char('k') => pos.saturating_sub(1),
            K::Home => 0,
            K::End => last,
            _ => pos,
        };
        if next != pos {
            if self.files.focused {
                self.files.viewport.reset();
                self.select_file(next);
            } else {
                self.viewport.reset();
                self.select(next);
            }
            return None;
        }
        match key.code {
            K::Esc | K::Char('q') if self.full => self.full = false,
            K::Esc if self.files.focused => self.show_overview(),
            K::Esc | K::Char('q') => {
                if matches!(&self.source, Source::History { tip, .. } if tip != "HEAD") {
                    return Some(Action::Load(Source::Branches));
                }
                return Some(Action::Close);
            }
            K::Left => self.column = self.column.saturating_sub(8),
            K::Right => {
                self.column = (self.column + 8).min(
                    self.lines
                        .iter()
                        .map(|s| Line::from(s.as_str()).width())
                        .max()
                        .unwrap_or(0)
                        .saturating_sub(1) as u16,
                )
            }
            K::PageUp => self.offset = self.offset.saturating_sub(12),
            K::PageDown => self.offset = (self.offset + 12).min(self.lines.len().saturating_sub(1)),
            K::Char(']' | '[') => {
                let mut hunks = self
                    .lines
                    .iter()
                    .enumerate()
                    .filter(|(_, line)| line.starts_with("@@ "))
                    .map(|(i, _)| i);
                let next = if key.code == K::Char(']') {
                    hunks.find(|&i| i > self.offset)
                } else {
                    hunks.rev().find(|&i| i < self.offset)
                };
                if let Some(offset) = next {
                    self.offset = offset;
                }
            }
            K::Enter if !matches!(self.source, Source::Branches) && entry.is_some() => {
                self.full = !self.full
            }
            _ => match (&self.source, key.code, entry) {
                (Source::Branches, K::Char('n'), _) => self.prompt = Some(Prompt::Create),
                (Source::Branches, K::Enter, Some(e)) if e.current => return Some(Action::Close),
                (Source::Branches, K::Enter, Some(e)) => {
                    return Some(Action::Run(Switch(e.clone())))
                }
                (Source::Branches, K::Char('g'), Some(e)) => {
                    return Some(Action::Load(Source::History {
                        tip: e.oid.clone(),
                        label: e.name.clone(),
                        limit: 100,
                    }))
                }
                (Source::Branches, K::Char('r'), Some(e)) => {
                    self.prompt = Some(Prompt::Rename(e.clone()))
                }
                (Source::Branches, K::Char('d'), Some(e)) if !e.current => {
                    self.prompt = Some(Prompt::Confirm(
                        format!("Delete merged branch {}?", e.name),
                        Delete(e.clone()),
                    ))
                }
                (Source::History { limit, .. }, K::Char('m'), _) if self.rows.len() == *limit => {
                    let mut source = self.source.clone();
                    if let Source::History { limit, .. } = &mut source {
                        *limit += 100;
                    }
                    return Some(Action::Load(source));
                }
                (Source::Stashes, K::Char('n' | 'u'), _) => {
                    self.prompt = Some(Prompt::Save(key.code == K::Char('u')))
                }
                (Source::Stashes, K::Char('a'), Some(e)) => {
                    self.prompt = Some(Prompt::Confirm(
                        format!("Apply {} and keep it?", e.name),
                        Apply(e.clone()),
                    ))
                }
                (Source::Stashes, K::Char('p'), Some(e)) => {
                    self.prompt = Some(Prompt::Confirm(
                        format!("Apply {} and remove on success?", e.name),
                        Pop(e.clone()),
                    ))
                }
                (Source::Stashes, K::Char('d'), Some(e)) => {
                    self.prompt = Some(Prompt::Confirm(
                        format!("Drop {} without applying?", e.name),
                        Drop(e.clone()),
                    ))
                }
                _ => {}
            },
        }
        None
    }

    pub fn load_position(&self, source: &Source) -> usize {
        if matches!(
            (&self.source, source),
            (Source::History { .. }, Source::History { .. })
        ) {
            self.pos
        } else {
            0
        }
    }

    fn panes(&self, body: Rect) -> [Rect; 3] {
        if self.full {
            return [Rect::default(), Rect::default(), body];
        }
        let [left, right] = pointer::panes(body);
        if matches!(self.source, Source::History { .. }) {
            let [commits, files] =
                Layout::vertical([Constraint::Percentage(45), Constraint::Percentage(55)])
                    .areas(left);
            [commits, files, right]
        } else {
            [left, Rect::default(), right]
        }
    }

    pub fn mouse(&mut self, mouse: MouseEvent, area: Rect) {
        if self.prompt.is_some() {
            return;
        }
        let [_, body, _] = pointer::sections(area);
        let [left, files, right] = self.panes(body);
        if right.contains(Position::new(mouse.column, mouse.row)) {
            let max = self
                .lines
                .len()
                .saturating_sub(right.height.saturating_sub(2) as usize);
            if let Some(offset) = pointer::wheel(mouse.kind, self.offset, max) {
                self.offset = offset;
            }
        } else if let Some(pos) =
            self.files
                .viewport
                .select(mouse, files, self.files.pos, self.files.rows.len())
        {
            if !self.files.focused || self.files.pos != pos {
                self.select_file(pos);
            }
        } else if let Some(pos) = self.viewport.select(mouse, left, self.pos, self.rows.len()) {
            if self.pos != pos {
                self.select(pos);
            } else if self.files.focused {
                self.show_overview();
            }
        }
    }

    pub fn draw(&self, f: &mut Frame, repo_label: &str, head: &str) {
        let [top, body, bottom] = pointer::sections(f.area());
        let [left, files, right] = self.panes(body);
        let (title, hint) = match &self.source {
            Source::Branches => (
                "Local branches".to_owned(),
                "Enter switch · g log · n create · r rename · d delete merged · Esc back",
            ),
            Source::History { label, .. } => (
                format!("History / {label}"),
                "Tab commits/files · Enter zoom · PgUp/PgDn scroll · [ ] hunks · m more · Esc back",
            ),
            Source::Stashes => (
                "Stashes".to_owned(),
                "n save · u include untracked · a apply · p pop · d drop · Enter zoom · Esc back",
            ),
        };
        f.render_widget(
            Paragraph::new(format!(
                " {} / {repo_label} / {head} / {title}",
                crate::APP_TITLE
            ))
            .black()
            .on_cyan(),
            top,
        );
        if !self.full {
            let height = left.height.saturating_sub(2) as usize;
            let start = self.viewport.start(self.pos, self.rows.len(), height);
            let mut lines: Vec<Line> = self
                .rows
                .iter()
                .enumerate()
                .skip(start)
                .take(height)
                .map(|(i, entry)| {
                    let marker = if entry.current { "*" } else { " " };
                    let line = Line::from(format!("{marker} {}  {}", entry.name, entry.summary));
                    if i == self.pos && self.files.focused {
                        line.bold().cyan()
                    } else if i == self.pos {
                        line.black().on_cyan()
                    } else if entry.current {
                        line.green()
                    } else {
                        line
                    }
                })
                .collect();
            if lines.is_empty() {
                lines.push(" No entries".dark_gray().into());
            }
            let mut block = Block::bordered().title(format!(" {} entries ", self.rows.len()));
            if matches!(self.source, Source::History { .. }) {
                self.files.draw(f, files, self.busy());
                let (marker, border) = if self.files.focused {
                    ("", Color::DarkGray)
                } else {
                    ("▶ ", Color::Cyan)
                };
                block = Block::bordered()
                    .title(format!(" {marker}Commits ({}) ", self.rows.len()).white())
                    .border_style(Style::new().fg(border));
            }
            f.render_widget(Paragraph::new(lines).block(block), left);
        }
        let detail = match (self.rows.get(self.pos), self.files.rows.get(self.files.pos)) {
            (Some(e), Some(file)) if self.files.focused => {
                format!(" {} · {} ", e.name, path_label(&file.path))
            }
            (Some(e), _) => format!(" {} · {} ", e.name, e.summary),
            _ => " Preview ".into(),
        };
        let mut lines: Vec<Line> = self
            .lines
            .iter()
            .skip(self.offset)
            .take(right.height.saturating_sub(2) as usize)
            .map(|s| {
                let line = Line::from(s.as_str());
                match s.as_bytes().first() {
                    Some(b'+') => line.green(),
                    Some(b'-') => line.red(),
                    Some(b'@') => line.cyan(),
                    _ => line,
                }
            })
            .collect();
        if lines.is_empty() && self.busy() {
            lines.push(" Loading preview…".dark_gray().into());
        }
        f.render_widget(
            Paragraph::new(lines)
                .scroll((0, self.column))
                .block(Block::bordered().title(detail)),
            right,
        );
        let text = match &self.prompt {
            Some(Prompt::Create) => format!(" Create and switch to branch > {}▏", self.input),
            Some(Prompt::Rename(e)) => format!(" Rename {} to > {}▏", e.name, self.input),
            Some(Prompt::Save(untracked)) => format!(
                " Stash {} · Enter saves · message > {}▏",
                if *untracked {
                    "tracked + untracked"
                } else {
                    "tracked"
                },
                self.input
            ),
            Some(Prompt::Confirm(question, _)) => format!(" y/N · {question}"),
            None => format!(" {hint}"),
        };
        f.render_widget(Paragraph::new(text).yellow(), bottom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Entry {
        Entry {
            name: "topic".into(),
            oid: "abc123".into(),
            current: false,
            summary: "First change".into(),
        }
    }

    #[test]
    fn branch_history_does_not_switch_branches() {
        let mut picker = Browser::new(Source::Branches, vec![entry()], 0);
        let Some(Action::Load(source @ Source::History { .. })) = picker.input(K::Char('g').into())
        else {
            panic!("expected branch history");
        };
        let mut history = Browser::new(source, vec![entry(); 100], 0);
        history.input(K::End.into());
        assert_eq!(history.pos, 99);
        assert!(matches!(
            history.input(K::Char('m').into()),
            Some(Action::Load(Source::History { limit: 200, .. }))
        ));
        history.input(K::Enter.into());
        assert!(history.full);
        assert!(history.input(K::Esc.into()).is_none());
        assert!(matches!(
            history.input(K::Esc.into()),
            Some(Action::Load(Source::Branches))
        ));
    }

    #[test]
    fn stash_confirmations_are_cancellable_and_bound_to_the_entry() {
        let mut picker = Browser::new(Source::Stashes, vec![entry()], 0);
        for key in ['a', 'p', 'd'] {
            assert!(picker.input(K::Char(key).into()).is_none());
            assert!(picker.input(K::Esc.into()).is_none());
            assert!(picker.input(K::Char('y').into()).is_none());
        }
        picker.input(K::Char('p').into());
        assert!(
            matches!(picker.input(K::Char('y').into()),Some(Action::Run(Operation::Pop(e))) if e.oid == "abc123")
        );
    }
    #[test]
    fn history_files_have_independent_navigation_and_restore_the_overview() {
        let source = Source::History {
            tip: "HEAD".into(),
            label: "main".into(),
            limit: 100,
        };
        let mut history = Browser::new(source, vec![entry(), entry()], 0);
        history.pending = None;
        history.lines = vec!["commit overview".into()];
        history.files.rows = ["one", "two"]
            .into_iter()
            .map(|path| Change {
                status: 'M',
                path: path.into(),
                previous: None,
                counts: Some((1, 1)),
            })
            .collect();
        history.input(K::Tab.into());
        history.input(K::Down.into());
        assert_eq!(history.files.pos, 1);
        assert_eq!(history.pos, 0);
        history.input(K::Esc.into());
        assert_eq!(history.lines, ["commit overview"]);
        assert!(!history.files.focused);
        history.input(K::Down.into());
        assert_eq!(history.pos, 1);
        assert!(history.files.rows.is_empty());
    }
}
