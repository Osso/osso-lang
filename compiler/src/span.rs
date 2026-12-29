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

/// Line starts for repeated diagnostic lookups in one file.
pub struct Lines<'a> {
    pub(crate) text: &'a str,
    starts: Vec<u32>,
}

impl<'a> Lines<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, starts: line_starts(text).collect() }
    }

    pub fn line_column(&self, offset: u32) -> (usize, usize) {
        let line = self.starts.partition_point(|&start| start <= offset);
        let start = self.starts[line - 1] as usize;
        (line, self.text[start..offset as usize].chars().count() + 1)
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
