use crate::server::{Received, listen, next, port, read_body, received, respond};
use osso_binding::{Bytes, data, library};
use std::sync::LazyLock;
use std::time::Duration;
use ureq::ResponseExt;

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
}

/// Keeps connections open between requests. The program gets every status, also 404.
static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .allow_non_standard_methods(true)
        .build()
        .into()
});

/// A larger body is an error, so a server cannot fill the memory.
const MAX_BODY: u64 = 1 << 30;

const MAX_REDIRECTS: u32 = 10;

fn send(request: Request) -> Result<Response, String> {
    let timeout = Duration::try_from_secs_f64(request.timeout_seconds)
        .map_err(|_| format!("{} is not a valid timeout", request.timeout_seconds))?;
    let mut builder =
        ureq::http::Request::builder().method(request.method.as_str()).uri(&request.url);
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    let redirects = if request.follow_redirects { MAX_REDIRECTS } else { 0 };
    let Bytes(body) = request.body;
    let sent = if body.is_empty() {
        run(builder.body(()), timeout, redirects)
    } else {
        run(builder.body(body), timeout, redirects)
    };
    let mut response = sent.map_err(|error| format!("{}: {error}", request.url))?;
    let headers = response.headers().iter().map(|(name, value)| {
        (name.to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned())
    });
    let headers = headers.collect();
    let body = response.body_mut().with_config().limit(MAX_BODY).read_to_vec();
    let body = body.map_err(|error| format!("{}: {error}", request.url))?;
    let status = response.status().as_u16().into();
    Ok(Response { status, url: response.get_uri().to_string(), headers, body: Bytes(body) })
}

fn run<Body: ureq::AsSendBody>(
    request: Result<ureq::http::Request<Body>, ureq::http::Error>,
    timeout: Duration,
    redirects: u32,
) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    let request = AGENT
        .configure_request(request?)
        .timeout_global(Some(timeout))
        .max_redirects(redirects)
        .build();
    AGENT.run(request)
}

library! {
    module "std::http";
    data Request;
    data Response;
    data Received;
    "send" => send,
    "listen" => listen,
    "port" => port,
    "next" => next,
    "received" => received,
    "read_body" => read_body,
    "respond" => respond,
}
