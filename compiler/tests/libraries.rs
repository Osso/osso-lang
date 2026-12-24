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
        stream.write("POST / HTTP/1.1\r\nConnection: Upgrade\r\nContent-Length: {length}\r\n\r\nabc")?;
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
[Err(the body ended too early, or `read` was called before)]
true
None Some("1") None
"#;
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

#[test]
fn the_example_of_a_library_gives_its_expected_output() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/bindings");
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("library-example");
    let _ = std::fs::remove_dir_all(&root);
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
    let (out, errors, code) = osso(&["run", root.to_str().unwrap()]);
    let expected = std::fs::read_to_string(example.with_extension("out")).unwrap();
    assert_eq!((out, code), (expected, 0), "{errors}");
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
