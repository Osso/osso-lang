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
        if self.first == 0 && count == self.started.len() {
            return std::mem::take(&mut self.started);
        }
        let data = self.pending()[..count].to_vec();
        self.first += count;
        if self.first == self.started.len() {
            self.started = Vec::new();
            self.first = 0;
        }
        data
    }

    /// Only compact when more bytes must come from the source.
    fn compact(&mut self) {
        if self.first != 0 {
            self.started.drain(..self.first);
            self.first = 0;
        }
    }

    /// Include the delimiter. A previous failed read can have left more than one record.
    pub fn until(&mut self, byte: u8, limit: usize) -> io::Result<Vec<u8>> {
        let ready = &self.pending()[..limit.min(self.pending().len())];
        if let Some(end) = ready.iter().position(|&b| b == byte) {
            return Ok(self.consume(end + 1));
        }
        if ready.len() == limit {
            return Ok(self.consume(limit));
        }
        let missing = limit - ready.len();
        self.compact();
        (&mut self.source).take(missing as u64).read_until(byte, &mut self.started)?;
        Ok(std::mem::take(&mut self.started))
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
                if self.first > 0 {
                    self.first -= 1;
                } else {
                    self.started.push(b'\n');
                }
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
        self.compact();
        let missing = count - self.started.len();
        (&mut self.source).take(missing as u64).read_to_end(&mut self.started)?;
        require_count(self.started.len(), count)?;
        Ok(std::mem::take(&mut self.started))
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

impl<R: Seek> Input<R> {
    /// The next read starts at this byte. It asks the system again, because the file can have changed
    /// after the buffer got its bytes.
    pub fn seek(&mut self, position: u64) -> io::Result<()> {
        self.started.clear();
        self.first = 0;
        self.source.seek(SeekFrom::Start(position)).map(|_| ())
    }
}
