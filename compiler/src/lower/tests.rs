use super::{Context, add_opened, lower};
use crate::analysis::analyze;
use crate::bindings::Bindings;
use crate::ir::{Callee, Constant, Function, FunctionId, Helper, Op, verify};
use crate::parts::split;
use crate::program::{Program, Source};
use crate::standard;

/// Lowers a whole program and checks the ownership in every function.
fn lowered(source: &str) -> Vec<Function> {
    both_forms(source).dev
}

struct Forms {
    dev: Vec<Function>,
    release: Vec<Function>,
    main: Result<FunctionId, String>,
}

fn both_forms(source: &str) -> Forms {
    let mut sources: Vec<_> = standard::sources().collect();
    sources.push(Source { name: "app".into(), file: "app.osl".into(), text: source.into() });
    let program = Program::parse(sources);
    let analysis = analyze(&program, &Bindings::standard().interfaces()).unwrap_or_else(|errors| {
        let render = |(module, error): &(_, crate::diagnostic::Diagnostic)| {
            let source = &program.module(*module).source;
            error.render(&source.file.to_string_lossy(), &source.text)
        };
        panic!("{}", errors.iter().map(render).collect::<String>())
    });
    let context = Context::new(&program, &analysis);
    let mut functions: Vec<_> =
        analysis.bodies.iter().flat_map(|(id, body)| lower(&context, *id, body)).collect();
    add_opened(&context, &analysis, &mut functions);
    check(&functions);
    let mut in_parts = functions.clone();
    // It checks its result itself.
    split(&mut in_parts, &context);
    let main = crate::link::find_main(&program, &analysis, "app").map(FunctionId::Body);
    Forms { dev: functions, release: in_parts, main }
}

fn check(functions: &[Function]) {
    for function in functions {
        if let Err(message) = verify(function) {
            let code: Vec<_> =
                function.code.iter().enumerate().map(|(i, op)| format!("{i:4} {op:?}")).collect();
            panic!("{message}\n{}", code.join("\n"));
        }
    }
}

#[test]
fn the_examples_and_test_programs_own_their_values() {
    for (directory, least) in [("/../examples", 9), ("/tests/programs", 60)] {
        let directory = format!("{}{directory}", env!("CARGO_MANIFEST_DIR"));
        let mut count = 0;
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "osl") {
                assert!(!lowered(&std::fs::read_to_string(&path).unwrap()).is_empty());
                count += 1;
            }
        }
        assert!(count >= least, "found only {count} programs in {directory}");
    }
}

#[test]
fn early_exits_drop_what_is_live() {
    lowered(
        "struct E {}
        fn risky(a: str) -> str ! E { if a == \"\" { return Err(E {}); } a }
        fn join(a: str, b: str) -> str { a + b }
        fn all(xs: List<str>) -> str ! E {
            let mut out = \"\";
            for x in xs {
                if x == \"skip\" { continue; }
                if x == \"stop\" { break; }
                out += join(risky(x)?, join(\"-\", risky(x)?));
            }
            Ok(out)
        }",
    );
}

#[test]
fn reordered_fields_and_arguments_keep_earlier_values_live_on_error() {
    lowered(
        "struct E {}
        struct Pair { left: str, right: str }
        fn risky(s: str) -> str ! E { if s == \"\" { return Err(E {}); } s }
        fn join(a: Pair, b: str) -> str { a.left + b + a.right }
        fn compose(x: str, y: str) -> str ! E {
            Ok(join(b: x, a: Pair { right: y, left: risky(x)? }))
        }",
    );
}

#[test]
fn loops_and_patterns_own_their_values() {
    lowered(
        "enum E { A(str), B(str), C { x: int, y: List<int> } }
        fn text(e: E) -> str {
            match e {
                E::A(s) | E::B(s) if s != \"\" => s,
                E::C { x: 1..=9, y } => \"{y}\",
                E::C { x, .. } if x > 100 => return \"big\",
                _ => \"other\",
            }
        }
        fn first(xs: List<Option<int>>) -> int {
            let mut rest = xs;
            let found = loop {
                let Some(last) = rest.pop() else { break -1; };
                if let Some(n) = last { break n; }
            };
            while let Some(Some(n)) = rest.pop() {
                if n == 3 { continue; }
                if n == 4 { break; }
            }
            found
        }
        fn pairs(m: Map<str, (int, int)>) -> int {
            let mut sum = 0;
            for (_, (a, b)) in m { sum += a * b; }
            sum
        }",
    );
}

#[test]
fn an_item_that_get_reads_is_owned_once() {
    for (items, key) in [("List<str>", "int"), ("Map<str, str>", "str"), ("Map<int, float>", "int")]
    {
        lowered(&format!(
            "fn found<T>(items: List<T>, other: T) -> T {{ items.get(0).unwrap_or(other) }}
            fn early(items: {items}, key: {key}) -> str ! str {{
                match items.get(key) {{ Some(item) => \"{{item}}\", None => return Err(\"none\") }}
            }}
            fn needed(items: {items}, key: {key}) -> str ! str {{
                let item = items.get(key).or_error(\"none\")?;
                \"{{item}}\"
            }}
            fn turns(items: {items}, key: {key}) -> int {{
                let mut count = 0;
                while let Some(item) = items.get(key) {{
                    count += 1;
                    if count == 2 {{ continue; }}
                    if count > 3 {{ break; }}
                }}
                let Some(item) = items.get(key) else {{ return 0; }};
                if items.get(key) == Some(item) && items.get(key) != None {{ count }} else {{ 1 }}
            }}"
        ));
    }
    lowered(
        "fn byte(data: bytes) -> int { match data.get(3) { Some(0) => 1, Some(n) => n, None => 2 } }",
    );
}

#[test]
fn closures_and_changes_own_their_values() {
    lowered(
        "struct P { xs: List<int>, m: Map<str, List<int>> }
        fn change(mut p: P, k: str) { p.xs[0] = 5; p.m[k].push(p.xs.len()); p.m[k + \"2\"] = p.xs; p.xs[0] += 1; }
        fn use_it() -> int {
            let base = [1, 2];
            let k = \"a\";
            let add = (x: int) => { let inner = (y: int) => y + x + base.len(); inner(1) };
            let mut p = P { xs: base, m: [k: [1]] };
            change(mut p, k);
            let q = P { ...p, xs: base.map(add) };
            assert(q.xs != p.xs);
            [1].map(double).fold(0, (a, b) => a + b)
        }
        pure fn limited(a: int, b: int = 2) -> int
            requires a > 0 && b > 0
            ensures result >= a || result == b
        { if a > b { return a; } b }
        fn double(n: int) -> int { n * 2 }
        fn call() -> int { limited(b: 3, a: 1) + limited(1) }",
    );
}

#[test]
fn a_custom_iterator_is_called_by_address() {
    lowered(
        "struct Down: Iterate<int> { from: int, fn next(mut self) -> Option<int> {
            if self.from == 0 { return None; }
            self.from -= 1;
            Some(self.from)
        } }
        fn sum() -> int { let mut sum = 0; for n in (Down { from: 3 }) { sum += n; } sum }",
    );
}

#[test]
fn a_length_is_read_without_a_copy_of_the_collection() {
    let functions = lowered(
        "struct S { items: List<int>, data: bytes, text: str }
        fn f(s: S) -> int { if s.data.is_empty() { s.items.len() } else { s.text.byte_len() } }",
    );
    let function = functions
        .iter()
        .find(|function| function.names.iter().any(|(_, name)| &**name == "s"))
        .unwrap();
    let count =
        |is_wanted: fn(&Op) -> bool| function.code.iter().filter(|op| is_wanted(op)).count();
    assert_eq!(count(|op| matches!(op, Op::Length { .. })), 3);
    assert_eq!(count(|op| matches!(op, Op::Field { .. } | Op::Copy { .. } | Op::Call { .. })), 0);
}

#[test]
fn a_match_without_variables_reads_its_value_in_place() {
    let count = |arms: &str| {
        let functions = lowered(&format!(
            "enum Kind {{ A, B(int) }} struct S {{ kind: Kind, items: List<int> }}
            fn f(own: S) -> int {{ match own.kind {{ {arms} }} }}"
        ));
        let function = functions
            .iter()
            .find(|function| function.names.iter().any(|(_, name)| &**name == "own"))
            .unwrap();
        let copies = |op: &&Op| matches!(op, Op::Field { .. } | Op::TakeField { .. });
        function.code.iter().filter(copies).count()
    };
    assert_eq!(count("Kind::A => 1, _ => own.items.len()"), 0);
    assert_eq!(count("Kind::A if own.items.is_empty() => 1, _ => 2"), 0);
    assert_eq!(count("Kind::A => 1, Kind::B(n) => n"), 2);
}

#[test]
fn a_popped_item_needs_no_option() {
    let functions = lowered(
        "fn take(mut own_stack: List<str>) -> str {
            own_stack.pop();
            match own_stack.pop() { Some(item) => item, None => own_stack.last().unwrap_or(\"\") }
        }",
    );
    let is_take =
        |function: &&Function| function.names.iter().any(|(_, name)| &**name == "own_stack");
    let take = functions.iter().find(is_take).unwrap();
    let calls = take.code.iter().filter_map(|op| match op {
        Op::Call { callee, .. } => Some(callee),
        _ => None,
    });
    let calls: Vec<_> = calls.collect();
    assert!(matches!(calls[..], [Callee::Helper(Helper::Pop), Callee::Helper(Helper::Pop)]));
}

#[test]
fn only_the_last_use_of_a_variable_takes_its_value() {
    let all = |body: &str| {
        let functions = lowered(&format!(
            "fn size(items: List<int>) -> int {{ 0 }}
            fn f(items: List<int>, flag: bool) -> int {{ {body} }}"
        ));
        let ops = functions.iter().flat_map(|function| &function.code);
        ops.filter(|op| matches!(op, Op::Take { .. })).count()
    };
    let in_std = all("0");
    let count = |body: &str| all(body) - in_std;
    assert_eq!(count("size(items)"), 1);
    assert_eq!(count("size(items) + size(items)"), 1);
    assert_eq!(count("items.take(items.len() - 1).len()"), 1);
    assert_eq!(count("items.slice(..items.len() - 1).len()"), 1);
    assert_eq!(count("items.slice(..items.len() - 1).len() + items.len()"), 0);
    assert_eq!(count("if flag { size(items) } else { size(items) + 1 }"), 2);
    assert_eq!(count("let mut sum = 0; for _ in 0..3 { sum += size(items); } sum"), 0);
    assert_eq!(count("assert(size(items) == 1); 2"), 0);
}

#[test]
fn a_stored_closure_gives_its_value_away_unless_it_can_hold_a_resource() {
    let all = |body: &str| {
        let functions = lowered(&format!(
            "use std::fs::Writer;
            struct S {{ items: List<int>, file: Option<Writer> }}
            fn f(s: S) -> List<int> {{ {body} }}"
        ));
        let ops = functions.iter().flat_map(|function| &function.code);
        ops.filter(|op| matches!(op, Op::Take { .. })).count()
    };
    let in_std = all("[]");
    let count = |body: &str| all(body) - in_std;
    assert_eq!(count("let get = i => s.items[i]; [1].map(get)"), 1);
    assert_eq!(count("let get = i => if s.file == None { i } else { 0 }; [1].map(get)"), 0);
}

#[test]
fn a_nested_native_resource_keeps_its_owner_at_last_use() {
    for (leaf, keeps_owner) in [("Writer", true), ("str", false)] {
        // Declare each wrapper before the type in its field.
        let functions = lowered(&format!(
            "use std::fs::Writer;
            struct Outer {{ inner: Option<Middle> }}
            struct Middle {{ inner: Option<Leaf> }}
            struct Leaf {{ value: Option<{leaf}> }}
            fn wrap(nested_owner: Outer) -> List<Outer> {{ [nested_owner] }}"
        ));
        let (function, owner) = functions
            .iter()
            .find_map(|function| {
                let (slot, _) =
                    function.names.iter().find(|(_, name)| &**name == "nested_owner")?;
                Some((function, *slot))
            })
            .unwrap();
        let transfer = function.code.iter().find(
            |op| matches!(op, Op::Copy { from, .. } | Op::Take { from, .. } if *from == owner),
        );
        assert!(
            matches!(
                (keeps_owner, transfer),
                (true, Some(Op::Copy { .. })) | (false, Some(Op::Take { .. }))
            ),
            "{leaf}: {transfer:?}"
        );
    }
}

#[test]
fn a_closure_captures_only_the_fields_that_it_reads() {
    let captured = |body: &str| {
        let functions = lowered(&format!(
            "struct Inner {{ a: List<int>, b: List<int> }}
            struct S {{ inner: Inner, c: List<int> }}
            fn f(s: S) -> int {{ let g = () => {body}; g() }}"
        ));
        let function = functions
            .iter()
            .find(|function| function.names.iter().any(|(_, name)| &**name == "g"))
            .unwrap();
        let captures = function.code.iter().find_map(|op| match op {
            Op::Closure { captures, .. } => Some(captures.len()),
            _ => None,
        });
        let peeks = function.code.iter().filter(|op| matches!(op, Op::PeekField { .. })).count();
        (captures.unwrap(), peeks)
    };
    assert_eq!(captured("s.c.len()"), (1, 0));
    assert_eq!(captured("s.inner.a.len() + s.inner.a.len()"), (1, 1));
    assert_eq!(captured("s.inner.a.len() + s.inner.b.len()"), (2, 2));
    assert_eq!(captured("{ let all = s; all.c.len() + s.c.len() }"), (1, 0));
    assert_eq!(captured("{ let inner = s.inner; inner.a.len() + s.inner.b.len() }"), (1, 0));
    assert_eq!(captured("[1].map(i => s.inner.a.len() + i)[0]"), (1, 1));
}

#[test]
fn only_the_last_read_of_a_field_takes_its_value() {
    let all = |body: &str| {
        let functions = lowered(&format!(
            "struct S {{ items: List<int>, count: int = 0 }}
            fn change(mut items: List<int>) {{ items.push(1); }}
            fn f(s: S, flag: bool) -> S {{ {body} }}"
        ));
        let ops = functions.iter().flat_map(|function| &function.code);
        ops.filter(|op| matches!(op, Op::TakeField { .. })).count()
    };
    let in_std = all("s");
    let count = |body: &str| all(body) - in_std;
    assert_eq!(count("let items = s.items; S { items }"), 1);
    assert_eq!(count("let items = s.items; S { items, count: s.count }"), 1);
    assert_eq!(count("let items = s.items; S { ...s, items }"), 1);
    assert_eq!(count("S { ...s, items: s.items + [1] }"), 1);
    assert_eq!(count("let items = s.items; s"), 0);
    assert_eq!(count("let items = s.items; S { ...s, count: 1 }"), 0);
    assert_eq!(count("let mut t = s; let items = t.items; change(mut t.items); t"), 0);
    assert_eq!(count("for _ in 0..2 { let items = s.items; } S { items: [] }"), 0);
}

#[test]
fn the_variants_of_an_enum_share_their_words() {
    // They have twelve fields together, and at most four at a time.
    assert_eq!(
        objects(
            "enum Step { A(int, int, int, int), B(int, int, int, int), C(int, int, int, int) }
            fn main() {
                for n in 0..3 {
                    match step(n) {
                        Step::A(a, b, c, d) => print(a + b + c + d),
                        Step::B(a, b, c, d) => print(a * b * c * d),
                        Step::C(a, b, c, d) => print(a - b - c - d),
                    }
                }
            }
            fn step(n: int) -> Step {
                if n == 0 { return Step::A(n, 1, 2, 3); }
                if n == 1 { Step::B(n, 4, 5, 6) } else { Step::C(n, 7, 8, 9) }
            }"
        ),
        0
    );
}

#[test]
fn a_closure_that_is_only_called_has_no_object() {
    // With captured values, without them, as a copy, and with a record as the result.
    assert_eq!(
        objects(
            "fn main() {
                let start = [1, 2];
                let at = (i: int) => (start.len() + i, \"a\");
                let next = (i: int) => i + 1;
                let same = at;
                for i in 0..3 { let (n, text) = same(next(i)); print(n + text.char_count()); }
            }"
        ),
        0
    );
    // `map` and `map_err` call it here.
    assert_eq!(
        objects(
            "fn main() {
                let start = 1;
                let found = [1, 2].get(start).map(i => i + start);
                if found.is_some() && let Some(n) = found { print(n); }
                match pair(start).map_err(text => text.char_count() + start) {
                    Ok((n, m)) => print(n + m),
                    Err(n) => print(n),
                }
            }
            fn pair(n: int) -> (int, int) ! str { if n > 1 { Err(\"a\") } else { Ok((n, n)) } }"
        ),
        0
    );
    // Searches call their predicates in the caller, including an opened position or item.
    assert_eq!(
        objects(
            r#"fn main() {
                let start = 1;
                let data = b"abc";
                print(data.all(b => b > start));
                print(data.any(b => b == start));
                print(data.position(b => b < start).unwrap_or(-1));
                let items = data.to_list();
                print(items.all(b => b > start));
                print(items.any(b => b == start));
                print(items.position(b => b < start).unwrap_or(-1));
                print(items.find(b => b == start).unwrap_or(-1));
            }"#
        ),
        0
    );
    // Another function calls it, or it is not known which one it is.
    assert_eq!(
        objects(
            "fn main() { let start = 1; let add = (i: int) => i + start; print([1, 2].map(add).len()); }"
        ),
        1
    );
    assert_eq!(
        objects(
            "fn main() {
                let start = 1;
                let change = if start > 0 { (i: int) => i + start } else { (i: int) => i - start };
                print(change(1));
            }"
        ),
        2
    );
}

#[test]
fn an_option_of_the_runtime_that_nothing_needs_whole_has_no_object() {
    // The calls that give the word of the value, also in `std`.
    let opened = |end: &str| {
        let source = format!(
            "fn rest(text: str) -> Option<str> {{ text.strip_prefix(\"a\") }}
            fn main() {{ let found = rest(\"ab\"); {end} }}"
        );
        let functions = both_forms(&source).release;
        let is_opened = |op: &&Op| matches!(op, Op::Call { callee: Callee::Native(native), .. } if native.is_opened);
        functions.iter().flat_map(|function| &function.code).filter(is_opened).count()
    };
    let whole = opened("print([found].len());");
    assert_eq!(opened("if let Some(text) = found { print(text); }"), whole + 1);
}

#[test]
fn a_literal_list_with_negated_values_is_shared() {
    let Forms { dev, release, main } = both_forms(
        "const OFFSET: int = 11;
        fn main() { print([(-0f, -3), (-1.25f, -OFFSET)]); }",
    );
    let main = main.unwrap();
    let expected = Constant::List(Box::new([
        Constant::Tuple(Box::new([
            Constant::Float((-0.0_f64).to_bits()),
            Constant::Number("-3".into()),
        ])),
        Constant::Tuple(Box::new([
            Constant::Float((-1.25_f64).to_bits()),
            Constant::Number("-11".into()),
        ])),
    ]));
    for (mode, functions) in [("dev", dev), ("release", release)] {
        let entry = functions.iter().find(|f| f.id == main).unwrap();
        let lists: Vec<_> = entry
            .code
            .iter()
            .filter_map(|op| match op {
                Op::Constant { constant: list @ Constant::List(_), .. } => Some(list),
                _ => None,
            })
            .collect();
        assert_eq!(lists, [&expected], "{mode}");
    }
}

#[test]
fn a_single_character_lookup_emits_no_list_construction() {
    let forms = |lookup: &str| {
        let source = format!("fn main() {{ let text = \"é🎯\"; {lookup} }}");
        let Forms { dev, release, main } = both_forms(&source);
        let main = main.unwrap();
        [dev, release].map(|functions| {
            let entry = functions.iter().find(|f| f.id == main).unwrap();
            entry
                .code
                .iter()
                .filter_map(|op| match op {
                    Op::Call { callee: Callee::Native(native), .. } => {
                        Some((native.item, native.method))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    let options = |expr: &str, fallback: &str| {
        [
            forms(&format!("print([{expr}]);")),
            forms(&format!("print({expr}.unwrap_or({fallback}));")),
        ]
    };
    let char_options = |expr: &str| options(expr, r#""x""#);
    assert_eq!(char_options("text.chars().get(1)"), char_options("text.char_at(1)"));
    assert_eq!(char_options("text.chars().first()"), char_options("text.char_at(0)"));
    assert_eq!(options("text.to_bytes().get(1)", "0"), options("text.byte_at(1)", "0"));
    assert_eq!(forms("print(text.chars().len());"), forms("print(text.char_count());"));
    assert_eq!(forms("print(text.chars()[1]);"), forms("print(text);"));
    assert_eq!(forms("print(text.to_bytes()[1]);"), forms("print(text);"));
    assert_ne!(forms("let data = text.to_bytes(); print(data[1]);"), forms("print(text);"));
    assert_ne!(forms("let list = text.chars(); print(list[1]);"), forms("print(text);"));
    assert_ne!(forms(r#"print(text.chars().take(2).join("-"));"#), forms("print(text);"));
    assert_ne!(forms(r#"print(text.chars().slice(..2).join("-"));"#), forms("print(text);"));
    for source in [
        r#"print(text.chars().take(1).join(""));"#,
        r#"print(text.chars().slice(0..=1).join(""));"#,
        r#"print(text.chars().slice(1..).join(""));"#,
        "print(text.chars().all(c => c == text));",
        "print(text.chars().any(c => c == text));",
        "print(text.chars().count(c => c == text));",
        "for c in text.chars() { print(c); }",
        "for (_, c) in text.chars().enumerate() { print(c); }",
        "for (_, c) in text.chars().zip(text.chars()) { print(c); }",
    ] {
        assert_eq!(forms(source), forms("print(text);"));
    }
    assert_ne!(
        forms("let list = text.chars(); for c in list { print(c); }"),
        forms("print(text);")
    );
}

/// The objects that release code makes in `main` and all functions it calls.
fn objects(source: &str) -> usize {
    let Forms { release: functions, main, .. } = both_forms(source);
    let mut reached = vec![main.unwrap()];
    let (mut next, mut count) = (0, 0);
    while let Some(id) = reached.get(next).copied() {
        next += 1;
        for op in &functions.iter().find(|function| function.id == id).unwrap().code {
            match op {
                Op::Record { .. } | Op::Err { .. } | Op::Closure { .. } => count += 1,
                Op::Call { callee: Callee::Function(id), .. } if !reached.contains(id) => {
                    reached.push(*id);
                }
                _ => {}
            }
        }
    }
    count
}

#[test]
fn a_record_that_nothing_needs_whole_has_no_object() {
    let types = "struct Point { x: int, y: List<int> }
        enum Shape { Dot, Line(Point), Two { a: str, b: int } }";
    let count = |code: &str| objects(&format!("{types} {code}"));
    // As a result, also through two functions and with a `None`.
    assert_eq!(
        count(
            "fn point(n: int) -> Point { if n > 1 { return Point { x: n, y: [n] }; } Point { x: 1, y: [] } }
            fn other(n: int) -> Point { point(n + 1) }
            fn some(n: int) -> Option<(int, str)> { if n > 1 { Some((n, \"a\")) } else { None } }
            fn main() {
                let start = other(1);
                print(start.x + start.y.len());
                if let Some((n, text)) = some(start.x) { print(text.pad_start(n)); }
            }"
        ),
        0
    );
    // As an argument, and as a value with several variants.
    assert_eq!(
        count(
            "fn shape(n: int) -> Shape {
                if n == 0 { Shape::Dot } else if n == 1 { Shape::Two { a: \"a\", b: n } } else { Shape::Dot }
            }
            fn size(shape: Shape) -> int {
                match shape { Shape::Dot => 0, Shape::Two { a, b } => a.char_count() + b, Shape::Line(p) => p.x }
            }
            fn main() { let start = shape(1); print(size(start)); }"
        ),
        0
    );
    // `?` gives the error to a result of another type.
    assert_eq!(
        count(
            "fn point(n: int) -> Point ! str { if n > 1 { return Err(\"a\"); } Point { x: n, y: [] } }
            fn twice(n: int) -> (int, int) ! str { let p = point(n)?; (p.x, p.y.len()) }
            fn main() {
                let start = 1;
                match twice(start) { Ok((a, b)) => print(a + b), Err(text) => print(text) }
            }"
        ),
        0
    );
    // A list needs the object, and so does a function that is a value.
    assert_eq!(
        count(
            "fn main() { let start = Point { x: 1, y: [] }; let all = [start]; print(all.len()); }"
        ),
        1
    );
}

/// A value that shares the storage would make the change copy the whole list.
#[test]
fn a_value_that_nothing_needs_any_more_is_dropped_before_a_change() {
    let drops_before_change = |body: &str| {
        let functions = lowered(&format!(
            "struct Row {{ name: str, size: int }}
            fn app(mut rows: List<Row>, mut names: Map<int, List<int>>) {{ {body} }}"
        ));
        let before_change = |f: &Function| {
            let at = f.code.iter().position(|op| matches!(op, Op::ItemAddress { .. }))?;
            Some(f.code[..at].to_vec())
        };
        let code = functions.iter().find_map(before_change).unwrap();
        code.windows(2)
            .any(|pair| matches!(pair, [Op::Take { to, .. }, Op::Drop { slot }] if to == slot))
    };
    for body in [
        "let row = rows[0]; let size = row.size; rows[0].size = size + row.name.byte_len();",
        "match rows.get(0) { Some(row) if row.size > 1 => { rows[0].size = 1; } _ => {} }",
        "if let Some(row) = rows.get(0) { if row.name != \"\" { rows[0].size = 1; } }",
        "let list = names[1]; if list.len() > 2 { names[1][0] = 5; }",
    ] {
        assert!(drops_before_change(body), "{body}");
    }
    let needed_later = "let list = names[1]; names[1][0] = 5; print(\"{list}\");";
    assert!(!drops_before_change(needed_later));
}

#[test]
fn early_drops_cover_more_than_one_group_of_variables() {
    let mut body = String::new();
    for i in 0..70 {
        body.push_str(&format!(
            "let list{i} = names[{i}]; if list{i}.len() > 2 {{ print(\"long\"); }}"
        ));
    }
    let functions =
        lowered(&format!("fn app(mut names: Map<int, List<int>>) {{ {body} names[1][0] = 5; }}"));
    let function = functions.iter().find(|f| f.names.iter().any(|(_, n)| &**n == "list0")).unwrap();
    let mut events = function
        .code
        .windows(2)
        .take_while(|pair| !matches!(pair[0], Op::ItemAddress { .. }))
        .filter_map(|pair| match pair {
            [Op::Length { .. }, _] => Some(None),
            [Op::Take { from, to }, Op::Drop { slot }] if to == slot => Some(Some(*from)),
            _ => None,
        });
    for i in 0..70 {
        let name = format!("list{i}");
        let (slot, _) = function.names.iter().find(|(_, n)| **n == name).unwrap();
        assert_eq!(events.next(), Some(None), "length of {name}");
        assert_eq!(events.next(), Some(Some(*slot)), "early drop of {name}");
    }
    assert_eq!(events.next(), None);
}
