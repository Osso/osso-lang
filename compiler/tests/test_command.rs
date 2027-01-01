//! `osso test` on a project in a temporary directory.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Project {
    root: PathBuf,
}

impl Project {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        let project = Self { root };
        project.write("../osso.toml", "name = \"app\"\n");
        files.iter().for_each(|(file, text)| project.write(file, text));
        project
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.root.join("src").join(file), text).unwrap();
    }

    /// The output without the time and the directory, and the exit code.
    fn test(&self, args: &[&str]) -> (String, i32) {
        self.run_test(args, None)
    }

    fn run_test(&self, args: &[&str], path: Option<&Path>) -> (String, i32) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_osso"));
        command.arg("test").args(args).current_dir(&self.root);
        if let Some(path) = path {
            command.env("PATH", path);
        }
        let output = command.output().unwrap();
        let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        let text = text.replace(&format!("{}/", self.root.display()), "");
        let end = text.rfind(", in ").unwrap_or(text.len());
        (text[..end].to_string(), output.status.code().unwrap())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

const MAIN: &str = "use app::store;\nfn main() { print(store::double(2)); }\n";
const STORE: &str = "pub struct Item { count: int }
pub fn double(n: int) -> int { n * 2 }
fn hidden() -> Item { Item { count: 7 } }
struct Hidden { n: int }
pub fn other() -> int { 1 }
";

#[test]
fn failures_show_the_reason_and_the_output() {
    let tests = r#"use app::store::{double, hidden};
use app::store;
use std::fs;
use std::process;
use std::process::Command;
use std::task::spawn;
fn count(item: store::Hidden) -> int { item.n }
test "with the module" { assert(count(store::Hidden { n: store::hidden().count }) == 7); }
test "good" { assert(double(2) == 4); }
test "private" { print("seen"); assert(hidden().count == 8); }
test "files" { print(fs::exists("/")); }
test "declared" uses files { assert(fs::exists("/")); }
test "exit" uses processes { process::exit(0); }
test "two" uses processes, clock { print(fs::exists("/")); }
test "signal" uses processes { let _ = Command::new("sh", ["-c", "kill -9 $PPID"]).status()?; }
test "error" uses files { fs::read_text("missing")?; }
test "task" { spawn(() => 1).join().unwrap(); }
"#;
    let tests = tests.replace(
        "spawn(() => 1).join().unwrap();",
        "match spawn(() => 1).join() { Ok(n) => assert(n == 1), Err(_) => panic(\"no\"), }",
    );
    let project = Project::new(
        "tested",
        &[("main.osl", MAIN), ("store.osl", STORE), ("store.test.osl", &tests)],
    );
    let expected = r#"failed: app::store "private" at src/store.test.osl:10
  the assertion is false: assert(hidden().count == 8)
    left:  7
    right: 8
    at src/store.test.osl:10:33 in a test
  output:
  seen

failed: app::store "files" at src/store.test.osl:11
  the test uses files and does not declare it; write `test "..." uses files { ... }`
    at src/store.test.osl:11:22 in a test

failed: app::store "exit" at src/store.test.osl:13
  the test ended the program with exit code 0

failed: app::store "two" at src/store.test.osl:14
  the test uses files and does not declare it; write `test "..." uses processes, clock, files { ... }`
    at src/store.test.osl:14:42 in a test

failed: app::store "signal" at src/store.test.osl:15
  signal 9 ended the test

failed: app::store "error" at src/store.test.osl:16
  error: missing: No such file or directory

4 passed, 6 failed, 0 unchanged since their last pass"#;
    assert_eq!(project.test(&[]), (expected.into(), 1));
    // Passes of tests with uses are not kept.
    assert!(project.test(&[]).0.ends_with("1 passed, 6 failed, 3 unchanged since their last pass"));
    let one = "0 passed, 0 failed, 1 unchanged since their last pass";
    assert_eq!(project.test(&["--only", "good"]), (one.into(), 0));
}

#[test]
fn a_pass_stays_until_the_reached_code_changes() {
    let tests = "use app::store::{double, other};
use std::json;
test \"double\" { assert(double(2) == 4); }
test \"other\" { assert([other()].map(n => n)[0] == 1); }
test \"show\" { assert(\"{app_item()}\" != \"\"); }
fn app_item() -> Shown { Shown { n: 1 } }
struct Shown: Show { n: int, pure fn show(self) -> str { json::encode(self.n + helper()) } }
pure fn helper() -> int { 1 }
";
    let files = [("main.osl", MAIN), ("store.osl", STORE), ("store.test.osl", tests)];
    let project = Project::new("reused", &files);
    let counts = || project.test(&[]).0;
    let expect = |passed: usize, reused: usize| {
        format!("{passed} passed, 0 failed, {reused} unchanged since their last pass")
    };
    assert_eq!(counts(), expect(3, 0));
    assert_eq!(counts(), expect(0, 3));
    // New lines, a new module and a new function before the others change no test.
    project.write("before.osl", "pub struct First {}\npub fn first() {}\n");
    project.write("store.osl", &format!("\n\npub fn new() {{}}\n{STORE}"));
    assert_eq!(counts(), expect(0, 3));
    project.write("store.osl", &STORE.replace("n * 2", "n + n"));
    assert_eq!(counts(), expect(1, 2));
    // The runtime calls `show`, which calls `helper`.
    project.write("store.test.osl", &tests.replace("-> int { 1 }", "-> int { 2 }"));
    assert_eq!(counts(), expect(1, 2));
    // `run` does not need the tests.
    project.write("store.test.osl", "wrong");
    let run = Command::new(env!("CARGO_BIN_EXE_osso"))
        .args(["run", project.root.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "4\n");
    assert_eq!(project.test(&[]).1, 2);
}

#[test]
fn changing_generator_hints_invalidates_a_contract_pass() {
    // The inequality supplies only a candidate number. The fraction supplies only a literal hint.
    for (ty, value, condition, witness) in [
        ("int", "123456789 + 0", "n >= 0 || n < RARE", "n = 123456789"),
        ("num", "123456789 / 37", "n >= 0 || n == RARE", "n = 123456789/37"),
    ] {
        let block = format!("{{ {value} }}");
        let source = format!(
            "const RARE: {ty} = {block};
            pure fn probe(n: {ty}) -> {ty}
                requires {condition}
                ensures result != RARE
            {{ n }}
            fn main() {{}}"
        );
        let project = Project::new("generator_hints", &[("main.osl", &source)]);
        assert_eq!(project.test(&[]).1, 0);
        assert_eq!(project.test(&[]).0, "0 passed, 0 failed, 1 unchanged since their last pass");
        project.write("main.osl", &source.replace(&block, value));
        let (output, status) = project.test(&[]);
        assert_eq!(status, 1, "{output}");
        assert!(output.contains(witness), "{output}");
    }
}

#[test]
fn changing_generated_tuple_arity_invalidates_a_contract_pass() {
    let source = "pure fn probe(padding: (bool,), n: int) -> int\n    ensures result != 25\n{ n }\nfn main() {}\n";
    let project = Project::new("tuple_inputs", &[("main.osl", source)]);
    assert_eq!(
        project.test(&[]),
        ("1 passed, 0 failed, 0 unchanged since their last pass".into(), 0)
    );
    // The extra draw changes which integers occur in the 500 generated cases.
    project.write("main.osl", &source.replace("(bool,)", "(bool, bool)"));
    let (output, status) = project.test(&[]);
    assert_eq!(status, 1, "{output}");
    assert!(output.contains("the contract does not hold: ensures result != 25"), "{output}");
    assert!(output.contains("n = 25"), "{output}");
}

#[test]
fn shared_dependencies_keep_independent_test_results() {
    let tests = r#"use app::store::double;
test "one" { assert(double(1) == 2); }
test "two" { assert(double(2) == 4); }"#;
    let project = Project::new(
        "shared_keys",
        &[("main.osl", MAIN), ("store.osl", STORE), ("store.test.osl", tests)],
    );
    let both = ("2 passed, 0 failed, 0 unchanged since their last pass".into(), 0);
    assert_eq!(project.test(&[]), both);
    project.write("store.test.osl", &tests.replace("== 4", "== 5"));
    let (output, status) = project.test(&[]);
    assert_eq!(status, 1, "{output}");
    assert!(output.contains("failed: app::store \"two\""), "{output}");
    assert!(output.ends_with("0 passed, 1 failed, 1 unchanged since their last pass"), "{output}");
    project.write("store.test.osl", tests);
    project.write("store.osl", &STORE.replace("n * 2", "n + n"));
    assert_eq!(project.test(&[]), both);
}

#[test]
fn changing_call_order_invalidates_only_the_edited_test() {
    let main = "fn inc(x: int) -> int { x + 1 }\nfn twice(x: int) -> int { x * 2 }\nfn main() {}";
    let tests = r#"use app::{inc, twice};
test "before" { assert(inc(twice(2)) == 5); }
test "after" { assert(twice(inc(2)) == 6); }"#;
    let project = Project::new("order_keys", &[("main.osl", main), ("main.test.osl", tests)]);
    assert_eq!(project.test(&[]).1, 0);
    project.write("main.test.osl", &tests.replace("inc(twice(2))", "twice(inc(2))"));
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains(r#"failed: app "before""#), "{report}");
    assert!(report.ends_with("0 passed, 1 failed, 1 unchanged since their last pass"), "{report}");
}

#[test]
fn a_json_field_rename_invalidates_only_tests_that_reach_the_type() {
    let source = r#"use std::json;
use std::json::Json;
struct Data { #[Json { name: "title" }] x: int }
pub fn encode() -> str { json::encode(Data { x: 1 }) }
fn main() {}"#;
    let tests = r#"use app::encode;
test "json" { assert(encode().contains("title")); }
test "unrelated" {}"#;
    let project = Project::new("json_attribute", &[("main.osl", source), ("main.test.osl", tests)]);
    assert_eq!(project.test(&[]).1, 0);
    project.write("main.osl", &source.replace("title", "label"));
    let (output, status) = project.test(&[]);
    assert_eq!(status, 1, "{output}");
    assert!(output.contains("failed: app \"json\""), "{output}");
    assert!(output.ends_with("0 passed, 1 failed, 1 unchanged since their last pass"), "{output}");
}

#[test]
fn a_direct_call_does_not_hide_a_change_to_the_show_hook() {
    let source = r#"pub struct Shown: Show {
    pub pure fn show(self) -> str { "custom" }
}
pub fn make() -> Shown { Shown {} }
fn main() {}"#;
    let tests = r#"use app::make;
test "show hook" {
    let item = make();
    assert(item.show() == "custom");
    assert("{item}" == "custom");
}"#;
    let project = Project::new("show_hook", &[("main.osl", source), ("main.test.osl", tests)]);
    assert_eq!(
        project.test(&[]),
        ("1 passed, 0 failed, 0 unchanged since their last pass".into(), 0)
    );
    project.write("main.osl", &source.replace(": Show", ""));
    let (output, status) = project.test(&[]);
    assert_eq!(status, 1, "{output}");
    assert!(output.contains(r#"left:  "Shown {}""#), "{output}");
}

#[test]
fn changing_a_unit_variant_to_an_empty_record_invalidates_its_saved_pass() {
    let source = r#"enum Item { V }
fn text() -> str { let value = Item::V; "{value}" }
fn main() {}"#;
    let tests = r#"use app::text;
test "show" { assert(text() == "Item::V"); }
test "other" {}"#;
    let project = Project::new("variant_shape", &[("main.osl", source), ("main.test.osl", tests)]);
    assert_eq!(
        project.test(&[]),
        ("2 passed, 0 failed, 0 unchanged since their last pass".into(), 0)
    );
    project.write("main.osl", &source.replace('V', "V {}"));
    let (output, status) = project.test(&[]);
    assert_eq!(status, 1, "{output}");
    assert!(output.contains(r#"left:  "Item::V {}""#), "{output}");
    assert!(output.ends_with("0 passed, 1 failed, 1 unchanged since their last pass"), "{output}");
}

#[test]
fn filtered_edits_replace_saved_passes_and_keep_excluded_passes() {
    let tests =
        |value: u32| format!("test \"edited\" {{ print({value}); }}\ntest \"unchanged\" {{}}\n");
    let project = Project::new(
        "filtered_edits",
        &[("main.osl", "fn main() {}\n"), ("main.test.osl", &tests(0))],
    );
    let initial = "2 passed, 0 failed, 0 unchanged since their last pass";
    assert_eq!(project.test(&[]), (initial.into(), 0));
    let passes = project.root.join(".osso/passes");
    let initial_size = std::fs::metadata(&passes).unwrap().len();

    let edited = "1 passed, 0 failed, 0 unchanged since their last pass";
    for value in 1..=3 {
        project.write("main.test.osl", &tests(value));
        assert_eq!(project.test(&["--only", "edited"]), (edited.into(), 0), "edit {value}");
    }
    let edited_size = std::fs::metadata(&passes).unwrap().len();
    let reused = "0 passed, 0 failed, 2 unchanged since their last pass";
    assert_eq!(project.test(&[]), (reused.into(), 0));
    assert_eq!(edited_size, initial_size);
}

#[test]
fn filtered_renames_remove_old_passes() {
    let tests = |name: &str| format!("test \"{name}\" {{}}\n");
    let project = Project::new(
        "filtered_renames",
        &[("main.osl", "fn main() {}\n"), ("main.test.osl", &tests("alpha"))],
    );
    let passed = "1 passed, 0 failed, 0 unchanged since their last pass";
    assert_eq!(project.test(&["--only", "alpha"]), (passed.into(), 0));
    let passes = project.root.join(".osso/passes");
    let initial_size = std::fs::metadata(&passes).unwrap().len();

    for name in ["bravo", "delta", "alpha"] {
        project.write("main.test.osl", &tests(name));
        assert_eq!(project.test(&["--only", name]), (passed.into(), 0), "rename to {name}");
        assert_eq!(std::fs::metadata(&passes).unwrap().len(), initial_size, "rename to {name}");
    }
    let reused = "0 passed, 0 failed, 1 unchanged since their last pass";
    assert_eq!(project.test(&["--only", "alpha"]), (reused.into(), 0));
}

#[test]
fn test_images_keep_the_dependencies_of_private_helpers() {
    let main = r#"pure fn seed() -> int { 6 }
const OFFSET: int = seed() * 2;
fn score() -> int {
    let offset = OFFSET;
    let add_one = () => offset + 1;
    add_one()
}
fn unused() -> int { 0 }
fn main() {}
"#;
    let test = r#"use app::score;
test "score" { assert(score() == 13); }
"#;
    let files = [("main.osl", main), ("main.test.osl", test)];
    let dead_changed = main.replace("unused() -> int { 0 }", "unused() -> int { 1 }");
    let live_changed = dead_changed.replace("seed() -> int { 6 }", "seed() -> int { 7 }");

    for args in [&[][..], &["--release"][..]] {
        let project = Project::new("test_image", &files);
        let test = || project.test(args);
        let passed = "1 passed, 0 failed, 0 unchanged since their last pass";
        assert_eq!(test(), (passed.into(), 0), "{args:?}");
        project.write("main.osl", &dead_changed);
        let reused = "0 passed, 0 failed, 1 unchanged since their last pass";
        assert_eq!(test(), (reused.into(), 0), "{args:?}");
        project.write("main.osl", &live_changed);
        let (report, code) = test();
        assert_eq!(code, 1, "{args:?}: {report}");
        assert!(report.contains("the assertion is false: assert(score() == 13)"), "{report}");
        assert!(
            report.ends_with("0 passed, 1 failed, 0 unchanged since their last pass"),
            "{report}"
        );
    }
}

#[test]
fn an_import_comes_before_a_similar_name_and_a_wrong_filter_is_an_error() {
    let store = "pub struct Hashed {}\npub fn prints() {}\n";
    let main = "fn main() { let x: Option<Hashed> = None; prints(); }\n";
    let project = Project::new("similar", &[("main.osl", main), ("store.osl", store)]);
    let (message, _) = project.test(&[]);
    assert!(message.contains("help: add `use app::store::Hashed;`"), "{message}");
    let main = main.replace("let x: Option<Hashed> = None;", "");
    project.write("main.osl", &main);
    let (message, _) = project.test(&[]);
    assert!(message.contains("help: add `use app::store::prints;`"), "{message}");
    project.write("main.osl", "fn main() {}\n");
    let (message, code) = project.test(&["--only", "none"]);
    assert!(message.starts_with("error: no test and no checked contract has `none`"), "{message}");
    assert_eq!(code, 2);
}

#[test]
fn a_changed_file_in_the_program_runs_its_tests_again() {
    let tests = "test \"text\" { assert(TEXT != \"\"); }\ntest \"other\" { assert(1 == 1); }\n";
    let main = "const TEXT: str = include_text(\"../data.txt\");\nfn main() { print(TEXT); }\n";
    let tests = format!("use app::TEXT;\n{tests}");
    let files = [("main.osl", main), ("main.test.osl", &tests), ("../data.txt", "one")];
    let project = Project::new("included", &files);
    assert_eq!(project.test(&[]).0, "2 passed, 0 failed, 0 unchanged since their last pass");
    project.write("../data.txt", "two");
    assert_eq!(project.test(&[]).0, "1 passed, 0 failed, 1 unchanged since their last pass");
    std::fs::remove_file(project.root.join("data.txt")).unwrap();
    let (message, code) = project.test(&[]);
    assert!(message.contains("E0443") && message.contains("data.txt`: No such file"), "{message}");
    assert_eq!(code, 2);
}

#[test]
fn a_file_that_is_not_text_is_in_the_program_as_bytes() {
    let main = "const DATA: bytes = include_bytes(\"../data.bin\");\nfn main() {}\n";
    let tests =
        "use app::DATA;\ntest \"data\" { assert(bytes::from_hex(\"00ff0a\") == Some(DATA)); }\n";
    let files = [("main.osl", main), ("main.test.osl", tests), ("../data.bin", "")];
    let project = Project::new("included_bytes", &files);
    std::fs::write(project.root.join("data.bin"), [0, 255, 10]).unwrap();
    assert_eq!(project.test(&[]).0, "1 passed, 0 failed, 0 unchanged since their last pass");
    project.write("main.osl", &main.replace("bytes", "text").replace("DATA: text", "DATA: str"));
    let (message, code) = project.test(&[]);
    assert!(message.contains("data.bin` is not UTF-8 text"), "{message}");
    assert!(message.contains("help: `include_bytes` gives the file as `bytes`"), "{message}");
    assert_eq!(code, 2);
}

#[test]
fn a_variable_that_hides_a_module_has_a_fix() {
    let main = "use app::plan;\n\nfn main() {\n    let plan = [1];\n    plan.look();\n}\n";
    let files = [("main.osl", main), ("plan.osl", "pub fn look() {}\n")];
    let (message, _) = Project::new("hidden_module", &files).test(&[]);
    assert!(message.contains("`plan` is a variable here"), "{message}");
    assert!(message.contains("fix: replace `.` at 5:9 with `::`"), "{message}");
}

#[test]
fn other_modules_cannot_use_tests_or_private_items() {
    let main = "use app::store::hidden;\nfn main() {}\n";
    let project = Project::new("private", &[("main.osl", main), ("store.osl", STORE)]);
    let (message, code) = project.test(&[]);
    assert!(message.contains("`hidden` is private in `app::store`"), "{message}");
    assert_eq!(code, 2);
}

#[test]
fn release_tests_have_their_own_passes() {
    let tests = "use app::store::double;
test \"good\" { assert(double(2) == 4); }
test \"bad\" { assert(double(2) == 5); }
test \"other good\" { assert(double(3) == 6); }
test \"other bad\" { assert(double(3) == 7); }
";
    let files = [("main.osl", MAIN), ("store.osl", STORE), ("store.test.osl", tests)];
    let project = Project::new("release_tested", &files);
    let failures = "failed: app::store \"bad\" at src/store.test.osl:3
  the assertion is false: assert(double(2) == 5)
    left:  4
    right: 5
    at src/store.test.osl:3:14 in a test

failed: app::store \"other bad\" at src/store.test.osl:5
  the assertion is false: assert(double(3) == 7)
    left:  6
    right: 7
    at src/store.test.osl:5:20 in a test

";
    let expected = |counts: &str| (format!("{failures}{counts}"), 1);
    let first = "2 passed, 2 failed, 0 unchanged since their last pass";
    assert_eq!(project.test(&[]), expected(first));
    assert_eq!(project.test(&["--release"]), expected(first));
    let second = "0 passed, 2 failed, 2 unchanged since their last pass";
    assert_eq!(project.test(&["--release"]), expected(second));
}

#[test]
fn full_test_runs_keep_passes_for_each_mode() {
    let main = "pure fn value() -> int
    ensures result > 0
{ 1 }
fn main() {}
";
    let tests = "use app::value;\ntest \"positive\" { assert(value() > 0); }\n";
    let project = Project::new("test_modes", &[("main.osl", main), ("main.test.osl", tests)]);
    let modes: [(&[&str], usize); 3] =
        [(&[], 2), (&["--release"], 1), (&["--release", "--contracts"], 2)];
    let assert_cycle = || {
        for reuse in [false, true] {
            for (args, count) in modes {
                let (passed, unchanged) = if reuse { (0, count) } else { (count, 0) };
                let summary = format!(
                    "{passed} passed, 0 failed, {unchanged} unchanged since their last pass"
                );
                assert_eq!(project.test(args), (summary, 0), "test flags: {args:?}");
            }
        }
    };
    assert_cycle();
    project.write("main.osl", &main.replace("{ 1 }", "{ 2 }"));
    assert_cycle();
}

#[test]
fn release_filter_needs_clang_only_for_selected_uncached_tests() {
    let tests = "test \"cached\" {}\ntest \"fresh\" {}\n";
    let files = [("main.osl", "fn main() {}\n"), ("main.test.osl", tests)];
    let project = Project::new("filtered_release", &files);
    let cached = ["--release", "--only", "cached"];
    let passed = "1 passed, 0 failed, 0 unchanged since their last pass";
    assert_eq!(project.test(&cached), (passed.into(), 0));

    let empty_path = project.root.join("empty-path");
    std::fs::create_dir(&empty_path).unwrap();
    let test_without_clang = |args: &[&str]| project.run_test(args, Some(&empty_path));
    let reused = "0 passed, 0 failed, 1 unchanged since their last pass";
    assert_eq!(test_without_clang(&cached), (reused.into(), 0));

    let (message, code) = test_without_clang(&["--release", "--only", "missing"]);
    let no_match = "error: no test and no checked contract has `missing` in its module or name\n";
    assert!(message.starts_with(no_match), "{message}");
    assert_eq!(code, 2);

    let (message, code) = test_without_clang(&["--release", "--only", "fresh"]);
    assert!(message.starts_with("error: a release build needs `clang`"), "{message}");
    assert_eq!(code, 2);
}

#[test]
fn repeated_constant_dependencies_guide_generated_lengths() {
    let mut main = String::from("const N0: int = 1;\n");
    for i in 0..32 {
        main.push_str(&format!("const N{}: int = N{i} + N{i};\n", i + 1));
    }
    main.push_str(
        "const SIZE: num = N32 / N24;
        pure fn probe(s: bytes) -> int requires s.len() == SIZE { s.len() }
        pure fn check_size(n: int) -> int requires n == SIZE ensures result == 256 { n }
        fn main() {}\n",
    );
    let project = Project::new("shared_constants", &[("main.osl", &main)]);
    assert_eq!(
        project.test(&[]),
        ("2 passed, 0 failed, 0 unchanged since their last pass".into(), 0)
    );
    project.write("main.osl", &main.replace("N32 / N24", "N32 / N23"));
    let (report, status) = project.test(&["--only", "check_size"]);
    assert_eq!(status, 1, "{report}");
    assert!(report.contains("n = 512"), "{report}");
}

#[test]
fn whole_number_lengths_guide_generation_in_exact_expressions() {
    let main = "pure fn decimal(s: bytes) -> int
    requires s.len() == 257.0
{ s.len() }
pure fn exponent(s: bytes) -> int
    requires s.len() == 2.57e2
{ s.len() }
pure fn quotient(s: bytes) -> int
    requires s.len() == 514 / 2
{ s.len() }
fn main() {}
";
    let project = Project::new("whole_lengths", &[("main.osl", main)]);
    assert_eq!(
        project.test(&[]),
        ("3 passed, 0 failed, 0 unchanged since their last pass".into(), 0)
    );
}

#[test]
fn generated_text_targets_both_byte_and_character_counts() {
    let main = "pure fn by_bytes(s: str) -> int
    requires s.byte_len() == 257 && s.char_count() < 257
{ s.char_count() }
pure fn by_chars(s: str) -> int
    requires s.char_count() == 257 && s.byte_len() > 257
{ s.byte_len() }
pure fn mixed(a: str, b: str, c: str, d: str, e: str)
    requires a.byte_len() == 11 && 12 == b.char_count() && c.byte_len() == 13
        && d.char_count() == 14 && e.byte_len() == 15
    ensures true { assert(a.byte_len() + b.char_count() == 23); }
fn main() {}
";
    let project = Project::new("text_lengths", &[("main.osl", main)]);
    assert_eq!(
        project.test(&[]),
        ("3 passed, 0 failed, 0 unchanged since their last pass".into(), 0)
    );
}

#[test]
fn named_lengths_survive_integer_key_insertion() {
    let main = r#"pure fn keys(s: Set<int>) -> int requires s.len() == 64 ensures result == 64 {
    s.values().len()
}
pure fn table(m: Map<int, bool>) -> int requires m.len() == 64 ensures result == 64 {
    m.keys().len()
}
pure fn short(a: Map<int, bool>, b: Set<int>, c: Map<int, bool>, d: Set<int>, e: Map<int, bool>)
    requires a.len() == 4 && b.len() == 5 && c.len() == 6 && d.len() == 7 && e.len() == 8
    ensures true { assert(a.keys().len() + d.values().len() == 11); }
pure fn grouped(a: Map<int, bool>, b: Set<int>, c: Map<int, bool>, d: Set<int>)
    requires a.len() == 11 && 12 == b.len() && c.len() == 13 && d.len() == 14
    ensures true { assert(a.keys().len() + d.values().len() == 25); }
pure fn wanted(s: Set<int>) requires s.len() == 9 && s.has(257) ensures true {
    assert(s.has(257));
}
fn main() {}
"#;
    let project = Project::new("integer_keys", &[("main.osl", main)]);
    for args in [&["--counts"][..], &["--counts", "--release", "--contracts"]] {
        let (report, code) = project.test(args);
        assert_eq!(code, 0, "{report}");
        for name in ["keys", "table"] {
            assert!(
                report.contains(&format!("\"contract of {name}\": 500 generated inputs")),
                "{report}"
            );
        }
        assert!(report.contains("5 passed, 0 failed"), "{report}");
    }
}

#[test]
fn integer_keys_keep_values_related_to_earlier_draws() {
    let main = r#"pure fn derived(n: int, s: Set<int>)
    requires n == 257 && s.len() == 9 && s.has(n + 2) ensures true {
    assert(!s.has(n + 2));
}
fn main() {}
"#;
    let project = Project::new("derived_keys", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("assert(!s.has(n + 2))"), "{report}");
    assert!(report.contains("259"), "{report}");
}

#[test]
fn text_can_meet_byte_and_scalar_targets_together() {
    let main = "pure fn wide(s: str) requires s.byte_len() == 16 && s.char_count() == 4
    ensures true { assert(s.byte_len() == 4 * s.char_count()); }
pure fn mixed(s: str) requires 512 == s.char_count() && s.byte_len() == 524
    ensures true { assert(s.char_count() < s.byte_len()); }
pure fn impossible(s: str) requires s.char_count() == 2 && s.byte_len() == 9
    ensures true { assert(false); }
fn main() {}
";
    let project = Project::new("text_pair", &[("main.osl", main)]);
    let (report, code) = project.test(&["--counts"]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains("2 passed, 0 failed"), "{report}");
    assert!(report.contains("contract of impossible"), "{report}");
    assert!(report.contains("generated inputs that met `requires`: 0;"), "{report}");
}

#[test]
fn four_byte_scalars_are_not_all_the_same() {
    let main = r#"pure fn wide(s: str) requires s.char_count() == 4 && s.byte_len() == 16
    ensures true { assert(s == s.chars()[0].repeat(4)); }
fn main() {}
"#;
    let project = Project::new("wide_scalars", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("assert(s =="), "{report}");
}

#[test]
fn a_later_text_length_pair_can_expose_a_failure() {
    let main = "pure fn branches(s: str)
    requires (s.byte_len() == 16 && s.char_count() == 4) || (s.byte_len() == 180 && s.char_count() == 60)
    ensures true { assert(s.byte_len() == 16); }
pure fn split(a: str, b: str)
    requires a == b && a.byte_len() == 16 && b.char_count() == 4
    ensures true { assert(a != b); }
fn main() {}
";
    let project = Project::new("text_alternatives", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("assert(s.byte_len() == 16)"), "{report}");
    assert!(report.contains("left:  180"), "{report}");
    assert!(report.contains("assert(a != b)"), "{report}");
    assert!(report.contains("0 passed, 2 failed"), "{report}");
}

#[test]
fn equal_parameters_can_share_a_nonempty_generated_value() {
    let main = r#"pure fn lists(xs: List<int>, ys: List<int>)
    requires xs == ys && xs.len() == 4 ensures true { assert(ys.len() == 4); }
pure fn packets(xs: bytes, ys: bytes)
    requires ys == xs && xs.len() == 4 ensures true { assert(ys.len() == 4); }
pure fn texts(xs: str, ys: str)
    requires xs == ys && xs.char_count() == 4 ensures true { assert(ys.char_count() == 4); }
pure fn later(xs: bytes, ys: bytes)
    requires xs == ys && ys == b"123456789" ensures true { assert(xs.len() == 9); }
pure fn earlier(xs: bytes, ys: bytes)
    requires xs == ys && xs == b"123456789" ensures true { assert(ys.len() == 9); }
fn main() {}
"#;
    let project = Project::new("equal_arguments", &[("main.osl", main)]);
    for args in [&["--counts"][..], &["--counts", "--release", "--contracts"]] {
        let (report, code) = project.test(args);
        assert_eq!(code, 0, "{report}");
        assert_eq!(report.matches("generated inputs\n").count(), 5, "{report}");
        assert!(report.contains("5 passed, 0 failed"), "{report}");
    }
}

#[test]
fn equal_argument_chains_can_use_any_members_literal() {
    let main = r#"pure fn pairs(a: bytes, b: bytes, c: bytes, d: bytes, e: bytes, f: bytes, g: bytes, h: bytes)
    requires a == b && b == b"123456780" && c == d && d == b"123456781"
        && e == f && f == b"123456782" && g == h && h == b"123456783"
    ensures true { assert(a != g); }
pure fn long(a: bytes, b: bytes, c: bytes, d: bytes, e: bytes, f: bytes, g: bytes, h: bytes)
    requires a == b && b == c && c == d && d == e && e == f && f == g && g == h
        && (a == b"aaaaaaaaa" || a == b) && h == b"123456789"
    ensures true { assert(a == b"123456789"); }
pure fn chain(a: bytes, b: bytes, c: bytes)
    requires a == b && b == c && c == b"123456789" ensures true { assert(a.len() == 9); }
pure fn shared(a: bytes, b: bytes, c: bytes)
    requires a == c && b == c && a == b"123456789" ensures true { assert(b.len() == 9); }
pure fn cycle(a: bytes, b: bytes, c: bytes)
    requires a == b && b == c && c == a && b == b"123456789" ensures true { assert(c.len() == 9); }
fn main() {}
"#;
    let project = Project::new("argument_chains", &[("main.osl", main)]);
    let (report, code) = project.test(&["--counts"]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains("5 passed, 0 failed"), "{report}");
}

#[test]
fn promoted_lengths_keep_their_parameter_and_unit() {
    let main = "pure fn pair(s: str) requires s.byte_len() == 32 / 2 && 4.0 == s.char_count()
    ensures true { assert(s.byte_len() != 16); }
pure fn sizes(a: List<int>, b: bytes, c: List<int>, d: bytes)
    requires a.len() == 22 / 2 && 12.0 == b.len() && c.len() == 1.3e1 && 28 / 2 == d.len()
    ensures true { assert(a.len() == 11); }
pure fn fractional(s: str) requires s.byte_len() == 3 / 2 ensures true { assert(false); }
fn main() {}
";
    let project = Project::new("promoted_lengths", &[("main.osl", main)]);
    let (report, code) = project.test(&["--counts"]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("assert(s.byte_len() != 16)"), "{report}");
    assert!(report.contains("too few inputs: app \"contract of fractional\""), "{report}");
    assert!(report.contains("1 passed, 1 failed"), "{report}");
}

#[test]
fn lengths_guide_the_compared_collections() {
    let main = "pure fn sizes(a: bytes, b: List<int>, c: bytes, d: List<int>, e: bytes)
    requires a.len() == 11 && 12 == b.len() && c.len() == 13 && d.len() == 14 && e.len() == 15
    ensures true { assert(a.len() + e.len() == 26); }
fn main() {}
";
    let project = Project::new("length_hints", &[("main.osl", main)]);
    let (report, code) = project.test(&["--counts"]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains("1 passed, 0 failed"), "{report}");
}

#[test]
fn equal_arguments_use_one_named_length_draw() {
    let main = "pure fn shared(a: bytes, b: bytes, c: bytes, d: bytes, e: bytes, f: bytes, g: bytes, h: bytes, extra: bytes)
    requires a == b && b == c && c == d && d == e && e == f && f == g && g == h
        && a.len() == 2048 && extra.len() == a.len()
    ensures true { assert(h.len() == extra.len()); }
fn main() {}
";
    let project = Project::new("shared_budget", &[("main.osl", main)]);
    let (report, code) = project.test(&["--counts"]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains("1 passed, 0 failed"), "{report}");
}

#[test]
fn equal_arguments_shrink_together() {
    let main = "pure fn pair(a: List<int>, b: List<int>)
    requires a == b && a.len() == 4 ensures true { assert(a != b); }
pure fn chain(x: int, y: int, z: int)
    requires x == y && y == z && x > 0 ensures true { assert(x != z); }
pure fn subgroup(p: int, q: int, r: int)
    requires p == q && (q == r || r == 10) ensures true { assert(p <= 0 || r != 10); }
fn main() {}
";
    let project = Project::new("equal_shrink", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    let has = |expected: &str| report.lines().any(|line| line.trim() == expected);
    for expected in [
        "a = [0, 0, 0, 0]",
        "b = [0, 0, 0, 0]",
        "x = 1",
        "y = 1",
        "z = 1",
        "p = 1",
        "q = 1",
        "r = 10",
    ] {
        assert!(has(expected), "missing {expected}: {report}");
    }
    assert!(report.contains("0 passed, 3 failed"), "{report}");
}

#[test]
fn literal_requirements_guide_only_the_compared_arguments() {
    let main = r#"pure fn packet(data: bytes, sep: bytes) -> bytes
    requires sep == b"\xff\x00" && data.len() == 4
    ensures result == data
{ bytes::join(data.split(sep), sep) }
pure fn choices(mode: str, n: int) -> int
    requires ("猫" == mode || mode == "犬") && n > 0
    ensures result == n
{ n }
fn main() {}
"#;
    let project = Project::new("literal_hints", &[("main.osl", main)]);
    for args in [&["--counts"][..], &["--counts", "--release", "--contracts"]] {
        let (report, code) = project.test(args);
        assert_eq!(code, 0, "{report}");
        assert!(report.contains("2 passed, 0 failed"), "{report}");
        assert!(report.contains(r#""contract of choices": 500 generated inputs"#), "{report}");
    }
}

#[test]
fn named_literals_use_the_defining_module_for_escapes() {
    let main = r#"use app::fields;
const LINE: bytes = fields::TERM;
const ALIAS: bytes = LINE;
const NAME: str = fields::KEY;
const LABEL: str = NAME;
pure fn label(key: str) -> str requires LABEL == key ensures result == "環境\n" { key }
pure fn separator(end: bytes) -> bytes
    requires end == ALIAS
    ensures result == b"\r\n"
{ end }
pure fn parse(key: str, data: bytes, end: bytes) -> bytes
    requires key == fields::KEY && LINE == end
    ensures result == data
{ bytes::join(data.split(end), end) }
fn main() {}
"#;
    let fields = r#"pub const TERM: bytes = b"\r\n";
pub const KEY: str = "環境\n";
"#;
    let project = Project::new("constant_hints", &[("main.osl", main), ("fields.osl", fields)]);
    let (report, code) = project.test(&["--counts"]);
    assert_eq!(code, 0, "{report}");
    for name in ["separator", "parse", "label"] {
        assert!(
            report.contains(&format!("\"contract of {name}\": 500 generated inputs")),
            "{report}"
        );
    }
}

#[test]
fn whole_number_equalities_guide_the_compared_parameter() {
    let main = r#"pure fn packet(sep: bytes, data: bytes, n: int) -> int
    requires sep == b"\xff\x00" && data.len() == 64 && n == 257
    ensures result == 321
{ data.len() + n }
const MARK: int = 257;
pure fn negative(n: int) -> int
    requires -MARK == n
    ensures result == 257
{ -n }
fn main() {}
"#;
    let project = Project::new("whole_equals", &[("main.osl", main)]);
    let (report, code) = project.test(&["--counts"]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains("2 passed, 0 failed"), "{report}");
    assert!(report.contains(r#""contract of negative": 500 generated inputs"#), "{report}");
}

#[test]
fn fractional_hints_preserve_exact_values_and_integer_parameters() {
    let main = r#"const STEP: num = 7 / 19;
pure fn scale(x: num) -> num requires STEP == x ensures result == 7 { x * 19 }
pure fn reverse(x: num) -> num requires -STEP == x ensures result == -7 { x * 19 }
pure fn inline(x: num) -> num requires x == -(7 / 19) ensures result == -7 { x * 19 }
pure fn weight(x: num) -> num requires x == -0.03125 ensures result == -1 { x * 32 }
pure fn wrong(x: num) -> bool requires x == 3 / 17 ensures result { false }
pure fn impossible(n: int) -> bool requires n == 3 / 17 ensures result { false }
fn main() {}
"#;
    let project = Project::new("fraction_hints", &[("main.osl", main)]);
    let (report, code) = project.test(&["--counts"]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("x = 3/17"), "{report}");
    assert!(report.contains(r#"too few inputs: app "contract of impossible""#), "{report}");
    assert!(report.ends_with("4 passed, 1 failed, 0 unchanged since their last pass"), "{report}");
}

#[test]
fn float_equality_samples_fractional_literals_and_signed_constants() {
    let main = r#"const OFFSET: float = -257.125f;
pure fn level(x: float) -> float requires OFFSET == x ensures result == OFFSET { x }
pure fn reverse(x: float) -> float requires x == -OFFSET ensures result == 257.125f { x }
pure fn wrong(x: float) -> bool requires x == 0.03125f ensures result { false }
fn main() {}
"#;
    let project = Project::new("float_equals", &[("main.osl", main)]);
    let (report, code) = project.test(&["--counts"]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains(r#""contract of level": 500 generated inputs"#), "{report}");
    assert!(report.contains(r#""contract of reverse": 500 generated inputs"#), "{report}");
    assert!(report.contains("x = 0.03125"), "{report}");
}

#[test]
fn signed_and_promoted_whole_numbers_expose_counterexamples() {
    let main = r#"const MINIMUM: num = -9223372036854775808.0;
const ABOVE: num = -MINIMUM;
pure fn minimum(n: int) -> bool requires n == -9223372036854775808 ensures result { false }
pure fn twice(n: int) -> bool requires n == -(-MINIMUM) ensures result { false }
pure fn alias(n: int) -> bool requires n == -ABOVE ensures result { false }
pure fn outside(n: int) -> bool requires n == ABOVE ensures result { false }
pure fn promoted(n: int) -> bool requires -257.0 == n ensures result { false }
pure fn fractional(n: int) -> bool requires n == -257.5 ensures result { false }
fn main() {}
"#;
    let project = Project::new("signed_equals", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(report.matches("n = -9223372036854775808").count(), 3, "{report}");
    assert!(report.contains(r#"too few inputs: app "contract of outside""#), "{report}");
    assert!(report.contains("n = -257"), "{report}");
    assert!(report.contains(r#"too few inputs: app "contract of fractional""#), "{report}");
}

#[test]
fn literal_and_ordinary_candidates_can_each_expose_a_failure() {
    let main = r#"pure fn wrong(mode: str) -> bool
    requires "猫" == mode || mode == "犬"
    ensures result
{ mode == "犬" }
pure fn other(sep: bytes) -> bool
    requires sep == b"\xff\x00" || sep.len() == 3
    ensures result
{ sep.len() == 2 }
fn main() {}
"#;
    let project = Project::new("literal_failures", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains(r#"mode = "猫""#), "{report}");
    assert!(report.contains(r#"failed: app "contract of other""#), "{report}");
    assert!(report.contains("0 passed, 2 failed"), "{report}");
}

#[test]
fn generated_float_inputs_can_refute_reciprocal_sign_preservation() {
    let main = r#"pure fn reciprocal(x: float) -> float
    requires x.is_finite()
    ensures 1f / result == 1f / x
{ x.to_num().unwrap_or(0).to_float() }
fn main() {}
"#;
    let project = Project::new("generated_negative_zero", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains(r#"failed: app "contract of reciprocal""#), "{report}");
    assert!(report.lines().any(|line| line.trim() == "x = -0.0"), "{report}");
}

#[test]
fn generated_fractional_counterexample_shrinks_to_one_third() {
    let main = r#"pure fn fraction(n: num) -> float
    ensures result.to_num() == Some(n)
{ n.to_float() }
fn main() {}
"#;
    let project = Project::new("generated_fraction", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains(r#"failed: app "contract of fraction""#), "{report}");
    assert!(report.lines().any(|line| line.trim() == "n = 1/3"), "{report}");
}

#[test]
fn generated_negative_fractional_counterexample_shrinks_to_negative_one_third() {
    let main = r#"pure fn negative_fraction(x: num) -> float
    requires x < 0 && x.denominator() == 3
    ensures result.to_num() == Some(x)
{ x.to_float() }
fn main() {}
"#;
    let project = Project::new("generated_negative_fraction", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains(r#"failed: app "contract of negative_fraction""#), "{report}");
    assert!(report.lines().any(|line| line.trim() == "x = -1/3"), "{report}");
}

#[test]
fn a_long_counterexample_can_simplify_without_changing_the_character_count() {
    let main = "pure fn fail(s: str) -> int
    requires s.char_count() == 1024
    ensures result == 0
{ s.byte_len() }
fn main() {}
";
    let project = Project::new("simplify_text", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("the contract does not hold: ensures result == 0"), "{report}");
    let input = format!("s = \"{}\"", "a".repeat(1024));
    assert!(report.contains(&input), "{report}");
}

#[test]
fn a_wide_integral_num_and_the_next_argument_both_shrink() {
    let main = "pure fn wide(x: num, y: int) -> bool
    requires x >= 9223372036854775806
    ensures result
{ false }
fn main() {}
";
    let project = Project::new("simplify_num", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("x = 9223372036854775806"), "{report}");
    assert!(report.lines().any(|line| line.trim() == "y = 0"), "{report}");
}

#[test]
fn contracts_are_checked_on_generated_inputs() {
    let main = "struct Span { low: int, high: int }
pure fn width(span: Span) -> int
    requires span.low <= span.high
    ensures result >= 0
{ if span.low == 7 { span.low - span.high } else { span.high - span.low } }
pure fn half(n: int) -> int
    requires n % 2 == 0
{ n.div(2) }
pure fn caller(n: int) -> int
    requires n > 10
{ half(n) }
pure fn joined(items: List<str>) -> int
    ensures result < 3
{ items.len() }
pure fn sealed(key: bytes, nonce: bytes) -> int
    requires key.len() == 32 && nonce.len() == 12
{ key.len() }
const HEAD: int = 8 + 4 * 256;
pure fn entry(index: bytes, number: int) -> bytes
    requires 0 <= number && HEAD + 20 * number + 20 <= index.len()
    ensures result.len() == 20
{ index.slice(HEAD + 20 * number..HEAD + 20 * number + 20) }
pure fn pair(a: int, b: int) -> int
    requires a == b && a > 50
{ a + b }
pure fn stops(n: int) -> int
    ensures true
{ panic(\"the contract does not hold: requires n > 0\"); }
fn main() {}
";
    let project = Project::new("contracts", &[("main.osl", main)]);
    let expected = r#"failed: app "contract of width" at src/main.osl:3
  the contract does not hold: ensures result >= 0
    at src/main.osl:4:13 in width
         span = Span { low: 7, high: 8 }

failed: app "contract of caller" at src/main.osl:10
  the contract does not hold: requires n % 2 == 0
    with the input:
      n = 11
    at src/main.osl:7:14 in half
         n = 11
    at src/main.osl:11:3 in caller

failed: app "contract of joined" at src/main.osl:13
  the contract does not hold: ensures result < 3
    at src/main.osl:13:13 in joined
         items = ["", "", ""]

failed: app "contract of stops" at src/main.osl:27
  the contract does not hold: requires n > 0
    at src/main.osl:28:3 in stops
         n = 0

4 passed, 4 failed, 0 unchanged since their last pass"#;
    assert_eq!(project.test(&[]), (expected.to_string(), 1));
    // A release build has no contracts unless it asks for them.
    let nothing = "0 passed, 0 failed, 0 unchanged since their last pass";
    assert_eq!(project.test(&["--release"]), (nothing.to_string(), 0));
}

#[test]
fn counts_report_only_fresh_generated_contract_passes() {
    let main = "pure fn identity(n: int) -> int
    requires n == 123456789
    ensures result == n
{ n }
fn main() {}
";
    let files = [("main.osl", main), ("main.test.osl", "test \"ordinary\" {}\n")];
    let checked = r#"checked: app "contract of identity": 500 generated inputs"#;
    let passed = "1 passed, 0 failed, 0 unchanged since their last pass";
    let reused = "0 passed, 0 failed, 1 unchanged since their last pass";
    let contract_only = ["--counts", "--only", "contract of identity"];

    for mode in [&[][..], &["--release", "--contracts"][..]] {
        let project = Project::new("contract_counts", &files);
        let assert_report = |options: &[&str], expected: &[&str]| {
            let args = [mode, options].concat();
            let (report, code) = project.test(&args);
            let lines: Vec<_> = report.lines().filter(|line| !line.is_empty()).collect();
            assert_eq!((lines.as_slice(), code), (expected, 0), "{args:?}");
        };

        assert_report(&contract_only, &[checked, passed]);
        assert_report(&["--only", "ordinary"], &[passed]);
        assert_report(&contract_only, &[reused]);
        assert_report(&["--counts"], &["0 passed, 0 failed, 2 unchanged since their last pass"]);

        project.write("main.osl", &main.replace("{ n }", "{ if n == 0 { 0 } else { n } }"));
        assert_report(&contract_only, &[checked, passed]);
        assert_report(&contract_only, &[reused]);
        assert_report(&[], &["0 passed, 0 failed, 2 unchanged since their last pass"]);
    }
}

#[test]
fn parameterless_contracts_check_the_only_call_once() {
    let main = r#"pure fn answer() -> int ensures result == 42 { 42 }
pure fn disabled() -> int requires false ensures false { 1 }
pure fn wrong() -> int ensures result == 3 { 2 }
fn main() {}
"#;
    let project = Project::new("no_params", &[("main.osl", main)]);
    for args in [&["--counts"][..], &["--counts", "--release", "--contracts"]] {
        let (report, code) = project.test(args);
        assert_eq!(code, 1, "{report}");
        assert!(
            report
                .lines()
                .any(|line| line == r#"checked: app "contract of answer": 1 generated input"#),
            "{report}"
        );
        assert!(report.contains("its only call did not meet `requires`"), "{report}");
        assert!(report.contains(r#"failed: app "contract of wrong""#), "{report}");
        assert!(
            report.ends_with("1 passed, 1 failed, 0 unchanged since their last pass"),
            "{report}"
        );
        let (warm, code) = project.test(args);
        assert_eq!(code, 1, "{warm}");
        assert!(warm.ends_with("0 passed, 1 failed, 1 unchanged since their last pass"), "{warm}");
    }
}

#[test]
fn insufficient_inputs_report_the_threshold_and_do_not_cache_a_pass() {
    let main = r#"pure fn rare(sep: bytes) -> int
    requires sep.slice(..) == b","
    ensures result == 1
{ sep.len() }
pure fn none(n: int) -> int requires n < n { n }
fn main() {}
"#;
    let project = Project::new("insufficient", &[("main.osl", main)]);
    for args in [&[][..], &["--counts"]] {
        let (report, code) = project.test(args);
        assert_eq!(code, 0, "{report}");
        for count in [3, 0] {
            let expected =
                format!("generated inputs that met `requires`: {count}; a pass needs at least 20.");
            assert!(report.contains(&expected), "{report}");
        }
        assert!(
            report.ends_with("0 passed, 0 failed, 0 unchanged since their last pass"),
            "{report}"
        );
    }
}

#[test]
fn failed_draws_observe_the_sampling_limit() {
    // Drawing the list costs time, then every attempt exceeds the record depth limit.
    let mut main = String::from("struct Layer0 { item: int }\n");
    for i in 1..=10 {
        main.push_str(&format!("struct Layer{i} {{ item: Layer{} }}\n", i - 1));
    }
    main.push_str("pure fn nested(xs: List<Map<int, str>>, y: Layer10) -> int\n    requires xs.len() == 4096 ensures result == 4096 { xs.len() }\nfn main() {}\n");
    let project = Project::new("failed_draws", &[("main.osl", &main)]);
    let (report, code) = project.test(&["--limit", "5"]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains("generated inputs that met `requires`: 0;"), "{report}");
}

#[test]
fn panic_text_does_not_make_a_test_undecided() {
    let main = r#"pure fn stops(n: int) -> int
    ensures true
{ panic("generated inputs that met `requires`: 0; a pass needs at least 20."); }
pure fn rare(n: int) -> int
    requires n * n == 15241578750190521
{ n }
fn main() {}
"#;
    let tests = r#"test "stops" { panic("generated inputs that met `requires`: 0; a pass needs at least 20."); }
"#;
    let project = Project::new("panic_status", &[("main.osl", main), ("main.test.osl", tests)]);

    for args in [&[][..], &["--release", "--contracts"][..]] {
        let (report, code) = project.test(args);
        assert_eq!(code, 1, "{args:?}: {report}");
        for header in [
            "failed: app \"stops\" at ",
            "failed: app \"contract of stops\" at ",
            "too few inputs: app \"contract of rare\" at ",
        ] {
            assert!(report.lines().any(|line| line.starts_with(header)), "{args:?}: {report}");
        }
        let summary = "0 passed, 2 failed, 0 unchanged since their last pass";
        assert!(report.ends_with(summary), "{args:?}: {report}");
    }
}

/// The types in `Chain<int>` have no end, but its values have one.
#[test]
fn contracts_get_inputs_of_a_type_that_contains_itself_with_a_larger_argument() {
    let main = "struct Chain<A> { item: A, next: Option<Chain<(A,)>> }
pure fn second(chain: Chain<int>) -> int
    ensures result < 3
{ match chain.next { Some(next) => next.item.0, None => 0 } }
fn main() {}
";
    let project = Project::new("growing", &[("main.osl", main)]);
    let (report, code) = project.test(&[]);
    assert!(report.contains("the contract does not hold: ensures result < 3"), "{report}");
    assert!(
        report.contains("chain = Chain { item: 0, next: Some(Chain { item: (3,), next: None }) }"),
        "{report}"
    );
    assert_eq!(code, 1, "{report}");
}

#[test]
fn a_test_that_does_not_end_fails() {
    let tests = "use std::process::Command;
test \"loop\" { loop {} }
test \"child\" uses processes { let _ = Command::new(\"sleep\", [\"100\"]).status()?; }
test \"quick\" {}
";
    let project =
        Project::new("endless", &[("main.osl", "fn main() {}\n"), ("main.test.osl", tests)]);
    let expected = "failed: app \"loop\" at src/main.test.osl:2
  the test did not end in 1 second

failed: app \"child\" at src/main.test.osl:3
  the test did not end in 1 second

1 passed, 2 failed, 0 unchanged since their last pass";
    assert_eq!(project.test(&["--limit", "1"]), (expected.to_string(), 1));
    assert_eq!(project.test(&["--limit", "0"]).1, 2);
}

#[test]
fn test_time_limit_controls_pass_reuse() {
    let files = [("main.osl", "fn main() {}\n"), ("main.test.osl", "test \"quick\" {}\n")];
    let project = Project::new("test_time_limit", &files);
    let passed = "1 passed, 0 failed, 0 unchanged since their last pass";
    let reused = "0 passed, 0 failed, 1 unchanged since their last pass";
    assert_eq!(project.test(&["--limit", "20"]), (passed.into(), 0));
    assert_eq!(project.test(&["--limit", "1"]), (passed.into(), 0));
    assert_eq!(project.test(&["--limit", "1"]), (reused.into(), 0));
    assert_eq!(project.test(&["--limit", &u64::MAX.to_string()]), (passed.into(), 0));
}

#[test]
fn a_file_without_a_project_can_have_a_test_module() {
    let test = "use one::hidden;\ntest \"hidden\" { assert(hidden() == 1); }\n";
    let project = Project::new("single", &[("../one.osl", ""), ("../one.test.osl", test)]);
    std::fs::remove_file(project.root.join("osso.toml")).unwrap();
    project.write("../one.osl", "fn hidden() -> int { 2 }\nfn main() {}\n");
    for file in ["one.osl", "one.test.osl"] {
        let (text, code) = project.test(&[file]);
        assert!(text.ends_with("0 passed, 1 failed, 0 unchanged since their last pass"), "{text}");
        assert_eq!(code, 1);
    }
}

#[test]
fn a_failed_test_leaves_no_temporary_files() {
    let test = "use std::fs;
test \"leaves\" uses files { fs::write_text(\"{fs::create_temp_dir()?}/a\", \"\")?; panic(\"stop\"); }
";
    let project =
        Project::new("temporary", &[("main.osl", "fn main() {}\n"), ("main.test.osl", test)]);
    let temporary = project.root.join("temporary");
    std::fs::create_dir(&temporary).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_osso"))
        .arg("test")
        .current_dir(&project.root)
        .env("TMPDIR", &temporary)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("stop") && text.contains("0 passed, 1 failed"), "{text}");
    assert_eq!(std::fs::read_dir(&temporary).unwrap().count(), 0);
}
