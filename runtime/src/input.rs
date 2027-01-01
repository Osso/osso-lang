//! Lines and blocks from standard input, a socket or a file.

use crate::system::require_count;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

const BLOCK: usize = 65536;

/// Copy a complete record directly. Keep an unfinished prefix in `started` on error.
pub(crate) fn read_record(
    source: &mut impl BufRead,
    byte: u8,
    limit: usize,
    started: &mut Vec<u8>,
) -> io::Result<Vec<u8>> {
    let ready = loop {
        match source.fill_buf() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => break result?,
        }
    };
    let ready = &ready[..limit.min(ready.len())];
    let end = memchr::memchr(byte, ready);
    if end.is_some() || ready.len() == limit || ready.is_empty() {
        let count = end.map_or(ready.len(), |index| index + 1);
        let data = ready[..count].to_vec();
        source.consume(count);
        return Ok(data);
    }
    let prefix = ready.len();
    started.extend_from_slice(ready);
    source.consume(prefix);
    source.take((limit - prefix) as u64).read_until(byte, started)?;
    Ok(std::mem::take(started))
}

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
        if self.pending().is_empty() {
            return read_record(&mut self.source, byte, limit, &mut self.started);
        }
        let ready = &self.pending()[..limit.min(self.pending().len())];
        if let Some(end) = memchr::memchr(byte, ready) {
            return Ok(self.consume(end + 1));
        }
        if ready.len() == limit {
            return Ok(self.consume(limit));
        }
        let missing = limit - ready.len();
        self.make_room();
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

    /// Keep the prefix until the caller accepts the count, including after a failed read.
    fn fill(&mut self, count: usize) -> io::Result<usize> {
        if count <= self.pending().len() {
            return Ok(count);
        }
        self.make_room();
        let missing = count - self.pending().len();
        (&mut self.source).take(missing as u64).read_to_end(&mut self.started)?;
        Ok(self.pending().len())
    }

    pub fn exact(&mut self, count: usize) -> io::Result<Vec<u8>> {
        require_count(self.fill(count)?, count)?;
        Ok(self.consume(count))
    }

    pub fn up_to(&mut self, count: usize) -> io::Result<Vec<u8>> {
        let found = self.fill(count)?;
        Ok(self.consume(found))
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
        self.source.seek(SeekFrom::Start(position))?;
        self.started.clear();
        self.first = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_read_keeps_the_prefix_on_error() {
        use std::io::Write;
        use std::os::unix::net::UnixStream;

        let (reader, mut writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut input = Input::new(reader);
        writer.write_all(b"abc").unwrap();
        assert_eq!(input.up_to(5).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(input.up_to(1).unwrap(), b"a");
        writer.write_all(b"def").unwrap();
        assert_eq!(input.up_to(5).unwrap(), b"bcdef");
    }

    #[test]
    fn a_record_retries_an_interrupted_refill() {
        struct InterruptedOnce(bool);
        impl Read for InterruptedOnce {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if !self.0 {
                    self.0 = true;
                    return Err(io::ErrorKind::Interrupted.into());
                }
                b"a\nb".as_slice().read(buf)
            }
        }
        let mut input = Input::new(InterruptedOnce(false));
        assert_eq!(input.until(b'\n', 3).unwrap(), b"a\n");
        assert_eq!(input.bytes(1).unwrap(), b"b");
    }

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
