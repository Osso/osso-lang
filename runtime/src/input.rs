//! Lines and blocks from a source that gives its data in pieces: a socket or a file.

use crate::system::require_count;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

const BLOCK: usize = 65536;

pub struct Input<R> {
    source: BufReader<R>,
    /// What a read got before an error, such as a timeout. The next read starts with it.
    started: Vec<u8>,
    /// Move this index, not the unread suffix, when a retry asks for a shorter record.
    first: usize,
}

impl<R: Read> Input<R> {
    pub fn new(source: R) -> Self {
        Self::after(Vec::new(), source)
    }

    /// Gives these bytes first.
    pub fn after(started: Vec<u8>, source: R) -> Self {
        Self { source: BufReader::with_capacity(BLOCK, source), started, first: 0 }
    }

    fn pending(&self) -> &[u8] {
        &self.started[self.first..]
    }

    fn consume(&mut self, count: usize) -> Vec<u8> {
        if count == self.pending().len() {
            return self.finish();
        }
        let data = self.pending()[..count].to_vec();
        self.first += count;
        data
    }

    fn finish(&mut self) -> Vec<u8> {
        if self.first == 0 {
            return std::mem::take(&mut self.started);
        }
        let data = self.pending().to_vec();
        self.started = Vec::new();
        self.first = 0;
        data
    }

    /// A retry can fail again. Move no more bytes than the caller has consumed.
    fn make_room(&mut self) {
        if self.first != 0 && self.first >= self.pending().len() {
            self.started.drain(..self.first);
            self.first = 0;
        }
    }

    fn put_back_newline(&mut self) {
        if self.first > 0 {
            self.first -= 1;
        } else {
            self.started.push(b'\n');
        }
    }

    /// Include the delimiter. A previous failed read can have left more than one record.
    pub fn until(&mut self, byte: u8, limit: usize) -> io::Result<Vec<u8>> {
        // A complete buffered record needs only the copy into the result.
        let ready = if self.pending().is_empty() { self.source.buffer() } else { self.pending() };
        let ready = &ready[..limit.min(ready.len())];
        if let Some(end) = memchr::memchr(byte, ready) {
            return self.bytes(end + 1);
        }
        if ready.len() == limit {
            return self.bytes(limit);
        }
        // Continue after the prefix we already searched, also when a later read fails.
        let missing = limit - ready.len();
        if self.pending().is_empty() {
            let prefix = self.source.buffer();
            self.started.extend_from_slice(prefix);
            self.source.consume(prefix.len());
        } else {
            self.make_room();
        }
        (&mut self.source).take(missing as u64).read_until(byte, &mut self.started)?;
        Ok(self.finish())
    }

    pub fn line(&mut self, limit: usize) -> io::Result<Option<String>> {
        // The end of the line does not count, and it can be `\r\n`.
        let mut line = self.until(b'\n', limit.saturating_add(2))?;
        if line.is_empty() {
            return Ok(None);
        }
        let has_end = line.ends_with(b"\n");
        if has_end {
            line.pop();
            if line.ends_with(b"\r") {
                line.pop();
            }
        }
        if line.len() > limit {
            if has_end {
                self.put_back_newline();
            }
            return Err(io::Error::other(format!("a line has more than {limit} bytes")));
        }
        let text = String::from_utf8(line);
        text.map(Some).map_err(|_| io::Error::other("a line is not UTF-8 text"))
    }

    /// Exactly `count` bytes. After an error, all that came is still there for the next read.
    pub fn exact(&mut self, count: usize) -> io::Result<Vec<u8>> {
        if count <= self.pending().len() {
            return Ok(self.consume(count));
        }
        self.make_room();
        let missing = count - self.pending().len();
        (&mut self.source).take(missing as u64).read_to_end(&mut self.started)?;
        require_count(self.pending().len(), count)?;
        Ok(self.finish())
    }

    pub fn bytes(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        if !self.pending().is_empty() {
            return Ok(self.consume(limit.min(self.pending().len())));
        }
        let ready = self.source.fill_buf()?;
        let data = ready[..limit.min(ready.len())].to_vec();
        self.source.consume(data.len());
        Ok(data)
    }
}

impl Input<std::fs::File> {
    pub fn metadata(&self) -> io::Result<std::fs::Metadata> {
        self.source.get_ref().metadata()
    }
}

impl<R: Seek> Input<R> {
    /// The next read starts at this byte. It asks the system again, because the file can have changed
    /// after the buffer got its bytes.
    pub fn seek(&mut self, position: u64) -> io::Result<()> {
        self.started.clear();
        self.first = 0;
        self.source.seek(SeekFrom::Start(position)).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_records_obey_the_limit_and_continue_across_blocks() {
        let mut data = b"a\nabc\0".to_vec();
        data.resize(BLOCK + 1, b'x');
        data.extend_from_slice(b"\0tail");
        let mut input = Input::new(data.as_slice());
        assert_eq!(input.until(b'\n', 8).unwrap(), b"a\n");
        assert_eq!(input.until(0, 2).unwrap(), b"ab");
        assert_eq!(input.until(0, 2).unwrap(), b"c\0");
        assert_eq!(input.until(0, BLOCK).unwrap(), &data[6..BLOCK + 2]);
        assert_eq!(input.until(0, BLOCK).unwrap(), b"tail");
        assert!(input.until(0, BLOCK).unwrap().is_empty());
    }
}
