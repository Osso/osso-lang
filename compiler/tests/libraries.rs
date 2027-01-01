//! `std::http` against a local server, and a project with its own Rust library.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

fn osso(args: &[&str]) -> (String, String, i32) {
    let output = Command::new(env!("CARGO_BIN_EXE_osso")).args(args).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (text(output.stdout), text(output.stderr), output.status.code().unwrap())
}

/// Answers `count` requests with their own method, path, one header and body as JSON.
fn echo_server(count: usize) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let serve = move || {
        for _ in 0..count {
            let mut stream = BufReader::new(listener.accept().unwrap().0);
            let mut lines = Vec::new();
            loop {
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                if line.trim_end().is_empty() {
                    break;
                }
                lines.push(line.trim_end().to_string());
            }
            let header = |name: &str| {
                let prefix = format!("{name}: ");
                let mut values = lines.iter().filter_map(|line| {
                    let start = line.get(..prefix.len())?;
                    start.eq_ignore_ascii_case(&prefix).then(|| line[prefix.len()..].to_string())
                });
                values.next().unwrap_or_default()
            };
            let mut body = vec![0; header("content-length").parse().unwrap_or(0)];
            stream.read_exact(&mut body).unwrap();
            let request: Vec<_> = lines[0].split(' ').collect();
            let status = match request[1] {
                "/missing" => "404 Not Found",
                "/moved" => "302 Found\r\nLocation: /items",
                "/kept" => "307 Temporary Redirect\r\nLocation: items",
                _ => "200 OK",
            };
            let reply = serde_json::json!({
                "method": request[0],
                "path": request[1],
                "token": header("x-token") + &header("authorization"),
                "body": String::from_utf8(body).unwrap(),
            })
            .to_string();
            let head = format!(
                "HTTP/1.1 {status}\r\nX-Kind: Echo\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            );
            stream.get_mut().write_all((head + &reply).as_bytes()).unwrap();
        }
    };
    (address, std::thread::spawn(serve))
}

#[test]
fn http_sends_requests_and_reads_responses() {
    let (address, server) = echo_server(11);
    let source = format!(
        r#"use std::http;
use std::http::{{HttpError, Request}};
use std::json::{{DecodeError, Json}};

struct Echo {{
    method: str,
    path: str,
    token: str,
    body: str,
}}

fn main() -> () ! HttpError | DecodeError {{
    let part = http::encode_part("a b/é");
    let response = http::get("{address}/items?q={{part}}")?;
    print("{{response.status}} {{response.is_success()}} {{response.header("X-Kind")}}");
    print(response.json::<Echo>()?);
    let request = Request::new("PATCH", "{address}/items").header("x-token", "t1");
    print(request.json([1, 2]).send()?.json::<Echo>()?);
    let missing = http::get("{address}/missing")?;
    print("{{missing.status}} {{missing.is_success()}}");
    let moved = http::get("{address}/moved")?;
    print("{{moved.json::<Echo>()?.path}} {{moved.url == "{address}/items"}}");
    let once = Request {{ ...Request::new("GET", "{address}/moved"), follow_redirects: false }};
    let moved = once.send()?;
    print("{{moved.status}} {{moved.header("location")}}");
    // The new address gets the body again, but not the secret.
    let secret = request.header("Authorization", "+secret");
    print(secret.json([3]).send()?.json::<Echo>()?);
    for path in ["moved", "kept"] {{
        print(Request {{ ...secret.json([3]), method: "POST", url: "{address}/{{path}}" }}.send()?.json::<Echo>()?);
    }}
    print(http::get("http://127.0.0.1:70000/"));
    match http::get("http://127.0.0.1:1/") {{
        Ok(_) => print("connected"),
        Err(e: HttpError) => print(e.message.starts_with("http://127.0.0.1:1/: ")),
    }}
}}
"#
    );
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("http.osl");
    std::fs::write(&file, source).unwrap();
    let expected = r#"200 true Some("Echo")
Echo { method: "GET", path: "/items?q=a%20b%2F%C3%A9", token: "", body: "" }
Echo { method: "PATCH", path: "/items", token: "t1", body: "[1,2]" }
404 false
/items true
302 Some("/items")
Echo { method: "PATCH", path: "/items", token: "t1+secret", body: "[3]" }
Echo { method: "GET", path: "/items", token: "t1", body: "" }
Echo { method: "POST", path: "/items", token: "t1", body: "[3]" }
Err(`http://127.0.0.1:70000/` is not an address: the port `70000` is not from 0 to 65535)
true
"#;
    assert_eq!(osso(&["run", file.to_str().unwrap()]), (expected.into(), String::new(), 0));
    server.join().unwrap();
}

#[test]
fn http_server_answers_requests() {
    let source = r#"use std::http;
use std::http::{Exchange, HttpError, Received, Request, Response, Server};
use std::json::DecodeError;
use std::fs::IoError;
use std::socket::Stream;
use std::task;
use std::task::Channel;

struct Item {
    name: str,
    size: int,
}

fn main() -> () ! HttpError | DecodeError | IoError {
    let server = Server::listen("127.0.0.1:0")?;
    let address = "http://127.0.0.1:{server.port()?}";
    let fast: Channel<()> = Channel::new();
    task::spawn(() => serve(server, fast));

    let found = http::get("{address}/a%20b/?name=x+y%26z&empty")?;
    print("{found.status} {found.header("X-Kind")} {found.header("content-type")} {found.text()?}");
    let item = Item { name: "é", size: 3 };
    let echo = Request::new("POST", "{address}/echo").json(item).send()?;
    print("{echo.status} {echo.json::<Item>()? == item}");
    print(Request { ...Request::new("PUT", "{address}/echo"), body: b"0123456789".repeat(10) }.send()?.status);
    print(http::get("{address}/forgotten")?.status);
    // The slow answer waits for the fast one.
    let slow = task::spawn(() => status("{address}/slow"));
    print(http::get("{address}/fast")?.status);
    print([slow.join()]);

    let one = Server::listen("127.0.0.1:0")?;
    let port = one.port()?;
    let client = task::spawn(() => status("http://127.0.0.1:{port}"));
    let exchange = one.next()?;
    print("{exchange.request.method} {exchange.request.path} {exchange.request.remote}");
    print([exchange.respond(Response { status: 1 }), exchange.respond(Response { status: 200 })]);
    print([exchange.respond(Response { status: 200 })]);
    print([client.join()]);

    // The first client sends a length that is not a number, and the second one ends too early.
    let body = task::spawn(() => next_body(one));
    for length in ["no", "5000"] {
        let stream = Stream::tcp("127.0.0.1:{port}")?;
        stream.write("POST / HTTP/1.1\r\nHost: a\r\nContent-Length: {length}\r\n\r\nabc")?;
        if length == "no" {
            print(stream.read_line()?);
        }
    }
    print([body.join()]);

    match Server::listen("127.0.0.1:{server.port()?}") {
        Ok(_) => print("two servers"),
        Err(e) => print(e.message.starts_with("127.0.0.1:")),
    }
    let request = Received { method: "GET", path: "/", query: "a=%zz&b=1&b=2" };
    print("{request.parameter("a")} {request.parameter("b")} {request.parameter("c")}");
}

fn next_body(server: Server) -> Option<bytes> ! HttpError {
    server.next()?.read(10000)
}

fn status(url: str) -> int ! HttpError {
    http::get(url)?.status
}

fn serve(server: Server, fast: Channel<()>) -> () ! HttpError {
    loop {
        let exchange = server.next()?;
        task::spawn(() => answer(exchange, fast));
    }
}

fn answer(exchange: Exchange, fast: Channel<()>) -> () ! HttpError {
    let request = exchange.request;
    match (request.method, request.path) {
        ("POST" | "PUT", "/echo") => {
            let response = match exchange.read(50)? {
                Some(body) => Response { status: 201, body },
                None => Response { status: 413 },
            };
            exchange.respond(response)?;
        }
        (_, "/forgotten") => {}
        (_, "/fast") => {
            exchange.respond(Response { status: 200 })?;
            fast.close();
        }
        (_, "/slow") => {
            fast.recv();
            exchange.respond(Response { status: 204 })?;
        }
        _ => {
            let text = "{http::decode_part(request.path)} {request.parameter("name")} {request.parameter("empty")}";
            let response = Response::new(200, "text/plain", text);
            for header in [("x-kind", "a\r\nb"), ("x-kind: a\r\nb", "c"), ("Content-Length", "3")] {
                if let Err(e) = exchange.respond(Response { ...response, headers: [header] }) {
                    print(e.message.lines()[0]);
                }
            }
            exchange.respond(Response { ...response, headers: response.headers + [("X-Kind", "test")] })?;
        }
    }
}
"#;
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("http_server.osl");
    std::fs::write(&file, source).unwrap();
    let expected = r#"`x-kind: a
`x-kind: a
the server writes the header `Content-Length` itself; remove it
200 Some("test") Some("text/plain") Some("/a b/") Some("x y&z") Some("")
201 true
413
500
200
[204]
GET / 127.0.0.1
[Err(1 is not a status), ()]
[Err(the request has its response already)]
[200]
Some("HTTP/1.1 400 Bad Request")
[Err(the body ended too early)]
true
None Some("1") None
"#;
    assert_eq!(osso(&["run", file.to_str().unwrap()]), (expected.into(), String::new(), 0));
}

#[test]
fn http_server_reads_requests_on_the_wire() {
    let source = r##"use std::fs::IoError;
use std::http::{Exchange, HttpError, Response, Server};
use std::socket::Stream;
use std::task;

fn main() -> () ! HttpError | IoError {
    let server = Server::listen("127.0.0.1:0")?;
    let port = server.port()?;
    task::spawn(() => serve(server));
    let post = "POST /a HTTP/1.1\r\nHost: a\r\n";
    let chunked = "{post}Transfer-Encoding: chunked\r\n";
    let last = "Connection: close\r\n";
    let cases = [
        ("two requests", "{post}Content-Length: 3\r\n\r\nabcGET /b HTTP/1.1\r\nHost: a\r\n{last}\r\n"),
        ("chunks", "{chunked}\r\n3;x=1\r\nabc\r\n0A\r\n0123456789\r\n0\r\nX: 1\r\n\r\nGET /b HTTP/1.1\r\nHost: a\r\n{last}\r\n"),
        ("too large", "{post}Content-Length: 21\r\n\r\n012345678901234567890GET /b HTTP/1.1\r\nHost: a\r\n\r\n"),
        ("too many chunks", "{chunked}\r\n15\r\n012345678901234567890\r\n0\r\n\r\nGET /b HTTP/1.1\r\nHost: a\r\n\r\n"),
        ("head only", "HEAD /b HTTP/1.1\r\nHost: a\r\n{last}\r\n"),
        ("old", "GET /b HTTP/1.0\r\n\r\n"),
        ("asks", "{post}Expect: 100-continue\r\nContent-Length: 1\r\n{last}\r\nx"),
        ("in parts", "POST /p HTTP/1.1\r\nHost: a\r\nContent-Length: 12\r\n\r\n0123456789abGET /b HTTP/1.1\r\nHost: a\r\n{last}\r\n"),
        ("chunks in parts", "POST /p HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n0123456\r\n1\r\n7\r\n0\r\nX: 1\r\n\r\nGET /b HTTP/1.1\r\nHost: a\r\n{last}\r\n"),
        ("cut in parts", "POST /p HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n012\r\n"),
        ("asks too much", "{post}Expect: 100-continue\r\nContent-Length: 21\r\n\r\n"),
        ("no answer", "POST /c HTTP/1.1\r\nHost: a\r\nContent-Length: 9\r\n\r\nabc"),
        ("not read", "POST /b HTTP/1.1\r\nHost: a\r\nContent-Length: 1\r\n\r\nxGET /b HTTP/1.1\r\nHost: a\r\n\r\n"),
        ("cut", "{post}Content-Length: 9\r\n\r\nabc"),
        ("cut chunk", "{chunked}\r\n9\r\nabc"),
        ("wrong chunk", "{chunked}\r\n+3\r\nabc\r\n0\r\n\r\n"),
        ("long chunk", "{chunked}\r\n2\r\nabc\r\n0\r\n\r\n"),
        ("two lengths", "{post}Content-Length: 3\r\nContent-Length: 9\r\n\r\nabc"),
        ("signed length", "{post}Content-Length: +3\r\n\r\nabc"),
        ("length and chunks", "{chunked}Content-Length: 3\r\n\r\nabc"),
        ("other encoding", "{post}Transfer-Encoding: gzip, chunked\r\n\r\nabc"),
        ("no host", "GET /b HTTP/1.1\r\n\r\n"),
        ("space in a name", "GET /b HTTP/1.1\r\nHost : a\r\n\r\n"),
        ("HTTP/2", "PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"),
        ("long head", "GET /b HTTP/1.1\r\nHost: a\r\nX: {"x".repeat(70000)}\r\n\r\n"),
        ("no head", "GET /b"),
    ];
    for (name, request) in cases {
        let stream = Stream::tcp("127.0.0.1:{port}")?;
        stream.write(request)?;
        stream.end()?;
        let mut lines = [];
        while let Some(line) = stream.read_line()? {
            if !line.is_empty() && !line.starts_with("Date: ") {
                lines.push(line);
            }
        }
        print("{name}: {lines.join(" | ")}");
    }
    // A client that sends nothing does not stop the others.
    let idle = [0, 1, 2, 3, 4, 5, 6, 7].map(_ => Stream::tcp("127.0.0.1:{port}"));
    let clients = (0..40).to_list().map(_ => task::spawn(() => first_line(port)));
    let answers = clients.map(client => client.join()).filter(line => line == Ok(Some("HTTP/1.1 200 OK")));
    print("{idle.len()} {answers.len()}");
    // A server that is gone frees its port.
    let port = port_of_a_server()?;
    print(Server::listen("127.0.0.1:{port}")?.port()? == port);
}

fn port_of_a_server() -> int ! HttpError {
    Server::listen("127.0.0.1:0")?.port()?
}

fn first_line(port: int) -> Option<str> ! IoError {
    let stream = Stream::tcp("127.0.0.1:{port}")?;
    stream.write("GET /b HTTP/1.1\r\nHost: a\r\n\r\n")?;
    stream.read_line()?
}

fn serve(server: Server) -> () ! HttpError {
    loop {
        let exchange = server.next()?;
        task::spawn(() => answer(exchange));
    }
}

fn answer(exchange: Exchange) -> () ! HttpError {
    let mut text = exchange.request.path;
    if text == "/p" {
        let mut parts = [];
        loop {
            let part = exchange.read_part(5)?;
            if part.is_empty() {
                break;
            }
            parts.push(part.to_str().unwrap_or("?"));
        }
        text = "{parts.join(" ")}, {[exchange.read(5)]}, {exchange.read_part()?.len()}";
    }
    if text == "/c" {
        let _ = exchange.read(20)?;
    }
    if text == "/a" {
        text = match exchange.read(20) {
            Ok(Some(body)) => "{body.len()} bytes",
            Ok(None) => "too large",
            Err(error) => error.message,
        };
    }
    exchange.respond(Response { status: 200, body: "{text}\n".to_bytes() })?;
}
"##;
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("http_wire.osl");
    std::fs::write(&file, source).unwrap();
    let expected = "two requests: HTTP/1.1 200 OK | Content-Length: 8 | 3 bytes | HTTP/1.1 200 OK | Connection: close | Content-Length: 3 | /b
chunks: HTTP/1.1 200 OK | Content-Length: 9 | 13 bytes | HTTP/1.1 200 OK | Connection: close | Content-Length: 3 | /b
too large: HTTP/1.1 200 OK | Connection: close | Content-Length: 10 | too large
too many chunks: HTTP/1.1 200 OK | Connection: close | Content-Length: 10 | too large
head only: HTTP/1.1 200 OK | Connection: close | Content-Length: 3
old: HTTP/1.1 200 OK | Connection: close | Content-Length: 3 | /b
asks: HTTP/1.1 100 Continue | HTTP/1.1 200 OK | Connection: close | Content-Length: 8 | 1 bytes
in parts: HTTP/1.1 200 OK | Content-Length: 51 | 01234 56789 ab, [Err(the body was read before)], 0 | HTTP/1.1 200 OK | Connection: close | Content-Length: 3 | /b
chunks in parts: HTTP/1.1 200 OK | Content-Length: 47 | 01234 56 7, [Err(the body was read before)], 0 | HTTP/1.1 200 OK | Connection: close | Content-Length: 3 | /b
cut in parts: HTTP/1.1 400 Bad Request | Connection: close | Content-Length: 0
asks too much: HTTP/1.1 200 OK | Connection: close | Content-Length: 10 | too large
no answer: HTTP/1.1 400 Bad Request | Connection: close | Content-Length: 0
not read: HTTP/1.1 200 OK | Connection: close | Content-Length: 3 | /b
cut: HTTP/1.1 200 OK | Connection: close | Content-Length: 25 | the body ended too early
cut chunk: HTTP/1.1 200 OK | Connection: close | Content-Length: 25 | the body ended too early
wrong chunk: HTTP/1.1 200 OK | Connection: close | Content-Length: 27 | the body has a wrong chunk
long chunk: HTTP/1.1 200 OK | Connection: close | Content-Length: 27 | the body has a wrong chunk
two lengths: HTTP/1.1 400 Bad Request | Connection: close | Content-Length: 0
signed length: HTTP/1.1 400 Bad Request | Connection: close | Content-Length: 0
length and chunks: HTTP/1.1 400 Bad Request | Connection: close | Content-Length: 0
other encoding: HTTP/1.1 501 Not Implemented | Connection: close | Content-Length: 0
no host: HTTP/1.1 400 Bad Request | Connection: close | Content-Length: 0
space in a name: HTTP/1.1 400 Bad Request | Connection: close | Content-Length: 0
HTTP/2: HTTP/1.1 505 HTTP Version Not Supported | Connection: close | Content-Length: 0
long head: HTTP/1.1 431 Request Header Fields Too Large | Connection: close | Content-Length: 0
no head: 
8 40
true
";
    assert_eq!(osso(&["run", file.to_str().unwrap()]), (expected.into(), String::new(), 0));
}

const LIBRARY: &str = r#"use osso_binding::{Handle, Named, data, export, library};
use std::sync::Mutex;

pub struct Counter(Mutex<i64>);

impl Named for Counter {
    const NAME: &'static str = "Counter";
}

impl Drop for Counter {
    fn drop(&mut self) {
        println!("dropped");
    }
}

data! {
    pub struct Total { count: i64, label: Option<String> }
}

fn new(start: i64) -> Result<Handle<Counter>, String> {
    Ok(Handle::new(Counter(Mutex::new(start))))
}

fn add(counter: Handle<Counter>, amounts: Vec<i64>) -> Result<Total, String> {
    let mut count = counter.0.lock().unwrap();
    for amount in amounts {
        *count = count.checked_add(amount).ok_or("the count is too large")?;
    }
    Ok(Total { count: *count, label: Some("total".into()) })
}

fn broken() -> Result<(), String> {
    panic!("it broke")
}

library! {
    module "bound::counter";
    data Total;
    "Counter::new" => new,
    "Counter::add" => add,
    "broken" => broken,
}

export!(library);
"#;

const DECLARATIONS: &str = "pub struct Total {
    pub count: int,
    pub label: Option<str>,
}

pub struct Counter {
    pub fn new(start: int) -> Counter ! ForeignError;

    pub fn add(self, amounts: List<int>) -> Total ! ForeignError;
}

pub fn broken() -> () ! ForeignError;
";

const MAIN: &str = r#"use bound::counter;
use bound::counter::Counter;

fn use_counter() -> () ! ForeignError {
    let shared = Counter::new(5)?;
    print(shared.add([1, 2])?);
    print([shared].map(c => c.add([10]))[0]?);
}

fn main() -> () ! ForeignError {
    use_counter()?;
    match counter::broken() {
        Ok(_) => print("no panic"),
        Err(e: ForeignError) => print(e),
    }
    let last = Counter::new(0)?;
    last.add([2.pow(64)])?;
}
"#;

const OUTPUT: &str = r#"Total { count: 8, label: Some("total") }
Total { count: 18, label: Some("total") }
dropped
bound::counter::broken: the Rust code panicked: it broke
dropped
"#;

#[test]
fn a_project_can_use_its_own_rust_library() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bound");
    let _ = std::fs::remove_dir_all(&root);
    let write = |file: &str, text: &str| {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("osso.toml", "name = \"bound\"\n");
    write("src/main.osl", MAIN);
    write("src/counter.osl", DECLARATIONS);
    write(
        "bindings/Cargo.toml",
        "[package]\nname = \"bound-libraries\"\nedition = \"2024\"\n\n[lib]\ncrate-type = \
         [\"cdylib\"]\n\n[dependencies]\nosso-binding = { path = \
         \"../.osso/osso-binding\" }\n\n[workspace]\n",
    );
    write("bindings/src/lib.rs", LIBRARY);
    let project = root.to_str().unwrap();

    let (out, errors, code) = osso(&["run", project]);
    let too_large = "error: bound::counter::Counter::add: the int 18446744073709551616 does not fit \
                     in 64 bits\n";
    assert_eq!(out, OUTPUT, "{errors}");
    assert!(errors.starts_with("building the Rust libraries in "), "{errors}");
    assert!(errors.contains("the Rust code panicked") || errors.ends_with(too_large), "{errors}");
    assert_eq!(code, 1);

    // The library is built once, also for a moved project, and only the shared object stays.
    let moved = root.with_file_name("moved-libraries");
    std::fs::rename(&root, &moved).unwrap();
    let (out, errors, _) = osso(&["run", moved.to_str().unwrap()]);
    std::fs::rename(&moved, &root).unwrap();
    assert_eq!(out, OUTPUT);
    assert!(!errors.contains("building"), "{errors}");
    assert_eq!(files_in(&root.join(".osso/bindings")), 1);

    write("src/main.osl", include_str!("panics/main.osl"));
    check_drops(&osso(&["run", project]).0);
    let program = root.with_file_name("bound-panics");
    assert_eq!(osso(&["build", project, "-o", program.to_str().unwrap(), "--release"]).2, 0);
    let ran = Command::new(&program).output().unwrap();
    check_drops(&String::from_utf8(ran.stdout).unwrap());
    std::fs::remove_file(program).unwrap();
    write("src/main.osl", MAIN);

    // The programs have the library inside.
    let programs = ["bound-dev", "bound-release"].map(|name| root.with_file_name(name));
    let [dev, release] = programs.each_ref().map(|program| program.to_str().unwrap());
    assert_eq!(osso(&["build", project, "-o", dev]).2, 0);
    assert_eq!(osso(&["build", project, "-o", release, "--release"]).2, 0);
    std::fs::remove_dir_all(root.join(".osso")).unwrap();
    for program in programs {
        let ran = Command::new(&program).output().unwrap();
        assert_eq!(String::from_utf8(ran.stdout).unwrap(), OUTPUT, "{}", program.display());
        std::fs::remove_file(program).unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

fn copy_binding_example(name: &str) -> PathBuf {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/bindings");
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    let files = [
        "osso.toml",
        "src/main.osl",
        "src/native.osl",
        "bindings/Cargo.toml",
        "bindings/src/lib.rs",
    ];
    for file in files {
        std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        std::fs::copy(example.join(file), root.join(file)).unwrap();
    }
    root
}

#[test]
fn the_example_of_a_library_gives_its_expected_output() {
    let root = copy_binding_example("library-example");
    let (out, errors, code) = osso(&["run", root.to_str().unwrap()]);
    let expected = include_str!("../../examples/bindings.out");
    assert_eq!((out.as_str(), code), (expected, 0), "{errors}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn binding_support_writes_do_not_follow_links_into_sources() {
    use std::os::unix::fs::symlink;
    let root = copy_binding_example("support-links");
    let support = root.join(".osso/osso-binding");
    let source = root.join("src/main.osl");
    let rust = root.join("bindings/src/lib.rs");
    let before = std::fs::read(&source).unwrap();
    let rust_before = std::fs::read(&rust).unwrap();
    let build = || osso(&["build", root.to_str().unwrap()]);
    std::fs::create_dir(root.join(".osso")).unwrap();
    symlink("../bindings", &support).unwrap();
    let (_, errors, code) = build();
    assert_eq!(code, 2, "{errors}");
    assert!(errors.contains("must be a directory"), "{errors}");
    assert_eq!(std::fs::read(&rust).unwrap(), rust_before);
    std::fs::remove_file(&support).unwrap();
    std::fs::create_dir_all(support.join("src")).unwrap();
    let manifest = support.join("Cargo.toml");
    symlink("Cargo.toml", &manifest).unwrap();
    let (_, errors, code) = build();
    assert_eq!(code, 2, "{errors}");
    assert!(errors.contains("osso-binding/Cargo.toml"), "{errors}");
    assert_eq!(manifest.read_link().unwrap(), Path::new("Cargo.toml"));
    std::fs::remove_file(manifest).unwrap();
    symlink(&source, support.join("src/lib.rs")).unwrap();
    std::fs::hard_link(&rust, support.join("Cargo.toml")).unwrap();
    let (_, errors, code) = build();
    assert_eq!(code, 0, "{errors}");
    assert_eq!(std::fs::read(&source).unwrap(), before);
    assert_eq!(std::fs::read(&rust).unwrap(), rust_before);
    std::fs::remove_dir_all(root).unwrap();
}

const BINDING_TEST_SOURCE: &[u8] = b"test \"yes\" { assert(true); }\n";

#[test]
fn binding_support_writes_reject_symlinked_inputs() {
    use std::os::unix::fs::symlink;
    let root = copy_binding_example("support-input-links");
    let support = root.join(".osso/osso-binding");
    std::fs::create_dir_all(support.join("src")).unwrap();
    for (input, output) in [("osso.toml", "Cargo.toml"), ("bindings/src/lib.rs", "src/lib.rs")] {
        let input = root.join(input);
        let output = support.join(output);
        let before = std::fs::read(&input).unwrap();
        std::fs::rename(&input, &output).unwrap();
        symlink(&output, &input).unwrap();

        let (_, errors, code) = osso(&["build", root.to_str().unwrap()]);
        assert_eq!(code, 2, "{}: {errors}", input.display());
        assert!(errors.contains("is an input"), "{}: {errors}", input.display());
        assert_eq!(std::fs::read(&output).unwrap(), before, "{}", output.display());
        assert_eq!(std::fs::read(&input).unwrap(), before, "{}", input.display());

        std::fs::remove_file(&input).unwrap();
        std::fs::rename(&output, &input).unwrap();
    }
    let test = root.join("src/main.test.osl");
    let output = support.join("Cargo.toml");
    std::fs::write(&output, BINDING_TEST_SOURCE).unwrap();
    symlink(&output, &test).unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_osso"))
        .args(["eval", "42"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("is an input"));
    assert_eq!(std::fs::read(&test).unwrap(), BINDING_TEST_SOURCE);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn build_preserves_manifest_link_through_binding_support() {
    use std::os::unix::fs::symlink;
    let root = copy_binding_example("support-manifest-chain");
    let manifest = root.join("osso.toml");
    let support = root.join(".osso/osso-binding/Cargo.toml");
    let saved = root.join("saved.toml");
    let before = std::fs::read(&manifest).unwrap();
    std::fs::create_dir_all(support.parent().unwrap()).unwrap();
    std::fs::rename(&manifest, &saved).unwrap();
    symlink(&saved, &support).unwrap();
    symlink(&support, &manifest).unwrap();

    let (_, errors, code) = osso(&["build", root.to_str().unwrap()]);
    assert_eq!(code, 2, "{errors}");
    assert!(errors.contains("is an input"), "{errors}");
    assert_eq!(manifest.read_link().unwrap(), support);
    assert_eq!(support.read_link().unwrap(), saved);
    assert_eq!(std::fs::read(&saved).unwrap(), before);

    std::fs::remove_file(&support).unwrap();
    std::fs::remove_file(&manifest).unwrap();
    symlink(&root, &support).unwrap();
    symlink(support.join("saved.toml"), &manifest).unwrap();
    let (_, errors, code) = osso(&["build", root.to_str().unwrap()]);
    assert_eq!(code, 2, "{errors}");
    assert!(errors.contains("is a directory"), "{errors}");
    assert_eq!(std::fs::read(&manifest).unwrap(), before);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn build_preserves_test_link_into_binding_target() {
    use std::os::unix::fs::symlink;
    let root = copy_binding_example("binding-target-input");
    let test = root.join("src/main.test.osl");
    let keep = root.join(".osso/bindings/target/keep");
    std::fs::create_dir_all(keep.parent().unwrap()).unwrap();
    std::fs::write(&keep, BINDING_TEST_SOURCE).unwrap();
    symlink(&keep, &test).unwrap();
    let alias = keep.with_file_name("alias");
    symlink(root.join("src"), &alias).unwrap();
    let other = root.join("src/other.test.osl");
    std::fs::write(root.join("src/fixture"), b"test \"other\" { assert(true); }\n").unwrap();
    symlink(alias.join("fixture"), &other).unwrap();

    let result = std::process::Command::new(env!("CARGO_BIN_EXE_osso"))
        .args(["build", "."])
        .current_dir(root.join("src"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(std::fs::read(&other).unwrap(), b"test \"other\" { assert(true); }\n");
    assert_eq!(test.read_link().unwrap(), keep);
    assert_eq!(std::fs::read(&keep).unwrap(), BINDING_TEST_SOURCE);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn build_preserves_test_link_to_cached_binding_after_lock_regeneration() {
    use std::os::unix::fs::symlink;
    let root = copy_binding_example("binding-cache-input");
    let build = ["build", root.to_str().unwrap()];
    let (_, errors, code) = osso(&build);
    assert_eq!(code, 0, "{errors}");

    let object = std::fs::read_dir(root.join(".osso/bindings"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "so"))
        .unwrap();
    let test = root.join("src/main.test.osl");
    let lock = root.join("bindings/Cargo.lock");
    std::fs::write(&object, BINDING_TEST_SOURCE).unwrap();
    symlink(&object, &test).unwrap();
    std::fs::remove_file(&lock).unwrap();

    let (_, errors, code) = osso(&build);
    assert_eq!(code, 2, "{errors}");
    assert!(errors.contains("is an input"), "{errors}");
    assert!(lock.is_file(), "Cargo did not regenerate {}", lock.display());
    assert_eq!(test.read_link().unwrap(), object);
    assert_eq!(std::fs::read(&object).unwrap(), BINDING_TEST_SOURCE);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn build_preserves_binding_inputs_on_cold_and_cached_builds() {
    let root = copy_binding_example("binding-output");
    for name in ["src/lib.rs", "Cargo.toml", "Cargo.lock"] {
        let input = root.join("bindings").join(name);
        let before = std::fs::read(&input).unwrap();
        let (_, errors, code) =
            osso(&["build", root.to_str().unwrap(), "-o", input.to_str().unwrap()]);
        assert_eq!(code, 2, "{errors}");
        assert!(errors.contains("is an input"), "{errors}");
        assert_eq!(std::fs::read(&input).unwrap(), before);
    }
    let cache = root.join(".osso/bindings");
    let object = std::fs::read_dir(cache).unwrap().next().unwrap().unwrap().path();
    let link = root.join("bindings/extra");
    let alias = object.with_file_name("alias.so");
    std::os::unix::fs::symlink(&object, &alias).unwrap();
    std::os::unix::fs::symlink(&alias, &link).unwrap();
    let (_, errors, code) = osso(&["build", root.to_str().unwrap(), "-o", link.to_str().unwrap()]);
    assert_eq!(code, 2, "{errors}");
    assert!(errors.contains("is an input"), "{errors}");
    assert_eq!(link.read_link().unwrap(), alias);
    assert_eq!(link.canonicalize().unwrap(), object);
    assert!(link.is_file());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn moving_a_binding_project_preserves_passes_until_the_crate_changes() {
    let root = copy_binding_example("binding-pass");
    std::fs::write(root.join("src/main.test.osl"), "test \"plain\" { assert(2 + 2 == 4); }")
        .unwrap();
    let check = |path: &Path, expected: &str| {
        let (out, errors, code) = osso(&["test", path.to_str().unwrap(), "--only", "plain"]);
        assert_eq!(code, 0, "{errors}");
        assert!(out.starts_with(expected), "{out}");
    };
    let ran = "1 passed, 0 failed, 0 unchanged";
    check(&root, ran);
    let moved = root.join("moved");
    std::fs::create_dir(&moved).unwrap();
    for name in ["osso.toml", "src", "bindings", ".osso"] {
        std::fs::rename(root.join(name), moved.join(name)).unwrap();
    }
    check(&moved, "0 passed, 0 failed, 1 unchanged");
    std::fs::write(moved.join("bindings/revision"), "2").unwrap();
    check(&moved, ran);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn binding_cache_rejects_inputs_changed_during_build() {
    let root = copy_binding_example("binding-cache-mutation");
    let bindings = root.join("bindings");
    std::fs::write(bindings.join("factor"), "2").unwrap();
    std::fs::write(
        bindings.join("build.rs"),
        r#"fn main() {
    println!("cargo:rerun-if-changed=factor");
    let factor = std::fs::read_to_string("factor").unwrap();
    if factor == "2" {
        std::fs::write("factor", "3").unwrap();
    }
    println!("cargo:rustc-env=BINDING_FACTOR={factor}");
}
"#,
    )
    .unwrap();
    let library = bindings.join("src/lib.rs");
    let source = std::fs::read_to_string(&library)
        .unwrap()
        .replace("checked_mul(2)", r#"checked_mul(env!("BINDING_FACTOR").parse().unwrap())"#);
    std::fs::write(library, source).unwrap();
    std::fs::write(
        root.join("src/main.osl"),
        r#"use clock::native;

fn main() -> () ! ForeignError {
    print(native::double(21)?);
}
"#,
    )
    .unwrap();

    let args = ["run", root.to_str().unwrap()];
    let (out, errors, code) = osso(&args);
    assert_eq!((out.as_str(), code), ("", 2), "{errors}");
    assert!(errors.contains("changed during the build"), "{errors}");
    assert_eq!(files_in(&root.join(".osso/bindings")), 0);

    let (out, errors, code) = osso(&args);
    assert_eq!((out.as_str(), code), ("63\n", 0), "{errors}");
    assert!(errors.starts_with("building the Rust libraries in "), "{errors}");

    let (out, errors, code) = osso(&args);
    assert_eq!((out.as_str(), errors.as_str(), code), ("63\n", "", 0));
    std::fs::remove_dir_all(root).unwrap();
}

/// Each task ends with a panic, and drops every counter that it made once.
fn check_drops(output: &str) {
    let (mut made, mut dropped, mut tasks) = (0, 0, 0);
    for line in output.lines() {
        match line {
            "made" => made += 1,
            "dropped" => dropped += 1,
            _ => {
                assert_eq!(line, format!("{tasks} panicked"));
                assert_eq!((made, made > 0), (dropped, true), "task {tasks}");
                (made, dropped, tasks) = (0, 0, tasks + 1);
            }
        }
    }
    assert_eq!(tasks, 23, "{output}");
}

fn files_in(directory: &Path) -> usize {
    std::fs::read_dir(directory).unwrap().count()
}

#[test]
fn http_server_gives_a_connection_to_the_program() {
    let source = r#"use std::fs::IoError;
use std::http;
use std::http::{HttpError, Response, Server};
use std::socket::Stream;
use std::task;
use std::task::TaskPanicked;

fn main() -> () ! HttpError | IoError | TaskPanicked {
    let server = Server::listen("127.0.0.1:0")?;
    let port = server.port()?;
    // The client sends the first message together with its request.
    let client = Stream::tcp("127.0.0.1:{port}")?;
    client.write("GET /ws HTTP/1.1\r\nHost: a\r\nUpgrade: echo\r\n\r\nfirst\n")?;
    let exchange = server.next()?;
    let headers = [("connection", "Upgrade"), ("upgrade", "echo")];
    let stream = exchange.open(Response { status: 101, headers })?;
    print("{stream.peer_ip()} {stream.read_line()?}");
    client.write("second\n")?;
    print(stream.read_line()?);
    stream.write("answer\n")?;
    while let Some(line) = client.read_line()? {
        if !line.starts_with("Date: ") { print(line); }
        if line == "answer" { break; }
    }
    // A read that waits in another task ends.
    let waiting = task::spawn(() => stream.read());
    stream.close();
    print("{waiting.join()?} {client.read()?}");
    stream.close();
    print([stream.write("x").is_ok(), exchange.respond(Response { status: 200 }).is_ok()]);

    let get = task::spawn(() => http::get("http://127.0.0.1:{port}/large"));
    let exchange = server.next()?;
    print([exchange.open(Response { status: 1 })]);
    let stream = exchange.open(Response { status: 200, headers: [("content-length", "12")], body: b"start " })?;
    for i in 0..3 { stream.write("{i} ")?; }
    stream.end()?;
    print(get.join()?.text()?);
}
"#;
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("http_open.osl");
    std::fs::write(&file, source).unwrap();
    let expected = r#"Some("127.0.0.1") Some("first")
Some("second")
HTTP/1.1 101 Switching Protocols
connection: Upgrade
upgrade: echo

answer
b"" b""
[false, false]
[Err(1 is not a status)]
start 0 1 2 
"#;
    assert_eq!(osso(&["run", file.to_str().unwrap()]), (expected.into(), String::new(), 0));
}
