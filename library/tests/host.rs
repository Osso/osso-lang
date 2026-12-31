//! Rust and C hosts for libraries from `osso build --library`.

use osso_host::{Bytes, Function, Library, Live, data};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::LazyLock;

data! {
    #[derive(Clone, Debug, PartialEq)]
    pub struct Item { name: String, sizes: Vec<i64>, data: Bytes, kind: Kind }

    #[derive(Clone, Debug, PartialEq)]
    pub enum Kind {
        Plain,
        Pair(i64, bool),
        Named { label: String, weight: Option<f64> },
    }
}

const SOURCE: &str = r#"
use std::json;

pub struct Item { pub name: str, pub sizes: List<int>, pub data: bytes, pub kind: Kind }

pub enum Kind { Plain, Pair(int, bool), Named { label: str, weight: Option<float> } }

struct Row { id: int, text: str }

const NAMES: List<str> = ["a", "b", "c"];

pub fn twice(item: Item) -> List<Item> { [item, item] }

pub fn count(words: Map<str, int>, extra: (int, bool)) -> Map<str, int> {
    let mut words = words;
    words["extra"] = extra.0;
    words
}

pub fn half(value: int) -> int ! str {
    if value % 2 == 1 { return Err("{value} is odd"); }
    value.div(2)
}

pub fn large(value: int) -> int { value * value }

pub fn item(index: int) -> str { NAMES[index] }

pub fn depth(value: int) -> int { if value == 0 { 0 } else { 1 + depth(value - 1) } }

fn row_text() -> str { "é".chars()[0] }

pub fn encode(id: int) -> str { json::encode(Row { id, text: row_text() }) }

pub fn prefix(text: str, n: int) -> str { text.chars().take(n).join("") }

pub fn nothing() {}
"#;

/// The command, with the shared object beside it. `cargo test` alone does not make the object.
fn osso() -> &'static Path {
    static OSSO: LazyLock<PathBuf> = LazyLock::new(|| {
        let packages = ["build", "-p", "osso", "-p", "osso-library"];
        let status = Command::new(env!("CARGO")).args(packages).status().unwrap();
        assert!(status.success());
        Path::new(env!("CARGO_TARGET_TMPDIR")).with_file_name("debug").join("osso")
    });
    &OSSO
}

fn project(name: &str, source: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("osso.toml"), format!("name = \"{name}\"\n")).unwrap();
    std::fs::write(root.join("src/main.osl"), source).unwrap();
    root
}

fn build(root: &Path, options: &[&str]) -> Output {
    Command::new(osso()).arg("build").arg(root).args(options).output().unwrap()
}

fn build_library(root: &Path, options: &[&str]) -> PathBuf {
    let output = build(root, options);
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{error}");
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(output.stdout.strip_suffix(b"\n").unwrap()))
}

fn check_calls(library: &Library) {
    let twice: Function<(Item,), Vec<Item>> = library.function("twice").unwrap();
    for kind in [
        Kind::Plain,
        Kind::Pair(i64::MIN, true),
        Kind::Named { label: "é".into(), weight: Some(-0.5) },
        Kind::Named { label: String::new(), weight: None },
    ] {
        let data = Bytes(vec![0, 255]);
        let item = Item { name: "x".into(), sizes: vec![1, i64::MAX], data, kind };
        assert_eq!(twice.call((item.clone(),)), Ok(vec![item.clone(), item]));
    }
    type Words = BTreeMap<String, i64>;
    let count: Function<(Words, (i64, bool)), Words> = library.function("count").unwrap();
    let words = |pairs: &[(&str, i64)]| pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    let counted = count.call((words(&[("a", 1)]), (7, true)));
    assert_eq!(counted, Ok(words(&[("a", 1), ("extra", 7)])));
    let prefix: Function<(String, i64), String> = library.function("prefix").unwrap();
    assert_eq!(prefix.call(("é🎯a".into(), 2)), Ok("é🎯".into()));
    let nothing: Function<(), ()> = library.function("nothing").unwrap();
    assert_eq!(nothing.call(()), Ok(()));
}

fn check_errors(library: &Library) {
    let number = |name| library.function::<(i64,), i64>(name).unwrap();
    assert_eq!(number("half").call((8,)), Ok(4));
    assert_eq!(number("half").call((7,)), Err("7 is odd".into()));
    let error = number("large").call((i64::MAX,)).unwrap_err();
    assert!(error.contains("does not fit in 64 bits"), "{error}");
    let item: Function<(i64,), String> = library.function("item").unwrap();
    for _ in 0..3 {
        let error = item.call((3,)).unwrap_err();
        assert!(error.starts_with("panic: the index 3 is outside a list of length 3"), "{error}");
        assert!(error.contains("main.osl:"), "{error}");
        assert_eq!(item.call((2,)), Ok("c".into()));
    }
}

/// Threads of the host have small stacks, and they end while the library stays.
fn check_threads(library: &Library) {
    let depth: Function<(i64,), i64> = library.function("depth").unwrap();
    let encode: Function<(i64,), String> = library.function("encode").unwrap();
    for _ in 0..20 {
        std::thread::scope(|scope| {
            for id in 0..8 {
                let (depth, encode) = (&depth, &encode);
                scope.spawn(move || {
                    assert_eq!(depth.call((1000,)), Ok(1000));
                    let error = depth.call((100_000_000,)).unwrap_err();
                    assert!(error.contains("the stack is full"), "{error}");
                    let text = format!(r#"{{"id":{id},"text":"é"}}"#);
                    assert_eq!(encode.call((id,)).unwrap().replace(' ', ""), text);
                });
            }
        });
    }
}

#[test]
fn a_library_works_in_both_modes() {
    const UNUSED_LITERAL: &str = "unused-library-helper-7b0d3c861efa";
    let source = format!("{SOURCE}\nfn unused() -> str {{ \"{UNUSED_LITERAL}\" }}\n");
    let root = project("calls", &source);
    let marker = UNUSED_LITERAL.as_bytes();
    // Both are in this process at the same time, each with its own runtime.
    let libraries = [["--library"].as_slice(), &["--library", "--release"]].map(|options| {
        let path = build_library(&root, options);
        let bytes = std::fs::read(&path).unwrap();
        let contains_marker = bytes.windows(marker.len()).any(|part| part == marker);
        assert!(!contains_marker, "{} contains the unused helper's literal", path.display());
        Library::open(&path).unwrap()
    });
    for library in &libraries {
        check_calls(library);
        check_errors(library);
        check_threads(library);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_release_library_loads_without_a_global_unwinder() {
    let root = project("local_unwind", SOURCE);
    let library = build_library(&root, &["--library", "--release"]);
    let host = root.join("host");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/local_unwind.c");
    let compiled = Command::new("clang")
        .arg(fixture)
        .args(["-ldl", "-o"])
        .arg(&host)
        .output()
        .expect("start clang");
    assert!(compiled.status.success(), "clang: {}", String::from_utf8_lossy(&compiled.stderr));
    let output = Command::new(host)
        .arg(library)
        .env_remove("LD_PRELOAD")
        .output()
        .expect("start the C host");
    assert!(
        output.status.success(),
        "C host {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_types_of_both_languages_must_agree() {
    let root = project("types", SOURCE);
    let library = Library::open(&build_library(&root, &["--library"])).unwrap();
    let error = library.function::<(i64,), f64>("half").err().unwrap();
    assert_eq!(error, "the program has `half(int) -> int`, but Rust has `half(int) -> float`");
    let error = library.function::<(), ()>("missing").err().unwrap();
    assert_eq!(error, "the module `types` has no `pub fn missing`");
    mod other {
        osso_host::data! { pub struct Item { name: String } }
    }
    let error = library.function::<(other::Item,), Vec<other::Item>>("twice").err().unwrap();
    assert!(error.ends_with("but Rust has `struct Item { name: str }`"), "{error}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn live_opens_the_exact_path_reported_by_build() {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    let root = project("live_path", "pub fn value() -> int { 111 }");
    let raw = root.with_file_name(std::ffi::OsStr::from_bytes(b"live_path_\xff"));
    std::fs::rename(&root, &raw).unwrap();
    symlink(&raw, &root).unwrap();
    assert_eq!(
        build_library(&root, &["--library", "--release"]),
        raw.canonicalize().unwrap().join(".osso/release/liblive_path.so")
    );
    let live: Live<Function<(), i64>> = Live::new(osso(), &root, |lib| lib.function("value"));
    assert_eq!(live.get().unwrap().call(()), Ok(111));
    std::fs::remove_file(root).unwrap();
    std::fs::remove_dir_all(raw).unwrap();
}

#[test]
fn a_change_gives_the_new_code_or_an_error() {
    let source = |body: &str| format!("pub fn value() -> int {{ {body} }}");
    let root = project("live", &source("1"));
    let file = root.join("src/main.osl");
    type Bound = std::sync::Arc<Function<(), i64>>;
    let mut live: Live<Bound> =
        Live::new(osso(), &root, |library| library.function("value").map(Bound::new));
    let original = live.get().unwrap().clone();
    let value = |live: &Live<Bound>| live.get().map_err(str::to_string)?.call(());
    assert_eq!(value(&live), Ok(1));
    assert!(!live.refresh());
    std::fs::write(root.join("src/notes.txt"), "ignored").unwrap();
    std::fs::write(root.join("src/.draft.osl"), "ignored").unwrap();
    std::fs::create_dir(root.join("bindings")).unwrap();
    std::fs::write(root.join("bindings/notes"), "no manifest").unwrap();
    assert!(!live.refresh());
    std::os::unix::fs::symlink(".", root.join("src/loop")).unwrap();
    assert!(!live.refresh());
    let modified = file.metadata().unwrap().modified().unwrap();
    std::fs::write(&file, source("2")).unwrap();
    std::fs::File::open(&file).unwrap().set_modified(modified).unwrap();
    assert!(live.refresh());
    assert_eq!(value(&live), Ok(2));
    std::fs::write(&file, source("2")).unwrap();
    assert!(!live.refresh());
    std::fs::write(&file, source("300 +")).unwrap();
    assert!(live.refresh());
    assert!(value(&live).unwrap_err().starts_with("error[E"));
    std::fs::write(&file, "pub fn value() -> str { \"\" }").unwrap();
    assert!(live.refresh());
    let error = "the program has `value() -> str`, but Rust has `value() -> int`";
    assert_eq!(value(&live), Err(error.into()));
    std::fs::remove_file(&file).unwrap();
    assert!(live.refresh());
    assert!(value(&live).unwrap_err().contains("main.osl is missing"));
    std::fs::write(&file, source("4000")).unwrap();
    assert!(live.refresh());
    assert_eq!(value(&live), Ok(4000));
    drop(live);
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(original.call(()), Ok(1));
}

#[test]
fn a_library_needs_functions_that_a_host_can_call() {
    let errors = |source: &str| {
        let output = build(&project("refused", source), &["--library"]);
        assert_eq!(output.status.code(), Some(2));
        String::from_utf8(output.stderr).unwrap()
    };
    assert!(errors("fn f() {}").contains("has no `pub fn`"));
    for (source, reason) in [
        ("pub fn f(x: num) {}", "because of the type `num`"),
        ("pub fn f<T>(x: T) {}", "because it has type parameters"),
        ("pub fn f(mut x: int) { x = 1; }", "a `mut` parameter"),
        ("pub fn f(x: fn(int) -> int) {}", "because of a function"),
    ] {
        let error = errors(source);
        assert!(error.contains("E0454") && error.contains(reason), "{error}");
    }
    let root = project("program", "fn main() {}");
    let output = build(&root, &[]);
    assert!(output.status.success());
    let error = Library::open(&root.join(".osso/dev/program")).err().unwrap();
    assert!(error.contains("dev/program: "), "{error}");
    std::fs::remove_dir_all(root).unwrap();
}
