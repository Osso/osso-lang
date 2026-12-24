//! `std::socket`: TCP connections and Unix sockets.

use crate::code::panic;
use crate::effect::Effect;
use crate::native::{Native, bytes, count_of, native};
use crate::number;
use crate::operations::show;
use crate::system::{from_bytes, require_count, result};
use crate::task::{lock, shared};
use crate::value::{Data, Shared, Value};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::mem::{offset_of, zeroed};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Only the user can connect.
const MODE: libc::mode_t = 0o600;
const WAITING_CONNECTIONS: i32 = 128;

struct Listener {
    address: String,
    source: Source,
}

enum Source {
    Tcp(TcpListener),
    Unix(UnixListener),
}

struct Stream {
    address: String,
    socket: Arc<UnixStream>,
    reader: Mutex<Reader>,
    /// Keeps the texts of two tasks apart.
    writing: Mutex<()>,
}

struct Reader {
    source: BufReader<Socket>,
    /// What a read got before an error, such as a timeout. The next read starts with it.
    started: Vec<u8>,
}

struct Socket(Arc<UnixStream>);

impl Read for Socket {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buffer).map_err(timed_out)
    }
}

/// The system reports the end of a time limit as an operation that would wait.
fn timed_out(error: io::Error) -> io::Error {
    match error.kind() {
        ErrorKind::WouldBlock => io::Error::new(ErrorKind::TimedOut, "the time is over"),
        _ => error,
    }
}

impl Shared for Listener {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "listener"
    }
}

impl Shared for Stream {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "stream"
    }
}

impl Listener {
    fn accept(&self) -> io::Result<Stream> {
        match &self.source {
            Source::Tcp(listener) => {
                let (socket, address) = listener.accept()?;
                Stream::tcp(address.to_string(), socket)
            }
            Source::Unix(listener) => Ok(Stream::new(self.address.clone(), listener.accept()?.0)),
        }
    }

    fn port(&self) -> io::Result<Option<u16>> {
        match &self.source {
            Source::Tcp(listener) => listener.local_addr().map(|address| Some(address.port())),
            Source::Unix(_) => Ok(None),
        }
    }
}

impl Stream {
    fn new(address: String, socket: UnixStream) -> Self {
        let socket = Arc::new(socket);
        let source = BufReader::new(Socket(socket.clone()));
        let reader = Mutex::new(Reader { source, started: Vec::new() });
        Self { address, socket, reader, writing: Mutex::default() }
    }

    /// Both kinds of socket have the same operations after they are connected, so one type is enough.
    fn tcp(address: String, socket: TcpStream) -> io::Result<Self> {
        // A short request must not wait for more data.
        socket.set_nodelay(true)?;
        Ok(Self::new(address, OwnedFd::from(socket).into()))
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        let _writing = lock(&self.writing);
        (&*self.socket).write_all(data).map_err(timed_out)
    }

    fn set_timeout(&self, limit: Option<Duration>) -> io::Result<()> {
        self.socket.set_read_timeout(limit)?;
        self.socket.set_write_timeout(limit)
    }
}

impl Reader {
    fn line(&mut self, limit: usize) -> io::Result<Option<String>> {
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
    fn exact(&mut self, count: usize) -> io::Result<Vec<u8>> {
        let missing = count.saturating_sub(self.started.len());
        (&mut self.source).take(missing as u64).read_to_end(&mut self.started)?;
        require_count(self.started.len(), count)?;
        let rest = self.started.split_off(count);
        Ok(std::mem::replace(&mut self.started, rest))
    }

    fn bytes(&mut self, limit: usize) -> io::Result<Vec<u8>> {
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

/// The places that an address such as `example.com:80` names.
fn places(address: &str) -> io::Result<Vec<SocketAddr>> {
    let found = address.to_socket_addrs().map_err(|error| match error.kind() {
        ErrorKind::InvalidInput => io::Error::other(
            "an address has a host and a port from 0 to 65535, such as `127.0.0.1:7000`",
        ),
        _ => error,
    })?;
    Ok(found.collect())
}

fn listen_tcp(address: &str) -> io::Result<TcpListener> {
    TcpListener::bind(&places(address)?[..])
}

fn connect(address: &str, limit: Duration) -> io::Result<Stream> {
    let mut last = io::Error::other("the name has no address");
    for target in places(address)? {
        match TcpStream::connect_timeout(&target, limit) {
            Ok(socket) => return Stream::tcp(address.to_string(), socket),
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn listen_unix(path: &str) -> io::Result<UnixListener> {
    match bind_unix(path) {
        Err(error) if error.kind() == ErrorKind::AddrInUse && is_left_over(path) => {
            std::fs::remove_file(path)?;
            bind_unix(path)
        }
        outcome => outcome,
    }
}

/// Whether the path is a socket that no program listens on any more.
fn is_left_over(path: &str) -> bool {
    let is_socket = std::fs::symlink_metadata(path).is_ok_and(|data| data.file_type().is_socket());
    let refused = |error: io::Error| error.kind() == ErrorKind::ConnectionRefused;
    is_socket && UnixStream::connect(path).is_err_and(refused)
}

/// As `UnixListener::bind`, but the file has its mode from the start.
fn bind_unix(path: &str) -> io::Result<UnixListener> {
    let check = |code: i32| if code < 0 { Err(io::Error::last_os_error()) } else { Ok(code) };
    // SAFETY: zero is a valid value for each field.
    let mut address: libc::sockaddr_un = unsafe { zeroed() };
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    if path.is_empty() || path.len() >= address.sun_path.len() || path.contains('\0') {
        let longest = address.sun_path.len() - 1;
        return Err(io::Error::other(format!("the path of a socket has 1 to {longest} bytes")));
    }
    for (target, byte) in address.sun_path.iter_mut().zip(path.bytes()) {
        *target = byte as libc::c_char;
    }
    let length = offset_of!(libc::sockaddr_un, sun_path) + path.len() + 1;
    // SAFETY: the calls get a socket that this function owns, and an address that is `length` long.
    unsafe {
        let socket = check(libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0))?;
        let socket = OwnedFd::from_raw_fd(socket);
        check(libc::fchmod(socket.as_raw_fd(), MODE))?;
        let address = (&raw const address).cast();
        check(libc::bind(socket.as_raw_fd(), address, length as libc::socklen_t))?;
        check(libc::listen(socket.as_raw_fd(), WAITING_CONNECTIONS))?;
        Ok(socket.into())
    }
}

fn duration(seconds: &Value) -> Duration {
    match Duration::try_from_secs_f64(number::to_float(seconds)) {
        Ok(limit) if !limit.is_zero() => limit,
        _ => panic(format!("{} seconds is not a time limit", show(seconds))),
    }
}

fn object(value: impl Shared + 'static) -> Value {
    Value::object(Data::Shared(Arc::new(value)))
}

/// The result of an operation on a stream.
fn on_stream<T>(
    stream: &Value,
    work: impl FnOnce(&Stream) -> io::Result<T>,
    value: impl FnOnce(T) -> Value,
) -> Value {
    let stream: &Stream = shared(stream);
    result(&stream.address, work(stream), value)
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "Listener::tcp" => native!(Effect::Network, |a| {
            let address = a.value(0);
            listening(address.as_str(), listen_tcp(address.as_str()).map(Source::Tcp))
        }),
        "Listener::unix" => native!(Effect::Network, |a| {
            let path = a.value(0);
            listening(path.as_str(), listen_unix(path.as_str()).map(Source::Unix))
        }),
        "Listener::port" => native!(|a| {
            let listener = a.value(0);
            let listener: &Listener = shared(&listener);
            let port = |port: Option<u16>| Value::option(port.map(|port| Value::int(port.into())));
            result(&listener.address, listener.port(), port)
        }),
        "Listener::accept" => native!(|a| {
            let listener = a.value(0);
            let listener: &Listener = shared(&listener);
            result(&listener.address, listener.accept(), object)
        }),
        "Stream::tcp" => native!(Effect::Network, |a| {
            let (address, limit) = (a.value(0), a.value(1));
            result(address.as_str(), connect(address.as_str(), duration(&limit)), object)
        }),
        "Stream::unix" => native!(Effect::Network, |a| {
            let path = a.value(0);
            let stream = |socket| object(Stream::new(path.as_str().to_string(), socket));
            result(path.as_str(), UnixStream::connect(path.as_str()), stream)
        }),
        "Stream::read_line" => native!(|a| {
            let (stream, limit) = (a.value(0), count_of(&a.value(1)));
            let line = |line: Option<String>| Value::option(line.map(Value::str));
            on_stream(&stream, |stream| lock(&stream.reader).line(limit), line)
        }),
        "Stream::read" => native!(|a| {
            let (stream, limit) = (a.value(0), count_of(&a.value(1)));
            if limit == 0 {
                panic("`read` needs a limit of at least 1");
            }
            on_stream(&stream, |stream| lock(&stream.reader).bytes(limit), from_bytes)
        }),
        "Stream::read_exact" => native!(|a| {
            let (stream, count) = (a.value(0), count_of(&a.value(1)));
            on_stream(&stream, |stream| lock(&stream.reader).exact(count), from_bytes)
        }),
        "Stream::write" => native!(|a| {
            let (stream, text) = (a.value(0), a.value(1));
            on_stream(&stream, |stream| stream.write(text.as_str().as_bytes()), |()| Value::UNIT)
        }),
        "Stream::write_bytes" => native!(|a| {
            let (stream, data) = (a.value(0), a.value(1));
            on_stream(&stream, |stream| stream.write(bytes(&data)), |()| Value::UNIT)
        }),
        "Stream::end" => native!(|a| {
            let end = |stream: &Stream| stream.socket.shutdown(Shutdown::Write);
            on_stream(&a.value(0), end, |()| Value::UNIT)
        }),
        "Stream::set_timeout" => native!(|a| {
            let (stream, seconds) = (a.value(0), a.value(1));
            let limit = seconds.fields().first().map(duration);
            on_stream(&stream, |stream| stream.set_timeout(limit), |()| Value::UNIT)
        }),
        _ => return None,
    })
}

fn listening(address: &str, source: io::Result<Source>) -> Value {
    let listener = |source| object(Listener { address: address.to_string(), source });
    result(address, source, listener)
}
