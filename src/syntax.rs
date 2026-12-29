use ratatui::prelude::*;
use std::{path::Path, sync::LazyLock};
use two_face::{
    re_exports::syntect::{
        highlighting::{FontStyle, HighlightState, Highlighter, RangedHighlightIterator, Theme},
        parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet},
    },
    theme::EmbeddedThemeName,
};

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_no_newlines);
static THEME: LazyLock<Theme> = LazyLock::new(|| {
    two_face::theme::extra()
        .get(EmbeddedThemeName::Ansi)
        .clone()
});
static HIGHLIGHTER: LazyLock<Highlighter> = LazyLock::new(|| Highlighter::new(&THEME));

fn language(path: &Path) -> Option<&'static SyntaxReference> {
    // Resolve from the Git path alone, even for deleted or historical files.
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let ext = match ext {
        "h" => "c",
        "ino" | "C" => "cpp",
        _ => ext,
    };
    path.file_name()
        .and_then(|s| s.to_str())
        .and_then(|name| SYNTAXES.find_syntax_by_extension(name))
        .or_else(|| SYNTAXES.find_syntax_by_extension(ext))
}

// Store byte boundaries, not a second copy of every source line.
#[derive(Default)]
pub struct Tokens(Vec<(usize, Style)>);

impl Tokens {
    pub fn render<'a>(&self, text: &'a str, patch: bool) -> Option<Line<'a>> {
        if self.0.is_empty() {
            return None;
        }
        let mut spans = Vec::with_capacity(self.0.len() + 1);
        let mut start = 0;
        if patch {
            let marker = match &text[..1] {
                "+" => "+".green().bold(),
                "-" => "-".red().bold(),
                _ => " ".into(),
            };
            spans.push(marker);
            start = 1;
        }
        let code = &text[start..];
        let mut prev = 0;
        for &(end, style) in &self.0 {
            spans.push(Span::styled(&code[prev..end], style));
            prev = end;
        }
        Some(Line::from(spans))
    }
}

#[derive(Default)]
pub struct Source {
    language: Option<&'static SyntaxReference>,
    state: Option<(ParseState, HighlightState)>,
}

impl Source {
    pub fn new(path: &Path) -> Self {
        Self {
            language: language(path),
            state: None,
        }
    }

    pub fn reset(&mut self) {
        self.state = None;
    }

    pub fn line(&mut self, text: &str, first: bool) -> Tokens {
        if first && self.language.is_none() && text.starts_with("#!") {
            self.language = SYNTAXES.find_syntax_by_first_line(text);
        }
        let Some(syntax) = self.language else {
            return Tokens::default();
        };
        let (parser, state) = self.state.get_or_insert_with(|| {
            (
                ParseState::new(syntax),
                HighlightState::new(&HIGHLIGHTER, ScopeStack::new()),
            )
        });
        let Ok(changes) = parser.parse_line(text, &SYNTAXES) else {
            self.reset();
            return Tokens::default();
        };
        let mut tokens = Tokens::default();
        for (style, _, range) in RangedHighlightIterator::new(state, &changes, text, &HIGHLIGHTER) {
            // The ANSI theme encodes terminal palette indices in the red channel.
            let fg = style.foreground;
            let color = match fg.a {
                0 => Color::Indexed(fg.r),
                1 => Color::Reset,
                _ => Color::Rgb(fg.r, fg.g, fg.b),
            };
            let mut paint = Style::new().fg(color);
            if style.font_style.contains(FontStyle::BOLD) {
                paint = paint.bold();
            }
            if style.font_style.contains(FontStyle::ITALIC) {
                paint = paint.italic();
            }
            if let Some((end, last)) = tokens.0.last_mut() {
                if *last == paint {
                    *end = range.end;
                    continue;
                }
            }
            tokens.0.push((range.end, paint));
        }
        tokens
    }
}

// Keep independent parser state for removed and added lines. A deleted comment
// opener, for example, must not change the interpretation of new code.
#[derive(Default)]
pub struct Patch {
    old: Source,
    new: Source,
}

impl Patch {
    pub fn metadata(&mut self, line: &str) {
        if line.starts_with("diff --git ") {
            *self = Self::default();
        } else if let Some(path) = line.strip_prefix("--- ") {
            self.old = Source::new(Path::new(path.trim_end().trim_matches('"')));
        } else if let Some(path) = line.strip_prefix("+++ ") {
            self.new = Source::new(Path::new(path.trim_end().trim_matches('"')));
        }
    }

    pub fn hunk(&mut self) {
        self.old.reset();
        self.new.reset();
    }

    pub fn line(&mut self, text: &str, old: u32, new: u32) -> Tokens {
        let code = text.get(1..).unwrap_or("");
        if old != 0 {
            let tokens = self.old.line(code, old == 1);
            if new == 0 {
                return tokens;
            }
        }
        self.new.line(code, new == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_common_source_files_and_build_scripts() {
        for (path, example) in [
            ("file.rs", "pub fn run() {}"),
            ("firmware.h", "int value = 42;"),
            ("file.cpp", "int main() { return 0; }"),
            ("blink.ino", "void setup() {}"),
            ("file.py", "def run(value):"),
            ("file.go", "func main() {}"),
            ("file.js", "const x = 123;"),
            ("file.jsx", "const x = <div />;"),
            ("file.ts", "const x: number = 5;"),
            ("file.tsx", "const x = <div />;"),
            ("File.java", "public class Example {}"),
            ("File.cs", "class Example {}"),
            ("file.swift", "let answer = 42"),
            ("file.kt", "fun run() {}"),
            ("file.rb", "def run(value)"),
            ("file.php", "<?php echo 42; ?>"),
            ("file.sh", "echo \"$HOME\""),
            ("file.sql", "SELECT * FROM foo"),
            ("file.html", "<h1>Title</h1>"),
            ("file.css", "body { color: red; }"),
            ("file.json", "{\"answer\":42}"),
            ("file.yaml", "answer: 42"),
            ("Cargo.toml", "answer = 42"),
            ("Dockerfile", "FROM alpine"),
            ("Makefile", "all: main.o"),
            ("file.md", "# Header"),
        ] {
            let mut source = Source::new(Path::new(path));
            let tokens = source.line(example, true);
            let line = tokens
                .render(example, false)
                .unwrap_or_else(|| panic!("No tokens: {path}"));
            assert_eq!(line.to_string(), example);
            assert!(
                line.spans
                    .iter()
                    .any(|s| matches!(s.style.fg, Some(Color::Indexed(_)))),
                "No coloring: {path}"
            );
        }
    }

    #[test]
    fn detects_shebang_and_leaves_unknown_files_alone() {
        let mut source = Source::new(Path::new("tool"));
        source.line("#!/usr/bin/env python3", true);
        assert_eq!(source.language.unwrap().name, "Python");
        let mut unknown = Source::new(Path::new("example.unknownsuffix"));
        assert!(unknown.line("fn test() {}", true).0.is_empty());
    }

    #[test]
    fn comments_do_not_leak_between_old_and_new_or_cross_hunks() {
        let mut patch = Patch::default();
        patch.metadata("--- a/example.c");
        patch.metadata("+++ b/example.c");
        patch.line("-/*", 1, 0);
        let old = patch.line("-int n = 3;", 2, 0);
        let new = patch.line("+int n = 3;", 0, 1);
        assert!(old.0.len() < new.0.len());
        patch.hunk();
        assert_eq!(patch.line("-int n = 3;", 100, 0).0, new.0);
    }
}
