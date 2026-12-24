//! A layout document: groups print on one line when they fit, otherwise their lines break.

pub const WIDTH: usize = 100;
const INDENT: usize = 4;

#[derive(Clone, Debug)]
pub enum Doc {
    Text(String),
    /// A space, or a line break in a broken group.
    Line,
    /// Nothing, or a line break in a broken group.
    SoftLine,
    /// Always a line break.
    HardLine,
    /// An empty line. It does not count as a line break itself.
    BlankLine,
    /// Printed only in a broken group.
    IfBroken(&'static str),
    Concat(Vec<Doc>),
    Indent(Box<Doc>),
    /// Indents only in a broken group, so a body inside a one-line chain keeps its position.
    IndentIfBroken(Box<Doc>),
    Group {
        doc: Box<Doc>,
        broken: bool,
        width: usize,
    },
}

pub fn text(value: impl Into<String>) -> Doc {
    Doc::Text(value.into())
}

pub fn concat(docs: impl IntoIterator<Item = Doc>) -> Doc {
    Doc::Concat(docs.into_iter().collect())
}

pub fn indent(doc: Doc) -> Doc {
    Doc::Indent(Box::new(doc))
}

pub fn indent_if_broken(doc: Doc) -> Doc {
    Doc::IndentIfBroken(Box::new(doc))
}

pub fn group(doc: Doc) -> Doc {
    Doc::Group { doc: Box::new(doc), broken: false, width: WIDTH }
}

/// A group that breaks when it is longer than `width`, wherever it starts.
pub fn short_group(doc: Doc, width: usize) -> Doc {
    Doc::Group { doc: Box::new(doc), broken: false, width }
}

pub fn broken_group(doc: Doc) -> Doc {
    Doc::Group { doc: Box::new(doc), broken: true, width: WIDTH }
}

/// The document without its possible line breaks. A group with a comment keeps them.
pub fn on_one_line(doc: Doc) -> Doc {
    match doc {
        Doc::Line => text(" "),
        Doc::SoftLine | Doc::IfBroken(_) => concat([]),
        Doc::Concat(docs) => concat(docs.into_iter().map(on_one_line)),
        Doc::Indent(doc) => indent(on_one_line(*doc)),
        Doc::IndentIfBroken(doc) | Doc::Group { doc, broken: false, .. } => on_one_line(*doc),
        other => other,
    }
}

#[derive(Clone, Copy)]
struct Entry<'a> {
    doc: &'a Doc,
    indent: usize,
    flat: bool,
}

pub fn print(doc: &Doc) -> String {
    let mut out = String::new();
    let mut column = 0;
    let mut stack = vec![Entry { doc, indent: 0, flat: false }];
    while let Some(entry) = stack.pop() {
        match entry.doc {
            Doc::Text(text) => {
                if column == 0 && !text.is_empty() {
                    out.extend(std::iter::repeat_n(' ', entry.indent));
                    column = entry.indent;
                }
                out.push_str(text);
                column += text.chars().count();
            }
            Doc::Line if entry.flat => {
                out.push(' ');
                column += 1;
            }
            Doc::SoftLine if entry.flat => {}
            Doc::Line | Doc::SoftLine | Doc::HardLine => {
                out.push('\n');
                column = 0;
            }
            Doc::BlankLine => out.push('\n'),
            Doc::IfBroken(text) => {
                if !entry.flat {
                    out.push_str(text);
                    column += text.len();
                }
            }
            Doc::Concat(docs) => stack.extend(docs.iter().rev().map(|doc| Entry { doc, ..entry })),
            Doc::Indent(doc) => stack.push(Entry { doc, indent: entry.indent + INDENT, ..entry }),
            Doc::IndentIfBroken(doc) => {
                let indent = if entry.flat { entry.indent } else { entry.indent + INDENT };
                stack.push(Entry { doc, indent, ..entry });
            }
            Doc::Group { doc, broken, width } => {
                let start = if column == 0 { entry.indent } else { column };
                let room = WIDTH.saturating_sub(start);
                let inner = Entry { doc, flat: true, ..entry };
                let flat = !broken
                    && fits(inner, &stack, room)
                    && (*width == WIDTH || fits(inner, &[], *width));
                stack.push(Entry { flat, ..inner });
            }
        }
    }
    out
}

/// Whether the text up to the next line break fits in `room` columns.
fn fits(first: Entry, rest: &[Entry], room: usize) -> bool {
    let mut room = room as isize;
    let mut stack = vec![first];
    let mut rest = rest.iter().rev();
    while room >= 0 {
        let Some(entry) = stack.pop().or_else(|| rest.next().copied()) else { return true };
        match entry.doc {
            Doc::Text(text) => room -= text.chars().count() as isize,
            Doc::Line if entry.flat => room -= 1,
            Doc::SoftLine if entry.flat => {}
            Doc::Line | Doc::SoftLine | Doc::HardLine | Doc::BlankLine => return true,
            Doc::IfBroken(text) if !entry.flat => room -= text.len() as isize,
            Doc::IfBroken(_) => {}
            Doc::Concat(docs) => stack.extend(docs.iter().rev().map(|doc| Entry { doc, ..entry })),
            Doc::Indent(doc) | Doc::IndentIfBroken(doc) => stack.push(Entry { doc, ..entry }),
            // A later group can break, and then its first line break ends the line.
            Doc::Group { doc, broken, .. } => {
                stack.push(Entry { doc, flat: entry.flat && !broken, ..entry });
            }
        }
    }
    false
}
