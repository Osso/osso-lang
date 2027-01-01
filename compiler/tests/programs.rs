//! Runs whole programs with the installed command.

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

fn osso(args: &[&str]) -> Output {
    // Programs put their files in the current directory.
    let directory = env!("CARGO_TARGET_TMPDIR");
    Command::new(env!("CARGO_BIN_EXE_osso")).args(args).current_dir(directory).output().unwrap()
}

fn command_with_timeout(program: &str) -> Command {
    let mut command = Command::new("timeout");
    command.args(["--kill-after=1s", "15s", program]);
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Runs a program and returns its output, its messages and its exit code.
fn run(name: &str, source: &str) -> (String, String, i32) {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let file = directory.join(format!("{name}.osl"));
    std::fs::write(&file, source).unwrap();
    let output = osso(&["run", file.to_str().unwrap()]);
    let code = output.status.code().unwrap_or_else(|| panic!("{name} ended by {}", output.status));
    (text(&output.stdout), text(&output.stderr), code)
}

/// Runs statements in `main` and returns the output of a successful program.
fn output(name: &str, source: &str) -> String {
    let (out, messages, code) = run(name, source);
    assert_eq!((messages.as_str(), code), ("", 0), "{name}");
    out
}

/// Makes a release executable, runs it, and deletes it.
fn run_release(name: &str, file: &str, options: &[&str]) -> Output {
    // Tests run at the same time, and two directories can have a program with the same name.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let program =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{number}-release"));
    let args = [&["build", file, "-o", program.to_str().unwrap(), "--release"], options].concat();
    let built = osso(&args);
    assert_eq!((text(&built.stderr).as_str(), built.status.code()), ("", Some(0)), "{name}");
    let output = Command::new(&program).current_dir(env!("CARGO_TARGET_TMPDIR")).output().unwrap();
    std::fs::remove_file(program).unwrap();
    output
}

/// Runs every program of a directory in both modes and compares the output with its `.out` file.
fn check_programs(directory: &str, least: usize) {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join(directory);
    let mut count = 0;
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "osl") {
            continue;
        }
        let (file, name) = (path.to_str().unwrap(), path.file_stem().unwrap().to_str().unwrap());
        let expected = std::fs::read_to_string(path.with_extension("out")).unwrap();
        for result in [osso(&["run", file]), run_release(name, file, &["--contracts"])] {
            assert_eq!(text(&result.stderr), "", "{file}");
            assert_eq!(text(&result.stdout), expected, "{file}");
            assert_eq!(result.status.code(), Some(0));
        }
        count += 1;
    }
    assert!(count >= least, "found only {count} programs");
}

#[test]
fn help_and_version_do_not_need_the_compiler_stack() {
    let small = |args: &[&str]| {
        let output = Command::new("prlimit")
            .args(["--as=209715200", env!("CARGO_BIN_EXE_osso")])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        text(&output.stdout)
    };
    assert_eq!(small(&["--version"]), concat!("osso ", env!("CARGO_PKG_VERSION"), "\n"));
    let help = small(&["--help"]);
    assert!(help.starts_with("usage: osso <command>"));
    let commands: [(&str, &[&str]); 8] = [
        ("run", &["[-- "]),
        ("build", &["-o", "--library", "--release", "--contracts"]),
        ("test", &["--only", "--limit", "--release", "--contracts"]),
        ("prove", &["--all"]),
        ("eval", &["<expression>"]),
        ("doc", &["<name>", "str::next_char_boundary"]),
        ("check", &["--json"]),
        ("fmt", &["--check"]),
    ];
    for (command, details) in commands {
        let usage = format!("usage: osso {command} ");
        for flag in ["--help", "-h"] {
            let help = small(&[command, flag]);
            assert!(help.starts_with(&usage), "{command} {flag}: {help}");
            for &detail in details {
                assert!(help.contains(detail), "{command} {flag} lacks {detail}: {help}");
            }
        }
    }
}

#[test]
fn cli_option_values_consume_the_next_token_even_when_it_is_a_flag() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("literal_option_values-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    let write = |file: &str, source: &str| std::fs::write(root.join(file), source).unwrap();
    write("osso.toml", "name = \"literal_option_values\"\n");
    write("src/main.osl", r#"fn main() { print("project"); }"#);
    write("src/main.test.osl", r#"test "--release" { assert(false); }"#);

    let victim = "fn main() { print(\"victim\"); }\n";
    write("victim.osl", victim);
    write(
        "selected.osl",
        r#"test "--release" { assert(true); }
           test "unselected" { assert(false); }"#,
    );
    let osso = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_osso")).args(args).current_dir(&root).output().unwrap()
    };

    let built = osso(&["build", "-o", "--release", "victim.osl"]);
    assert_eq!(std::fs::read(root.join("victim.osl")).unwrap(), victim.as_bytes());
    assert!(built.status.success(), "{built:?}");
    let ran = Command::new(root.join("--release")).current_dir(&root).output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(ran.stdout, b"victim\n");

    let tested = osso(&["test", "--only", "--release", "selected.osl"]);
    assert!(tested.status.success(), "{tested:?}");
    assert!(text(&tested.stdout).starts_with("1 passed, 0 failed, 0 unchanged"), "{tested:?}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn doc_shows_public_signatures_and_their_comments_without_bodies() {
    let lookup = |name: &str| {
        let result = osso(&["doc", name]);
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty());
        text(&result.stdout)
    };
    let bytes = lookup("bytes");
    assert!(bytes.starts_with("pub struct bytes:"));
    assert!(bytes.contains("pub pure fn find(self, part: bytes, start: int = 0) -> Option<int>;"));
    assert!(bytes.contains("pub pure fn any(self, matches: fn(int) -> bool) -> bool;"));
    assert!(!bytes.contains("self.position"));
    assert!(!bytes.contains("pub struct str"));
    let list = lookup("List");
    assert!(list.contains("impl<T: Ord> OrderedList<T> for List<T>"));
    assert!(list.contains("pure fn sorted(self) -> List<T>;"));
    let url = lookup("std::url");
    assert!(url.contains("/// The text after `?`."));
    assert!(!url.contains("fn directory("));
    assert!(!url.contains("up to its last"));
    assert!(lookup("std::fs").contains("pub fn read_text(path: str) -> str ! IoError;"));
    assert_eq!(lookup("std::prelude::List"), list);
    let input = lookup("std::io::Input");
    assert!(input.contains("pub fn read_record(self, byte: int) -> bytes ! IoError;"));
    assert!(!input.contains("pub fn write_bytes"));
    assert!(!input.contains("self.read_until"));
    let read = lookup("std::fs::read_text");
    assert!(read.ends_with("pub fn read_text(path: str) -> str ! IoError;\n"));
    assert!(!read.contains("struct Reader"));

    let next_boundary = lookup("str::next_char_boundary");
    assert_eq!(lookup("std::prelude::str::next_char_boundary"), next_boundary);
    assert_eq!(
        next_boundary,
        concat!(
            "pub struct str: Show & Ord & Hash {\n",
            "    /// Step one Unicode scalar forward from byte offset `at`, without scanning the prefix.\n",
            "    /// Returns the new byte offset.\n",
            "    /// Returns `None` if `at` is not a UTF-8 boundary or is the end of the text.\n",
            "    pub pure fn next_char_boundary(self, at: int) -> Option<int>;\n",
            "}\n",
        ),
    );
    assert_eq!(
        lookup("std::io::Input::read_record"),
        concat!(
            "pub enum Input {\n",
            "    /// A whole record through the first `byte`, including it, or the rest at EOF.\n",
            "    /// Empty only at EOF with no bytes left. Panics if `byte` is outside 0..=255.\n",
            "    /// On an I/O error, file input retains partial bytes for the next read;\n",
            "    /// standard input discards them. Use `read_until` to bound memory for long records.\n",
            "    pub fn read_record(self, byte: int) -> bytes ! IoError;\n",
            "}\n",
        ),
    );
    assert_eq!(
        lookup("Option::unwrap_or"),
        concat!(
            "pub enum Option<T> {\n",
            "    /// The value, or `other`. A pure argument is calculated only when it is needed, here and in the\n",
            "    /// other methods of `Option` and `Fallible`.\n",
            "    pub pure fn unwrap_or(self, other: T) -> T;\n",
            "}\n",
        ),
    );
    let sorted = lookup("OrderedList::sorted");
    assert!(sorted.starts_with("pub trait OrderedList<T> {"));
    assert!(sorted.contains("Items that compare equal keep their original order."));
    assert!(!sorted.contains("fn sort("));
    assert_eq!(
        lookup("List::sorted"),
        "impl<T: Ord> OrderedList<T> for List<T> {\n    pure fn sorted(self) -> List<T>;\n}\n",
    );
    assert_eq!(
        lookup("std::url::Url::parse"),
        concat!(
            "pub struct Url: Show {\n",
            "    /// Every text is an address, perhaps a relative one.\n",
            "    pub pure fn parse(text: str) -> Url;\n",
            "}\n",
        ),
    );

    for args in [
        vec!["doc"],
        vec!["doc", "Missing"],
        vec!["doc", "std::sqlite::connect"],
        vec!["doc", "std::url::Url::directory"],
        vec!["doc", "str::missing"],
        vec!["doc", "std::io::Input::read_record::extra"],
        vec!["doc", "std::io::"],
        vec!["doc", "str", "bytes"],
    ] {
        let result = osso(&args);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
        assert!(text(&result.stderr).contains("usage: osso doc"));
    }
}

#[test]
fn examples_give_their_expected_output() {
    check_programs("../examples", 10);
}

#[test]
fn the_programs_of_the_guide_run() {
    let guide = include_str!("../../docs/wiki/guide.md");
    let programs: Vec<_> = guide
        .split("```osso\n")
        .skip(1)
        .map(|rest| rest.split_once("```").expect("a program has an end").0)
        .collect();
    let expected = [
        "1 x tea, 3 x coffee, true\nbody { margin: 0 }\n{tea}\n",
        "[(\"c\", 0), (\"b\", 1), (\"a\", 1)]\n",
        "wrong line: milk\n",
        "Hello 0 people.\n",
        "",
        "2d\n1\n",
        "",
        "",
        "42\n",
    ];
    assert_eq!(programs.len(), expected.len());
    for (index, (program, expected)) in programs.iter().zip(expected).enumerate() {
        assert_eq!(output(&format!("guide{index}"), program), expected);
    }
}

#[test]
fn the_guide_names_each_module_of_the_standard_library() {
    let guide = include_str!("../../docs/wiki/guide.md");
    let folder = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../std")).unwrap();
    for file in folder {
        let path = file.unwrap().path();
        let module = path.file_stem().unwrap().to_str().unwrap();
        let name = if module == "prelude" { "`prelude`" } else { &format!("`std::{module}`") };
        assert!(
            guide.contains(&format!("| {name}")) || guide.contains(&format!(", {name}")),
            "{name}"
        );
    }
}

#[test]
fn programs_of_the_standard_library_give_their_expected_output() {
    check_programs("tests/programs", 5);
}

/// A release build compiles this program in more than one unit. Each large function calls a small and
/// a large one that can be in another unit, and the last one panics for a big start.
fn program_of_many_functions() -> String {
    const COUNT: usize = 120;
    let mut source = String::new();
    for n in 0..COUNT {
        write!(
            source,
            "fn small{n}(value: int) -> int {{ value * 3 + {n} }}
fn large{n}(items: List<int>, depth: int) -> int {{
    let mut sum = depth;
    for item in items {{
        if item % 2 == 0 {{ sum += small{next}(item); }} else {{ sum -= item.min({n}); }}
    }}
    let more = items.map(item => small{n}(item) % 1000 + depth);
    sum % 1000 + large{next}(more, depth + 1)
}}
",
            next = n + 1
        )
        .unwrap();
    }
    write!(
        source,
        "fn small{COUNT}(value: int) -> int {{ value }}
fn large{COUNT}(items: List<int>, depth: int) -> int {{ items[depth - {COUNT}] }}
fn main() {{ print(large0([1, 2, 3], 0)); print(large0([1, 2, 3], 7)); }}
"
    )
    .unwrap();
    source
}

#[test]
fn a_release_program_panics_like_a_dev_program() {
    let programs = [
        (
            "release_index",
            "fn inner(items: List<int>, at: int) -> int {
    items[at]
}
fn outer(n: int) -> int { inner([1, 2], n) + 1 }
fn main() { print(outer(1)); print(outer(5)); }
",
        ),
        (
            "release_recursion",
            "fn deep(n: int) -> int { if n == 0 { 0 } else { deep(n + 1) + 1 } }
fn main() { print(deep(1)); }
",
        ),
        ("release_closure", "fn main() { print([1, 2].map(n => { assert(n < 2); n })); }\n"),
        (
            "release_contract",
            "fn half(n: int) -> int
    requires n % 2 == 0
{ n.div(2) }
fn main() { print(half(3)); }
",
        ),
        (
            "release_error",
            "struct E { why: str }\nfn main() -> () ! E { return Err(E { why: \"no\" }); }\n",
        ),
        ("release_units", &program_of_many_functions()),
        ("release_borrowed", include_str!("borrowed.osl")),
    ];
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    for (name, source) in programs {
        let (out, report, code) = run(name, source);
        // Only a dev report has the variables.
        let is_variable = |line: &&str| line.starts_with("       ");
        let report: String =
            report.split_inclusive('\n').filter(|line| !is_variable(line)).collect();
        let file = directory.join(format!("{name}.osl"));
        let release = run_release(name, file.to_str().unwrap(), &["--contracts"]);
        assert_eq!(text(&release.stderr), report, "{name}");
        assert_eq!((text(&release.stdout), release.status.code()), (out, Some(code)), "{name}");
    }
    let file = directory.join("release_contract.osl");
    let unchecked = run_release("release_unchecked", file.to_str().unwrap(), &[]);
    assert_eq!((text(&unchecked.stdout).as_str(), unchecked.status.code()), ("1\n", Some(0)));
}

/// A unit with only functions that nothing uses as values has no list of them.
#[test]
fn a_release_program_can_have_a_unit_of_plain_functions() {
    const COUNT: usize = 300;
    let mut source = String::from("fn main() { print(f0(9)); }\n");
    for n in 0..COUNT {
        let next = if n + 1 < COUNT { format!("f{}(x)", n + 1) } else { "x".to_string() };
        source += &format!(
            "fn f{n}(a: int) -> int {{\n\
             let mut x = a;\n\
             for i in 0..3 {{ x = if x > {n} {{ x - i }} else {{ x * 3 }}; }}\n\
             {next}\n}}\n"
        );
    }
    let expected = output("plain_units", &source);
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("plain_units.osl");
    let release = run_release("plain_units", file.to_str().unwrap(), &[]);
    assert_eq!(text(&release.stdout), expected);
}

#[test]
fn deep_code_and_long_lines_compile() {
    let sum = vec!["x"; 2000].join(" + ");
    let nested = format!("{}1{}", "(1 + ".repeat(2000), ")".repeat(2000));
    let last = format!("{}x", " ".repeat(70_000));
    let source = format!(
        "fn f(x: int) -> int {{ {sum} + {nested} + {last} }}\nfn main() {{ print(f(1)); }}\n"
    );
    assert_eq!(output("deep_code", &source), "4002\n");
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("deep_code.osl");
    let file = file.to_str().unwrap();
    assert_eq!(text(&run_release("deep_code", file, &[]).stdout), "4002\n");
    assert_eq!(osso(&["fmt", file]).status.code(), Some(0));
}

#[test]
fn large_mixed_float_list_keeps_its_snapshot_in_release() {
    const FLOAT_COUNT: u32 = 1760;
    // Floats this large need objects, so the compiler must load them as constants.
    let scale = 2_f64.powi(130);
    let literals = (1..=FLOAT_COUNT)
        .map(|index| format!("{:e}f", f64::from(index) * scale))
        .collect::<Vec<_>>()
        .join(", ");
    let length = FLOAT_COUNT + 1;
    let source = format!(
        "fn check_list(local: float) {{
    let mut values = [local, {literals}];
    let snapshot = values;
    values[1] = -2f;
    assert(values.len() == {length});
    assert(values[0] == local);
    assert(values[1] == -2f);
    assert(snapshot.len() == {length});
    assert(snapshot[0] == local);
    for i in 1..{length} {{
        assert(snapshot[i] == i.to_float() * {scale:e}f);
    }}
}}
fn main() {{ check_list(-1.5f); }}
"
    );
    let name = "large_mixed_float_list";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.osl"));
    std::fs::write(&file, source).unwrap();
    let release = run_release(name, file.to_str().unwrap(), &[]);
    std::fs::remove_file(file).unwrap();
    assert_eq!(release.status.code(), Some(0), "{}", text(&release.stderr));
    assert!(release.stderr.is_empty());
}

#[test]
fn fmt_removes_unused_imports_from_a_standalone_file_beside_a_project() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("fmt-standalone-{}", std::process::id()));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("osso.toml"), "name = \"project\"\n").unwrap();
    std::fs::write(root.join("src/main.osl"), "fn main() {}\n").unwrap();
    let project_test = root.join("src/main.test.osl");
    let invalid_utf8 = b"\xff";
    std::fs::write(&project_test, invalid_utf8).unwrap();
    let scratch = root.join("scratch.osl");
    std::fs::write(&scratch, "use std::time;\nfn main() {}\n").unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_osso"))
        .args(["fmt", "scratch.osl"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(std::fs::read_to_string(scratch).unwrap(), "fn main() {}\n");
    assert_eq!(std::fs::read(project_test).unwrap(), invalid_utf8);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fmt_does_not_reuse_outer_imports_for_a_nested_standalone_file() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("fmt-nested-standalone-{}", std::process::id()));
    std::fs::create_dir_all(root.join("src/nested/src")).unwrap();
    for (path, contents) in [
        ("osso.toml", "name = \"outer\"\n"),
        ("src/main.osl", "fn main() {}\n"),
        ("src/a.osl", "pub fn load() {}\n"),
        ("src/nested/osso.toml", "name = \"inner\"\n"),
        ("src/nested/src/main.osl", "fn main() {}\n"),
        ("src/nested/scratch.osl", "fn main() { load(); }\n"),
    ] {
        std::fs::write(root.join(path), contents).unwrap();
    }

    let result = Command::new(env!("CARGO_BIN_EXE_osso"))
        .args(["fmt", "src/main.osl", "src/nested/scratch.osl"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(
        std::fs::read_to_string(root.join("src/nested/scratch.osl")).unwrap(),
        "fn main() {\n    load();\n}\n"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fmt_keeps_the_source_when_writing_fails() {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fmt-limit-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let source = root.join("main.osl");
    let original = "fn main(){print(42);}\n";
    std::fs::write(&source, original).unwrap();
    let output = Command::new("prlimit")
        .args(["--fsize=12", "env", "--ignore-signal=XFSZ", env!("CARGO_BIN_EXE_osso"), "fmt"])
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("main.osl"));
    assert_eq!(std::fs::read_to_string(&source).unwrap(), original);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fmt_refuses_only_edits_to_files_with_multiple_hard_links() {
    use std::os::unix::fs::MetadataExt;
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fmt-hard-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let source = root.join("main.osl");
    let copy = root.join("other.osl");
    let original = "fn main(){print(42);}\n";
    std::fs::write(&source, original).unwrap();
    std::fs::hard_link(&source, &copy).unwrap();
    let inode = source.metadata().unwrap().ino();
    let path = source.to_str().unwrap();
    assert_eq!(osso(&["fmt", "--check", path]).status.code(), Some(1));
    let result = osso(&["fmt", path]);
    assert_eq!(result.status.code(), Some(2));
    assert!(
        text(&result.stderr).contains("main.osl: cannot format a file with multiple hard links")
    );
    for file in [&source, &copy] {
        assert_eq!(file.metadata().unwrap().ino(), inode);
        assert_eq!(std::fs::read_to_string(file).unwrap(), original);
    }
    std::fs::write(&source, "fn main() {\n    print(42);\n}\n").unwrap();
    assert!(osso(&["fmt", path]).status.success());
    assert_eq!(source.metadata().unwrap().ino(), inode);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fmt_preserves_a_symbolic_link_and_the_target_mode() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fmt-link-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let source = root.join("main.osl");
    let link = root.join("link.osl");
    std::fs::write(&source, "fn main(){print(42);}\n").unwrap();
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o640)).unwrap();
    symlink("main.osl", &link).unwrap();
    let check = osso(&["fmt", "--check", link.to_str().unwrap(), root.to_str().unwrap()]);
    assert_eq!(check.status.code(), Some(1));
    assert_eq!(
        text(&check.stdout),
        format!("{}/link.osl\n", root.file_name().unwrap().to_str().unwrap())
    );
    assert_eq!(std::fs::read_to_string(&source).unwrap(), "fn main(){print(42);}\n");
    let result = osso(&["fmt", link.to_str().unwrap(), root.to_str().unwrap()]);
    assert_eq!(result.stdout, check.stdout);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert_eq!(std::fs::read_link(link).unwrap(), Path::new("main.osl"));
    assert_eq!(source.metadata().unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(std::fs::read_to_string(source).unwrap(), "fn main() {\n    print(42);\n}\n");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn fmt_check_names_the_files_and_the_command() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("fmt_check.osl");
    let file = file.to_str().unwrap();
    std::fs::write(file, "fn main() {}\n\n\n").unwrap();
    let result = osso(&["fmt", "--check", file]);
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(text(&result.stdout), "fmt_check.osl\n");
    let mut outside = Command::new(env!("CARGO_BIN_EXE_osso"));
    let outside = outside.args(["fmt", "--check", file]).current_dir(env!("CARGO_MANIFEST_DIR"));
    let elsewhere = outside.output().unwrap();
    assert_eq!(text(&elsewhere.stdout), format!("{file}\n"));
    assert_eq!(text(&result.stderr), "these files need a new format: run `osso fmt`\n");
}

#[cfg(target_os = "linux")]
#[test]
fn fmt_checks_relative_paths_once_from_a_cwd_longer_than_path_max() {
    use std::fs::{File, create_dir, remove_dir_all, write};
    use std::os::fd::AsRawFd;

    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fmt-long-cwd-{}", std::process::id()));
    create_dir(&root).expect("create long cwd fixture");
    let run_check = || -> std::io::Result<(Output, Output, Output, String)> {
        // Keep each path passed to the kernel short by opening one directory at a time.
        let fd_path = |dir: &File| PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        let component = "d".repeat(250);
        let mut dir = File::open(&root)?;
        for _ in 0..=libc::PATH_MAX as usize / (component.len() + 1) {
            let child = fd_path(&dir).join(&component);
            create_dir(&child)?;
            dir = File::open(child)?;
        }
        let cwd = fd_path(&dir);
        let format = |options: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_osso"))
                .arg("fmt")
                .args(options)
                .args(["main.osl", "./main.osl"])
                .current_dir(&cwd)
                .output()
        };
        write(cwd.join("main.osl"), "fn main() {}\n")?;
        let clean = format(&["--check"])?;
        write(cwd.join("main.osl"), "fn main(){}\n")?;
        let dirty = format(&["--check"])?;
        let edit = format(&[])?;
        Ok((clean, dirty, edit, std::fs::read_to_string(cwd.join("main.osl"))?))
    };
    let result = run_check();
    remove_dir_all(&root).expect("remove long cwd fixture");
    let (clean, dirty, edit, contents) = result.expect("run fmt from the long cwd fixture");
    assert!(edit.status.success(), "{edit:?}");
    assert_eq!(edit.stdout, b"main.osl\n");
    assert_eq!(contents, "fn main() {}\n");
    assert_eq!(clean.status.code(), Some(0), "{clean:?}");
    assert_eq!(dirty.status.code(), Some(1), "{dirty:?}");
    assert_eq!(dirty.stdout, b"main.osl\n");
}

#[test]
fn compiler_stacks_leave_room_for_lowering_under_one_gib() {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stack_budget.osl");
    let mut source = String::from("fn main() {}\ntest \"one\" { assert(other1(2) == 3); }\n");
    for i in 0..32768 {
        source.push_str(&format!("fn other{i}(n: int) -> int {{ n + {i} }}\n"));
    }
    std::fs::write(&file, source).unwrap();
    let output = Command::new("prlimit")
        .args(["--as=1073741824", env!("CARGO_BIN_EXE_osso"), "test"])
        .arg(&file)
        .output()
        .unwrap();
    std::fs::remove_file(file).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(text(&output.stdout).starts_with("1 passed, 0 failed"));
}

#[test]
fn the_compiler_works_under_a_memory_limit() {
    let output = Command::new("prlimit")
        .args(["--as=1073741824", env!("CARGO_BIN_EXE_osso"), "check"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/programs/system.osl"))
        .output()
        .unwrap();
    assert_eq!((text(&output.stderr).as_str(), output.status.code()), ("", Some(0)));
}

fn check_under_memory_limit(name: &str, source: &str) -> Output {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&file, source).unwrap_or_else(|err| panic!("write {name}: {err}"));
    command_with_timeout("prlimit")
        .args(["--as=402653184", "--core=0", env!("CARGO_BIN_EXE_osso"), "check"])
        .arg(&file)
        .output()
        .unwrap_or_else(|err| panic!("run osso check on {name} with time and memory limits: {err}"))
}

#[test]
fn check_rejects_a_growing_tuple_error_under_a_memory_limit() {
    let source =
        "struct Chain<X, Y> {\n    value: int ! X | Y,\n    next: Option<Chain<X, (Y, int)>>,\n}\n";
    let output = check_under_memory_limit("tuple.osl", source);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    let errors: Vec<_> = stderr.lines().filter(|line| line.starts_with("error[")).collect();
    assert_eq!(errors.len(), 1, "{stderr}");
    let message = errors[0];
    assert!(message.starts_with("error[E0310]: an error must be a declared type"), "{stderr}");
    assert!(message.ends_with("; found `(Y, int)`"), "{stderr}");
    assert!(stderr.contains("tuple.osl:3:"), "{stderr}");
}

#[test]
fn check_accepts_permuted_recursive_errors_under_a_memory_limit() {
    let permutations = [
        "A, B, C, D",
        "A, B, D, C",
        "A, C, B, D",
        "A, C, D, B",
        "A, D, B, C",
        "A, D, C, B",
        "B, A, C, D",
        "B, A, D, C",
        "B, C, A, D",
        "B, C, D, A",
        "B, D, A, C",
        "B, D, C, A",
        "C, A, B, D",
        "C, A, D, B",
        "C, B, A, D",
        "C, B, D, A",
    ];
    let mut source = String::from(
        "struct E<T> { v: T }
struct Node<A, B, C, D, P> {
    result: int ! A | B | C | D | E<P>,
",
    );
    for (field, parameters) in permutations.into_iter().enumerate() {
        writeln!(source, "    f{field}: Option<Node<{parameters}, List<P>>>,").unwrap();
    }
    source.push_str("}\n");

    let output = check_under_memory_limit("rot16.osl", &source);
    assert_eq!((text(&output.stderr).as_str(), output.status.code()), ("", Some(0)));
}

#[test]
fn check_accepts_a_generic_receiver_in_permuted_recursion() {
    let source = "trait Sink {
    fn send<T>(self, value: T);
}
impl Sink for int {
    fn send<T>(self, value: T) {
        let result: int ! T = Err(value);
        print(result);
    }
}
impl Sink for bool {
    fn send<T>(self, value: T) {}
}

struct E0 {}
struct E1 {}
struct E2 {}
struct E3 {}
struct E4 {}
struct E5 {}
struct E6 {}
struct E7 {}

fn many<U: Sink, Y0, Y1, Y2, Y3, Y4, Y5, Y6, Y7>(
    sink: U, v0: Y0, v1: Y1, v2: Y2, v3: Y3, v4: Y4, v5: Y5, v6: Y6, v7: Y7,
) {
    sink.send(1);
    many(sink, v1, v2, v3, v4, v5, v6, v7, v0);
    many(sink, v1, v0, v2, v3, v4, v5, v6, v7);
}
fn main() {
    many(0, E0 {}, E1 {}, E2 {}, E3 {}, E4 {}, E5 {}, E6 {}, E7 {});
}
";
    let output = check_under_memory_limit("wide8.osl", source);
    assert_eq!((text(&output.stderr).as_str(), output.status.code()), ("", Some(0)));
}

#[test]
fn check_rejects_a_tuple_error_in_an_inherited_trait_default() {
    let source = "trait Mark {}
impl Mark for int {}
trait Parent<X> { fn send(self) { let _error: int ! X = Ok(0); } }
trait Child<X>: Parent<X> {}
impl<T: Mark> Parent<(T, T)> for List<T> {}
impl<T: Mark> Child<(T, T)> for List<T> {}
fn relay<X, U: Child<X>>(u: U) { u.send(); }
fn forward<T: Mark>(xs: List<T>) { relay::<(T, T), List<T>>(xs); }
fn main() { forward([1]); }
";
    let output = check_under_memory_limit("inherited_trait_default.osl", source);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("error[E0310]:"), "{stderr}");
}

#[test]
fn check_terminates_for_growing_recursive_trait_arguments() {
    let source = "trait Step<T: Step<Wrap<T>>> {
    fn step(self, next: T) {
        let _error: int ! T = Ok(0);
        next.step(Wrap { value: next });
    }
}
struct Wrap<T>: Step<Wrap<Wrap<T>>> { value: T }
fn seed(x: Wrap<int>, y: Wrap<Wrap<int>>) { x.step(y); }
";
    let output = check_under_memory_limit("recursive_trait_growth.osl", source);
    assert_eq!((text(&output.stderr).as_str(), output.status.code()), ("", Some(0)));
}

#[test]
fn an_address_limit_just_above_one_gib_leaves_room_for_main() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let file = dir.join("arena.osl");
    let program = dir.join("arena");
    std::fs::write(&file, "fn main() { print(42); }").unwrap();
    let build = osso(&["build", file.to_str().unwrap(), "-o", program.to_str().unwrap()]);
    assert!(build.status.success(), "{build:?}");
    for executable in [Path::new(env!("CARGO_BIN_EXE_osso")), &program] {
        let mut command = Command::new("prlimit");
        command.arg("--as=1207959552").arg(executable);
        if executable != program {
            command.args(["eval", "6 * 7"]);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{executable:?}: {output:?}");
        assert_eq!(text(&output.stdout), "42\n");
    }
    std::fs::remove_file(program).unwrap();
}

#[test]
fn commands_share_one_stack_with_the_program_and_tests() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("one_stack.osl");
    std::fs::write(
        &file,
        "pure fn double(n: int) -> int ensures result == n + n { n * 2 }
        test \"small\" { assert(double(7) == 14); }
        fn main() { print(double(21)); }",
    )
    .unwrap();
    let path = file.to_str().unwrap();
    for (args, expected) in [
        (["eval", "40 + 2"], "42\n"),
        (["run", path], "42\n"),
        (["test", path], "2 passed, 0 failed"),
    ] {
        let output = Command::new("prlimit")
            .args(["--as=524288000", env!("CARGO_BIN_EXE_osso")])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(text(&output.stdout).starts_with(expected), "{args:?}: {output:?}");
    }
}

#[test]
fn check_gives_errors_as_json() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("errors_as_json.osl");
    std::fs::write(&file, "fn main() {\n    let a: i32 = 5;\n}\n").unwrap();
    let result = osso(&["check", "--json", file.to_str().unwrap()]);
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert_eq!(
        (&error["code"], &error["line"], &error["column"]),
        (&"E0300".into(), &2.into(), &12.into())
    );
    assert_eq!(error["fix"]["replacement"], "int");
}

fn method_help(method: &str, call: &str) -> String {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("help_{method}.osl"));
    std::fs::write(&file, format!("fn main() {{ print({call}); }}")).unwrap();
    let result = osso(&["check", "--json", file.to_str().unwrap()]);
    assert_eq!(result.status.code(), Some(2));
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(error["code"], "E0404");
    error["help"].as_str().unwrap().to_owned()
}

#[test]
fn suggested_bisect_positions_distinguish_equal_items() {
    for (method, expected) in [
        ("bisect", 3),
        ("bisect_right", 3),
        ("upper_bound", 3),
        ("bisect_left", 1),
        ("lower_bound", 1),
    ] {
        let help = method_help(method, &format!("[1, 2, 2, 4].{method}(2)"));
        assert!(help.contains("`sorted()`") && help.contains("`sorted_by`"), "{help}");
        let position = help.split('`').nth(1).unwrap();
        let expression =
            format!("[[1, 2, 2, 4]].map(list => [0, 2, 3, 5].map(value => {position}))");
        let result = osso(&["eval", &expression]);
        assert!(result.status.success(), "{method}: {result:?}");
        assert_eq!(text(&result.stdout), format!("[[0, {expected}, 3, 4]]\n"), "{method}");
    }
}

#[test]
fn suggested_binary_search_checks_the_match_in_sort_order() {
    for method in ["binary_search", "binary_search_by"] {
        let help = method_help(method, &format!("[4, 2, 2, 1].{method}(2)"));
        let mut examples = help.split('`').skip(1).step_by(2);
        let locate = examples.next().unwrap();
        let check = examples.next().unwrap();
        let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("search_hint.osl");
        let source = format!(
            r#"fn main() {{
    let list = [4, 2, 2, 1];
    for target in [5, 2, 0] {{
        let compare = (x: int) => target.compare(x);
        {locate}
        print((i, {check}));
    }}
}}"#
        );
        std::fs::write(&file, source).unwrap();
        let result = osso(&["run", file.to_str().unwrap()]);
        assert!(result.status.success(), "{result:?}");
        assert_eq!(text(&result.stdout), "(0, false)\n(1, true)\n(4, false)\n");
    }
}

#[test]
fn suggested_digit_check_requires_nonempty_ascii_digits() {
    for method in ["isdigit", "is_digit", "is_numeric"] {
        let help = method_help(method, &format!(r#""".{method}()"#));
        assert!(help.contains("ASCII"), "{help}");
        let predicate = help.split('`').nth(1).unwrap();
        let expression = format!(r#"["", "0", "123", "3a", "١", "²"].map(text => {predicate})"#);
        let result = osso(&["eval", &expression]);
        assert!(result.status.success(), "{result:?}");
        assert_eq!(text(&result.stdout), "[false, true, true, false, false, false]\n");
    }
}

#[test]
fn check_rejects_out_of_range_exact_exponents() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("exact_exponents.osl");
    let args = ["check", "--json", file.to_str().unwrap()];
    for source in [
        "fn main() { print(match 1.0 { 1e10001 => true, _ => false }); }",
        "const TINY: num = 1e-10_001;\nfn main() { print(TINY); }",
        "fn main() { print(1e+99999999999999); }",
    ] {
        std::fs::write(&file, source).unwrap();
        let result = osso(&args);
        assert_eq!(result.status.code(), Some(2), "{source}: {result:?}");
        assert_eq!(text(&result.stderr), "", "{source}");
        let stdout = text(&result.stdout);
        let error: serde_json::Value = serde_json::from_str(&stdout)
            .unwrap_or_else(|error| panic!("{source}: {error}: {stdout}"));
        assert_eq!(error["code"], "E0002", "{source}: {stdout}");
    }

    std::fs::write(
        &file,
        "fn main() { print((1e10000, 1e-10000, 1e+10_000, 1e-10_000, 1e10001f)); }",
    )
    .unwrap();
    let result = osso(&args);
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn check_reports_trait_signature_errors_at_distinct_locations() {
    let source = concat!(
        "trait Named {} struct Box<T: Named> { item: T } trait Other {} ",
        "trait Needed<T: Named> {} trait Mark {} type Both = Other & Needed<int>; ",
        "trait Child: Both & Mark {} ",
        "fn make(x: Box<int>) -> (Box<int>, Box<str>) { panic(\"unused\") } ",
        r#"trait Q { fn f(self, n: int = "wrong") -> Box<int>; fn g(self, x: (Box<int>, Box<int>)); } "#,
        "fn main() {}",
    );
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("trait_signature_errors.osl");
    std::fs::write(&file, source).unwrap();
    let result = osso(&["check", "--json", file.to_str().unwrap()]);
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let stdout = text(&result.stdout);
    let errors: Vec<serde_json::Value> =
        stdout.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let mut locations: Vec<_> = errors
        .iter()
        .map(|error| {
            let start = error["start"].as_u64().unwrap() as usize;
            let end = error["end"].as_u64().unwrap() as usize;
            let code = error["code"].as_str().unwrap();
            (start, &source[start..end], code)
        })
        .collect();
    locations.sort_unstable();
    let default = r#""wrong""#;
    let tuple = "(Box<int>, Box<int>)";
    let result = "(Box<int>, Box<str>)";
    let result_start = source.find(result).unwrap();
    let mut messages: Vec<_> = errors
        .iter()
        .filter(|e| e["start"] == result_start)
        .map(|e| e["message"].as_str().unwrap())
        .collect();
    messages.sort_unstable();
    assert_eq!(messages, ["`int` does not implement `Named`", "`str` does not implement `Named`"]);
    assert_eq!(
        locations,
        [
            (source.find("Both & Mark").unwrap(), "Both", "E0402"),
            (source.find("Box<int>) ->").unwrap(), "Box<int>", "E0402"),
            (result_start, result, "E0402"),
            (result_start, result, "E0402"),
            (source.find(default).unwrap(), default, "E0401"),
            (source.find("Box<int>;").unwrap(), "Box<int>", "E0402"),
            (source.find(tuple).unwrap(), tuple, "E0402"),
        ],
        "{stdout}"
    );
}

#[test]
fn run_reports_a_trait_associated_function_without_a_body() {
    let main = "fn main() { print(Wrap::wrap(41)); }";
    let source = format!("trait Wrap {{ fn wrap(n: int) -> int; }}\n{main}");
    let (stdout, stderr, code) = run("trait_wrap_without_body", &source);
    assert_eq!((stdout.as_str(), code), ("", 2), "{stderr}");
    assert!(stderr.contains("error[E0432]: `Wrap::wrap` has no body and no receiver"), "{stderr}");
    assert!(stderr.contains("trait_wrap_without_body.osl:2:25\n"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");

    let source = format!("trait Wrap {{ fn wrap(n: int) -> int {{ n + 1 }} }}\n{main}");
    assert_eq!(output("trait_wrap_with_body", &source), "42\n");
}

#[test]
fn check_and_run_report_a_wrong_main() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wrong_main.osl");
    for (source, message) in [
        ("fn main(args: List<str>) {}", "`main` takes no parameters"),
        ("fn main() -> int { 3 }", "`main` gives no value"),
    ] {
        std::fs::write(&file, source).unwrap();
        for command in ["check", "run"] {
            let result = osso(&[command, file.to_str().unwrap()]);
            assert_eq!(result.status.code(), Some(2), "{command} {source}");
            assert!(text(&result.stderr).starts_with(&format!("error[E0314]: {message}")));
        }
    }
    std::fs::write(&file, "pub fn of_a_library() {}").unwrap();
    assert_eq!(osso(&["check", file.to_str().unwrap()]).status.code(), Some(0));
}

#[test]
fn imports_allow_spaces_and_line_comments_around_the_separator() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("spaced.osl");
    let source = "use std // module\n :: // name\n env; use std:: ascii::{is_digit, is_hex_digit} // digits\n;
        fn main() { print(env::args()); print(is_digit(48) && is_hex_digit(48)); }";
    std::fs::write(&file, source).unwrap();
    let result = osso(&["run", file.to_str().unwrap(), "--", "ok"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(text(&result.stdout), "[\"ok\"]\ntrue\n");
    let path = file.to_str().unwrap();
    assert!(osso(&["fmt", path]).status.success());
    let formatted = std::fs::read_to_string(&file).unwrap();
    assert!(
        formatted
            .starts_with("use // module\n    // name\n    std::env;\nuse // digits\n    std::ascii::{is_digit, is_hex_digit};"),
        "{formatted}"
    );
    assert!(osso(&["fmt", "--check", path]).status.success());
    assert_eq!(osso(&["run", path, "--", "ok"]).stdout, result.stdout);
}

#[test]
fn eval_prints_the_value() {
    let eval = |expression: &str| {
        let result = osso(&["eval", expression]);
        (text(&result.stdout), result.status.code().unwrap())
    };
    assert_eq!(eval("2.pow(100) / 3"), ("1267650600228229401496703205376/3\n".into(), 0));
    assert_eq!(
        eval(r#"["b": Some(1.5), "a": None]"#),
        ("[\"b\": Some(1.5), \"a\": None]\n".into(), 0)
    );
    assert_eq!(eval("1 +").1, 2);
    assert_eq!(eval("[1][3]").1, 101);
}

/// Runs a program that panics and returns its output and the report without the trace.
fn panic_message(name: &str, source: &str) -> (String, String) {
    let (out, report, code) = run(name, source);
    assert_eq!(code, 101, "{name}: {report}");
    let message = report.split("  at ").next().unwrap().trim_end();
    (out, message.strip_prefix("panic: ").unwrap().to_string())
}

#[test]
fn paired_division_matches_signed_scalars_in_both_modes() {
    let source = r#"fn main() {
        let wide = 2.pow(127);
        let large = 2.pow(300) + 17;
        for a in [0, 7, -7, -wide, wide - 1, large, -large] {
            for b in [1, -1, 3, -3, wide, -wide, large, -large] {
                if a.div_rem(b) != (a.div(b), a % b) { panic("wrong pair"); }
            }
        }
        print(7.div_rem(-3));
        print(1.div_rem(0));
    }"#;
    let name = "paired_division";
    let (stdout, message) = panic_message(name, source);
    assert_eq!(stdout, "(-3, -2)\n");
    assert_eq!(message, "division by zero");
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("paired_division.osl");
    let release = run_release(name, file.to_str().unwrap(), &[]);
    assert_eq!(release.status.code(), Some(101));
    assert_eq!(text(&release.stdout), stdout);
    assert!(text(&release.stderr).contains(&message));
}

#[test]
fn exact_powers_reject_out_of_range_exponents() {
    for (method, exponent, rejected) in [
        ("pow", -1_i64, -1_i64),
        ("pow", 4294967296, 4294967296),
        ("ldexp", -4294967296, 4294967296),
        ("ldexp", 4294967296, 4294967296),
    ] {
        let source = format!("fn main() {{ print((2 / 3).{method}({exponent})); }}");
        let name = format!("num_{method}_negative_{}", exponent < 0);
        let (_, message) = panic_message(&name, &source);
        assert_eq!(message, format!("{rejected} is not a valid exponent"));
    }
}

#[test]
fn truncation_rejects_nonfinite_floats() {
    for (name, value, shown) in [
        ("trunc_nan", "0f / 0f", "NaN"),
        ("trunc_inf", "1f / 0f", "inf"),
        ("trunc_negative_inf", "-1f / 0f", "-inf"),
    ] {
        let (_, error) = panic_message(name, &format!("fn main() {{ print(({value}).trunc()); }}"));
        assert_eq!(error, format!("{shown} has no nearest integer"));
    }
}

#[test]
fn calendar_overflow_is_not_the_second_before_1970() {
    let source = "use std::time; fn main() { print(time::utc(-1).to_unix());";
    for (name, call) in [
        ("local_overflow", "time::from_local(2147485547, 13, 1, 0, 0, 0)"),
        (
            "utc_overflow",
            "time::DateTime { year: 2147485547, month: 13, day: 1, hour: 0, minute: 0, second: 0, weekday: 0, offset: 0 }.to_unix()",
        ),
    ] {
        let (out, error) = panic_message(name, &format!("{source} print({call}); }}"));
        assert_eq!(out, "-1\n");
        assert_eq!(error, "the date is outside the system calendar");
    }
}

/// Makes a project with two modules and returns its directory.
fn project(name: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(root.join("src/db")).unwrap();
    let write = |file: &str, text: &str| std::fs::write(root.join(file), text).unwrap();
    write("osso.toml", &format!("name = \"{name}\"\n"));
    let main = format!(
        "use {name}::db::store;
struct Down: Show {{ n: int, pure fn show(self) -> str {{ \"down {{self.n}}\" }} }}
fn main() {{
    print(Down {{ n: 2 }});
    print(store::item([\"a\"], 0));
    print(store::item([\"a\"], 7));
}}
"
    );
    write("src/main.osl", &main);
    write(
        "src/db/store.osl",
        "pub fn item(items: List<str>, index: int) -> str {\n    items[index]\n}\n",
    );
    root
}

#[test]
fn a_file_of_a_project_uses_the_whole_project() {
    let root = project("by_file");
    let file = |name: &str| root.join(name).to_str().unwrap().to_string();
    let ran = osso(&["run", &file("src/main.osl")]);
    assert_eq!((text(&ran.stdout).as_str(), ran.status.code()), ("down 2\na\n", Some(101)));
    let checked = osso(&["check", &file("src/db/store.osl")]);
    assert_eq!((text(&checked.stderr).as_str(), checked.status.code()), ("", Some(0)));
    let module = osso(&["run", &file("src/db/store.osl")]);
    let expected = format!(
        "error: {} is a module of the project `by_file`; give the project: {}\n",
        file("src/db/store.osl"),
        root.display()
    );
    assert_eq!((text(&module.stderr), module.status.code()), (expected, Some(2)));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn run_and_fmt_keep_the_exact_bytes_of_project_paths() {
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("loader-path-bytes-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let raw_name = OsStr::from_bytes(b"proj-\xff");
    let unicode_name = "proj-�";
    let raw = root.join(raw_name);
    let unicode = root.join(unicode_name);
    symlink(raw_name, root.join("goodname")).unwrap();
    let osso = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_osso")).args(args).current_dir(&root).output().unwrap()
    };

    for (project, message) in [(&raw, "real"), (&unicode, "wrong")] {
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(project.join("osso.toml"), "name = \"app\"\n").unwrap();
        fs::write(project.join("message"), message).unwrap();
        fs::write(
            project.join("src/main.osl"),
            "fn main() { print(include_text(\"../message\")); print(include_bytes(\"../message\")[0]); }\n",
        )
        .unwrap();
    }
    let ran = osso(&["run", "goodname"]);
    assert!(ran.status.success(), "{}", text(&ran.stderr));
    assert_eq!(text(&ran.stdout), "real\n114\n");
    let built = osso(&["build", "goodname"]);
    assert!(built.status.success(), "{}", text(&built.stderr));
    let output = raw.canonicalize().unwrap().join(".osso/dev/app");
    assert_eq!(built.stdout.strip_suffix(b"\n"), Some(output.as_os_str().as_bytes()));

    let sources = [(raw.join("src/main.osl"), 111), (unicode.join("src/main.osl"), 222)];
    for (source, value) in &sources {
        fs::write(source, format!("fn main(){{print({value});}}\n")).unwrap();
    }
    let formatted = osso(&["fmt", "goodname", unicode_name]);
    assert!(formatted.status.success(), "{}", text(&formatted.stderr));
    for (source, value) in sources {
        assert_eq!(
            fs::read_to_string(&source).unwrap(),
            format!("fn main() {{\n    print({value});\n}}\n"),
            "{source:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repeat_builds_keep_method_and_default_tables_in_order() {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/programs/field_defaults.osl");
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ordered_tables");
    for options in [&[][..], &["--release"][..]] {
        let args = ["build", source, "-o", path.to_str().unwrap()];
        let build = || {
            let result = osso(&[&args, options].concat());
            assert!(result.status.success(), "{}", text(&result.stderr));
            std::fs::read(&path).unwrap()
        };
        let before = build();
        let after = build();
        std::fs::remove_file(&path).unwrap();
        assert!(before == after, "repeat build differs for {options:?}");
    }
}

#[test]
fn build_writes_a_program_that_runs_alone() {
    let root = project("built");
    let result = osso(&["build", root.to_str().unwrap()]);
    assert_eq!(text(&result.stderr), "");
    let program = root.join(".osso/dev/built");
    assert_eq!(text(&result.stdout), format!("{}\n", program.display()));
    let moved = root.with_file_name("moved");
    std::fs::rename(program, &moved).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let ran = Command::new(&moved).output().unwrap();
    let place = root.to_str().unwrap().as_bytes();
    let bytes = std::fs::read(&moved).unwrap();
    assert!(!bytes.windows(place.len()).any(|part| part == place), "the program has its folder");
    std::fs::remove_file(moved).unwrap();
    assert_eq!((text(&ran.stdout).as_str(), ran.status.code()), ("down 2\na\n", Some(101)));
    let expected = "\
panic: the index 7 is outside a list of length 1
  at built/src/db/store.osl:2:5 in item
       items = [\"a\"]
       index = 7
  at built/src/main.osl:6:11 in main
";
    assert_eq!(text(&ran.stderr), expected);
}

fn build_both_profiles_and_remove_source(name: &str, source: &str) -> [(&'static str, PathBuf); 2] {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&file, source).unwrap();
    let profiles = [("dev", &[][..]), ("release", &["--release"][..])];
    let programs = profiles.map(|(profile, options)| {
        let program = file.with_extension(profile);
        let args = ["build", name, "-o", program.to_str().unwrap()];
        let built = osso(&[&args, options].concat());
        assert!(built.status.success(), "{profile}: {}", text(&built.stderr));
        (profile, program)
    });
    std::fs::remove_file(file).unwrap();
    programs
}

#[test]
fn building_preserves_sibling_files_and_cleans_up_on_failure() {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("staging-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let source = root.join("main.osl");
    let sibling = root.join("app.new");
    let program = root.join("app");
    std::fs::write(&source, "fn main() { print(42); }").unwrap();
    std::fs::write(&sibling, "unrelated").unwrap();
    let build = || osso(&["build", source.to_str().unwrap(), "-o", program.to_str().unwrap()]);
    std::fs::create_dir(&program).unwrap();
    let failed = build();
    assert!(!failed.status.success());
    assert!(text(&failed.stderr).contains(program.to_str().unwrap()));
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 3);
    assert_eq!(std::fs::read(&sibling).unwrap(), b"unrelated");
    std::fs::remove_dir(&program).unwrap();
    let built = build();
    assert!(built.status.success(), "{}", text(&built.stderr));
    assert_eq!(Command::new(program).output().unwrap().stdout, b"42\n");
    assert_eq!(std::fs::read(sibling).unwrap(), b"unrelated");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn build_rejects_output_collisions_with_inputs() {
    use std::os::unix::fs::symlink;

    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("build-input-collisions-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir_all(root.join("project/src")).unwrap();
    let write = |file: &str, source: &str| std::fs::write(root.join(file), source).unwrap();
    write("app", "fn main() { print(42); }\n");
    symlink("app", root.join("app.osl")).unwrap();
    write(
        "main.osl",
        "fn main() { print(include_text(\"text\")); print(include_bytes(\"raw\")); }\n",
    );
    write("text", "kept");
    write("data", "bytes");
    symlink("data", root.join("raw")).unwrap();
    write("project/osso.toml", "name = \"collision\"\n");
    write(
        "project/src/main.osl",
        "use collision::values;\nfn main() { print(values::value()); }\n",
    );
    write("project/src/values.osl", "pub fn value() -> int { 42 }\n");
    write("project/src/main.test.osl", "test \"keeps its source\" { assert(true); }\n");
    symlink("project/src", root.join("src-alias")).unwrap();

    let reject = |args: &[&str], input: &str| {
        let path = root.join(input);
        let before = std::fs::read(&path).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_osso"))
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        let message = text(&result.stderr);
        assert_eq!(result.status.code(), Some(2), "{args:?}: {message}");
        assert!(message.contains("is an input"), "{args:?}: {message}");
        assert!(std::fs::read(&path).unwrap() == before, "{input} changed");
    };
    reject(&["build", "app.osl"], "app");
    reject(&["build", "main.osl", "-o", "main.osl"], "main.osl");
    reject(&["build", "main.osl", "-o", "text"], "text");
    reject(&["build", "main.osl", "-o", "data"], "data");
    reject(&["build", "project", "-o", "src-alias/values.osl"], "project/src/values.osl");
    reject(&["build", "project", "-o", "project/src/main.test.osl"], "project/src/main.test.osl");
    reject(&["build", "project", "-o", "project/osso.toml"], "project/osso.toml");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn run_and_build_skip_reading_test_files() {
    use std::os::unix::fs::symlink;

    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("unused-test-files-{}", std::process::id()));
    std::fs::create_dir_all(root.join("project/src")).unwrap();
    std::fs::write(root.join("project/osso.toml"), "name = \"project\"\n").unwrap();
    let osso = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_osso")).args(args).current_dir(&root).output().unwrap()
    };

    let invalid = b"\xff";
    for (target, source) in [("project", "project/src/main.osl"), ("single.osl", "single.osl")] {
        std::fs::write(root.join(source), "fn main() { print(42); }\n").unwrap();
        let test = Path::new(source).with_extension("test.osl");
        std::fs::write(root.join(&test), invalid).unwrap();
        let alias = format!("{target}.test-alias");
        symlink(&test, root.join(&alias)).unwrap();

        let ran = osso(&["run", target]);
        assert!(ran.status.success(), "{target}: {ran:?}");
        assert_eq!(ran.stdout, b"42\n", "{target}");
        let program = format!("{target}.bin");
        let built = osso(&["build", target, "-o", &program]);
        assert!(built.status.success(), "{target}: {built:?}");
        assert!(root.join(program).is_file(), "{target}");

        let rejected = osso(&["build", target, "-o", &alias]);
        let message = text(&rejected.stderr);
        assert_eq!(rejected.status.code(), Some(2), "{target}: {message}");
        assert!(message.contains("is an input"), "{target}: {message}");
        assert_eq!(std::fs::read(root.join(&test)).unwrap(), invalid, "{target}");
        assert_eq!(std::fs::read(root.join(&alias)).unwrap(), invalid, "{target}");

        for command in ["test", "check"] {
            let result = osso(&[command, target]);
            let message = text(&result.stderr);
            assert_eq!(result.status.code(), Some(2), "{command} {target}: {message}");
            assert!(message.contains(test.to_str().unwrap()), "{command} {target}: {message}");
            assert!(message.contains("UTF-8"), "{command} {target}: {message}");
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn test_rejects_pass_cache_collisions_with_inputs() {
    use std::os::unix::fs::symlink;

    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("test-pass-cache-collisions-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::create_dir(root.join("fixtures")).unwrap();
    std::fs::write(root.join("osso.toml"), "name = \"collision\"\n").unwrap();
    std::fs::write(root.join("src/main.test.osl"), r#"test "yes" { assert(true); }"#).unwrap();
    symlink("fixtures", root.join(".osso")).unwrap();

    let cases: [(&[&str], &str); 3] = [
        (&[], "passes"),
        (&["--release"], "passes-release"),
        (&["--release", "--contracts"], "passes-release-contracts"),
    ];
    let contents = b"kept\n";
    for (flags, name) in cases {
        let input = root.join("fixtures").join(name);
        std::fs::write(&input, contents).unwrap();
        let source = format!(r#"fn main() {{ print(include_text("../fixtures/{name}")); }}"#);
        std::fs::write(root.join("src/main.osl"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_osso"))
            .arg("test")
            .args(flags)
            .current_dir(&root)
            .output()
            .unwrap();
        let message = text(&result.stderr);
        assert_eq!(result.status.code(), Some(2), "{name}: {message}");
        assert!(message.contains("is an input"), "{name}: {message}");
        assert_eq!(std::fs::read(input).unwrap(), contents, "{name} changed");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn shared_text_and_byte_constants_survive_a_standalone_build() {
    let source = r#"const LABEL: str = "café\n";
const DATA: bytes = b"\x00\xff";
fn pair() -> (str, bytes) { (LABEL, DATA) }
fn main() {
    let mut data = DATA;
    data[0] = 42;
    assert(data != DATA);
    assert(pair() == ("café\n", b"\x00\xff"));
    print(LABEL);
}
"#;
    for (profile, program) in build_both_profiles_and_remove_source("shared_payload.osl", source) {
        let ran = Command::new(&program).output().unwrap();
        std::fs::remove_file(program).unwrap();
        assert!(ran.status.success(), "{profile}: {}", text(&ran.stderr));
        assert_eq!(text(&ran.stdout), "café\n\n");
    }
}

#[test]
fn build_omits_dead_function_literals() {
    const DEAD_LITERAL: &str = "dead-literal-4e92d6b178cf";
    let source = format!(
        r#"pure fn twice(n: int) -> int {{ n * 2 }}
const OFFSET: int = twice(10);
fn unused() {{ print("{DEAD_LITERAL}"); }}
fn main() {{
    let offset = OFFSET;
    print([1, 2].map(n => n + offset));
}}
"#
    );
    let name = format!("dead_code_{}.osl", std::process::id());
    let dead_literal = DEAD_LITERAL.as_bytes();
    for (profile, program) in build_both_profiles_and_remove_source(&name, &source) {
        let ran = Command::new(&program).output();
        let bytes = std::fs::read(&program);
        std::fs::remove_file(program).unwrap();
        let ran = ran.unwrap();
        assert_eq!(ran.status.code(), Some(0), "{profile}: {}", text(&ran.stderr));
        assert_eq!(text(&ran.stdout), "[21, 22]\n", "{profile}");
        assert!(
            !bytes.unwrap().windows(dead_literal.len()).any(|part| part == dead_literal),
            "the {profile} executable contains the dead function's literal"
        );
    }
}

fn build_dev_and_remove_source(name: &str, source: &str) -> PathBuf {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let program = file.with_extension("dev");
    std::fs::write(&file, source).unwrap();
    let built = osso(&["build", name, "-o", program.to_str().unwrap()]);
    assert!(built.status.success(), "{}", text(&built.stderr));
    std::fs::remove_file(file).unwrap();
    program
}

#[test]
fn dev_trace_preserves_positions_that_move_backwards() {
    let name = format!("trace_order_{}.osl", std::process::id());
    let source = r#"fn main() {
    let first = 7;
    let value = call(
        first + 2
    );
    print(value);
}
fn call(n: int) -> int { print("🙂"); panic("stop"); }
"#;
    let program = build_dev_and_remove_source(&name, source);
    let result = Command::new(&program).output().unwrap();
    std::fs::remove_file(program).unwrap();
    assert_eq!(result.status.code(), Some(101));
    let trace = text(&result.stderr);
    assert!(trace.contains(&format!("{name}:8:38 in call")), "{trace}");
    assert!(trace.contains(&format!("{name}:3:17 in main")), "{trace}");
}

#[test]
fn dev_trace_size_ignores_comment_width() {
    let name = format!("trace_size_{}.osl", std::process::id());
    let sizes = [1, 10_000].map(|width| {
        let source = format!("// {}\nfn main() {{ panic(\"stop\"); }}\n", "🙂".repeat(width));
        let program = build_dev_and_remove_source(&name, &source);
        let image = osso::image::attached(&program).unwrap().unwrap();
        std::fs::remove_file(program).unwrap();
        image.trace.len()
    });
    assert_eq!(sizes[0], sizes[1]);
}

#[test]
fn built_programs_report_character_columns_without_source_text() {
    const MARKER: &str = "source-map-comment-2a8746e91f3b";
    let source =
        format!("// ~{MARKER} é🙂\nfn main() {{\n    print(\"é🙂\"); panic(\"source map\");\n}}\n");
    let name = format!("source_map_{}.osl", std::process::id());
    let results =
        build_both_profiles_and_remove_source(&name, &source).map(|(profile, program)| {
            let output = Command::new(&program).output().unwrap();
            let bytes = std::fs::read(&program).unwrap();
            let embeds_source = bytes
                .split(|&byte| byte == b'~')
                .skip(1)
                .any(|part| part.starts_with(MARKER.as_bytes()));
            std::fs::remove_file(program).unwrap();
            (profile, output, embeds_source)
        });
    let frame = format!("  at {name}:3:18 in main");
    for (profile, output, embeds_source) in results {
        let report = text(&output.stderr);
        assert_eq!(output.status.code(), Some(101), "{profile}: {report}");
        assert_eq!(text(&output.stdout), "é🙂\n", "{profile}");
        assert_eq!(
            report.lines().take(2).collect::<Vec<_>>(),
            ["panic: source map", frame.as_str()],
            "{profile}: {report}"
        );
        assert!(!embeds_source, "{profile} embeds the source comment");
    }
}

#[test]
fn a_program_gets_its_arguments_and_its_input() {
    let source = "use std::env; use std::fs::IoError; use std::io; use std::process;
        fn main() -> () ! IoError {
            print(env::args());
            io::write(\"name? \");
            print(io::read_line()?);
            print(io::read_all()?);
            print(io::read_line()?);
            process::exit(7);
        }";
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let (file, program) = (directory.join("arguments.osl"), directory.join("arguments"));
    std::fs::write(&file, source).unwrap();
    let (file, program) = (file.to_str().unwrap(), program.to_str().unwrap());
    assert_eq!(osso(&["build", file, "-o", program]).status.code(), Some(0));
    let with_input = |command: &mut Command| {
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"Ada\r\nb\nc").unwrap();
        let output = child.wait_with_output().unwrap();
        (text(&output.stdout), output.status.code())
    };
    let expected_result =
        |arguments: &str| (format!("{arguments}\nname? Some(\"Ada\")\nb\nc\nNone\n"), Some(7));
    let expected = expected_result(r#"["-x", "a b"]"#);
    let compiler = || Command::new(env!("CARGO_BIN_EXE_osso"));
    assert_eq!(with_input(compiler().args(["run", file, "--", "-x", "a b"])), expected);
    assert_eq!(with_input(Command::new(program).args(["-x", "a b"])), expected);
    assert_eq!(
        with_input(compiler().args(["run", file, "--", "--help"])),
        expected_result(r#"["--help"]"#)
    );
    std::fs::remove_file(program).unwrap();
}

#[test]
fn only_a_program_using_byte_arguments_accepts_non_utf8_input() {
    use std::os::unix::ffi::OsStrExt;
    let raw = std::ffi::OsStr::from_bytes(b"a\xff");
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let name = "byte_args.osl";
    let file = directory.join(name);
    let program = directory.join("byte_args");
    let compiler = || Command::new(env!("CARGO_BIN_EXE_osso"));
    let rejected = |output: Output| {
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(text(&output.stderr).contains("is not UTF-8"));
    };
    let build = || {
        let result = compiler().arg("build").arg(&file).arg("-o").arg(&program).output().unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    rejected(compiler().arg("run").arg(raw).output().unwrap());
    std::fs::write(&file, "fn main() { print(42); }").unwrap();
    rejected(compiler().arg("run").arg(&file).arg("--").arg(raw).output().unwrap());
    build();
    rejected(Command::new(&program).arg(raw).output().unwrap());
    std::fs::write(
        &file,
        "use std::env; fn main() {
            let args = env::args_bytes();
            if args.len() == 1 { print(env::args()); }
            print(args.map(arg => arg.to_hex()));
        }",
    )
    .unwrap();
    let check = |command: &mut Command| {
        let result = command.args(["", "--", "é"]).arg(raw).output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(text(&result.stdout), "[\"\", \"2d2d\", \"c3a9\", \"61ff\"]\n");
    };
    check(compiler().arg("run").arg(&file).arg("--"));
    build();
    check(&mut Command::new(&program));
    let panic = Command::new(&program).arg(raw).output().unwrap();
    assert_eq!(panic.status.code(), Some(101));
    assert!(text(&panic.stderr).contains("use `env::args_bytes()`"));

    std::fs::remove_file(program).unwrap();
    let source = "use std::env;
        fn unused_byte_arguments() -> List<bytes> { env::args_bytes() }
        fn main() { print(42); }";
    for (profile, program) in build_both_profiles_and_remove_source(name, source) {
        let result = Command::new(&program).arg(raw).output();
        std::fs::remove_file(program).unwrap();
        let result = result.unwrap();
        assert!(result.status.success(), "{profile}: {result:?}");
        assert_eq!(text(&result.stdout), "42\n", "{profile}");
    }
}

#[test]
fn reader_opens_the_exact_bytes_of_a_file_name() {
    use std::os::unix::ffi::OsStrExt;
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let raw = directory.join(std::ffi::OsStr::from_bytes(b"reader-\xff"));
    let text_name = directory.join("reader-�");
    std::fs::write(&raw, b"raw").unwrap();
    std::fs::write(&text_name, b"text").unwrap();
    let source = r#"use std::fs::{IoError, Reader};
        fn main() -> () ! IoError {
            print(Reader::open_bytes(b"reader-\xff")?.read()?.to_str_lossy());
            print(Reader::open_bytes("reader-�".to_bytes())?.read()?.to_str_lossy());
            for path in [b"missing-\xfe", "missing-é".to_bytes(), b"reader-\xff\x00more"] {
                match Reader::open_bytes(path) {
                    Err(e) => print(e.path),
                    Ok(_) => print("unexpected file"),
                }
            }
        }"#;
    let (out, err, code) = run("raw_reader", source);
    std::fs::remove_file(raw).unwrap();
    std::fs::remove_file(text_name).unwrap();
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "raw\ntext\nmissing-\\xfe\nmissing-é\nreader-\\xff\\x00more\n");
}

#[test]
fn raw_directory_entries_round_trip_through_join_and_reader() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let directory =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(OsStr::from_bytes(b"raw-list-\xff"));
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join(OsStr::from_bytes(b"name-\xff")), "ff").unwrap();
    std::fs::write(directory.join("name-�"), "text").unwrap();
    std::fs::write(directory.join(OsStr::from_bytes(b"name-\x80")), "80").unwrap();
    std::fs::create_dir(directory.join("sub")).unwrap();
    std::os::unix::fs::symlink(OsStr::from_bytes(b"../missing-\xfe"), directory.join(".hidden"))
        .unwrap();
    let directory_order = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| {
            let mut hex = String::new();
            for b in entry.unwrap().file_name().as_bytes() {
                write!(hex, "{b:02x}").unwrap();
            }
            hex
        })
        .collect::<Vec<_>>();
    let source = r#"use std::fs;
        use std::fs::{FileKind, IoError, Reader};
        pure fn joined_paths() -> List<bytes> {
            [fs::join_bytes(b"base", b"/\xff"), fs::join_bytes(b"base/", b"\xff/")]
        }
        fn main() -> () ! IoError {
            let base = b"raw-list-\xff";
            print(fs::list_bytes(base, sort: false)?.map(name => name.to_hex()));
            let names = fs::list_bytes(base)?;
            print(names.map(name => name.to_hex()));
            for name in names {
                let path = fs::join_bytes(base, name);
                match fs::metadata_bytes(path)?.kind {
                    FileKind::File => print(Reader::open_bytes(path)?.read()?.to_str_lossy()),
                    FileKind::Dir => print("directory"),
                    FileKind::Link => print(fs::read_link_bytes(path)?.to_hex()),
                    FileKind::Other => panic("unexpected kind"),
                };
            }
            assert(fs::read_link_bytes(fs::join_bytes(base, b"name-\xff")).is_err());
            print(joined_paths().map(path => path.to_hex()));
            for path in [b"raw-list-\xff/missing", b"raw-list-\xff\x00more"] {
                match fs::list_bytes(path) {
                    Err(e) => print("{e.kind} {e.path}"),
                    Ok(_) => print("unexpected directory"),
                }
            }
        }"#;
    let (out, err, code) = run("raw_directory", source);
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!((err.as_str(), code), ("", 0));
    let (unsorted, out) = out.split_once('\n').unwrap();
    assert_eq!(unsorted, format!("{directory_order:?}"));
    assert_eq!(
        out,
        concat!(
            "[\"2e68696464656e\", \"6e616d652d80\", \"6e616d652defbfbd\", \"6e616d652dff\", \"737562\"]\n",
            "2e2e2f6d697373696e672dfe\n80\ntext\nff\ndirectory\n",
            "[\"2fff\", \"626173652fff2f\"]\n",
            "IoErrorKind::NotFound raw-list-\\xff/missing\n",
            "IoErrorKind::Other raw-list-\\xff\\x00more\n",
        )
    );
}

#[test]
fn directory_kinds_with_raw_names_and_no_child_lookup() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(OsStr::from_bytes(b"kinds-\xfe"));
    std::fs::create_dir(&directory).unwrap();
    symlink("missing", directory.join("link")).unwrap();
    std::fs::create_dir(directory.join("dir")).unwrap();
    std::fs::write(directory.join(OsStr::from_bytes(b"\xff")), "data").unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o400)).unwrap();
    let source = r#"use std::fs;
        fn main() -> () ! fs::IoError {
            for entry in fs::entries_bytes(b"kinds-\xfe")? {
                print("{entry.name.to_hex()} {entry.kind}");
            }
            assert(fs::entries_bytes(b"missing-\xff").is_err());
        }"#;
    let (out, err, code) = run("directory_kinds", source);
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!((err.as_str(), code), ("", 0));
    assert_eq!(out, "646972 FileKind::Dir\n6c696e6b FileKind::Link\nff FileKind::File\n");
}

#[test]
fn reader_metadata_follows_the_open_file_without_moving_the_cursor() {
    use std::os::unix::ffi::OsStrExt;
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let raw = directory.join(std::ffi::OsStr::from_bytes(b"dir-\xff"));
    let file = directory.join("metadata-file");
    let link = directory.join("metadata-link");
    std::fs::create_dir(&raw).unwrap();
    std::fs::write(&file, b"abc").unwrap();
    std::os::unix::fs::symlink("metadata-file", &link).unwrap();
    let source = r#"use std::fs;
        use std::fs::{IoError, Reader};
        fn main() -> () ! IoError {
            print(Reader::open_bytes(b"dir-\xff")?.metadata()?.kind);
            let reader = Reader::open("metadata-link")?;
            print(reader.read_exact(1)?.to_str_lossy());
            fs::remove_file("metadata-link")?;
            let info = reader.metadata()?;
            print(info.kind);
            print(info.size);
            print(reader.read_exact(2)?.to_str_lossy());
        }"#;
    let (out, err, code) = run("reader_metadata", source);
    std::fs::remove_dir(raw).unwrap();
    std::fs::remove_file(file).unwrap();
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "FileKind::Dir\na\nFileKind::File\n3\nbc\n");
}

#[test]
fn target_metadata_follows_symlinks_for_text_and_byte_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("target-metadata");
    std::fs::create_dir(&directory).unwrap();
    let target = OsStr::from_bytes(b"file-\xff");
    std::fs::write(directory.join(target), b"abc").unwrap();
    symlink(target, directory.join("link-é")).unwrap();
    symlink(target, directory.join(OsStr::from_bytes(b"link-\xfe"))).unwrap();
    symlink("missing-target", directory.join("dangling-é")).unwrap();
    symlink("missing-target", directory.join(OsStr::from_bytes(b"dangling-\xfe"))).unwrap();

    let source = r#"use std::fs;
        use std::fs::{IoError, Metadata};
        fn main() -> () ! IoError {
            let text = "target-metadata/link-é";
            let raw = b"target-metadata/link-\xfe";
            let targets: List<Metadata> = [fs::target_metadata(text)?, fs::target_metadata_bytes(raw)?];
            for info in targets {
                print("{info.kind} {info.size}");
            }
            print(fs::metadata(text)?.kind);
            print(fs::metadata_bytes(raw)?.kind);
            for result in [
                fs::target_metadata("target-metadata/dangling-é"),
                fs::target_metadata_bytes(b"target-metadata/dangling-\xfe"),
            ] {
                match result {
                    Err(e) => print("{e.kind} {e.path}"),
                    Ok(_) => print("unexpected target"),
                }
            }
        }"#;
    let (out, err, code) = run("target_metadata", source);
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!((err.as_str(), code), ("", 0));
    assert_eq!(
        out,
        concat!(
            "FileKind::File 3\nFileKind::File 3\n",
            "FileKind::Link\nFileKind::Link\n",
            "IoErrorKind::NotFound target-metadata/dangling-é\n",
            "IoErrorKind::NotFound target-metadata/dangling-\\xfe\n",
        )
    );
}

#[test]
fn metadata_allocated_bytes_matches_linux_stat() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, symlink};

    const STAT_BLOCK_BYTES: u64 = 512;
    const SPARSE_LEN: u64 = 8 * 1024 * 1024;
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("allocated-bytes");
    std::fs::create_dir(&directory).unwrap();
    let raw = directory.join(std::ffi::OsStr::from_bytes(b"sparse-\xff"));
    let small = directory.join("small");
    let subdir = directory.join("dir");
    let link = directory.join("link");
    {
        let mut sparse = std::fs::File::create(&raw).unwrap();
        sparse.write_all(b"data").unwrap();
        sparse.set_len(SPARSE_LEN).unwrap();
        sparse.sync_all().unwrap();
        let mut file = std::fs::File::create(&small).unwrap();
        file.write_all(b"abc").unwrap();
        file.sync_all().unwrap();
    }
    std::fs::create_dir(&subdir).unwrap();
    symlink("small", &link).unwrap();

    let source = r#"use std::fs;
        use std::fs::{IoError, Reader};
        fn main() -> () ! IoError {
            let raw = b"allocated-bytes/sparse-\xff";
            let allocated: int = fs::metadata_bytes(raw)?.allocated_bytes;
            print([allocated, Reader::open_bytes(raw)?.metadata()?.allocated_bytes]);
            for name in ["small", "dir", "link"] {
                let path = fs::join("allocated-bytes", name);
                print([
                    fs::metadata_bytes(path.to_bytes())?.allocated_bytes,
                    fs::metadata(path)?.allocated_bytes,
                    Reader::open(path)?.metadata()?.allocated_bytes,
                ]);
            }
        }"#;
    let (out, err, code) = run("metadata_allocated_bytes", source);

    let allocated_bytes = |info: std::fs::Metadata| info.blocks() * STAT_BLOCK_BYTES;
    let raw_bytes = allocated_bytes(std::fs::symlink_metadata(raw).unwrap());
    let mut expected = format!("{:?}\n", [raw_bytes; 2]);
    for path in [small, subdir, link] {
        let path_bytes = allocated_bytes(std::fs::symlink_metadata(&path).unwrap());
        let reader_bytes = allocated_bytes(std::fs::metadata(path).unwrap());
        writeln!(expected, "{:?}", [path_bytes, path_bytes, reader_bytes]).unwrap();
    }
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!((err.as_str(), code), ("", 0));
    assert_eq!(out, expected);
}

#[test]
fn a_program_reads_input_that_is_not_text() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("input_bytes.osl");
    let source = "use std::fs::IoError; use std::io;
        fn main() -> () ! IoError { io::write_bytes(io::read_all_bytes()?); }";
    std::fs::write(&file, source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_osso"));
    command.arg("run").arg(&file).stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"a\0\xff\r\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!((&*output.stdout, output.status.code()), (&b"a\0\xff\r\n"[..], Some(0)));
}

#[test]
fn a_program_reads_the_input_that_is_there() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("input_read.osl");
    let source = "use std::fs::IoError; use std::io;
        fn main() -> () ! IoError {
            loop {
                let data = io::read(3)?;
                print(data);
                if data.is_empty() { return; }
            }
        }";
    std::fs::write(&file, source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_osso"));
    command.arg("run").arg(&file).stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || output.next().unwrap().unwrap();
    input.write_all(b"ab").unwrap();
    assert_eq!(next(), "b\"ab\"");
    input.write_all(b"cdef").unwrap();
    assert_eq!([next(), next()], ["b\"cde\"", "b\"f\""]);
    drop(input);
    assert_eq!(next(), "b\"\"");
    assert!(child.wait().unwrap().success());
}

#[test]
fn stdin_read_up_to_fills_the_count_or_stops_at_eof() {
    let count = 131_072;
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stdin_read_up_to.osl");
    let source = format!(
        r#"use std::fs::IoError; use std::io; use std::io::Input;
        fn main() -> () ! IoError {{
            print(Input::Stdin.read_up_to(0)?.len());
            print(io::read_up_to(-1)?.len());
            print(Input::Stdin.read_up_to({count})? == b"x".repeat({count}));
            print(io::read_up_to(1)?.to_hex());
            print(io::read_up_to(18446744073709551616)?.to_hex());
            print(Input::Stdin.read_up_to(1)?.to_hex());
        }}"#
    );
    std::fs::write(&file, source).unwrap();
    let mut child = command_with_timeout(env!("CARGO_BIN_EXE_osso"))
        .arg("run")
        .arg(file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut data = vec![b'x'; count];
    data.extend_from_slice(b"z\0\xff");
    input.write_all(&data).unwrap();
    for expected in ["0", "0", "true", "7a"] {
        assert_eq!(output.next().expect("output with stdin still open").unwrap(), expected);
    }
    drop(input);
    assert_eq!(output.collect::<Result<Vec<_>, _>>().unwrap(), ["00ff", ""]);
    assert!(child.wait().unwrap().success());
}

#[test]
fn a_program_reads_binary_records_without_consuming_the_next_one() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("input_records.osl");
    let source = r#"use std::fs::IoError; use std::io;
        fn next() -> Option<str> ! IoError {
            let line = io::read_line()?;
            line
        }
        fn main() -> () ! IoError {
            print(io::read_until(0, 2)?.to_hex());
            print(io::read_until(0)?.to_hex());
            for i in 0..3 {
                match next() {
                    Ok(line) => print(line),
                    Err(e) => print(e.path),
                }
            }
            print(io::read_until(255)?.to_hex());
            print(io::read_until(0)?.len());
        }"#;
    std::fs::write(&file, source).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_osso"))
        .arg("run")
        .arg(file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"\xffa\r\0bad\xff\n\nhello\r\ntail").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        b"ff61\n0d00\nstandard input\nSome(\"\")\nSome(\"hello\")\n7461696c\n0\n"
    );
}

#[test]
fn a_program_reads_messages_with_a_length() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("input_exact.osl");
    let source = "use std::fs::IoError; use std::io;
        fn main() -> () ! IoError {
            while let Some(line) = io::read_line()? {
                print(io::read_exact(int::parse(line).unwrap_or(0))?.to_str());
            }
        }";
    std::fs::write(&file, source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_osso"));
    command.arg("run").arg(&file).stdin(Stdio::piped());
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"3\na\nb0\n9\nabc").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.stdout, b"Some(\"a\\nb\")\nSome(\"\")\n");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("the data ends after 3 of 9 bytes"), "{error}");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn input_shares_stdin_and_file_positions_across_copies() {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("input_positions_{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("-"), b"fi\0z").unwrap();
    let mut records = vec![0xff; 1 << 20];
    records.extend_from_slice(b"\r\n\nlast");
    std::fs::write(directory.join("records"), records).unwrap();
    let source = r#"use std::fs::IoError; use std::io::Input;
        fn main() -> () ! IoError {
            let stdin = Input::open("-")?;
            let stdin_copy = stdin;
            let stdin_bytes = Input::open_bytes(b"-")?;
            let file = Input::open_bytes(b"./-")?;
            let file_copy = file;
            print(stdin_copy.read_record(255)?.to_hex());
            print(file.read_exact(1)?.to_hex());
            print(stdin.read_exact(1)?.to_hex());
            print(file_copy.read_until(0)?.to_hex());
            print(stdin_bytes.read(1)?.to_hex());
            print(file.read_exact(1)?.to_hex());
            print(stdin.read()?.len());
            print(file_copy.read()?.len());
            print(Input::open("./-")?.read_exact(2)?.to_hex());
            let records = Input::open("records")?;
            let line = records.read_record(10)?;
            print(line.len());
            print(line.slice(1048575..).to_hex());
            print(records.read_until(10)?.to_hex());
            print(records.read_record(0)?.to_hex());
            print(records.read_record(0)?.len());
        }"#;
    let program = directory.join("input_positions.osl");
    std::fs::write(&program, source).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_osso"))
        .arg("run")
        .arg(program)
        .current_dir(&directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"s\xffab").unwrap();
    let output = child.wait_with_output().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        output.stdout,
        b"73ff\n66\n61\n6900\n62\n7a\n0\n0\n6669\n1048578\nff0d0a\n0a\n6c617374\n0\n"
    );
}

fn closed_pipe() -> Stdio {
    Stdio::from(std::io::pipe().unwrap().1)
}

#[test]
fn output_that_cannot_be_written() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("output.osl");
    std::fs::write(&file, "fn main() { print_error(\"a\"); print(\"b\"); }").unwrap();
    let run = |out: Stdio, errors: Stdio| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_osso"));
        command.arg("run").arg(&file).stdout(out).stderr(errors).output().unwrap()
    };
    let without_errors = run(Stdio::piped(), closed_pipe());
    assert_eq!(
        (text(&without_errors.stdout), without_errors.status.code()),
        ("b\n".into(), Some(0))
    );
    assert_eq!(run(closed_pipe(), Stdio::piped()).status.code(), Some(0));
    let full = std::fs::File::create("/dev/full").unwrap();
    let full = run(full.into(), Stdio::piped());
    let error =
        "a\nerror: cannot write to standard output: No space left on device (os error 28)\n";
    assert_eq!((text(&full.stderr), full.status.code()), (error.into(), Some(1)));
}

#[test]
fn cli_stdout_failures_do_not_panic_or_mask_exit_status() {
    let run = |args: &[&str], stdout: Stdio| {
        Command::new(env!("CARGO_BIN_EXE_osso")).args(args).stdout(stdout).output().unwrap()
    };
    let full = std::fs::File::create("/dev/full").unwrap();
    let version = run(&["--version"], full.into());
    let stderr = text(&version.stderr);
    assert_eq!(version.status.code(), Some(2), "{stderr}");
    assert!(stderr.starts_with("error: cannot write to standard output:"), "{stderr}");

    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("failed_stdout.osl");
    let path = file.to_str().unwrap();
    for (args, source, code) in [
        (["check", "--json", path].as_slice(), "fn main() {", 2),
        (["test", path, "--only", "fails"].as_slice(), r#"test "fails" { assert(false); }"#, 1),
    ] {
        std::fs::write(&file, source).unwrap();
        let output = run(args, closed_pipe());
        assert_eq!(output.status.code(), Some(code), "{args:?}: {}", text(&output.stderr));
    }
    std::fs::remove_file(&file).unwrap();
}

#[test]
fn failed_stderr_preserves_exit_status() {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("failed_stderr.osl");
    let run = |args: &[&str]| {
        let stderr = std::fs::File::create("/dev/full").unwrap();
        Command::new(env!("CARGO_BIN_EXE_osso")).args(args).stderr(stderr).output().unwrap()
    };
    for (case, command, source, stdout, code) in [
        (
            "main returns Err",
            "run",
            "struct E { why: str }\nfn main() -> () ! E { return Err(E { why: \"no\" }); }",
            "",
            1,
        ),
        (
            "main joins a panicked task",
            "run",
            r#"use std::task;
                fn fail() -> int { panic("failure"); }
                fn main() {
                    let t = task::spawn(() => fail());
                    assert(t.join().is_err());
                    print("joined");
                }"#,
            "joined\n",
            0,
        ),
        ("check rejects invalid source", "check", "fn main() {", "", 2),
    ] {
        std::fs::write(&file, source).unwrap();
        let output = run(&[command, file.to_str().unwrap()]);
        assert_eq!(
            (text(&output.stdout).as_str(), output.status.code()),
            (stdout, Some(code)),
            "{case}"
        );
    }
    assert_eq!(run(&["not-a-command"]).status.code(), Some(2));
}

#[test]
fn eval_can_use_the_modules_of_the_project() {
    let root = project("evaluated");
    let eval = |expression: &str| {
        let osso = Command::new(env!("CARGO_BIN_EXE_osso"))
            .args(["eval", expression])
            .current_dir(root.join("src"))
            .output()
            .unwrap();
        (text(&osso.stdout), text(&osso.stderr))
    };
    assert_eq!(eval(r#"store::item(["x", "y"], 1)"#), ("y\n".into(), String::new()));
    assert_eq!(
        eval("store // comment\n :: // item\n item([\"ok\"], env ::args().len())"),
        ("ok\n".into(), String::new())
    );
    let (_, message) = eval("store::missing()");
    assert!(message.contains("there is no `missing`"), "{message}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_panic_ends_the_program_with_a_report() {
    let failing = |name: &str, body: &str| panic_message(name, &format!("fn main() {{ {body} }}"));
    assert_eq!(
        failing("p1", "let xs = [1]; print(xs[1]);").1,
        "the index 1 is outside a list of length 1"
    );
    assert_eq!(failing("p2", "print(1); print(1 / 0);"), ("1\n".into(), "division by zero".into()));
    assert_eq!(
        failing("p3", r#"let a = "x"; assert(a + "y" == "xz");"#).1,
        "the assertion is false: assert(a + \"y\" == \"xz\")\n  left:  \"xy\"\n  right: \"xz\""
    );
    assert_eq!(
        failing("p7", "print(\"ab\".repeat(2.pow(60)));").1,
        "there is no memory for a text of 2 bytes 1152921504606846976 times"
    );
    assert_eq!(
        failing("p10", "print([1, 2].repeat(2.pow(60)));").1,
        "there is no memory for a list of 2 items 1152921504606846976 times"
    );
    for byte in ["256", "-1", "2.pow(70)"] {
        let message = failing("p11", &format!("let mut data = b\"\"; data.push({byte});")).1;
        assert!(message.ends_with("is not a byte; a byte is from 0 to 255"), "{message}");
    }
    assert_eq!(
        failing("empty_separator", r#"print(b"abc".split(b""));"#).1,
        "`split` needs a separator that is not empty"
    );
    for input in ["abc", ""] {
        let body = format!(r#"print(b"{input}".split_inclusive(b""));"#);
        assert_eq!(
            failing("empty_inclusive_separator", &body).1,
            "`split_inclusive` needs a separator that is not empty"
        );
    }
    for method in ["split_n", "rsplit_n"] {
        assert_eq!(
            failing(method, &format!(r#"print("abc".{method}("", 0));"#)).1,
            "`split` needs a separator that is not empty; use `chars()`"
        );
    }
    let outside = failing("p13", r#"let mut data = b"ab"; data[2] = 1;"#).1;
    assert_eq!(outside, "the index 2 is outside bytes of length 2");
    for at in ["-1", "2", "2.pow(70)"] {
        let source = format!("let mut data = b\"abc\"; data.overwrite({at}, b\"xy\");");
        let message = failing("overwrite", &source).1;
        assert!(message.starts_with("2 bytes from position "), "{message}");
        assert!(message.ends_with(" do not fit into a length of 3"), "{message}");
    }
    let below = failing("p14", r#"let mut data = b"a"; data[0] -= 98;"#).1;
    assert!(below.starts_with("-1 is not a byte; a byte is from 0 to 255"), "{below}");
    let (_, unfit) = panic_message(
        "p15",
        "use std::reflect;
use std::reflect::Data;
struct Point { x: int, y: int }
fn main() { let _ = reflect::build::<Point>(Data::Struct([Data::Int(1), Data::Bool(true)])); }
",
    );
    assert_eq!(unfit, "`reflect::build` cannot make `int` from Data::Bool(true)");
    let invalid_fill = failing("invalid_fill", r#"print("long".pad_end(1, "ab"));"#).1;
    assert_eq!(invalid_fill, r#"the text that fills must be one character, not "ab""#);
    let bad_radix = failing("bad_radix", "print(42.to_radix(37));").1;
    assert_eq!(bad_radix, "37 is not a base from 2 to 36");
    let bad_precision = failing("bad_precision", "print(1f.significant(0));").1;
    assert_eq!(bad_precision, "0 is not a positive number of significant digits");
    let no_integer = failing("p12", "print((1.0f / 0.0f).round());").1;
    assert_eq!(no_integer, "inf has no nearest integer");
    let inside = failing("p8", r#"print("é".find("é", 1));"#).1;
    assert_eq!(inside, "the position 1 is inside a character");
    let outside = failing("p9", r#"print("é".find("é", 3));"#).1;
    assert_eq!(outside, "the position 3 is outside a length of 2");
    let slice = failing("p13", "print([1, 2].slice(0..=2));").1;
    assert_eq!(slice, "the range 0..3 is outside a length of 2");
    let open = failing("p16", "print([1, 2].slice(3..));").1;
    assert_eq!(open, "the range 3.. is outside a length of 2");
    let split = failing("p14", r#"print("é".slice(0..1));"#).1;
    assert_eq!(split, "0..1 splits a character");
    let deep = "fn down(n: int) -> int { 1 + down(n + 1) } fn main() { print(down(0)); }";
    assert_eq!(panic_message("p4", deep).1, "the stack is full; the recursion is too deep");
    let contract = "pure fn f(n: int) -> int ensures result > n { n } fn main() { print(f(1)); }";
    assert_eq!(panic_message("p5", contract).1, "the contract does not hold: ensures result > n");
}

#[test]
fn ordered_integer_comparisons_are_exact_beyond_the_tag_range() {
    let limits = [
        ("BELOW_TAG", "-4_611_686_018_427_387_905"),
        ("ABOVE_TAG", "4_611_686_018_427_387_904"),
        ("NEG_TWO_TO_63", "-9_223_372_036_854_775_808"),
        ("TWO_TO_63", "9_223_372_036_854_775_808"),
        ("NEG_TWO_TO_128", "-340_282_366_920_938_463_463_374_607_431_768_211_456"),
        ("TWO_TO_128", "340_282_366_920_938_463_463_374_607_431_768_211_456"),
    ];
    let mut source =
        String::from("fn count_call(mut calls: int, value: int) -> int { calls += 1; value }\n");
    for (name, literal) in limits {
        writeln!(source, "const {name}: int = {literal};").unwrap();
    }
    source.push_str("fn main() {\n");
    let dynamic = "count_call(mut calls, value)";
    for (name, literal) in limits {
        writeln!(
            source,
            "for (value, less, greater) in [({name} - 1, true, false), ({name}, false, false), ({name} + 1, false, true)] {{\nlet mut calls = 0;"
        )
        .unwrap();
        let mut calls = 0;
        let comparisons = [literal, name].into_iter().flat_map(|fixed| {
            [
                (dynamic, fixed, ["less", "!greater", "greater", "!less"]),
                (fixed, dynamic, ["greater", "!less", "less", "!greater"]),
            ]
        });
        for (left, right, expected) in comparisons {
            for (op, expected) in ["<", "<=", ">", ">="].into_iter().zip(expected) {
                calls += 1;
                writeln!(source, "assert(({left} {op} {right}) == {expected});").unwrap();
                writeln!(source, "assert(calls == {calls});").unwrap();
            }
        }
        source.push_str("}\n");
    }
    source.push_str("}\n");

    let name = "ordered_integer_comparisons.osl";
    for (profile, program) in build_both_profiles_and_remove_source(name, &source) {
        let ran = Command::new(&program).output().unwrap();
        std::fs::remove_file(program).unwrap();
        assert_eq!((ran.status.code(), text(&ran.stderr).as_str()), (Some(0), ""), "{profile}");
    }
}

#[test]
fn list_overwrite_preserves_length_and_aliased_values() {
    let name = "list_overwrite_values";
    let source = r#"fn main() {
    let mut rows = (0..4).to_list().map(n => ["row {n}"]);
    let original = rows;
    rows.overwrite(part: rows.slice(..2), at: 1);
    print(rows);
    print(rows.len());
    rows.overwrite(0, rows);
    print(rows);
    rows.overwrite(rows.len(), []);
    print(rows);
    rows[1].push("changed");
    print(rows);
    print(original);
}"#;
    let expected = concat!(
        "[[\"row 0\"], [\"row 0\"], [\"row 1\"], [\"row 3\"]]\n",
        "4\n",
        "[[\"row 0\"], [\"row 0\"], [\"row 1\"], [\"row 3\"]]\n",
        "[[\"row 0\"], [\"row 0\"], [\"row 1\"], [\"row 3\"]]\n",
        "[[\"row 0\"], [\"row 0\", \"changed\"], [\"row 1\"], [\"row 3\"]]\n",
        "[[\"row 0\"], [\"row 1\"], [\"row 2\"], [\"row 3\"]]\n",
    );
    assert_eq!(output(name, source), expected);
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.osl"));
    let release = run_release(name, file.to_str().unwrap(), &[]);
    assert_eq!(release.status.code(), Some(0), "{}", text(&release.stderr));
    assert!(release.stderr.is_empty());
    assert_eq!(text(&release.stdout), expected);
}

#[test]
fn list_overwrite_rejects_out_of_bounds_parts() {
    let name = "list_overwrite_bounds";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.osl"));
    for (at, part, message) in [
        ("-1", "[4, 5]", "2 items from position -1 do not fit into a length of 3"),
        ("2", "[4, 5]", "2 items from position 2 do not fit into a length of 3"),
        ("4", "[]", "0 items from position 4 do not fit into a length of 3"),
        (
            "2.pow(70)",
            "[4, 5]",
            "2 items from position 1180591620717411303424 do not fit into a length of 3",
        ),
    ] {
        let source =
            format!("fn main() {{ let mut items = [1, 2, 3]; items.overwrite({at}, {part}); }}");
        let (out, panic) = panic_message(name, &source);
        assert!(out.is_empty(), "dev: overwrite({at}, {part}): {out}");
        assert_eq!(panic, message, "dev: overwrite({at}, {part})");

        let release = run_release(name, file.to_str().unwrap(), &[]);
        let report = text(&release.stderr);
        assert_eq!(release.status.code(), Some(101), "release: overwrite({at}, {part}): {report}");
        assert!(release.stdout.is_empty(), "release: overwrite({at}, {part})");
        let expected = format!("panic: {message}");
        assert_eq!(
            report.lines().next(),
            Some(expected.as_str()),
            "release: overwrite({at}, {part})"
        );
    }
}

#[test]
fn fill_overwrites_bytes_and_lists_without_resizing_or_changing_aliases() {
    let name = "fill_values";
    let source = r#"fn main() {
    let mut data = b"abcd";
    let original_data = data;
    data.fill(value: 255, count: 2, at: 1);
    data.fill(data.len(), 0, 0);
    print(data.to_hex());
    print(original_data.to_hex());

    let mut rows = [[1], [2], [3], [4]];
    let original_rows = rows;
    rows.fill(value: rows[0], count: 2, at: 1);
    rows.fill(rows.len(), 0, [9]);
    print(rows);
    rows[1].push(8);
    print(rows);
    print(original_rows);
}"#;
    let expected = concat!(
        "61ffff64\n61626364\n",
        "[[1], [1], [1], [4]]\n",
        "[[1], [1, 8], [1], [4]]\n",
        "[[1], [2], [3], [4]]\n",
    );
    assert_eq!(output(name, source), expected);

    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.osl"));
    let release = run_release(name, file.to_str().unwrap(), &[]);
    assert_eq!((release.status.code(), text(&release.stderr).as_str()), (Some(0), ""));
    assert_eq!(text(&release.stdout), expected);
}

#[test]
fn fill_rejects_invalid_ranges_and_byte_values() {
    let name = "fill_errors";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.osl"));
    let check = |collection: &str, args: &str, message: &str| {
        let source = format!("fn main() {{ let mut data = {collection}; data.fill({args}); }}");
        let (out, panic) = panic_message(name, &source);
        assert_eq!((out.as_str(), panic.as_str()), ("", message), "dev: {source}");

        let release = run_release(name, file.to_str().unwrap(), &[]);
        let report = text(&release.stderr);
        assert_eq!(release.status.code(), Some(101), "release: {source}: {report}");
        assert!(release.stdout.is_empty(), "release: {source}");
        let expected = format!("panic: {message}");
        assert_eq!(report.lines().next(), Some(expected.as_str()), "release: {source}");
    };
    let bytes = r#"b"abc""#;
    for (collection, unit) in [(bytes, "bytes"), ("[1, 2, 3]", "items")] {
        for (at, count) in [(0, -1), (-1, 1), (2, 2), (4, 0), (1, 1_i128 << 70)] {
            check(
                collection,
                &format!("{at}, {count}, 42"),
                &format!("cannot fill {count} {unit} from position {at} in a length of 3"),
            );
        }
    }
    check(bytes, "0, 1, 256", "256 is not a byte; a byte is from 0 to 255");
    check(bytes, "3, 0, -1", "-1 is not a byte; a byte is from 0 to 255");
}

#[test]
fn csv_rejects_invalid_separators_before_reading_or_writing() {
    for call in [
        r#"csv::parse("", "")?"#,
        r#"csv::write([["x"]], "\"")"#,
        r#"csv::parse("a", "ab")?"#,
        r#"csv::write([["x"]], "\u{feff}")"#,
    ] {
        let source =
            format!("use std::csv; fn main() -> () ! csv::SyntaxError {{ print({call}); }}");
        let (out, message) = panic_message("csv_separator", &source);
        assert!(out.is_empty(), "{call}: {out}");
        assert_eq!(
            message,
            "a CSV separator must be one character other than a quote, CR, LF or BOM"
        );
    }
}

#[test]
fn starts_with_panics_on_invalid_byte_offsets() {
    for (call, expected) in [
        (r#"b"abc".starts_with(b"", -1)"#, "the position -1 is outside a length of 3"),
        (r#"b"abc".starts_with(b"", 4)"#, "the position 4 is outside a length of 3"),
        (r#""é".starts_with("é", 1)"#, "the position 1 is inside a character"),
        (r#""é".starts_with("", 1)"#, "the position 1 is inside a character"),
        (r#""é".starts_with("é", -1)"#, "the position -1 is outside a length of 2"),
        (r#""é".starts_with("", -1)"#, "the position -1 is outside a length of 2"),
        (r#""é".starts_with("é", 3)"#, "the position 3 is outside a length of 2"),
        (r#""é".starts_with("", 3)"#, "the position 3 is outside a length of 2"),
    ] {
        let source = format!("fn main() {{ print({call}); }}");
        let (out, message) = panic_message("starts_with_offset", &source);
        assert!(out.is_empty(), "{call}: {out}");
        assert_eq!(message, expected, "{call}");
    }
}

#[test]
fn split_length_keeps_the_empty_separator_panic_at_the_split() {
    let name = "split_length_panic";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("split_length_panic.osl");
    for prefix in ["", "b"] {
        let source = format!(
            "fn main() {{\n    print({prefix}\"abc\".split({prefix}\"\")\n        .len());\n}}\n"
        );
        let hint = if prefix.is_empty() { "; use `chars()`" } else { "" };
        let expected = format!(
            "panic: `split` needs a separator that is not empty{hint}\n  at {name}.osl:2:11 in main\n"
        );
        assert_eq!(run(name, &source), (String::new(), expected.clone(), 101));
        let release = run_release(name, file.to_str().unwrap(), &[]);
        assert_eq!(release.status.code(), Some(101));
        assert!(release.stdout.is_empty());
        assert_eq!(text(&release.stderr), expected);
    }
}

#[test]
fn a_char_list_index_outside_the_text_panics_in_both_modes() {
    let check = |name: &str, method: &str, collection: &str, length: &str| {
        let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.osl"));
        for index in [length, "-1", "18446744073709551616"] {
            let source = format!(
                "fn main() {{
    let text = \"é🎯\";
    let index = {index};
    print(text.{method}()[index]);
}}
"
            );
            let expected_release = format!(
                "panic: the index {index} is outside {collection} of length {length}\n  at {name}.osl:4:11 in main\n"
            );
            let expected_dev = format!("{expected_release}       index = {index}\n");

            let (out, report, code) = run(name, &source);
            let release = run_release(name, file.to_str().unwrap(), &[]);
            let reports = [
                ("dev", out, report, Some(code), expected_dev),
                (
                    "release",
                    text(&release.stdout),
                    text(&release.stderr),
                    release.status.code(),
                    expected_release,
                ),
            ];
            for (mode, out, report, code, expected) in reports {
                assert_eq!(
                    (out.as_str(), code),
                    ("", Some(101)),
                    "{name}, {mode}, index {index}: {report}"
                );
                assert_eq!(report, expected, "{name}, {mode}, index {index}");
            }
        }
    };
    check("char_list_index", "chars", "a list", "2");
    check("byte_list_index", "to_bytes", "bytes", "6");
}

#[test]
fn a_char_slice_join_preserves_bounds_panics_in_both_modes() {
    let name = "char_slice_join";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.osl"));
    let check = |expression: &str, message: &str| {
        let source = format!(
            "fn fail_text() -> str {{ panic(\"receiver\") }}
fn fail_bound(message: str) -> int {{ panic(message) }}
fn main() {{
    let text = \"é🎯\";
    print({expression});
}}
"
        );
        let (out, report, code) = run(name, &source);
        let release = run_release(name, file.to_str().unwrap(), &[]);
        let reports = [
            ("dev", out, report, Some(code)),
            ("release", text(&release.stdout), text(&release.stderr), release.status.code()),
        ];
        let expected = format!("panic: {message}");
        for (mode, out, report, code) in reports {
            assert_eq!((out.as_str(), code), ("", Some(101)), "{mode}, {expression}: {report}");
            assert_eq!(report.lines().next(), Some(expected.as_str()), "{mode}, {expression}");
        }
    };
    for (range, reported) in [
        ("-1..1", "-1..1"),
        ("0..-1", "0..-1"),
        ("2..1", "2..1"),
        ("0..3", "0..3"),
        ("..=2", "0..3"),
        ("3..", "3.."),
        ("0..18446744073709551616", "0..18446744073709551616"),
    ] {
        check(
            &format!(r#"text.chars().slice({range}).join("")"#),
            &format!("the range {reported} is outside a length of 2"),
        );
    }
    check(
        r#"fail_text().chars().slice(fail_bound("start")..fail_bound("end")).join("")"#,
        "receiver",
    );
    check(r#"text.chars().slice(fail_bound("start")..fail_bound("end")).join("")"#, "start");
    check(r#"text.chars().slice(-1..fail_bound("end")).join("")"#, "end");

    for (range, message) in [
        ("-1..2", "the range -1..2 is outside a length of 6"),
        ("0..-1", "the range 0..-1 is outside a length of 6"),
        ("2..1", "the range 2..1 is outside a length of 6"),
        ("0..7", "the range 0..7 is outside a length of 6"),
        ("..=6", "the range 0..7 is outside a length of 6"),
        ("7..", "the range 7.. is outside a length of 6"),
        ("1..6", "1..6 splits a character"),
        ("1..", "1..6 splits a character"),
        ("0..3", "0..3 splits a character"),
        ("..=2", "0..3 splits a character"),
    ] {
        check(&format!("text.slice({range}).chars()[0]"), message);
        check(&format!("text.slice({range}).char_count()"), message);
    }
    for range in ["6..", "6..6"] {
        check(
            &format!("text.slice({range}).chars()[0]"),
            "the index 0 is outside a list of length 0",
        );
    }
    check(r#"fail_text().slice(fail_bound("start")..fail_bound("end")).chars()[0]"#, "receiver");
    check(r#"text.slice(fail_bound("start")..fail_bound("end")).chars()[0]"#, "start");
    check(r#"text.slice(-1..fail_bound("end")).chars()[0]"#, "end");
}

#[test]
fn a_compressed_stream_needs_a_position_inside_the_input() {
    for start in ["-1", "4", "1000000000000000000000000"] {
        let source = format!(
            r#"use std::deflate::{{decompress_one, Format}};
            fn main() {{ let _ = decompress_one(b"abc", Format::Raw, 10, {start}); }}"#
        );
        let (_, message) = panic_message("stream_offset", &source);
        assert_eq!(message, format!("the position {start} is outside a length of 3"));
    }
}

#[test]
fn random_values_need_a_possible_count_and_range() {
    let failing = |name: &str, call: &str| {
        panic_message(name, &format!("use std::random;\n\nfn main() {{ print({call}); }}")).1
    };
    assert_eq!(failing("random1", "random::data(-1)"), "-1 is not a number of bytes");
    assert_eq!(failing("random2", "random::number(3..3)"), "3..3 has no number");
}

#[test]
fn a_file_has_only_possible_positions() {
    let failing = |name: &str, call: &str| {
        let main = format!("fn main() -> () ! IoError {{ {call}?; }}");
        panic_message(name, &format!("use std::fs::{{IoError, Reader, Writer}};\n{main}")).1
    };
    let below = "needs a position of at least 0, not -4";
    let seek = format!("`seek` {below}");
    assert_eq!(failing("position1", "Reader::open(\"/dev/null\")?.seek(-4)"), seek);
    assert_eq!(failing("position2", "Writer::open(\"/dev/null\")?.seek(-4)"), seek);
    assert_eq!(
        failing("position3", "Writer::open(\"/dev/null\")?.set_len(-1)"),
        "`set_len` needs a length of at least 0, not -1"
    );
    assert_eq!(
        failing("position4", "Writer::append(\"/dev/null\")?.seek(0)"),
        "`append` writes only at the end of the file; use `Writer::open` with `seek`"
    );
}

#[test]
fn file_locks_distinguish_adjacent_bytes_above_the_small_int_range() {
    let source = r#"use std::fs;
use std::fs::FileLock;
fn main() -> () ! fs::IoError {
    let dir = fs::create_temp_dir()?;
    let path = fs::join(dir, "data");
    fs::write_text(path, "")?;
    for n in [2.pow(62), 2.pow(63) - 2] {
        let held = FileLock::try_take(path, part: Some(n..n + 1))?;
        assert(held.is_some());
        assert(FileLock::try_take(path, part: Some(n..n + 1))?.is_none());
        assert(FileLock::try_take(path, part: Some(n + 1..n + 2))?.is_some());
        assert(FileLock::try_take(path, part: Some(0..2.pow(63)))?.is_none());
    }
    fs::remove_dir_all(dir)?;
    let _ = FileLock::try_take(path, part: Some(0..2.pow(128)))?;
}"#;
    let (_, stderr, code) = run("wide_locks", source);
    assert_eq!(code, 101, "{stderr}");
    assert!(stderr.contains("ending at or before 9223372036854775808"), "{stderr}");
}

#[test]
fn question_mark_releases_accumulated_file_locks() {
    let source = r#"use std::fs;
use std::fs::FileLock;

fn join_text(prefix: str, text: str) -> str { prefix + text }

fn lock_then_read(first: str, second: str, input: str) -> str ! fs::IoError {
    let first_lock = FileLock::take(first)?;
    assert(FileLock::try_take(first)?.is_none());
    let second_lock = FileLock::take(second)?;
    assert(FileLock::try_take(first)?.is_none());
    assert(FileLock::try_take(second)?.is_none());
    if input == second { return "early"; }
    let text = join_text("read ", fs::read_text(input)?);
    return join_text(text, fs::read_text(second)?);
}

fn main() -> () ! fs::IoError {
    let dir = fs::create_temp_dir()?;
    let first = fs::join(dir, "first");
    let second = fs::join(dir, "second");
    fs::write_text(first, "succeeded")?;
    fs::write_text(second, "")?;
    let missing_lock = fs::join(dir, "missing-lock");
    let missing_input = fs::join(dir, "missing-input");
    for (lock_path, input) in [(missing_lock, first), (second, missing_input), (second, second), (second, first)] {
        match lock_then_read(first, lock_path, input) {
            Err(error) => print("{error.kind} {fs::file_name(error.path).unwrap_or("")}"),
            Ok(contents) => print(contents),
        }
        assert(FileLock::try_take(first)?.is_some());
        assert(FileLock::try_take(second)?.is_some());
    }
    fs::remove_dir_all(dir)?;
}"#;
    let expected = "IoErrorKind::NotFound missing-lock\nIoErrorKind::NotFound missing-input\nearly\nread succeeded\n";
    for (profile, program) in build_both_profiles_and_remove_source("fallible_locks.osl", source) {
        let result = Command::new(&program).output();
        std::fs::remove_file(program).unwrap();
        let result = result.unwrap();
        assert_eq!(
            (text(&result.stderr).as_str(), result.status.code()),
            ("", Some(0)),
            "{profile}"
        );
        assert_eq!(text(&result.stdout), expected, "{profile}");
    }
}

#[test]
fn a_panic_releases_file_locks_in_nested_scopes() {
    let source = r#"use std::fs;
use std::fs::FileLock;
use std::task;

fn lock_then_panic(first: str, second: str) -> () ! fs::IoError {
    let outer = FileLock::take(first)?;
    {
        let inner = FileLock::take(second)?;
        assert(FileLock::try_take(first)?.is_none());
        assert(FileLock::try_take(second)?.is_none());
        panic("both locks held");
    }
}

fn main() -> () ! fs::IoError {
    let dir = fs::create_temp_dir()?;
    let first = fs::join(dir, "first");
    let second = fs::join(dir, "second");
    fs::write_text(first, "")?;
    fs::write_text(second, "")?;
    let worker = task::spawn(() => lock_then_panic(first, second));
    if let Err(error: task::TaskPanicked) = worker.join() {
        print(error.message);
    }
    print("{FileLock::try_take(first)?.is_some()} {FileLock::try_take(second)?.is_some()}");
    fs::remove_dir_all(dir)?;
    let _ = FileLock::take("/dev/null", part: Some(3..3))?;
}"#;
    let (stdout, stderr, code) = run("file_lock_panic", source);
    assert_eq!((&*stdout, code), ("both locks held\ntrue true\n", 101), "{stderr}");
    assert!(stderr.contains("needs a `part` with at least one byte, not 3..3"), "{stderr}");
}

fn run_cli_with_raw_args(file: &Path, args: &[&[u8]]) -> Output {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    Command::new(env!("CARGO_BIN_EXE_osso"))
        .arg("run")
        .arg(file)
        .arg("--")
        .args(args.iter().map(|arg| OsStr::from_bytes(arg)))
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .output()
        .unwrap()
}

#[test]
fn cli_parse_bytes_preserves_raw_options_and_positionals() {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli_parse_bytes.osl");
    let source = r#"use std::cli;
use std::cli::Short;
use std::env;

struct Args {
    #[Short { letter: "v" }] verbose: bool,
    #[Short { letter: "o" }] output: Option<bytes>,
    label: Option<str>,
    paths: List<bytes>,
}

fn main() {
    let args = cli::parse_bytes::<Args>("raw-tool", "Read raw paths", env::args_bytes(), version: "1.2.3");
    print(args.verbose);
    print(args.output.map(value => value.to_hex()));
    print(args.paths.map(path => path.to_hex()));
}"#;
    std::fs::write(&file, source).unwrap();
    let joined =
        run_cli_with_raw_args(&file, &[b"-vo\xff", b"file\xfe", b"--", b"--version", b"-\xfd"]);
    let attached = run_cli_with_raw_args(&file, &[b"--output=\x80=x"]);
    let version = run_cli_with_raw_args(&file, &[b"--version"]);
    let early = run_cli_with_raw_args(&file, &[b"file\xff", b"--version", b"--bad"]);
    let invalid_text = run_cli_with_raw_args(&file, &[b"--label", b"\xfc"]);
    std::fs::remove_file(&file).unwrap();

    for (result, expected) in [
        (joined, "true\nSome(\"ff\")\n[\"66696c65fe\", \"2d2d76657273696f6e\", \"2dfd\"]\n"),
        (attached, "false\nSome(\"803d78\")\n[]\n"),
        (version, "raw-tool 1.2.3\n"),
        (early, "raw-tool 1.2.3\n"),
    ] {
        assert_eq!((result.status.code(), text(&result.stderr).as_str()), (Some(0), ""));
        assert_eq!(text(&result.stdout), expected);
    }

    let message = text(&invalid_text.stderr);
    assert_eq!(invalid_text.status.code(), Some(2), "{message}");
    assert!(invalid_text.stdout.is_empty());
    assert!(message.contains("UTF-8"), "{message}");
    assert!(message.contains("usage: raw-tool"), "{message}");
}

#[test]
fn cli_version_obeys_argument_order_in_commands() {
    let source = r#"use std::cli;
use std::cli::CliError;

enum Action { Show { name: str, label: Option<str> } }

pure fn read(words: List<str>) -> Action ! CliError {
    cli::read::<Action>("demo", "", words, version: "1.2")
}

fn main() {
    for words in [["--version", "bad"], ["show", "--version", "--bad"]] {
        match read(words) {
            Err(CliError::Help(text)) => assert(text == "demo 1.2"),
            _ => panic("expected version"),
        }
    }
    match read(["show", "--help", "--version"]) {
        Err(CliError::Help(text)) => assert(text.ends_with("\n\nversion: 1.2")),
        _ => panic("expected help"),
    }
    match read(["show", "--bad", "--version"]) {
        Err(CliError::Wrong(text)) => assert(text.contains("--bad")),
        _ => panic("expected earlier error"),
    }
    match read(["show", "--label", "--version", "--", "--version"]) {
        Ok(Action::Show { name, label }) => assert(name == "--version" && label == Some("--version")),
        _ => panic("expected literal values"),
    }
}"#;
    assert_eq!(output("cli_version", source), "");
}

#[test]
fn cli_parse_bytes_reports_invalid_words_without_losing_bytes() {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli_word_diagnostics.osl");
    let source = r#"use std::cli;
use std::env;

struct Args { path: bytes }

fn main() {
    let _ = cli::parse_bytes::<Args>("raw-tool", "", env::args_bytes());
}"#;
    std::fs::write(&file, source).unwrap();
    let cases: &[(&[&[u8]], &str)] = &[
        (&[b"a", b"b\xff"], r"the argument `b\xff` is one too many"),
        (&[b"a", b"b\xfe"], r"the argument `b\xfe` is one too many"),
        (&[b"a", "bé".as_bytes()], "the argument `bé` is one too many"),
        (&[b"--b\xff"], r"there is no option `--b\xff`"),
        (&["--bé".as_bytes()], "there is no option `--bé`"),
    ];
    for &(args, expected) in cases {
        let result = run_cli_with_raw_args(&file, args);
        let message = text(&result.stderr);
        assert_eq!(result.status.code(), Some(2), "{args:?}: {message}");
        assert!(result.stdout.is_empty(), "{args:?}: {:?}", text(&result.stdout));
        assert_eq!(message.lines().next(), Some(expected), "{args:?}: {message}");
    }
    std::fs::remove_file(&file).unwrap();
}

#[test]
fn cli_read_bytes_parses_explicit_input_in_a_pure_function() {
    let source = r#"use std::cli;
use std::cli::CliError;

struct Args {
    path: bytes,
    label: Option<str>,
}

pure fn read_input(input: List<bytes>) -> Args ! CliError {
    cli::read_bytes::<Args>("raw-tool", "", input)
}

fn main() -> () ! CliError {
    let args = read_input([b"a\xff", b"--label=abc"])?;
    print(args.path.to_hex());
    print(args.label);
    match read_input([b"a\xff", b"--label=\xfe"]) {
        Err(CliError::Wrong(message)) => assert(message.contains("UTF-8")),
        _ => panic("expected CliError::Wrong for a non-UTF-8 label"),
    }
}"#;
    assert_eq!(output("cli_read_bytes", source), "61ff\nSome(\"abc\")\n");
}

#[test]
fn cli_parse_rejects_non_utf8_arguments_before_main() {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli_parse_text.osl");
    let source = r#"use std::cli;

struct Args { paths: List<str> }

fn main() {
    print("main started");
    let _ = cli::parse::<Args>("text-tool", "");
}"#;
    std::fs::write(&file, source).unwrap();
    let result = run_cli_with_raw_args(&file, &[b"a\xff"]);
    std::fs::remove_file(&file).unwrap();

    let message = text(&result.stderr);
    assert_eq!(result.status.code(), Some(2), "{message}");
    assert!(result.stdout.is_empty(), "main ran: {:?}", text(&result.stdout));
    assert!(message.contains("is not UTF-8"), "{message}");
}

#[test]
fn only_one_list_takes_all_other_arguments() {
    let source = "use std::cli; struct Args { files: List<str>, tag: List<str> }
fn main() { let _ = cli::parse::<Args>(\"x\", \"\"); }";
    let message = panic_message("cli_lists", source).1;
    assert!(message.contains("write `#[Named {}]` at `tag`"), "{message}");
}

#[test]
fn a_struct_among_the_arguments_adds_different_ones() {
    let failing = |name: &str, fields: &str| {
        let source = format!(
            "use std::cli; use std::cli::{{Help, Short}};
struct Output {{ #[Short {{ letter: \"j\" }}] json: bool = false }}
struct Args {{ {fields} }}
fn main() {{ let _ = cli::parse::<Args>(\"x\", \"\"); }}"
        );
        panic_message(name, &source).1
    };
    assert_eq!(
        failing("cli_same_name", "json: Option<str>, output: Output"),
        "two arguments of one command are `--json`; change one of them"
    );
    assert_eq!(
        failing("cli_same_letter", "output: Output, #[Short { letter: \"j\" }] joined: bool"),
        "two arguments of one command are `-j`; change one of them"
    );
    let not_one = "`output` is not one argument: the fields of `Output` are; write attributes and default values there";
    assert_eq!(failing("cli_group_default", "output: Output = Output {}"), not_one);
    assert_eq!(failing("cli_group_help", "#[Help { text: \"a\" }] output: Output"), not_one);
}

#[test]
fn toml_loses_no_entry_that_is_none() {
    let source = "use std::toml; fn main() { print(toml::encode([\"a\": None, \"b\": Some(1)])); }";
    let message = panic_message("toml_none", source).1;
    assert_eq!(message, "TOML has no `null`: only a field of a struct can be `None`");
}

#[test]
fn a_panic_in_a_constant_names_the_constant_and_its_use() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bad_constant.osl");
    let program = file.with_extension("");
    std::fs::write(&file, "const BAD: int = [1][3];\nfn main() { let n = 1; print(n + BAD); }\n")
        .unwrap();
    for mode in [&[][..], &["--release"]] {
        let built = Command::new(env!("CARGO_BIN_EXE_osso"))
            .arg("build")
            .arg(&file)
            .arg("-o")
            .arg(&program)
            .args(mode)
            .output()
            .unwrap();
        assert!(built.status.success(), "{}", text(&built.stderr));
        let report = text(&Command::new(&program).output().unwrap().stderr);
        assert!(report.contains("bad_constant.osl:1:18 in a constant\n"), "{mode:?}: {report}");
        assert!(report.contains("bad_constant.osl:2:34 in main\n"), "{mode:?}: {report}");
    }
    std::fs::remove_file(program).unwrap();
    std::fs::remove_file(file).unwrap();
}

#[test]
fn a_value_of_any_depth_gives_a_panic_and_no_crash() {
    let source = "\
use std::json;
use std::task;

enum Chain { End, Link(int, Chain) }

fn chain() -> Chain {
    let mut all = Chain::End;
    for n in 0..3_000_000 { all = Chain::Link(n, all); }
    all
}

fn main() {
    let work: List<fn() -> int> = [
        () => \"{chain()}\".byte_len(),
        () => json::encode(chain()).byte_len(),
        () => Set::from([chain()]).len(),
        () => if chain() == chain() { 1 } else { 0 },
        () => { let all = chain(); task::spawn(() => if all == Chain::End { 1 } else { 0 }).join().unwrap_or(2) },
        () => { chain(); 3 },
    ];
    let tasks = work.map(run => task::spawn(run));
    print(tasks.map(task => task.join().unwrap_or(-1)));
}
";
    let (out, report, code) = run("deep_values", source);
    assert_eq!((out.as_str(), code), ("[-1, -1, -1, -1, -1, 3]\n", 0), "{report}");
    assert_eq!(report.matches("panic: the stack is full; the recursion is too deep").count(), 5);
    assert_eq!(report.matches("in a closure in main\n").count(), 5, "{report}");
}

#[test]
fn a_panic_lists_live_variables_in_declaration_order_across_slot_words() {
    let mut source = String::from("fn main() {\n");
    let mut expected = Vec::new();
    for i in 0..85 {
        source.push_str(&format!("let live{i} = {i};\n"));
        expected.push(format!("       live{i} = {i}"));
    }
    source.push_str("{ let gone = 22; print(gone); };\nlet end = 123;\npanic(\"stop\");\n}");
    expected.push("       end = 123".into());
    let (_, report, code) = run("many_live", &source);
    assert_eq!(code, 101, "{report}");
    assert_eq!(report.lines().skip(2).collect::<Vec<_>>(), expected);
}

#[test]
fn a_full_stack_shows_only_variables_that_have_a_value() {
    let source = "\
fn down(n: int) -> int {
    let text = \"{n}\";
    let rest = down(n + 1);
    rest + text.byte_len()
}

fn main() { print(down(0)); }
";
    let (_, report, code) = run("deep_calls", source);
    assert_eq!(code, 101, "{report}");
    let lines: Vec<_> = report.lines().take(4).collect();
    assert!(lines[2].starts_with("       n = "), "{report}");
    assert!(lines[3].starts_with("  at "), "only `n` has a value: {report}");
}

#[test]
fn a_report_of_a_full_stack_shows_only_the_parameters() {
    let source = "\
fn down(n: int) {
    let mut next = n;
    if n > 1 { next = 3; }
    down(next);
    print(next);
}

fn main() { down(2); }
";
    let (_, report, code) = run("full_stack", source);
    assert_eq!(code, 101, "{report}");
    let lines: Vec<_> = report.lines().take(4).collect();
    assert_eq!(lines[2], "       n = 3", "{report}");
    assert!(lines[3].starts_with("  at "), "`next` has no value yet: {report}");
}

#[test]
fn a_panic_report_shows_the_calls_and_the_variables() {
    let source = "\
fn price(prices: List<num>, index: int) -> num {
    let label = \"no {index}\";
    prices[index]
}

fn main() {
    let all = [[1, 2.5], [3]];
    print(all.map(prices => price(prices, 1)));
}
";
    let (_, report, code) = run("trace", source);
    let expected = "\
panic: the index 1 is outside a list of length 1
  at trace.osl:3:5 in price
       prices = [3]
       index = 1
       label = \"no 1\"
  at trace.osl:8:29 in a closure in main
  at trace.osl:8:11 in main
";
    assert_eq!((report.as_str(), code), (expected, 101));
}

#[test]
fn long_release_code_keeps_shared_bytes_and_reports_both_sides() {
    let steps = "    copy = copy.trim();\n".repeat(600);
    let source = format!(
        r#"fn main() {{
    let mut copy = b" A ";
    let original = copy;
{steps}    copy[0] = 66;
    print((copy, original));
    assert(copy == b"A");
}}
"#
    );
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("long_checks.osl");
    std::fs::write(&file, source).unwrap();
    let output = run_release("long_checks", file.to_str().unwrap(), &[]);
    assert_eq!(output.status.code(), Some(101));
    assert_eq!(text(&output.stdout), "(b\"B\", b\" A \")\n");
    assert_eq!(
        text(&output.stderr),
        "panic: the assertion is false: assert(copy == b\"A\")\n  left:  b\"B\"\n  right: b\"A\"\n  at long_checks.osl:606:5 in main\n"
    );
}

/// LLVM would join the two failures, and a joined call has no line.
#[test]
fn a_release_panic_after_a_similar_check_has_its_line() {
    let source = "\
fn main() {
    let all = [1].repeat(3);
    assert(all.contains(1));
    assert(all.contains(2));
}
";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("similar_checks.osl");
    std::fs::write(&file, source).unwrap();
    let output = run_release("similar_checks", file.to_str().unwrap(), &[]);
    let expected = "panic: the assertion is false: assert(all.contains(2))\n  at similar_checks.osl:4:5 in main\n";
    assert_eq!((text(&output.stderr).as_str(), output.status.code()), (expected, Some(101)));
}

#[test]
fn an_error_from_main_gives_exit_code_1() {
    let source = "struct Bad { why: str } fn main() -> () ! Bad { print(1); return Err(Bad { why: \"no\" }); }";
    assert_eq!(run("e1", source), ("1\n".into(), "error: Bad { why: \"no\" }\n".into(), 1));
}

#[test]
fn changes_do_not_reach_other_values() {
    let source = "struct P { xs: List<int>, m: Map<str, List<int>> }
        fn change(mut p: P) { p.xs[0] = 9; p.m[\"a\"].push(2); p.m[\"b\"] = p.xs; p.xs[0] += 1; }
        fn main() {
            let first = P { xs: [1], m: [\"a\": [1]] };
            let mut second = first;
            change(mut second);
            let mut list = [first.xs, first.xs];
            list[0].push(5);
            print(first);
            print(second);
            print(list);
        }";
    let expected = "P { xs: [1], m: [\"a\": [1]] }
P { xs: [10], m: [\"a\": [1, 2], \"b\": [9]] }
[[1, 5], [1]]
";
    assert_eq!(output("c1", source), expected);
}

#[test]
fn own_show_and_order_are_used_everywhere() {
    let source = "struct Version: Show & Ord {
            major: int,
            minor: int,
            pure fn show(self) -> str { \"v{self.major}.{self.minor}\" }
            pure fn compare(self, other: Version) -> int {
                if self.major == other.major { self.minor - other.minor } else { self.major - other.major }
            }
        }
        fn main() {
            let all = [Version { major: 1, minor: 10 }, Version { major: 1, minor: 9 }];
            print(all);
            print(all.sorted_by(v => v));
            print(all[0] > all[1]);
            print(Some(all[0]));
        }";
    assert_eq!(output("o1", source), "[v1.10, v1.9]\n[v1.9, v1.10]\ntrue\nSome(v1.10)\n");
}

#[test]
fn negative_patterns_ignore_comments_and_line_breaks_after_the_sign() {
    let source = "const HALF: float = - // half\n 0.5f;
        fn main() {
            print(match -0.5f { HALF => true, _ => false });
            print(match -1.5f { -\n 1.5f => true, _ => false });
            print(match -32 { - // space\n b' ' => true, _ => false });
            print(match -3 { - // low\n 0x5..=- // high\n 2 => true, _ => false });
        }";
    assert_eq!(output("negative_patterns", source), "true\ntrue\ntrue\ntrue\n");
}

#[test]
fn control_flow_and_patterns() {
    let source = "enum E { A(str), B(str), C { x: int, y: List<int> } }
        fn text(e: E) -> str {
            match e {
                E::A(s) | E::B(s) if s != \"\" => s,
                E::C { x: -3..=9, y } => \"small {y}\",
                E::C { x, .. } if x > 100 => return \"big\",
                E::C { .. } => \"middle\",
                _ => \"empty\",
            }
        }
        struct Down: Iterate<int> { from: int, fn next(mut self) -> Option<int> {
            if self.from == 0 { return None; }
            self.from -= 1;
            Some(self.from)
        } }
        fn main() {
            for e in [E::A(\"a\"), E::B(\"b\"), E::B(\"\"), E::C { x: 5, y: [1] }, E::C { x: 500, y: [] }, E::C { x: 50, y: [] }] {
                print(text(e));
            }
            let mut seen = [];
            for n in (Down { from: 6 }) {
                if n == 4 { continue; }
                if n == 1 { break; }
                seen.push(n);
            }
            print(seen);
            let mut rest = [Some(1), None, Some(3)];
            while let Some(last) = rest.pop() {
                let Some(n) = last else { continue; };
                print(n);
            }
            print(loop { break 7; });
        }";
    let expected = "a\nb\nempty\nsmall [1]\nbig\nmiddle\n[5, 3, 2]\n3\n1\n7\n";
    assert_eq!(output("f1", source), expected);
}

#[test]
fn tasks_have_their_own_values() {
    let source = "use std::task::{Channel, TaskPanicked, spawn};
        fn main() {
            let shared = [1, 2, 3];
            let tasks = [10, 20, 30].map(n => spawn(() => shared.fold(n, (a, b) => a + b)));
            for task in tasks {
                match task.join() { Ok(sum) => print(sum), Err(_) => print(\"failed\"), }
            }
            let broken = spawn(() => shared[5]);
            match broken.join() {
                Ok(_) => print(\"no panic\"),
                Err(e: TaskPanicked) => print(e.message),
            }
            let requests: Channel<(int, Channel<int>)> = Channel::new();
            let server = spawn(() => {
                while let Some((n, answer)) = requests.recv() { answer.send(n * n); }
            });
            for n in 1..=1000 {
                let answer: Channel<int> = Channel::new();
                requests.send((n, answer));
                if answer.recv() != Some(n * n) { print(\"wrong\"); }
            }
            requests.close();
            match server.join() { Ok(_) => print(\"served\"), Err(_) => print(\"failed\"), }
        }";
    let expected = "16\n26\n36\nthe index 5 is outside a list of length 3\nserved\n";
    let (out, messages, code) = run("t1", source);
    assert_eq!((out.as_str(), code), (expected, 0));
    // The report comes when the task ends, not from `join`.
    assert!(messages.starts_with("panic: the index 5 is outside a list of length 3\n"));
}

#[test]
fn a_missing_name_is_one_error_in_each_module() {
    let source = "fn main() {
        put(1);
        print(1 + true);
        get();
        put(2);
        get();
        put(3);
        print(1 + true);
    }";
    let (_, messages, code) = run("missing_name", source);
    assert_eq!(code, 2, "{messages}");
    let reports: Vec<_> = messages
        .lines()
        .filter(|line| line.starts_with("error[") || line.starts_with("note:"))
        .collect();
    let mismatch = "error[E0412]: `+` cannot combine `int` and `bool`";
    assert_eq!(
        reports,
        [
            "error[E0400]: there is no `put` here",
            "note: 2 more places in this file have the same error",
            mismatch,
            "error[E0400]: there is no `get` here",
            "note: 1 more place in this file has the same error",
            mismatch,
        ],
        "{messages}"
    );
    assert!(messages.ends_with("4 errors\n"), "{messages}");
}

#[test]
fn stdout_buffers_flush_at_the_threshold_or_on_request() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("buffered_stdout.osl");
    let source = r#"use std::io;
        fn main() {
            let mut out = io::BufferedStdout {};
            out.write_bytes(b"x".repeat(65535));
            io::write("first");
            out.write_bytes(b"\xff");
            io::write("second");
            out.write_bytes(b"a\0");
            let mut copy = out;
            out.write_bytes(b"b");
            out.flush();
            out.flush();
            copy.flush();
            out.write_bytes(b"not flushed");
        }"#;
    std::fs::write(&file, source).unwrap();
    let output = osso(&["run", file.to_str().unwrap()]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let expected = [b"first".as_slice(), &vec![b'x'; 65535], b"\xffseconda\0ba\0"].concat();
    assert_eq!(output.stdout, expected);
}

#[test]
fn bytes_can_go_to_both_outputs() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("write_bytes.osl");
    let source =
        "use std::io;\nfn main() { io::write_bytes(b\"a\\xff\"); io::write_error(b\"e\\xfe\"); }";
    std::fs::write(&file, source).unwrap();
    let output = osso(&["run", file.to_str().unwrap()]);
    assert_eq!((&output.stdout[..], &output.stderr[..]), (&b"a\xff"[..], &b"e\xfe"[..]));
}

#[test]
fn a_wrong_extension_never_selects_another_program() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("wrong_extension");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("other.osl"), "fn main() { print(456); }").unwrap();
    for name in ["other.txt", "other"] {
        std::fs::write(root.join(name), "fn main() { print(123); }").unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_osso"))
            .args(["run", name])
            .current_dir(&root)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        let error = text(&output.stderr);
        assert!(error.contains(name) && error.contains(".osl"), "{error}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn each_command_names_the_wrong_argument() {
    for (args, problem) in [
        (&["build", "--fast", "a.osl"][..], "there is no option `--fast`"),
        (&["build", "a.osl", "b.osl"], "found also `b.osl`"),
        (&["build", "a.osl", "-o"], "`-o` needs a file"),
        (&["run", "--release", "a.osl"], "`osso build --release` writes a fast program"),
        (&["run", "a.osl", "b"], "found also `b`"),
        (&["check", "--fast"], "there is no option `--fast`"),
        (&["test", "--only"], "`--only` needs a value"),
        (&["test", "--limit", "x"], "`--limit` needs a number of seconds"),
        (&["prove"], "needs the name of a function"),
        (&["prove", "--fast"], "there is no option `--fast`"),
        (&["fmt", "--fast"], "there is no option `--fast`"),
        (&["a.osl"], "write `osso run a.osl`"),
    ] {
        let output = osso(args);
        let message = text(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(message.contains(problem), "{args:?}: {message}");
    }
}

#[test]
fn a_new_project_learns_what_is_missing() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("new_project");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    for (file, text, problem) in [
        ("osso.toml", "", "it needs a line `name = \"...\"`"),
        ("osso.toml", "name = \"my-app\"", "use letters, digits and `_`"),
        ("osso.toml", "name = \"app\"", "the file src/main.osl is missing"),
        ("src/main.osl", "fn main() {}", ""),
    ] {
        std::fs::write(root.join(file), text).unwrap();
        let message = String::from_utf8(osso(&["run", root.to_str().unwrap()]).stderr).unwrap();
        assert!(message.contains(problem) && message.is_empty() == problem.is_empty(), "{message}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// `perf` finds the names of functions in this file.
#[test]
fn a_program_can_give_its_function_names_to_perf() {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let source = "fn main() {\n    print(5);\n}";
    let file = directory.join("perf_names.osl");
    std::fs::write(&file, source).unwrap();
    for mode in [&[][..], &["--release"]] {
        let program = directory.join(format!("perf_names{}", mode.len()));
        let args = ["build", file.to_str().unwrap(), "-o", program.to_str().unwrap()];
        let built = osso(&[&args, mode].concat());
        assert_eq!(text(&built.stderr), "");
        check_perf_map(&program, "1", " main");
        if !mode.is_empty() {
            check_perf_map(&program, "lines", "perf_names.osl:2");
        }
        std::fs::remove_file(program).unwrap();
    }
}

fn check_perf_map(program: &Path, detail: &str, name: &str) {
    let mut command = Command::new(program);
    let child = command.env("OSSO_PERF", detail).stdout(Stdio::piped()).spawn().unwrap();
    let names = format!("/tmp/perf-{}.map", child.id());
    assert_eq!(text(&child.wait_with_output().unwrap().stdout), "5\n");
    let functions = std::fs::read_to_string(&names).unwrap();
    assert!(functions.lines().any(|line| line.ends_with(name)), "{functions}");
    std::fs::remove_file(names).unwrap();
}
