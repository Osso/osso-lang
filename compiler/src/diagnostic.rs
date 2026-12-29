use crate::span::{Lines, Span};
use std::fmt::Write;

/// A replacement that fixes the reported error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub span: Span,
    pub replacement: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Stable identifier, for example `E0001`.
    pub code: &'static str,
    pub span: Span,
    pub message: String,
    /// What to do, in words.
    pub help: Option<String>,
    pub fix: Option<Fix>,
}

impl Diagnostic {
    pub fn new(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self { code, span, message: message.into(), help: None, fix: None }
    }

    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn fix(mut self, span: Span, replacement: impl Into<String>) -> Self {
        self.fix = Some(Fix { span, replacement: replacement.into() });
        self
    }

    pub fn render(&self, path: &str, source: &str) -> String {
        self.render_lines(path, &Lines::new(source))
    }

    pub fn render_lines(&self, path: &str, lines: &Lines<'_>) -> String {
        let source = lines.text;
        let (line, column) = lines.line_column(self.span.start);
        let text = lines.line(line);
        let available = text.chars().count().saturating_sub(column - 1).max(1);
        let width = self.span.text(source).chars().count().clamp(1, available);
        let gutter = line.to_string().len();
        let mut out = format!(
            "error[{}]: {}\n{:gutter$}--> {path}:{line}:{column}\n{line} | {text}\n{:gutter$} | {}{}\n",
            self.code,
            self.message,
            "",
            "",
            " ".repeat(column - 1),
            "^".repeat(width),
        );
        if let Some(help) = &self.help {
            writeln!(out, "help: {help}").unwrap();
        }
        if let Some(fix) = &self.fix {
            let old = fix.span.text(source);
            // The marked text already shows a place that is in it.
            let place = if (self.span.start..=self.span.end).contains(&fix.span.start) {
                String::new()
            } else {
                let (line, column) = lines.line_column(fix.span.start);
                format!(" at {line}:{column}")
            };
            match (old.is_empty(), fix.replacement.is_empty()) {
                (true, _) => writeln!(out, "fix: insert `{}`{place}", fix.replacement),
                (_, true) => writeln!(out, "fix: remove `{old}`{place}"),
                _ => writeln!(out, "fix: replace `{old}`{place} with `{}`", fix.replacement),
            }
            .unwrap();
        }
        out
    }
}
