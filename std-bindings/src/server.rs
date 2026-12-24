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

pub fn next(server: Handle<Server>) -> Result<Handle<Waiting>, std::io::Error> {
    Ok(Handle::new(Waiting(Mutex::new(Some(server.0.recv()?)))))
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
        let mut body = Vec::new();
        let mut reader = request.as_reader().take(limit.saturating_add(1));
        reader.read_to_end(&mut body).map_err(|error| error.to_string())?;
        Ok(Bytes(body))
    })
}

pub fn respond(waiting: Handle<Waiting>, response: Response) -> Result<(), String> {
    let status = u16::try_from(response.status).ok().filter(|status| (200..1000).contains(status));
    let status = status.ok_or_else(|| format!("{} is not a status", response.status))?;
    let headers = response.headers.iter().map(|(name, value)| {
        tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes())
            .ok()
            .filter(|_| !value.contains(['\r', '\n']))
            .ok_or_else(|| format!("`{name}: {value}` is not a header"))
    });
    let headers = headers.collect::<Result<Vec<_>, _>>()?;
    let request = waiting.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    let request = request.ok_or("the request has its response already")?;
    let mut answer = tiny_http::Response::from_data(response.body.0).with_status_code(status);
    for header in headers {
        answer.add_header(header);
    }
    request.respond(answer).map_err(|error| error.to_string())
}
