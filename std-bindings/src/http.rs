use crate::server::{
    Opened, Received, listen, next, open, port, read_body, read_part, received, respond,
};
use osso_binding::{Bytes, data, library};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use ureq::ResponseExt;
use ureq::http::Uri;

data! {
    pub struct Request {
        method: String,
        url: String,
        headers: Vec<(String, String)>,
        body: Bytes,
        timeout_seconds: f64,
        follow_redirects: bool,
    }

    pub struct Response {
        status: i64,
        url: String,
        headers: Vec<(String, String)>,
        body: Bytes,
    }

    pub struct Exchanged {
        response: Response,
        seconds: f64,
    }
}

/// Keeps connections open between requests. The program gets every status, also 404.
static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .allow_non_standard_methods(true)
        .build()
        .into()
});

/// A larger body is an error, so a server cannot fill the memory.
const MAX_BODY: u64 = 1 << 30;

/// Sends one request and tells how long the exchange took. `std::http` follows redirects, because
/// `ureq` cannot send a body again.
fn send(request: Request) -> Result<Exchanged, String> {
    let start = Instant::now();
    let timeout = Duration::try_from_secs_f64(request.timeout_seconds)
        .map_err(|_| format!("{} is not a valid timeout", request.timeout_seconds))?;
    let mut builder =
        ureq::http::Request::builder().method(request.method.as_str()).uri(address(&request.url)?);
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    let Bytes(body) = request.body;
    let sent = if body.is_empty() {
        run(builder.body(()), timeout)
    } else {
        run(builder.body(body), timeout)
    };
    let failed = |error| format!("{}: {}", request.url, problem(&error));
    let mut response = sent.map_err(failed)?;
    let headers = response.headers().iter().map(|(name, value)| {
        (name.to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned())
    });
    let headers = headers.collect();
    let body = response.body_mut().with_config().limit(MAX_BODY).read_to_vec();
    let body = body.map_err(failed)?;
    let status = response.status().as_u16().into();
    let url = response.get_uri().to_string();
    let response = Response { status, url, headers, body: Bytes(body) };
    Ok(Exchanged { response, seconds: start.elapsed().as_secs_f64() })
}

fn address(url: &str) -> Result<Uri, String> {
    let uri: Uri = url.parse().map_err(|error| {
        let help = if url.contains(char::is_whitespace) {
            "; `encode_part` writes a text with spaces as a part of an address"
        } else {
            ""
        };
        format!("`{url}` is not an address: {error}{help}")
    })?;
    // `ureq` uses the standard port when it cannot read the port.
    let port = uri.authority().and_then(|authority| {
        let (_, port) = authority.as_str().rsplit_once(':')?;
        (!port.contains(']')).then_some(port)
    });
    match port {
        Some(port) if port.parse::<u16>().is_err() => {
            Err(format!("`{url}` is not an address: the port `{port}` is not from 0 to 65535"))
        }
        _ => Ok(uri),
    }
}

fn problem(error: &ureq::Error) -> String {
    match error {
        ureq::Error::Timeout(_) => "the time limit passed before the answer was complete".into(),
        _ => error.to_string(),
    }
}

fn run<Body: ureq::AsSendBody>(
    request: Result<ureq::http::Request<Body>, ureq::http::Error>,
    timeout: Duration,
) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    let request = AGENT.configure_request(request?).timeout_global(Some(timeout)).build();
    AGENT.run(request)
}

library! {
    module "std::http";
    data Request;
    data Response;
    data Exchanged;
    data Received;
    data Opened;
    "send" => send,
    "listen" => listen,
    "port" => port,
    "next" => next,
    "received" => received,
    "read_body" => read_body,
    "read_part" => read_part,
    "respond" => respond,
    "open" => open,
}
