//! Lines and blocks from a source that gives its data in pieces: a socket or a file.

use crate::system::require_count;
use std::io::{self, BufRead, BufReader, Read, Seek};

const BLOCK: usize = 65536;

pub struct Input<R> {
    source: BufReader<R>,
    /// What a read got before an error, such as a timeout. The next read starts with it.
    started: Vec<u8>,
}

impl<R: Read> Input<R> {
    pub fn new(source: R) -> Self {
        Self::after(Vec::new(), source)
    }

    /// Gives these bytes first.
    pub fn after(started: Vec<u8>, source: R) -> Self {
        Self { source: BufReader::with_capacity(BLOCK, source), started }
    }

    pub fn line(&mut self, limit: usize) -> io::Result<Option<String>> {
        // The end of the line does not count, and it can be `\r\n`.
        let missing = limit.saturating_add(2).saturating_sub(self.started.len());
        if !self.started.contains(&b'\n') {
            (&mut self.source).take(missing as u64).read_until(b'\n', &mut self.started)?;
        }
        if self.started.is_empty() {
            return Ok(None);
        }
        let end = self.started.iter().position(|byte| *byte == b'\n');
        let end = end.map_or(self.started.len(), |end| end + 1).min(limit.saturating_add(2));
        let mut line: Vec<u8> = self.started.drain(..end).collect();
        let has_end = line.ends_with(b"\n");
        if has_end {
            line.pop();
            if line.ends_with(b"\r") {
                line.pop();
            }
        }
        if line.len() > limit {
            if has_end {
                self.started.insert(0, b'\n');
            }
            return Err(io::Error::other(format!("a line has more than {limit} bytes")));
        }
        let text = String::from_utf8(line);
        text.map(Some).map_err(|_| io::Error::other("a line is not UTF-8 text"))
    }

    /// Exactly `count` bytes. After an error, all that came is still there for the next read.
    pub fn exact(&mut self, count: usize) -> io::Result<Vec<u8>> {
        let missing = count.saturating_sub(self.started.len());
        (&mut self.source).take(missing as u64).read_to_end(&mut self.started)?;
        require_count(self.started.len(), count)?;
        let rest = self.started.split_off(count);
        Ok(std::mem::replace(&mut self.started, rest))
    }

    pub fn bytes(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        if !self.started.is_empty() {
            let count = limit.min(self.started.len());
            return Ok(self.started.drain(..count).collect());
        }
        let ready = self.source.fill_buf()?;
        let data = ready[..limit.min(ready.len())].to_vec();
        self.source.consume(data.len());
        Ok(data)
    }
}

impl<R: Seek> Input<R> {
    /// The next read starts at this byte. What the buffer has of that place stays in it.
    pub fn seek(&mut self, position: u64) -> io::Result<()> {
        self.started.clear();
        let now = self.source.stream_position()?;
        self.source.seek_relative(position.cast_signed().wrapping_sub(now.cast_signed()))
    }
}
