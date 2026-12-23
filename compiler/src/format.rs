//! The formatter. It has one style and no options.

mod doc;
mod expression;
mod item;
#[cfg(test)]
mod tests;

use crate::ast::Name;
use crate::diagnostic::Diagnostic;
use crate::parser::parse;
use crate::span::Span;
use doc::{Doc, broken_group, concat, group, indent, text};

/// Formats one file. A file with syntax errors is not changed.
pub fn format(source: &str) -> Result<String, Vec<Diagnostic>> {
    let parsed = parse(source);
    if !parsed.errors.is_empty() {
        return Err(parsed.errors);
    }
    let mut formatter = Formatter { source, comments: &parsed.comments };
    let doc = formatter.module(&parsed.module);
    let mut out = doc::print(&doc);
    out.truncate(out.trim_end().len());
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

struct Formatter<'a> {
    source: &'a str,
    /// Comments that are not printed yet.
    comments: &'a [Span],
}

impl Formatter<'_> {
    fn source_text(&self, span: Span) -> Doc {
        text(span.text(self.source))
    }

    /// Takes the next comment if it starts before `end`.
    fn comment_before(&mut self, end: u32) -> Option<Span> {
        let (first, rest) = self.comments.split_first()?;
        if first.start >= end {
            return None;
        }
        self.comments = rest;
        Some(*first)
    }

    fn comment_text(&self, comment: Span) -> Doc {
        text(comment.text(self.source).trim_end())
    }

    fn blank_line_before(&self, position: u32) -> bool {
        let before = &self.source[..position as usize];
        let space = &before[before.trim_end().len()..];
        space.bytes().filter(|&byte| byte == b'\n').count() > 1
    }

    /// Adds the separation from the previous line in the same body.
    fn start_line(&self, position: u32, lines: &mut Vec<Doc>, blank: bool) {
        if lines.is_empty() {
            return;
        }
        if blank || self.blank_line_before(position) {
            lines.push(Doc::BlankLine);
        }
        lines.push(Doc::HardLine);
    }

    /// The comments above `position`, each on its own line. Returns whether there were any.
    fn comment_lines(&mut self, position: u32, lines: &mut Vec<Doc>, mut blank: bool) -> bool {
        let mut any = false;
        while let Some(comment) = self.comment_before(position) {
            self.start_line(comment.start, lines, blank);
            lines.push(self.comment_text(comment));
            blank = false;
            any = true;
        }
        any
    }

    /// The comments after an element on its last line, and those inside it that had no place.
    fn trailing_comments(&mut self, end: u32) -> Option<Doc> {
        let line_end = self.source[end as usize..]
            .find('\n')
            .map_or(self.source.len(), |length| end as usize + length);
        let gap_end = self.comments.first().map_or(end, |comment| comment.start).max(end);
        let gap = &self.source[end as usize..gap_end as usize];
        let only_punctuation = gap.chars().all(|c| c.is_whitespace() || matches!(c, ',' | ';'));
        let limit = if only_punctuation { line_end as u32 } else { end };
        let first = self.comment_before(limit)?;
        let mut docs = vec![text(" "), self.comment_text(first)];
        while let Some(comment) = self.comment_before(limit) {
            docs.push(Doc::HardLine);
            docs.push(self.comment_text(comment));
        }
        Some(concat(docs))
    }

    /// One element per line, with its comments. `blank` asks for an empty line before an element.
    fn lines<T>(
        &mut self,
        items: &[T],
        span: impl Fn(&T) -> Span,
        blank: impl Fn(&T, &T) -> bool,
        mut print: impl FnMut(&mut Self, &T) -> Doc,
    ) -> Vec<Doc> {
        let mut lines = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let blank = index > 0 && blank(&items[index - 1], item);
            let commented = self.comment_lines(span(item).start, &mut lines, blank);
            self.start_line(span(item).start, &mut lines, blank && !commented);
            lines.push(print(self, item));
            lines.extend(self.trailing_comments(span(item).end));
        }
        lines
    }

    /// `{`, one line per element, `}`. `end` is the position after the closing brace.
    fn braces(&mut self, mut lines: Vec<Doc>, end: u32) -> Doc {
        self.comment_lines(end, &mut lines, false);
        if lines.is_empty() {
            return text("{}");
        }
        lines.insert(0, Doc::HardLine);
        concat([text("{"), indent(concat(lines)), Doc::HardLine, text("}")])
    }

    /// Elements separated by commas: on one line, or one per line with a final comma.
    /// `space` pads the brackets, as in `{ a }`.
    fn list<T>(
        &mut self,
        brackets: (&'static str, &'static str),
        space: bool,
        items: &[T],
        span: impl Fn(&T) -> Span,
        mut print: impl FnMut(&mut Self, &T) -> Doc,
    ) -> Doc {
        let (open, close) = brackets;
        if items.is_empty() {
            return text(format!("{open}{close}"));
        }
        let edge = || if space { Doc::Line } else { Doc::SoftLine };
        let mut docs = vec![edge()];
        let mut has_comments = false;
        for (index, item) in items.iter().enumerate() {
            while let Some(comment) = self.comment_before(span(item).start) {
                docs.extend([self.comment_text(comment), Doc::HardLine]);
                has_comments = true;
            }
            docs.push(print(self, item));
            let last = index + 1 == items.len();
            docs.push(if last { Doc::IfBroken(",") } else { text(",") });
            if let Some(comments) = self.trailing_comments(span(item).end) {
                docs.push(comments);
                has_comments = true;
            }
            if !last {
                docs.push(Doc::Line);
            }
        }
        let doc = concat([text(open), indent(concat(docs)), edge(), text(close)]);
        if has_comments { broken_group(doc) } else { group(doc) }
    }

    fn name(&self, name: &Name) -> Doc {
        text(&*name.text)
    }
}

/// Puts `separator` between the documents.
fn join(docs: Vec<Doc>, separator: &str) -> Doc {
    let mut joined = Vec::new();
    for (index, doc) in docs.into_iter().enumerate() {
        if index > 0 {
            joined.push(text(separator));
        }
        joined.push(doc);
    }
    concat(joined)
}
