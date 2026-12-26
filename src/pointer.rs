use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::{prelude::*, widgets::Block};

pub fn sections(area: Rect) -> [Rect; 3] {
    Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area)
}

pub fn panes(body: Rect) -> [Rect; 2] {
    Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)]).areas(body)
}

pub fn wheel(kind: MouseEventKind, current: usize, max: usize) -> Option<usize> {
    match kind {
        MouseEventKind::ScrollUp => Some(current.saturating_sub(3)),
        MouseEventKind::ScrollDown => Some(current.saturating_add(3).min(max.max(current))),
        _ => None,
    }
}

#[derive(Default)]
pub struct Viewport {
    // Keep the clicked row under the pointer until keyboard navigation resumes.
    top: Option<usize>,
}

impl Viewport {
    pub fn reset(&mut self) {
        self.top = None;
    }

    pub fn start(&self, pos: usize, len: usize, height: usize) -> usize {
        self.top
            .unwrap_or_else(|| pos.saturating_sub(height / 2))
            .min(pos)
            .max(pos.saturating_sub(height.saturating_sub(1)))
            .min(len.saturating_sub(height))
    }

    pub fn select(
        &mut self,
        mouse: MouseEvent,
        pane: Rect,
        pos: usize,
        len: usize,
    ) -> Option<usize> {
        let area = Block::bordered().inner(pane);
        if len == 0 || !area.contains(Position::new(mouse.column, mouse.row)) {
            return None;
        }
        let height = area.height as usize;
        let start = self.start(pos, len, height);
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            let row = start + usize::from(mouse.row - area.y);
            if row >= len {
                return None;
            }
            self.top = Some(start);
            Some(row)
        } else {
            self.top = Some(wheel(mouse.kind, start, len.saturating_sub(height))?);
            wheel(mouse.kind, pos, len - 1)
        }
    }
}

#[test]
fn click_uses_scrolled_rows_and_ignores_borders_and_empty_space() {
    let area = Rect::new(0, 1, 30, 12);
    let mut view = Viewport::default();
    let mut mouse = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 4,
        row: 2,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    assert_eq!(view.select(mouse, area, 0, 40), Some(3));
    mouse.kind = MouseEventKind::Down(MouseButton::Left);
    mouse.row = 10;
    assert_eq!(view.select(mouse, area, 3, 40), Some(11));
    assert_eq!(view.start(11, 40, 10), 3);
    assert_eq!(view.select(mouse, area, 0, 2), None);
    mouse.row = 1;
    assert_eq!(view.select(mouse, area, 3, 40), None);
}
