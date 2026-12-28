use ratatui::prelude::*;
use std::path::Path;

pub fn color(code: char) -> Color {
    match code {
        'A' => Color::Green,
        'M' => Color::Yellow,
        'D' => Color::Red,
        'R' => Color::Cyan,
        'C' => Color::Blue,
        'T' => Color::Magenta,
        '?' => Color::LightBlue,
        'U' => Color::LightRed,
        '*' => Color::Gray,
        _ => Color::Reset,
    }
}

pub fn highlight(line: Line<'_>, selected: bool) -> Line<'_> {
    if selected {
        line.bg(Color::Rgb(37, 56, 78)).bold()
    } else {
        line
    }
}

pub fn path_label(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect()
}

// Keep the filename visible when a long path exceeds the preview width.
pub fn preview_title(path: &Path, width: u16) -> String {
    let label = path_label(path);
    let span = Span::raw(label.as_str());
    let available = width.saturating_sub(4) as usize;
    let mut remaining = span.width();
    if remaining <= available {
        return format!(" {label} ");
    }
    let mut start = 0;
    for part in span.styled_graphemes(Style::default()) {
        start += part.symbol.len();
        remaining = remaining.saturating_sub(Span::raw(part.symbol).width());
        if remaining < available {
            break;
        }
    }
    format!(" …{} ", &label[start..])
}

// Truncate on grapheme boundaries so wide names cannot displace the timestamp.
pub fn clipped(value: &str, width: u16) -> String {
    if width == 0 {
        return String::new();
    }
    let span = Span::raw(value);
    let mut text = String::new();
    let mut used = 0;
    for part in span.styled_graphemes(Style::default()) {
        used += Span::raw(part.symbol).width();
        if used > width as usize
            || (used == width as usize && text.len() + part.symbol.len() < value.len())
        {
            text.push('…');
            break;
        }
        text.push_str(part.symbol);
    }
    text
}
