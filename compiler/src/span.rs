/// A half-open byte range in one source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start: start as u32, end: end as u32 }
    }

    pub fn to(self, other: Span) -> Self {
        Self { start: self.start, end: other.end }
    }

    pub fn text(self, source: &str) -> &str {
        &source[self.start as usize..self.end as usize]
    }
}

pub(crate) fn line_starts(text: &str) -> impl Iterator<Item = u32> + '_ {
    std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at as u32 + 1))
}

pub(crate) fn continuation_bytes(text: &str) -> Vec<u32> {
    if text.is_ascii() {
        return Vec::new();
    }
    (0..text.len()).filter(|&at| !text.is_char_boundary(at)).map(|at| at as u32).collect()
}

/// Each UTF-8 continuation byte adds one byte but no column.
pub(crate) fn indexed_position(starts: &[u32], continuations: &[u32], offset: u32) -> (usize, u32) {
    let line = starts.partition_point(|&start| start <= offset);
    let start = starts[line - 1];
    let extra = |at| continuations.partition_point(|&byte| byte < at);
    let column = offset - start - (extra(offset) - extra(start)) as u32 + 1;
    (line, column)
}

/// Line starts and UTF-8 offsets for repeated diagnostic lookups in one file.
pub struct Lines<'a> {
    pub(crate) text: &'a str,
    starts: Vec<u32>,
    continuations: Vec<u32>,
}

impl<'a> Lines<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, starts: line_starts(text).collect(), continuations: continuation_bytes(text) }
    }

    pub fn line_column(&self, offset: u32) -> (usize, usize) {
        let (line, column) = indexed_position(&self.starts, &self.continuations, offset);
        (line, column as usize)
    }

    pub(crate) fn line(&self, number: usize) -> &'a str {
        self.text[self.starts[number - 1] as usize..].lines().next().unwrap_or("")
    }
}

/// One-based line and column (in characters) of a byte offset.
pub fn line_column(source: &str, offset: u32) -> (usize, usize) {
    let before = &source[..offset as usize];
    let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
    let line = before.bytes().filter(|&byte| byte == b'\n').count() + 1;
    (line, before[line_start..].chars().count() + 1)
}
