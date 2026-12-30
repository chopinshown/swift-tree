mod changes;
use crate::file_style::{clipped, path_label};
use crate::{
    git::{
        browse::{self, Entry, Operation, Source},
        history, remote, Result,
    },
    move_selection, pointer, Diff,
};
use changes::{Node, Tree};
use crossterm::event::{KeyCode as K, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    prelude::*,
    widgets::{Block, Cell, Paragraph, Row, Table},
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
    RemoteName,
    RemoteUrl(String),
    RemoteRename(std::sync::Arc<remote::Remote>),
    Alert(String),
    Create,
    Rename(Entry),
    Save(bool),
    Confirm(String, Operation),
}

enum Preview {
    History(Source, Result<Vec<Entry>>),
    Overview(Diff, Result<Tree>),
    Patch(Diff),
}

#[derive(Default)]
struct Files {
    rows: Tree,
    pos: usize,
    focused: bool,
    viewport: pointer::Viewport,
    error: Option<String>,
    overview: Diff,
    overview_offset: usize,
}

impl Files {
    fn draw(&self, f: &mut Frame, area: Rect, busy: bool) {
        let height = area.height.saturating_sub(2) as usize;
        let start = self.viewport.start(self.pos, self.rows.len(), height);
        let mut lines: Vec<Line> = (start..self.rows.len())
            .take(height)
            .map(|i| {
                self.rows.line(
                    i,
                    area.width.saturating_sub(2),
                    self.focused && self.pos == i,
                )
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
        let title = format!(" {marker}Changed files ({}) ", self.rows.count);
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
    // Only a branch list owns a nested history browser. Its commit and file
    // navigation are identical to the standalone history screen.
    log: Option<Box<Browser>>,
    log_focused: bool,
    pub from_remotes: bool,
    source: Source,
    rows: Vec<Entry>,
    pos: usize,
    viewport: pointer::Viewport,
    prompt: Option<Prompt>,
    input: String,
    full: bool,
    offset: usize,
    column: u16,
    diff: Diff,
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
            log: None,
            log_focused: false,
            from_remotes: false,
            source,
            rows,
            pos,
            viewport: Default::default(),
            prompt: None,
            input: String::new(),
            full: false,
            offset: 0,
            column: 0,
            diff: Diff::default(),
            pending: None,
            files: Files::default(),
            reading: None,
        };
        view.select(pos);
        view
    }

    pub fn prompt_active(&self) -> bool {
        self.prompt.is_some()
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    pub fn refresh(&mut self, source: &Source, rows: Vec<Entry>, head: &str) {
        if source != &self.source || self.prompt_active() {
            return;
        }
        if let Source::History { tip, label, .. } = &mut self.source {
            if tip == "HEAD" {
                head.clone_into(label);
            }
        }
        if self.rows == rows {
            return;
        }
        let old = self.rows.get(self.pos);
        let next = old
            .and_then(|item| {
                rows.iter().position(|row| match source {
                    Source::Branches | Source::Remotes => row.name == item.name,
                    _ => row.oid == item.oid,
                })
            })
            .unwrap_or_else(|| self.pos.min(rows.len().saturating_sub(1)));
        let keep_preview = old.zip(rows.get(next)).is_some_and(|(a, b)| {
            a.oid == b.oid
                && (!matches!(source, Source::Branches | Source::Remotes) || a.name == b.name)
        });
        self.rows = rows;
        self.viewport.reset();
        if keep_preview {
            self.pos = next;
        } else {
            let log_focused = self.log_focused;
            self.select(next);
            self.log_focused =
                log_focused && self.rows.get(next).is_some_and(|e| !e.oid.is_empty());
            if self.rows.is_empty() {
                self.reading = None;
                self.full = false;
            }
        }
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
            || self.reading.is_some()
            || self.log.as_ref().is_some_and(|log| log.busy())
    }

    fn select(&mut self, pos: usize) {
        self.log = None;
        self.log_focused = false;
        self.pos = pos;
        self.files = Files::default();
        self.diff = Diff::default();
        self.offset = 0;
        self.column = 0;
        self.pending = self
            .rows
            .get(pos)
            .filter(|entry| !entry.oid.is_empty())
            .map(|_| Instant::now() + Duration::from_millis(75));
        if self.pending.is_none() {
            self.reading = None;
        }
    }

    fn select_file(&mut self, pos: usize) {
        if !self.files.focused {
            self.files.overview_offset = self.offset;
            self.files.overview = std::mem::take(&mut self.diff);
        }
        self.files.focused = true;
        self.files.pos = pos;
        self.diff = Diff::default();
        self.offset = 0;
        self.column = 0;
        self.pending = Some(Instant::now() + Duration::from_millis(75));
    }

    fn show_overview(&mut self) {
        self.files.focused = false;
        if !self.files.rows.is_empty() {
            self.pending = None;
            self.diff = std::mem::take(&mut self.files.overview);
            self.offset = self.files.overview_offset;
            self.column = 0;
        }
    }

    // A pending request supersedes any preview still running.
    pub fn poll(&mut self, repo: &std::path::Path) -> bool {
        self.poll_preview(repo, false)
    }

    fn poll_preview(&mut self, repo: &std::path::Path, embedded: bool) -> bool {
        let mut dirty = false;
        if let Some(rx) = &self.reading {
            let result = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return false,
                result => result,
            };
            self.reading = None;
            if self.pending.is_none() {
                match result {
                    Ok(Preview::History(source, result)) => match result {
                        Ok(rows) => {
                            let pos = self.log.as_ref().map_or(0, |log| log.pos);
                            let mut log = Browser::new(source, rows, pos);
                            if log.busy() {
                                log.pending = Some(Instant::now());
                            }
                            self.log = Some(Box::new(log));
                        }
                        Err(error) => {
                            self.log = None;
                            self.log_focused = false;
                            self.diff = Diff::plain(vec![error]);
                        }
                    },
                    Ok(Preview::Overview(diff, files)) => {
                        // In the branch pane the commit table already shows the metadata.
                        // Start at the patch while keeping the full overview above it.
                        if embedded {
                            self.offset = diff
                                .lines
                                .iter()
                                .position(|s| s.starts_with("diff --git "))
                                .unwrap_or(0);
                        }
                        self.diff = diff;
                        match files {
                            Ok(rows) => {
                                self.files.pos = rows.first_file();
                                self.files.rows = rows;
                            }
                            Err(e) => self.files.error = Some(e),
                        }
                        if std::mem::take(&mut self.files.focused) && !self.files.rows.is_empty() {
                            self.select_file(self.files.pos);
                        }
                    }
                    Ok(Preview::Patch(diff)) if self.files.focused => self.diff = diff,
                    Ok(Preview::Patch(_)) => {}
                    Err(_) => self.diff = Diff::plain(vec!["Preview unavailable".into()]),
                }
                dirty = true;
            }
        }
        if self.pending.is_some_and(|t| Instant::now() >= t) {
            self.pending = None;
            let (tx, rx) = mpsc::channel();
            let entry = self.rows[self.pos].clone();
            let branch = matches!(self.source, Source::Branches | Source::Remotes);
            let limit = self.log.as_ref().map_or(100, |log| log.rows.len() + 100);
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
                let preview = if branch {
                    let source = Source::History {
                        tip: entry.oid,
                        label: entry.name,
                        limit,
                    };
                    let rows = browse::list(&repo, &source);
                    Preview::History(source, rows)
                } else if let Some(file) = file {
                    let patch = match file {
                        Node::File(change) => history::patch(&repo, &entry.oid, &change),
                        Node::Folder { path, .. } => {
                            history::folder_patch(&repo, &entry.oid, &path)
                        }
                    };
                    Preview::Patch(Diff::new(patch.unwrap_or_else(|e| vec![e])))
                } else {
                    let files = if history {
                        history::changes(&repo, &entry.oid).map(Tree::new)
                    } else {
                        Ok(Tree::default())
                    };
                    let lines = browse::preview(&repo, &entry, stash).unwrap_or_else(|e| vec![e]);
                    Preview::Overview(Diff::new(lines), files)
                };
                let _ = tx.send(preview);
            });
            self.reading = Some(rx);
        }
        if let Some(log) = &mut self.log {
            dirty |= log.poll_preview(repo, true);
        }
        dirty
    }

    pub fn is_remote_view(&self) -> bool {
        matches!(self.source, Source::Remotes) || self.from_remotes
    }

    fn remote_key(&mut self, key: K) {
        use remote::{Operation as Op, Sync};
        if key == K::Char('n') {
            self.prompt = Some(Prompt::RemoteName);
            return;
        }
        let Some(entry) = self.rows.get(self.pos) else {
            return;
        };
        let Some(remote) = entry.remote.clone() else {
            return;
        };
        self.prompt = Some(match key {
            K::Char('r') if entry.oid.is_empty() => Prompt::RemoteRename(remote),
            K::Char('d') if entry.oid.is_empty() => Prompt::Confirm(
                format!("Remove {} and its tracking refs locally?", remote.name),
                Operation::Remote(Op::Remove(remote)),
            ),
            K::Enter if !entry.oid.is_empty() => Prompt::Confirm(
                format!(
                    "Create and switch to a local branch tracking {}?",
                    entry.name
                ),
                Operation::Remote(Op::Track(entry.clone())),
            ),
            K::Char(c @ ('f' | 'p' | 'P')) => {
                let op = match c {
                    'p' => Sync::Pull,
                    'P' => Sync::Push,
                    _ => Sync::Fetch,
                };
                match remote.confirm_sync(op, &entry.name) {
                    Ok(question) => {
                        Prompt::Confirm(question, Operation::Remote(Op::Sync(remote, op)))
                    }
                    Err(e) => Prompt::Alert(e),
                }
            }
            _ => return,
        });
    }

    pub fn input(&mut self, key: KeyEvent) -> Option<Action> {
        use Operation::*;
        if let Some(prompt) = self.prompt.take() {
            if matches!(prompt, Prompt::Alert(_)) {
                return None;
            }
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
                        Prompt::RemoteName => {
                            self.prompt = Some(Prompt::RemoteUrl(text));
                            return None;
                        }
                        Prompt::RemoteUrl(name) => Remote(remote::Operation::Add(name, text)),
                        Prompt::RemoteRename(remote) => {
                            Remote(remote::Operation::Rename(remote, text))
                        }
                        Prompt::Alert(_) => unreachable!(),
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
        if matches!(self.source, Source::Branches | Source::Remotes)
            && self.rows.get(self.pos).is_some_and(|e| !e.oid.is_empty())
        {
            if self.log_focused {
                if let Some(log) = self.log.as_mut() {
                    match key.code {
                        K::Esc if !log.full && !log.files.focused => self.log_focused = false,
                        K::Tab | K::BackTab
                            if !log.full
                                && (log.files.focused
                                    || (log.files.rows.is_empty() && !log.busy())) =>
                        {
                            if log.files.focused {
                                log.show_overview();
                            }
                            self.log_focused = false;
                        }
                        K::Char('q') if !log.full => return Some(Action::Close),
                        K::Char('g') => return Some(Action::Load(log.source.clone())),
                        _ => {
                            if let Some(Action::Load(Source::History { .. })) = log.input(key) {
                                self.pending = Some(Instant::now());
                            }
                        }
                    }
                } else if matches!(key.code, K::Esc | K::Tab | K::BackTab | K::Char('q')) {
                    self.log_focused = false;
                }
                // A key pressed in history must never trigger a branch write.
                return None;
            }
            if matches!(key.code, K::Tab | K::BackTab) {
                self.log_focused = true;
                return None;
            }
            if matches!(
                key.code,
                K::PageUp | K::PageDown | K::Left | K::Right | K::Char('[' | ']')
            ) {
                if let Some(log) = self.log.as_mut() {
                    log.input(key);
                }
                return None;
            }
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
        if self.files.focused && !self.full {
            let pos = self.files.pos;
            let node = self.files.rows.get(pos);
            let folder = matches!(node, Some(Node::Folder { .. }));
            let expanded = matches!(node, Some(Node::Folder { open: true, .. }));
            match key.code {
                K::Enter if folder => {
                    self.files.rows.toggle(pos);
                    return None;
                }
                K::Left if self.column > 0 => {}
                K::Left | K::Char('h') | K::Backspace => {
                    if expanded {
                        self.files.rows.toggle(pos);
                    } else if let Some(parent) = self.files.rows.parent(pos) {
                        self.files.viewport.reset();
                        self.select_file(parent);
                    }
                    return None;
                }
                K::Right | K::Char('l') if folder => {
                    if expanded {
                        self.files.viewport.reset();
                        self.select_file(pos + 1);
                    } else {
                        self.files.rows.toggle(pos);
                    }
                    return None;
                }
                _ => {}
            }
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
                    return Some(Action::Load(if self.from_remotes {
                        Source::Remotes
                    } else {
                        Source::Branches
                    }));
                }
                return Some(Action::Close);
            }
            K::Left => self.column = self.column.saturating_sub(8),
            K::Right => {
                self.column = (self.column + 8).min(
                    self.diff
                        .lines
                        .iter()
                        .map(|s| Line::from(s.as_str()).width())
                        .max()
                        .unwrap_or(0)
                        .saturating_sub(1) as u16,
                )
            }
            K::PageUp => self.offset = self.offset.saturating_sub(12),
            K::PageDown => {
                self.offset = (self.offset + 12).min(self.diff.lines.len().saturating_sub(1))
            }
            K::Char(']' | '[') => {
                if let Some(offset) = self.diff.hunk(self.offset, key.code == K::Char(']')) {
                    self.offset = offset;
                }
            }
            K::Enter
                if !matches!(self.source, Source::Branches | Source::Remotes)
                    && entry.is_some() =>
            {
                self.full = !self.full
            }
            _ => match (&self.source, key.code, entry) {
                (Source::Branches, K::Char('n'), _) => self.prompt = Some(Prompt::Create),
                (Source::Branches, K::Enter, Some(e)) if e.current => return Some(Action::Close),
                (Source::Branches, K::Enter, Some(e)) => {
                    return Some(Action::Run(Switch(e.clone())))
                }
                (Source::Branches | Source::Remotes, K::Char('g'), Some(e))
                    if !e.oid.is_empty() =>
                {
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
                (Source::Remotes, code, _) => self.remote_key(code),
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
        if let Some(log) = &self.log {
            return log.load_position(source);
        }
        if matches!(
            (&self.source, source),
            (Source::History { .. }, Source::History { .. })
        ) {
            self.pos
        } else {
            0
        }
    }

    fn branch_panes(&self, body: Rect) -> [Rect; 2] {
        if self.log.as_ref().is_some_and(|log| log.full) {
            return [Rect::default(), body];
        }
        let width = (body.width / 4).clamp(17, 34).min(body.width / 2);
        Layout::horizontal([Constraint::Length(width), Constraint::Min(0)]).areas(body)
    }

    fn panes(&self, body: Rect) -> [Rect; 3] {
        if self.full {
            return [Rect::default(), Rect::default(), body];
        }
        if matches!(self.source, Source::History { .. }) {
            let height = (body.height.saturating_mul(2) / 5)
                .max(4)
                .min(self.rows.len().clamp(1, 20) as u16 + 3);
            let [commits, details] =
                Layout::vertical([Constraint::Length(height), Constraint::Min(0)]).areas(body);
            let [files, preview] = pointer::panes(details);
            [commits, files, preview]
        } else {
            let [left, right] = pointer::panes(body);
            [left, Rect::default(), right]
        }
    }

    // The commit table has a fixed column header above the scrollable rows.
    fn list_area(&self, area: Rect) -> Rect {
        if matches!(self.source, Source::History { .. }) && area.height > 0 {
            Rect::new(area.x, area.y + 1, area.width, area.height - 1)
        } else {
            area
        }
    }

    fn draw_commits(&self, f: &mut Frame, area: Rect, active: bool, branch: Option<&str>) {
        let height = self.list_area(area).height.saturating_sub(2) as usize;
        let start = self.viewport.start(self.pos, self.rows.len(), height);
        let focused = active && !self.files.focused;
        let (marker, border) = if focused {
            ("▶ ", Color::Cyan)
        } else {
            ("", Color::DarkGray)
        };
        let title = if let Some(branch) = branch {
            format!(" {marker}Commits · {branch} ")
        } else {
            format!(" {marker}Commits ({}) ", self.rows.len())
        };
        let block = Block::bordered()
            .title(title.white())
            .border_style(Style::new().fg(border));
        if self.rows.is_empty() {
            f.render_widget(Paragraph::new(" No commits yet").block(block), area);
            return;
        }
        let width = block.inner(area).width;
        let show_hash = width >= 62;
        let gap = if show_hash { 2 } else { 1 };
        let author_width = (width / 4).clamp(10, 32);
        let time_width = 17;
        let subject_width = width.saturating_sub(
            author_width + time_width + if show_hash { 9 + 3 * gap } else { 2 * gap },
        );
        let mut headings = vec!["Subject", "Author", "Committed (local)"];
        let mut widths = vec![
            Constraint::Fill(1),
            Constraint::Length(author_width),
            Constraint::Length(time_width),
        ];
        if show_hash {
            headings.insert(0, "Commit");
            widths.insert(0, Constraint::Length(9));
        }
        let header = Row::new(headings).bold().cyan();
        let rows = self
            .rows
            .iter()
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(i, entry)| {
                let (author, time) = entry
                    .commit
                    .as_ref()
                    .map(|info| (info.author.as_str(), info.committed.as_str()))
                    .unwrap_or(("", ""));
                let selected = i == self.pos;
                let mut cells = Vec::with_capacity(4);
                let accent = |value, color| {
                    if selected {
                        Cell::from(value)
                    } else {
                        Cell::from(value).fg(color)
                    }
                };
                if show_hash {
                    cells.push(accent(clipped(&entry.name, 9), Color::Yellow));
                }
                cells.push(Cell::from(clipped(&entry.summary, subject_width)));
                cells.push(accent(clipped(author, author_width), Color::LightBlue));
                cells.push(accent(time.to_owned(), Color::Green));
                let row = Row::new(cells);
                if selected && focused {
                    row.black().on_cyan().bold()
                } else if selected {
                    row.bold().cyan().on_dark_gray()
                } else {
                    row
                }
            });
        f.render_widget(
            Table::new(rows, widths)
                .column_spacing(gap)
                .header(header)
                .block(block),
            area,
        );
    }

    pub fn mouse(&mut self, mouse: MouseEvent, area: Rect) {
        if self.prompt.is_some() {
            return;
        }
        let [_, body, _] = pointer::sections(area);
        if matches!(self.source, Source::Branches | Source::Remotes) {
            let [branches, details] = self.branch_panes(body);
            if details.contains(Position::new(mouse.column, mouse.row)) {
                if let Some(log) = &mut self.log {
                    self.log_focused = true;
                    log.mouse_body(mouse, details);
                }
            } else if let Some(pos) =
                self.viewport
                    .select(mouse, branches, self.pos, self.rows.len())
            {
                self.log_focused = false;
                if pos != self.pos {
                    self.select(pos);
                } else if let Some(log) = &mut self.log {
                    if log.files.focused {
                        log.show_overview();
                    }
                }
            }
        } else {
            self.mouse_body(mouse, body);
        }
    }

    fn mouse_body(&mut self, mouse: MouseEvent, body: Rect) {
        let [left, files, right] = self.panes(body);
        let left = self.list_area(left);
        if right.contains(Position::new(mouse.column, mouse.row)) {
            let max = self
                .diff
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
            if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
                self.files.rows.toggle(pos);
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
        let (title, hint) = match &self.source {
            Source::Remotes if !self.log_focused => (
                self.rows
                    .get(self.pos)
                    .and_then(|e| e.remote.as_ref())
                    .map(|r| format!("Remotes · {}", r.info()))
                    .unwrap_or_else(|| "Remotes".to_owned()),
                if self.rows.get(self.pos).is_some_and(|e| !e.oid.is_empty()) {
                    "Tab history · Enter track · f fetch · p pull · P push · n add · Esc back"
                } else {
                    "n add · f fetch · p pull · P push · r rename · d remove · Esc back"
                },
            ),
            Source::Branches | Source::Remotes => (
                if matches!(self.source, Source::Remotes) {
                    "Remotes"
                } else {
                    "Local branches"
                }
                .to_owned(),
                if !self.log_focused {
                    "Tab history · Enter switch · g full log · n create · r rename · d delete · Esc"
                } else if self.log.as_ref().is_some_and(|log| log.full) {
                    "Enter restore · PgUp/PgDn scroll · [ ] hunks · Esc back"
                } else if self.log.as_ref().is_some_and(|log| log.files.focused) {
                    "Tab branches · h/l folders · Enter toggle/zoom · Esc commits"
                } else {
                    "Tab files · ↑/↓ commits · Enter zoom · m more · g full log · Esc branches"
                },
            ),
            Source::History { label, .. } => (
                format!("History / {label}"),
                if self.files.focused && !self.full {
                    "Tab commits · h/l folders · Enter toggle/zoom · PgUp/PgDn scroll · Esc back"
                } else {
                    "Tab commits/files · Enter zoom · PgUp/PgDn scroll · [ ] hunks · m more · Esc back"
                },
            ),
            Source::Stashes => (
                "Stashes".to_owned(),
                "n save · u include untracked · a apply · p pop · d drop · Enter zoom · Esc back",
            ),
        };
        let header = crate::title_bar(top.width, head, repo_label, &title);
        f.render_widget(Paragraph::new(header).black().on_cyan(), top);
        if matches!(self.source, Source::Branches | Source::Remotes) {
            self.draw_branches(f, body);
        } else {
            self.draw_body(f, body, true, None);
        }
        let text = match &self.prompt {
            Some(Prompt::RemoteName) => format!(" New remote name > {}▏", self.input),
            Some(Prompt::RemoteUrl(name)) => {
                format!(" URL for {name} (no credentials) > {}▏", self.input)
            }
            Some(Prompt::RemoteRename(r)) => format!(" Rename {} to > {}▏", r.name, self.input),
            Some(Prompt::Alert(e)) => format!(" {e} · Esc back"),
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

    fn draw_branches(&self, f: &mut Frame, body: Rect) {
        let [left, right] = self.branch_panes(body);
        if left.width > 0 {
            let height = left.height.saturating_sub(2) as usize;
            let start = self.viewport.start(self.pos, self.rows.len(), height);
            let mut lines: Vec<Line> = self
                .rows
                .iter()
                .enumerate()
                .skip(start)
                .take(height)
                .map(|(i, e)| {
                    let mark = if e.current { "*" } else { " " };
                    let line = if let Some(remote) = &e.remote {
                        if e.oid.is_empty() {
                            Line::from(format!(
                                " ▾ {}",
                                clipped(&remote.name, left.width.saturating_sub(5))
                            ))
                            .bold()
                        } else {
                            let branch = &e.name[remote.name.len() + 1..];
                            Line::from(format!(
                                "  {mark} {}",
                                clipped(branch, left.width.saturating_sub(6))
                            ))
                        }
                    } else {
                        Line::from(format!(
                            " {mark} {}",
                            clipped(&e.name, left.width.saturating_sub(5))
                        ))
                    };
                    if i == self.pos && !self.log_focused {
                        line.black().on_cyan().bold()
                    } else if i == self.pos {
                        line.cyan().bold().on_dark_gray()
                    } else if e.current {
                        line.green().bold()
                    } else {
                        line
                    }
                })
                .collect();
            if lines.is_empty() {
                lines.push(
                    if matches!(self.source, Source::Remotes) {
                        " No remotes"
                    } else {
                        " No branches"
                    }
                    .dark_gray()
                    .into(),
                );
            }
            let name = if matches!(self.source, Source::Remotes) {
                "Remotes"
            } else {
                "Branches"
            };
            let (title, color) = if self.log_focused {
                (format!(" {name} "), Color::DarkGray)
            } else {
                (format!(" ▶ {name} "), Color::Cyan)
            };
            f.render_widget(
                Paragraph::new(lines).block(
                    Block::bordered()
                        .title(title.white())
                        .border_style(Style::new().fg(color)),
                ),
                left,
            );
        }
        if matches!(self.source, Source::Remotes)
            && self.rows.get(self.pos).is_none_or(|e| e.oid.is_empty())
        {
            let mut info = vec![];
            if let Some(remote) = self.rows.get(self.pos).and_then(|e| e.remote.as_ref()) {
                info.extend([
                    format!(" {}", remote.name).bold().cyan().into(),
                    format!(" {}", remote.url()).into(),
                    format!(" {}", remote.info()).into(),
                    Line::raw(""),
                    " f  Fetch remote branches".into(),
                    " p  Fast-forward current branch".into(),
                    " P  Push current branch".into(),
                    " r  Rename remote".into(),
                    " d  Remove local remote".into(),
                ]);
            } else {
                info.push(" Press n to add a remote.".into());
            }
            info.push(" Ctrl+O then c to clone a repository.".into());
            f.render_widget(
                Paragraph::new(info).block(Block::bordered().title(" Remote details ")),
                right,
            );
        } else if let Some(log) = &self.log {
            let branch = self.rows.get(self.pos).map(|entry| entry.name.as_str());
            log.draw_body(f, right, self.log_focused, branch);
        } else {
            let message = if self.busy() {
                " Loading history…"
            } else {
                self.diff
                    .lines
                    .first()
                    .map(String::as_str)
                    .unwrap_or(" No commits yet")
            };
            f.render_widget(
                Paragraph::new(message).block(Block::bordered().title(" Commits ")),
                right,
            );
        }
    }

    fn draw_body(&self, f: &mut Frame, body: Rect, active: bool, branch: Option<&str>) {
        let [left, files, right] = self.panes(body);
        if !self.full && matches!(self.source, Source::History { .. }) {
            self.draw_commits(f, left, active, branch);
            self.files.draw(f, files, self.busy());
        } else if !self.full {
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
                    if i == self.pos {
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
            let block = Block::bordered().title(format!(" {} entries ", self.rows.len()));
            f.render_widget(Paragraph::new(lines).block(block), left);
        }
        let detail = match (self.rows.get(self.pos), self.files.rows.get(self.files.pos)) {
            (Some(e), Some(file)) if self.files.focused => {
                format!(" {} · {} ", e.name, path_label(file.path()))
            }
            (Some(e), _) if branch.is_some() => format!(" Changes · {} · PgUp/PgDn ", e.name),
            (Some(e), _) if e.commit.is_some() => format!(" Commit details · {} ", e.name),
            (Some(e), _) => format!(" {} · {} ", e.name, e.summary),
            _ => " Preview ".into(),
        };
        if self.diff.lines.is_empty() && self.busy() {
            f.render_widget(
                Paragraph::new(" Loading preview…".dark_gray())
                    .block(Block::bordered().title(detail)),
                right,
            );
        } else {
            self.diff.draw(f, right, &detail, self.offset, self.column);
        }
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
            commit: None,
            remote: None,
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
        history.diff = Diff::new(vec!["commit overview".into()]);
        history.files.rows = Tree::new(
            ["one", "two"]
                .into_iter()
                .map(|path| history::Change {
                    status: 'M',
                    path: path.into(),
                    previous: None,
                    counts: Some((1, 1)),
                })
                .collect(),
        );
        history.input(K::Tab.into());
        history.input(K::Down.into());
        assert_eq!(history.files.pos, 1);
        assert_eq!(history.pos, 0);
        history.input(K::Esc.into());
        assert_eq!(history.diff.lines, ["commit overview"]);
        assert!(!history.files.focused);
        history.input(K::Down.into());
        assert_eq!(history.pos, 1);
        assert!(history.files.rows.is_empty());
    }
    #[test]
    fn author_and_commit_time_stay_visible_and_clicks_skip_the_header() {
        let source = Source::History {
            tip: "HEAD".into(),
            label: "main".into(),
            limit: 100,
        };
        let mut commit = entry();
        commit.summary = "A very long subject ".repeat(10);
        commit.commit = Some(browse::CommitInfo {
            author: "Jamie Smith".into(),
            committed: "2026-12-27 21:34".into(),
        });
        let mut history = Browser::new(source, vec![commit; 12], 0);
        for width in [60, 80, 120] {
            let mut term = Terminal::new(backend::TestBackend::new(width, 24)).unwrap();
            let frame = term.draw(|f| history.draw(f, "repo", "main")).unwrap();
            let lines: Vec<String> = frame
                .buffer
                .content
                .chunks(width as usize)
                .map(|row| row.iter().map(|cell| cell.symbol()).collect())
                .collect();
            assert!(lines[2].contains("Committed (local)"), "{}", lines[2]);
            assert!(lines[3].contains("Jamie Smith"), "{}", lines[3]);
            assert!(lines[3].contains("2026-12-27 21:34"), "{}", lines[3]);
            assert!(lines[3].contains('…'));
        }
        let mut mouse = MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 74,
            row: 4,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        let area = Rect::new(0, 0, 80, 24);
        history.mouse(mouse, area);
        assert_eq!(history.pos, 1);
        mouse.row = 2;
        history.mouse(mouse, area);
        assert_eq!(history.pos, 1);
    }
    #[test]
    fn clipping_respects_display_width() {
        assert_eq!(clipped("李海", 4), "李海");
        assert_eq!(clipped("李海燕", 4), "李…");
        assert_eq!(clipped("Cafe\u{301} Example", 5), "Cafe\u{301}…");
    }
    #[test]
    fn branch_history_navigation_keeps_checkout_actions_in_branch_list() {
        let mut main = entry();
        main.name = "main".into();
        main.current = true;
        let mut branches = Browser::new(Source::Branches, vec![main, entry()], 0);
        branches.input(K::Down.into());
        branches.pending = None;
        let source = Source::History {
            tip: "abc123".into(),
            label: "topic".into(),
            limit: 100,
        };
        branches.input(K::Tab.into());
        // Install a completed overview without touching any repository.
        let mut log = Browser::new(source, vec![entry(), entry()], 0);
        log.pending = None;
        let (send, rx) = mpsc::channel();
        log.reading = Some(rx);
        let changed = history::Change {
            status: 'M',
            path: "src/lib.rs".into(),
            previous: None,
            counts: Some((1, 0)),
        };
        send.send(Preview::Overview(
            Diff::new(vec![
                "Author: A".into(),
                "diff --git a/src/lib.rs b/src/lib.rs".into(),
                "+new".into(),
            ]),
            Ok(Tree::new(vec![changed])),
        ))
        .unwrap();
        log.poll_preview(std::path::Path::new("."), true);
        assert_eq!(log.offset, 1);
        branches.log = Some(Box::new(log));
        assert!(branches.input(K::Enter.into()).is_none());
        assert!(branches.log.as_ref().unwrap().full);
        branches.input(K::Esc.into());
        branches.input(K::Tab.into());
        assert!(branches.log.as_ref().unwrap().files.focused);
        branches.input(K::Esc.into());
        assert_eq!(branches.log.as_ref().unwrap().offset, 1);
        branches.input(K::Down.into());
        assert_eq!(branches.log.as_ref().unwrap().pos, 1);
        assert!(branches.input(K::Char('d').into()).is_none());
        assert!(branches.prompt.is_none());
        branches.input(K::Esc.into());
        assert!(
            matches!(branches.input(K::Enter.into()),Some(Action::Run(Operation::Switch(e))) if e.name=="topic")
        );
    }

    #[test]
    fn branch_and_preview_labels_are_distinct() {
        let mut branches = Browser::new(Source::Branches, vec![entry()], 0);
        let source = Source::History {
            tip: "abc123".into(),
            label: "topic".into(),
            limit: 100,
        };
        branches.log = Some(Box::new(Browser::new(source, vec![entry()], 0)));
        for width in [80, 120] {
            let mut term = Terminal::new(backend::TestBackend::new(width, 24)).unwrap();
            let frame = term
                .draw(|f| branches.draw(f, "1/1 repository", "main"))
                .unwrap();
            let screen: String = frame
                .buffer
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            for label in [
                "BRANCH main",
                "Commits · topic",
                "First change",
                "Changed files",
                "Changes · topic",
            ] {
                assert!(screen.contains(label), "{label}");
            }
            assert_eq!(frame.buffer[(8, 0)].bg, Color::Green);
        }
    }
}
