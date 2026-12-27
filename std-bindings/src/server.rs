//! The server of `std::http`: HTTP/1.1, one thread for each connection.

use crate::http::Response;
use osso_binding::{Bytes, Handle, Named, data};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// More clients wait until one of the others is gone.
const MOST_CONNECTIONS: usize = 500;
/// For the first line and the headers, and also for the lines after a body in chunks.
const MOST_HEAD: usize = 64 * 1024;
/// The most that one read of a connection gives.
const BLOCK: usize = 64 * 1024;
const MOST_HEADERS: usize = 100;
/// For a complete head, and for each part of a body.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How long a closed connection reads what the client still sends. Without this, the client can lose
/// the response.
const LINGER: Duration = Duration::from_secs(2);

pub struct Server {
    listener: TcpListener,
    requests: Mutex<Receiver<Request>>,
}

/// A request, until it has its response.
pub struct Waiting {
    request: Mutex<Option<Request>>,
    received: Received,
}

impl Named for Server {
    const NAME: &'static str = "Server";
}

impl Named for Waiting {
    const NAME: &'static str = "Waiting";
}

data! {
    #[derive(Clone)]
    pub struct Received {
        method: String,
        path: String,
        query: String,
        headers: Vec<(String, String)>,
        remote: String,
    }

    /// A connection that the server does not own any more, and what it has read after the request.
    pub struct Opened {
        descriptor: i64,
        start: Bytes,
    }
}

struct Request {
    received: Received,
    connection: Connection,
    body: Body,
    is_read: bool,
    /// The client waits for a permission before it sends the body.
    is_asking: bool,
    /// The client can send another request on this connection.
    is_kept: bool,
    /// For a program that forgets the response, or cannot give one because the body is wrong.
    status_without_response: u16,
    /// Gives the connection back to its thread.
    done: Sender<Connection>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Body {
    /// The bytes that are still to come.
    Sized(u64),
    /// The bytes that are still to come in this chunk.
    Chunked { rest: u64, is_first: bool },
}

struct Connection {
    stream: TcpStream,
    /// Bytes that are read, but not used.
    buffer: Vec<u8>,
    is_open: bool,
}

/// A head that the server refuses with this status.
struct Refused(u16);

struct Head {
    received: Received,
    body: Body,
    is_asking: bool,
    is_kept: bool,
}

pub fn listen(address: String) -> Result<Handle<Server>, String> {
    let failed = |error: io::Error| format!("{address}: {error}");
    let listener = TcpListener::bind(&address).map_err(failed)?;
    let accepting = listener.try_clone().map_err(failed)?;
    let (sender, requests) = channel();
    thread::Builder::new().spawn(move || accept(&accepting, &sender)).map_err(failed)?;
    Ok(Handle::new(Server { listener, requests: Mutex::new(requests) }))
}

impl Drop for Server {
    /// Ends `accept`.
    fn drop(&mut self) {
        if let Ok(listener) = self.listener.try_clone() {
            // An error means that it does not listen any more.
            let _ = TcpStream::from(OwnedFd::from(listener)).shutdown(Shutdown::Both);
        }
    }
}

pub fn port(server: Handle<Server>) -> Result<i64, io::Error> {
    Ok(server.listener.local_addr()?.port().into())
}

pub fn next(server: Handle<Server>) -> Result<Handle<Waiting>, String> {
    let request = lock(&server.requests).recv().map_err(|_| "the server does not listen")?;
    let received = request.received.clone();
    Ok(Handle::new(Waiting { request: Mutex::new(Some(request)), received }))
}

pub fn received(waiting: Handle<Waiting>) -> Result<Received, String> {
    Ok(waiting.received.clone())
}

/// `None` for a body of more than `limit` bytes.
pub fn read_body(waiting: Handle<Waiting>, limit: i64) -> Result<Option<Bytes>, String> {
    let limit = usize::try_from(limit).map_err(|_| "the limit is negative")?;
    with_body(&waiting, |request| {
        if request.is_read {
            return Err(io::Error::other("the body was read before"));
        }
        request.is_read = true;
        Ok(request.read(limit)?.map(Bytes))
    })
}

pub fn read_part(waiting: Handle<Waiting>, limit: i64) -> Result<Bytes, String> {
    let limit = usize::try_from(limit).ok().filter(|limit| *limit > 0);
    let limit = limit.ok_or("`read_part` needs a limit of at least 1")?;
    with_body(&waiting, |request| {
        request.is_read = true;
        request.read_part(limit).map(Bytes)
    })
}

fn with_body<T>(
    waiting: &Waiting,
    read: impl FnOnce(&mut Request) -> io::Result<T>,
) -> Result<T, String> {
    let mut request = lock(&waiting.request);
    let request = request.as_mut().ok_or("the request has its response already")?;
    read(request).map_err(|error| {
        let (status, message) = match error.kind() {
            ErrorKind::UnexpectedEof => (400, "the body ended too early".into()),
            ErrorKind::WouldBlock => (408, "the client sent nothing for 30 seconds".into()),
            ErrorKind::InvalidData => (400, error.to_string()),
            _ => (500, error.to_string()),
        };
        request.is_kept &= status == 500;
        request.status_without_response = status;
        message
    })
}

pub fn respond(waiting: Handle<Waiting>, response: Response) -> Result<(), String> {
    let length = response.headers.iter().find(|(name, _)| is_length(name));
    if let Some((name, _)) = length {
        return Err(format!("the server writes the header `{name}` itself; remove it"));
    }
    let status = checked_status(&response, 200)?;
    let request = take_request(&waiting)?;
    request.respond(status, &response.headers, &response.body.0).map_err(|error| error.to_string())
}

pub fn open(waiting: Handle<Waiting>, response: Response) -> Result<Opened, String> {
    let status = checked_status(&response, 101)?;
    let request = take_request(&waiting)?;
    request.open(status, &response.headers, &response.body.0).map_err(|error| error.to_string())
}

fn take_request(waiting: &Waiting) -> Result<Request, String> {
    lock(&waiting.request).take().ok_or_else(|| "the request has its response already".into())
}

/// The status, if the server can send this response.
fn checked_status(response: &Response, least: u16) -> Result<u16, String> {
    let status = u16::try_from(response.status).ok();
    let status = status.filter(|status| (least..1000).contains(status));
    let status = status.ok_or_else(|| format!("{} is not a status", response.status))?;
    response.headers.iter().try_for_each(|(name, value)| check_header(name, value))?;
    Ok(status)
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(request) = lock(&self.request).take() {
            // A client that is gone does not need the answer.
            let status = request.status_without_response;
            let _ = request.respond(status, &[], b"");
        }
    }
}

fn is_length(name: &str) -> bool {
    ["content-length", "transfer-encoding"].contains(&name.to_ascii_lowercase().as_str())
}

fn check_header(name: &str, value: &str) -> Result<(), String> {
    let is_name = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
    let is_valid = !name.is_empty() && name.bytes().all(is_name);
    if !is_valid || value.contains(|c: char| c.is_ascii_control() && c != '\t') {
        return Err(format!("`{name}: {value}` is not a header"));
    }
    Ok(())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The number of connections, and a signal when one ends.
#[derive(Default)]
struct Connections(Mutex<usize>, Condvar);

struct Place(Arc<Connections>);

impl Connections {
    /// Waits for a free place.
    fn enter(self: &Arc<Self>) -> Place {
        let count = lock(&self.0);
        let mut count = self
            .1
            .wait_while(count, |count| *count == MOST_CONNECTIONS)
            .unwrap_or_else(PoisonError::into_inner);
        *count += 1;
        Place(self.clone())
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        *lock(&self.0.0) -= 1;
        self.0.1.notify_one();
    }
}

fn accept(listener: &TcpListener, requests: &Sender<Request>) {
    let connections = Arc::<Connections>::default();
    loop {
        let place = connections.enter();
        match listener.accept() {
            Ok((stream, _)) => {
                let requests = requests.clone();
                // Without a thread, the client sees a closed connection.
                let _ = thread::Builder::new().spawn(move || {
                    let _place = place;
                    // An error is about this client only, and it is gone.
                    let _ = serve(stream, &requests);
                });
            }
            // The server is dropped.
            Err(error) if error.kind() == ErrorKind::InvalidInput => return,
            // The client is gone, or the process has no free descriptor and gets one later.
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// Gives the requests of one connection to the program, one after the other.
fn serve(stream: TcpStream, requests: &Sender<Request>) -> io::Result<()> {
    let remote = stream.peer_addr()?.ip().to_canonical().to_string();
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut connection = Connection { stream, buffer: Vec::new(), is_open: true };
    while connection.is_open {
        let head = match connection.read_head(&remote)? {
            None => return Ok(()),
            Some(Ok(head)) => head,
            Some(Err(Refused(status))) => {
                connection.is_open = false;
                connection.write(status, &[], Some(0), b"")?;
                break;
            }
        };
        let (done, back) = channel();
        let Head { received, body, is_asking, is_kept } = head;
        let request = Request {
            received,
            connection,
            body,
            is_read: false,
            is_asking,
            is_kept,
            status_without_response: 500,
            done,
        };
        // It fails when the server is dropped.
        if requests.send(request).is_err() {
            return Ok(());
        }
        let Ok(returned) = back.recv() else { return Ok(()) };
        connection = returned;
    }
    connection.linger()
}

impl Connection {
    /// Reads more bytes into the buffer. Returns whether there were any.
    fn fill(&mut self, deadline: Instant) -> io::Result<bool> {
        let rest = deadline.saturating_duration_since(Instant::now());
        if rest.is_zero() {
            return Err(ErrorKind::WouldBlock.into());
        }
        self.stream.set_read_timeout(Some(rest))?;
        let length = self.buffer.len();
        self.buffer.resize(length + BLOCK, 0);
        let result = loop {
            match self.stream.read(&mut self.buffer[length..]) {
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                result => break result,
            }
        };
        self.buffer.truncate(length + result.as_ref().copied().unwrap_or(0));
        Ok(result? > 0)
    }

    /// `None` when the client sends no more requests.
    fn read_head(&mut self, remote: &str) -> io::Result<Option<Result<Head, Refused>>> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            match parse_head(&self.buffer, remote) {
                Ok(Some((head, length))) if length <= MOST_HEAD => {
                    self.buffer.drain(..length);
                    return Ok(Some(Ok(head)));
                }
                Ok(None) if self.buffer.len() <= MOST_HEAD => {}
                Ok(_) => return Ok(Some(Err(Refused(431)))),
                Err(refused) => return Ok(Some(Err(refused))),
            }
            match self.fill(deadline) {
                Ok(true) => {}
                Ok(false) => return Ok(None),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    return Ok((!self.buffer.is_empty()).then_some(Err(Refused(408))));
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// A line of a body in chunks, without its end.
    fn line(&mut self) -> io::Result<Vec<u8>> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.buffer.drain(..=end).collect();
                line.pop();
                return line.pop_if(|byte| *byte == b'\r').map(|_| line).ok_or_else(wrong_chunk);
            }
            if self.buffer.len() > MOST_HEAD {
                return Err(wrong_chunk());
            }
            if !self.fill(deadline)? {
                return Err(ErrorKind::UnexpectedEof.into());
            }
        }
    }

    /// The size of the next chunk; 0 after the last one.
    fn next_chunk(&mut self, is_first: bool) -> io::Result<u64> {
        if !is_first && !self.line()?.is_empty() {
            return Err(wrong_chunk());
        }
        let line = self.line()?;
        let size = chunk_size(&line).ok_or_else(wrong_chunk)?;
        if size == 0 {
            self.skip_trailer()?;
        }
        Ok(size)
    }

    /// The program does not see the headers after a body in chunks.
    fn skip_trailer(&mut self) -> io::Result<()> {
        let mut length = 0;
        while length <= MOST_HEAD {
            let line = self.line()?;
            if line.is_empty() {
                return Ok(());
            }
            length += line.len();
        }
        Err(wrong_chunk())
    }

    fn write(
        &mut self,
        status: u16,
        headers: &[(String, String)],
        length: Option<usize>,
        body: &[u8],
    ) -> io::Result<()> {
        let has = |name: &str| headers.iter().any(|header| header.0.eq_ignore_ascii_case(name));
        let mut answer = format!("HTTP/1.1 {status} {}\r\n", reason(status));
        for (name, value) in headers {
            answer.extend([name, ": ", value, "\r\n"]);
        }
        if !has("date") {
            answer += &format!("Date: {}\r\n", httpdate::fmt_http_date(SystemTime::now()));
        }
        if !self.is_open && !has("connection") {
            answer += "Connection: close\r\n";
        }
        let has_body = ![204, 304].contains(&status);
        if let Some(length) = length
            && has_body
        {
            answer += &format!("Content-Length: {length}\r\n");
        }
        answer += "\r\n";
        let mut answer = answer.into_bytes();
        if has_body {
            answer.extend_from_slice(body);
        }
        self.stream.write_all(&answer)
    }

    fn linger(mut self) -> io::Result<()> {
        self.stream.shutdown(Shutdown::Write)?;
        let deadline = Instant::now() + LINGER;
        while self.fill(deadline)? {
            self.buffer.clear();
        }
        Ok(())
    }
}

impl Request {
    /// The body, or `None` when it has more than `limit` bytes.
    fn read(&mut self, limit: usize) -> io::Result<Option<Vec<u8>>> {
        if matches!(self.body, Body::Sized(size) if size > limit as u64) {
            return Ok(None);
        }
        let mut body = Vec::new();
        // One more byte shows that the body is too large.
        while body.len() <= limit {
            let part = self.read_part((limit - body.len()).saturating_add(1))?;
            if part.is_empty() {
                return Ok(Some(body));
            }
            body.extend(part);
        }
        Ok(None)
    }

    /// The next bytes of the body, at most `most`. They are empty only at its end.
    fn read_part(&mut self, most: usize) -> io::Result<Vec<u8>> {
        if std::mem::take(&mut self.is_asking) {
            self.connection.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        if let Body::Chunked { rest: 0, is_first } = self.body {
            self.body = match self.connection.next_chunk(is_first)? {
                0 => Body::Sized(0),
                rest => Body::Chunked { rest, is_first: false },
            };
        }
        let (Body::Sized(rest) | Body::Chunked { rest, .. }) = &mut self.body;
        let count = most.min(usize::try_from(*rest).unwrap_or(usize::MAX));
        if count == 0 {
            return Ok(Vec::new());
        }
        let buffer = &self.connection.buffer;
        if buffer.is_empty() && !self.connection.fill(Instant::now() + TIMEOUT)? {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        let buffer = &mut self.connection.buffer;
        let part: Vec<u8> = buffer.drain(..count.min(buffer.len())).collect();
        *rest -= part.len() as u64;
        Ok(part)
    }

    fn respond(mut self, status: u16, headers: &[(String, String)], body: &[u8]) -> io::Result<()> {
        let is_closed = headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("connection") && has_word(value, "close")
        });
        // The rest of a body is not the next request.
        let is_done = self.body == Body::Sized(0);
        self.connection.is_open = self.is_kept && is_done && !is_closed;
        let sent = if self.received.method == "HEAD" { b"" } else { body };
        let result = self.connection.write(status, headers, Some(body.len()), sent);
        self.connection.is_open &= result.is_ok();
        // The thread waits for it.
        let _ = self.done.send(self.connection);
        result
    }

    /// Sends the start of a response. The thread of the connection ends, because `done` is gone.
    fn open(
        mut self,
        status: u16,
        headers: &[(String, String)],
        body: &[u8],
    ) -> io::Result<Opened> {
        self.connection.is_open = false;
        self.connection.write(status, headers, None, body)?;
        let Connection { stream, buffer, .. } = self.connection;
        // A new `Stream` has no limits.
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        Ok(Opened { descriptor: stream.into_raw_fd().into(), start: Bytes(buffer) })
    }
}

fn wrong_chunk() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "the body has a wrong chunk")
}

/// The size in the first line of a chunk. The text after `;` has no meaning here.
fn chunk_size(line: &[u8]) -> Option<u64> {
    let digits = line.split(|byte| *byte == b';').next()?.trim_ascii_end();
    let is_number = !digits.is_empty() && digits.iter().all(u8::is_ascii_hexdigit);
    let digits = str::from_utf8(digits).ok().filter(|_| is_number)?;
    u64::from_str_radix(digits, 16).ok()
}

/// Whether a header with words between commas has this word.
fn has_word(value: &str, wanted: &str) -> bool {
    value.split(',').any(|word| word.trim().eq_ignore_ascii_case(wanted))
}

/// The head at the start of `bytes` and its length. `None` when it is not complete.
fn parse_head(bytes: &[u8], remote: &str) -> Result<Option<(Head, usize)>, Refused> {
    let mut headers = [httparse::EMPTY_HEADER; MOST_HEADERS];
    let mut request = httparse::Request::new(&mut headers);
    let length = match request.parse(bytes) {
        Ok(httparse::Status::Complete(length)) => length,
        Ok(httparse::Status::Partial) => return Ok(None),
        Err(httparse::Error::TooManyHeaders) => return Err(Refused(431)),
        Err(httparse::Error::Version) => return Err(Refused(505)),
        Err(_) => return Err(Refused(400)),
    };
    let (Some(method), Some(target), Some(version)) =
        (request.method, request.path, request.version)
    else {
        return Err(Refused(400));
    };
    let headers = request.headers.iter().map(|header| {
        let value = str::from_utf8(header.value).map_err(|_| Refused(400))?;
        Ok((header.name.to_ascii_lowercase(), value.to_owned()))
    });
    let headers = headers.collect::<Result<Vec<_>, _>>()?;
    let all = |name: &str| -> Vec<&str> {
        let wanted = headers.iter().filter(|header| header.0 == name);
        wanted.map(|header| header.1.as_str()).collect()
    };
    let is_new = version == 1;
    let is_host_right = all("host").len() == 1 || (!is_new && all("host").is_empty());
    if !is_host_right {
        return Err(Refused(400));
    }
    let body = body_of(&all("content-length"), &all("transfer-encoding"), is_new)?;
    let has = |name: &str, word: &str| all(name).iter().any(|value| has_word(value, word));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let head = Head {
        body,
        is_asking: is_new && has("expect", "100-continue"),
        is_kept: is_new && !has("connection", "close"),
        received: Received {
            method: method.into(),
            path: path.into(),
            query: query.into(),
            remote: remote.into(),
            headers,
        },
    };
    Ok(Some((head, length)))
}

/// A body with two different lengths can hide a second request, so it is refused.
fn body_of(lengths: &[&str], encodings: &[&str], is_new: bool) -> Result<Body, Refused> {
    match (lengths, encodings) {
        ([], []) => Ok(Body::Sized(0)),
        ([length], []) if length.bytes().all(|byte| byte.is_ascii_digit()) => {
            length.parse().map(Body::Sized).map_err(|_| Refused(400))
        }
        ([], [encoding]) if is_new && encoding.eq_ignore_ascii_case("chunked") => {
            Ok(Body::Chunked { rest: 0, is_first: true })
        }
        ([], [_, ..]) if is_new => Err(Refused(501)),
        _ => Err(Refused(400)),
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        422 => "Unprocessable Content",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}
