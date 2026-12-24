//! The server of `std::http`.

use crate::http::Response;
use osso_binding::{Bytes, Handle, Named, data};
use std::io::Read;
use std::sync::{Mutex, PoisonError};

pub struct Server(tiny_http::Server);

/// A request, until it has its response.
pub struct Waiting(Mutex<Option<tiny_http::Request>>);

impl Named for Server {
    const NAME: &'static str = "Server";
}

impl Named for Waiting {
    const NAME: &'static str = "Waiting";
}

data! {
    pub struct Received {
        method: String,
        path: String,
        query: String,
        headers: Vec<(String, String)>,
        remote: String,
    }
}

pub fn listen(address: String) -> Result<Handle<Server>, String> {
    let server =
        tiny_http::Server::http(&address).map_err(|error| format!("{address}: {error}"))?;
    Ok(Handle::new(Server(server)))
}

pub fn port(server: Handle<Server>) -> Result<i64, String> {
    let address = server.0.server_addr().to_ip().ok_or("the server has no port")?;
    Ok(address.port().into())
}

/// Waits for a request. One with a wrong length gets its answer here, because its body is unknown.
pub fn next(server: Handle<Server>) -> Result<Handle<Waiting>, std::io::Error> {
    loop {
        let request = server.0.recv()?;
        if find_header(&request, "Content-Length")
            .is_none_or(|length| length.parse::<usize>().is_ok())
        {
            return Ok(Handle::new(Waiting(Mutex::new(Some(request)))));
        }
        // A client that is gone does not need the answer.
        let _ = request.respond(tiny_http::Response::empty(400));
    }
}

fn find_header<'request>(
    request: &'request tiny_http::Request,
    name: &'static str,
) -> Option<&'request str> {
    let mut headers = request.headers().iter();
    headers.find(|header| header.field.equiv(name)).map(|header| header.value.as_str())
}

fn with_request<T>(
    waiting: &Waiting,
    work: impl FnOnce(&mut tiny_http::Request) -> Result<T, String>,
) -> Result<T, String> {
    let mut request = waiting.0.lock().unwrap_or_else(PoisonError::into_inner);
    work(request.as_mut().ok_or("the request has its response already")?)
}

pub fn received(waiting: Handle<Waiting>) -> Result<Received, String> {
    with_request(&waiting, |request| {
        let (path, query) = request.url().split_once('?').unwrap_or((request.url(), ""));
        let headers = request.headers().iter().map(|header| {
            (header.field.as_str().as_str().to_ascii_lowercase(), header.value.to_string())
        });
        let remote = request.remote_addr().map(|address| address.ip().to_canonical().to_string());
        Ok(Received {
            method: request.method().to_string(),
            path: path.into(),
            query: query.into(),
            headers: headers.collect(),
            remote: remote.unwrap_or_default(),
        })
    })
}

pub fn read_body(waiting: Handle<Waiting>, limit: i64) -> Result<Bytes, String> {
    let limit = u64::try_from(limit).map_err(|_| "the limit is negative")?;
    with_request(&waiting, |request| {
        // After `Connection: Upgrade`, the reader goes on after the end of the body.
        let expected = match find_header(request, "Transfer-Encoding") {
            Some(_) => None,
            None => Some(request.body_length().unwrap_or(0) as u64),
        };
        let wanted = limit.saturating_add(1).min(expected.unwrap_or(u64::MAX));
        let mut body = Vec::new();
        let mut reader = request.as_reader().take(wanted);
        reader.read_to_end(&mut body).map_err(|error| error.to_string())?;
        if expected.is_some() && (body.len() as u64) < wanted {
            return Err("the body ended too early, or `read` was called before".into());
        }
        Ok(Bytes(body))
    })
}

pub fn respond(waiting: Handle<Waiting>, response: Response) -> Result<(), String> {
    let status = u16::try_from(response.status).ok().filter(|status| (200..1000).contains(status));
    let status = status.ok_or_else(|| format!("{} is not a status", response.status))?;
    let headers = response.headers.iter().map(|(name, value)| header(name, value));
    let headers = headers.collect::<Result<Vec<_>, _>>()?;
    let request = waiting.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    let request = request.ok_or("the request has its response already")?;
    let mut answer = tiny_http::Response::from_data(response.body.0).with_status_code(status);
    for header in headers {
        answer.add_header(header);
    }
    request.respond(answer).map_err(|error| error.to_string())
}

fn header(name: &str, value: &str) -> Result<tiny_http::Header, String> {
    if ["content-length", "transfer-encoding"].contains(&name.to_ascii_lowercase().as_str()) {
        return Err(format!("the server writes the header `{name}` itself; remove it"));
    }
    let is_name = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
    let is_valid = !name.is_empty() && name.bytes().all(is_name) && !value.contains(['\r', '\n']);
    tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes())
        .ok()
        .filter(|_| is_valid)
        .ok_or_else(|| format!("`{name}: {value}` is not a header"))
}
