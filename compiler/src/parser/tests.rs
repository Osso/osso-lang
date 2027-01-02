use super::parse;
use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::span::Span;

/// A compact form of an expression that shows how it was grouped.
fn shape(source: &str, expr: &Expr) -> String {
    let inner = |expr: &Expr| shape(source, expr);
    match &expr.kind {
        ExprKind::Binary { operator, left, right } => {
            format!("({} {} {})", inner(left), operator.text(), inner(right))
        }
        ExprKind::Pipe { value, step } => format!("({} |> {})", inner(value), inner(step)),
        ExprKind::Try(value) => format!("{}?", inner(value)),
        ExprKind::Unary { operand, .. } => format!("(-{})", inner(operand)),
        ExprKind::Range { start, end, .. } => {
            let side = |side: &Option<Box<Expr>>| side.as_deref().map_or(String::new(), inner);
            format!("({}..{})", side(start), side(end))
        }
        ExprKind::Closure { body, .. } => format!("fn({})", inner(body)),
        ExprKind::Call { callee, args } => {
            let args: Vec<_> = args.iter().map(|arg| inner(&arg.value)).collect();
            format!("{}[{}]", inner(callee), args.join(" "))
        }
        _ => expr.span.text(source).to_string(),
    }
}

fn expression_shape(expression: &str) -> String {
    let source = format!("const X: int = {expression};");
    let parsed = parse(&source);
    assert_eq!(parsed.errors, [], "{expression}");
    let ItemKind::Const(constant) = &parsed.module.items[0].kind else { panic!("not a const") };
    shape(&source, &constant.value)
}

fn codes(source: &str) -> Vec<&'static str> {
    parse(source).errors.iter().map(|error| error.code).collect()
}

fn body_codes(body: &str) -> Vec<&'static str> {
    codes(&format!("fn main() {{ {body} }}"))
}

#[test]
fn only_a_single_mutable_name_can_copy_without_an_initializer() {
    assert!(body_codes("let mut x;").is_empty());
    for statement in ["let x;", "let mut x: int;", "let mut (x, y);", "let mut _;"] {
        assert_eq!(body_codes(statement), ["E0152"], "{statement}");
    }
}

#[test]
fn generic_close_before_equals_ends_the_type_span() {
    for ty in ["Option<int>", "Option<Option<int>>", "Option<int,>"] {
        let source = format!("const X: {ty}=None;");
        let parsed = parse(&source);
        assert_eq!(parsed.errors, [], "{source}");
        let ItemKind::Const(item) = &parsed.module.items[0].kind else { panic!() };
        assert_eq!(item.ty.span.text(&source), ty);
        assert_eq!(item.value.span.text(&source), "None");
    }
    assert_eq!(expression_shape("a>=b"), "(a >= b)");
}

#[test]
fn examples_parse() {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples");
    let mut count = 0;
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "osl") {
            let source = std::fs::read_to_string(&path).unwrap();
            let parsed = parse(&source);
            let name = path.display().to_string();
            let errors: String = parsed.errors.iter().map(|e| e.render(&name, &source)).collect();
            assert!(errors.is_empty(), "{errors}");
            assert!(!parsed.module.items.is_empty(), "{name} has no items");
            count += 1;
        }
    }
    assert!(count >= 10, "found only {count} examples");
}

#[test]
fn operators_group_by_precedence() {
    assert_eq!(expression_shape("1 + 2 * 3 - 4"), "((1 + (2 * 3)) - 4)");
    assert_eq!(expression_shape("a || b && c == d"), "(a || (b && (c == d)))");
    assert_eq!(expression_shape("-a.b * 2"), "((-a.b) * 2)");
    assert_eq!(expression_shape("0..n + 1"), "(0..(n + 1))");
}

#[test]
fn alias_errors_follow_the_result_type() {
    for ty in ["A | int ! B", "int ! A | B ! C"] {
        let source = format!("type U = {ty}; type V = int;");
        let parsed = parse(&source);
        assert_eq!(parsed.errors.len(), 1);
        let error = &parsed.errors[0];
        assert_eq!(error.code, "E0100");
        assert_eq!(error.span.text(&source), "!");
        assert!(error.help.as_deref().unwrap().contains("T ! A | B"));
        assert_eq!(parsed.module.items.len(), 1);
    }
    assert!(codes("type Errors = A | B; type Result = int ! A | B;").is_empty());
}

#[test]
fn a_method_after_an_integer_can_follow_a_comment() {
    let calls = "a.0. // text\n f(); 12. // first\n // second\n bit_or(1); 3. abs();";
    assert_eq!(body_codes(calls), [""; 0]);
    assert_eq!(body_codes("b(1.); b(2. // note\n + 3);"), ["E0002"; 2]);
}

#[test]
fn pipes_take_whole_steps() {
    assert_eq!(expression_shape("a + b |> f(_)? |> g(db, _)"), "(((a + b) |> f[_]?) |> g[db _])");
    assert_eq!(expression_shape("x => x |> f(_)"), "fn((x |> f[_]))");
}

#[test]
fn a_brace_after_a_head_opens_the_body() {
    assert_eq!(body_codes("if a == b { c(); } match x { y => z, }"), [""; 0]);
    assert_eq!(body_codes("if a == (B { c: 1 }) { d(); }"), [""; 0]);
}

#[test]
fn pipe_steps_need_exactly_one_hole() {
    assert_eq!(body_codes("a |> f;"), ["E0141"]);
    assert_eq!(body_codes("a |> f(_, _);"), ["E0142"]);
    assert_eq!(body_codes("f(_);"), ["E0147"]);
    assert_eq!(body_codes("f(_ => 1);"), [""; 0]);
    assert_eq!(codes("type F = A | B; fn f() {}"), [""; 0]);
    assert_eq!(body_codes("let f = a | b;"), ["E0101"]);
    assert_eq!(body_codes("match a { Some([\"x\", [b]]) => 1, _ => 2, }"), ["E0156"]);
    assert_eq!(body_codes("match a { 1 => x = 2, _ => f(y => x += y), }"), ["E0155", "E0155"]);
    assert_eq!(
        body_codes("match a { b if let Some(c) = d => c, e if f && let g = h => 1, }"),
        ["E0163"; 2]
    );
    assert_eq!(
        body_codes("let Some(a) = b && let Some(c) = d && e else { return; }; let f = a && c;"),
        ["E0167"]
    );
    assert_eq!(codes("struct A { fn f() {} pub x: int, }"), ["E0164"]);
    assert_eq!(codes("enum A { B, fn f() {} C, }"), ["E0164"]);
    assert_eq!(codes("trait A { fn f(); x: int, }"), ["E0100"]);
    assert_eq!(body_codes("a |> f(x => g(_));"), ["E0141", "E0147"]);
    assert_eq!(body_codes("f(x => { x }.g()); f(x => { x } + 1);"), ["E0160", "E0160"]);
    assert_eq!(body_codes("f(x => ({ x }.g())); f(x => { x });"), [""; 0]);
}

#[test]
fn a_wrong_number_of_braces_gives_one_error() {
    let methods = "    fn two(self) -> int {\n        2\n    }\n}\nfn main() {}\n";
    let open = format!(
        "struct S {{\n    fn one(self) {{\n        if a {{\n            b();\n    }}\n\n{methods}"
    );
    assert_eq!(codes(&open), ["E0100"]);
    let closed =
        format!("struct S {{\n    fn one(self) {{\n        a();\n    }}\n    }}\n\n{methods}");
    assert_eq!(codes(&closed), ["E0134"]);
    let number = format!(
        "struct S {{\n    fn one(self) {{\n        a(); }}\n        2\n    }}\n\n{methods}"
    );
    assert_eq!(codes(&number), ["E0100"]);
}

#[test]
fn declaration_indentation_distinguishes_unclosed_bodies_from_nested_functions() {
    let missing_brace_help = "the `{` in line 1 has no `}`";
    let cases = [
        ("    fn next() {}\n", "fn", "the function before this one has no end", missing_brace_help),
        (
            "    test \"next\" {}\n",
            "test",
            "the block before this test has no end",
            missing_brace_help,
        ),
        (
            "        fn next() {}\n    }\n",
            "fn",
            "expected an expression, found `fn`",
            "write a closure: `x => x + 1` or `(a, b) => { ... }`",
        ),
    ];
    for head in ["    fn outer() {", "    test \"outer\" {", "    fn first() {} fn second() {"] {
        for (tail, keyword, message, help) in cases {
            let source = format!("{head}\n        let value = 1;\n{tail}");
            let start = source.rfind(keyword).unwrap();
            let span = Span::new(start, start + keyword.len());
            let expected = Diagnostic::new("E0100", span, message).help(help);
            assert_eq!(parse(&source).errors, [expected], "{source}");
        }
    }
}

#[test]
fn an_open_brace_has_its_line_in_the_help() {
    for (source, line) in [
        ("fn a() {\n    if b {\n        c();\n}\n\nfn d() {\n}\n", 2),
        ("fn a() {\n    if b {\n        c(\"{d} }}\");\n}\n", 2),
        ("fn a() {\n    match b {\n        1 => {{\n            c();\n        }\n    }\n}\n", 3),
        ("fn a() {\n    b();\n", 1),
        ("fn a() {\n    if b {\n        c();\n    else {\n        d();\n    }\n}\n", 2),
        ("fn a() -> int {\n    if b {\n        1\n    else {\n        2\n    }\n}\n", 2),
        ("fn a() {\n    if b {\n        if c {}\n    else if d {\n    }\n}\n", 2),
        ("struct S {\n    n: int,\n\nfn a() {\n    b();\n}\n", 1),
    ] {
        let errors = parse(source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        let help = format!("the `{{` in line {line} has no `}}`");
        assert_eq!(errors[0].help, Some(help), "{source}: {errors:?}");
    }
}

#[test]
fn repeated_missing_braces_have_distinct_lines_in_the_help() {
    let source = "fn first() {
    if true {
        print(1);
}
fn second() {
    print(2);
fn main() {}
fn last() {
    print(3);
";
    let errors = parse(source).errors;
    let diagnostics: Vec<_> =
        errors.iter().map(|error| (error.code, error.help.as_deref())).collect();
    assert_eq!(
        diagnostics,
        [
            ("E0100", Some("the `{` in line 2 has no `}`")),
            ("E0100", Some("the `{` in line 5 has no `}`")),
            ("E0100", Some("the `{` in line 8 has no `}`")),
        ]
    );
}

#[test]
fn a_recovered_method_does_not_close_its_type() {
    let source = "struct X {\n    fn first() {\n        print(1);\n    fn next() {}\n";
    let errors = parse(source).errors;
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0].help.as_deref(), Some("the `{` in line 2 has no `}`"));
    assert_eq!(errors[1].help.as_deref(), Some("the `{` in line 1 has no `}`"));
}

#[test]
fn rust_habits_name_the_replacement() {
    assert_eq!(body_codes("let a = [0; 5]; let b = f([[1]; n + 1]);"), ["E0100"; 2]);
    assert_eq!(codes("fn f(&self) {}"), ["E0111", "E0134"]);
    assert_eq!(codes("fn f(a: &mut int) {}"), ["E0111"]);
    assert_eq!(codes("struct A {} impl A { fn f(self) {} }"), ["E0137"]);
    assert_eq!(codes("struct A {} impl A: Eq {}"), ["E0137"]);
    assert_eq!(codes("#[derive(Debug, Clone)] struct A {}"), ["E0136"]);
    assert_eq!(codes("#[Derive(Reflect)] struct A {}"), ["E0136"]);
    assert_eq!(codes("mod tests;"), ["E0133"]);
    assert_eq!(codes("use a::*;"), ["E0130"]);
    assert_eq!(codes("use a::{self, b};"), ["E0161"]);
    assert_eq!(body_codes("println!(\"x\");"), ["E0149"]);
    assert_eq!(
        body_codes("let c = Channel::<int>::new(); let d = Channel<int>::new();"),
        ["E0162"; 2]
    );
    assert_eq!(body_codes("let c = parse::<int>(a); let d = a < b;"), [""; 0]);
    assert_eq!(body_codes("let c = parse<int>(a); a.get<List<b::C>>();"), ["E0162"; 2]);
    // Each `mut` of a closure once, and nothing after it.
    assert_eq!(body_codes("let f = (mut a: int, mut b: int) => a + b; f(1, 2);"), ["E0100"; 2]);
    assert_eq!(body_codes("f(a < b, c > (d)); let e = a < b && c > (d);"), [""; 0]);
    assert_eq!(body_codes("let a = (b += 1);"), ["E0100"]);
    assert_eq!(body_codes("unsafe { f(); }")[..1], ["E0150"]);
    assert_eq!(body_codes("f(P { a: 1, ...p }.a);"), ["E0150"]);
    assert_eq!(body_codes("f(P { ..p, a: 1 }.a);"), ["E0150"]);
    assert_eq!(body_codes("f([1, ...a, ...b]); f([...a]);"), ["E0150"; 3]);
    assert_eq!(body_codes("if let Some(x) = a && x > 1 && (b || c) { f(); }"), [""; 0]);
    assert_eq!(body_codes("if a || b && let Some(x) = c { f(); }"), ["E0157"]);
    assert_eq!(body_codes("if let Some(x) = c || b { f(); }"), ["E0157"]);
    assert_eq!(body_codes("for x in P { ...p, a: 1 }.all() { f(); }"), ["E0158"]);
    assert_eq!(body_codes("if p == Point { a: 1 } { f(); }"), ["E0158"]);
    assert_eq!(body_codes("if p == P { a: n } { f(); }"), ["E0158"]);
    assert_eq!(body_codes("if p == Point {} { f(); }"), ["E0158"]);
    assert!(body_codes("if p == LIMIT {} { f(); }").is_empty());
    assert_eq!(body_codes("match P { a: [1] }.a { x => f(), }"), ["E0158"]);
    assert_eq!(codes("fn f(n: int) -> P ensures result == P { a: n } { P { a: n } }"), ["E0158"]);
    assert_eq!(body_codes("match LIMIT { a: List<int> => f(), b => g(), }"), [""; 0]);
    assert_eq!(body_codes("if p == Color::Red { [:] } else { [:] }"), [""; 0]);
    assert_eq!(body_codes("f(return { a });"), [""; 0]);
    assert_eq!(body_codes("f(\"a{}b{ }\");"), ["E0159", "E0159"]);
    assert_eq!(body_codes(r#"f("[0-9]{4}", r"[0-9]{4}", "{{4}}", "\u{4}{n}{4 + n}");"#), ["E0169"]);
    assert_eq!(body_codes("match LIMIT { a: Point => f(), }"), [""; 0]);
    assert_eq!(body_codes("let a = &b;"), ["E0111"]);
    assert_eq!(body_codes("let a = b as c;"), ["E0144"]);
    assert_eq!(body_codes("let a = |x| x;"), ["E0140"]);
}

#[test]
fn a_wrong_value_in_a_string_names_the_way_to_write_a_brace() {
    for text in
        ["{a b}", "{1 +}", "{a:>8}", "{ a: {b} }", r"\n{ a: 1 }", "{ \"a\": 1 }", r"{\n a = 1\n}"]
    {
        let parsed = parse(&format!("fn f() {{ print(\"{text}\"); }}"));
        assert_eq!(parsed.errors.len(), 1, "{text}");
        let help = parsed.errors[0].help.as_deref().unwrap_or_default();
        assert!(help.contains("for a brace, write `{{`"), "{text}: {help}");
    }
}

#[test]
fn code_in_a_string_gets_a_raw_string() {
    for text in
        ["int f() { return 1; }", ".x { color: red }", "a {} b { c; d } { e: 1 }", "a${x_${y}}b"]
    {
        let source = format!("fn f() {{ let a = \"{text}\"; }}");
        let parsed = parse(&source);
        assert_eq!(parsed.errors.len(), 1, "{text}");
        let fix = parsed.errors[0].fix.as_ref().unwrap();
        assert_eq!((fix.replacement.as_str(), fix.span.start), ("r", 17), "{text}");
        let fixed = source.replace("a = \"", "a = r\"");
        assert!(parse(&fixed).errors.is_empty(), "{text}");
    }
}

#[test]
fn an_escaped_quote_in_a_value_is_the_error() {
    let help = |source: &str| parse(source).errors.remove(0).help.unwrap_or_default();
    for text in [r#"{a.join(\", \")}"#, r#"x {b} {map[\"a\"]}"#] {
        let help = help(&format!("fn f() {{\n    g(\"{text}\");\n}}"));
        assert!(help.contains("without `\\`"), "{text}: {help}");
    }
    for text in [r#"{\"a\": 1}"#, r#"{a: \"b\"}"#] {
        let help = help(&format!("fn f() {{\n    g(\"{text}\");\n}}"));
        assert!(!help.contains("without `\\`"), "{text}: {help}");
    }
}

#[test]
fn an_open_brace_in_a_string_is_the_error() {
    let fix = |source: &str| {
        let error = parse(source).errors.remove(0);
        assert_eq!((error.code, error.message.contains("starts a value")), ("E0003", true));
        error.fix.map(|fix| fix.replacement)
    };
    assert_eq!(fix("fn f() { g(\"{\"); }"), Some("r".into()));
    assert_eq!(fix("fn f() { g(\"if a {\"); }"), Some("r".into()));
    assert_eq!(fix("fn f() { g(\"a {name\"); }"), None);
    assert_eq!(fix("fn f() {\n    g(\"{\\\"a\\\": 1}\");\n}"), None);
}

#[test]
fn self_with_a_type_loses_the_type() {
    let source = "struct S { a: int, fn f(self: S, b: int) {} fn g(mut self: S) {} }";
    let errors = parse(source).errors;
    let texts: Vec<_> = errors.iter().map(|e| e.fix.as_ref().unwrap().span.text(source)).collect();
    assert_eq!(texts, [": S", ": S"]);
    assert_eq!(codes("fn f(self: S, b: int) {}"), ["E0134", "E0100"]);
}

#[test]
fn bit_operators_name_the_method() {
    for (operator, method) in [
        ("&", "bit_and"),
        ("|", "bit_or"),
        ("^", "bit_xor"),
        ("<<", "shift_left"),
        (">>", "shift_right"),
    ] {
        let parsed = parse(&format!("fn f() {{ g(a {operator} b); }}"));
        let help = parsed.errors[0].help.clone().unwrap_or_default();
        assert!(help.contains(method), "{operator}: {help}");
    }
}

#[test]
fn a_format_in_a_text_names_the_methods() {
    let parsed = parse("fn f() { g(\"{a:>10}\"); }");
    assert!(parsed.errors[0].help.clone().unwrap().contains("pad_start(8)"));
}

#[test]
fn a_struct_without_braces_has_a_fix() {
    let error = &parse("struct Refused;").errors[0];
    assert_eq!(error.fix.as_ref().map(|fix| &*fix.replacement), Some(" {}"));
}

/// These words have a meaning only at the place where Rust has them.
#[test]
fn types_in_brackets_have_a_fix() {
    let source = "fn f(a: Map[str, int]) {}";
    let error = parse(source).errors.remove(0);
    assert_eq!(error.fix.as_ref().unwrap().replacement, "<str, int>");
    assert_eq!(codes("fn f(a: List[List[int]]) -> List[int] {}"), ["E0100"; 3]);
}

#[test]
fn a_fix_at_another_place_names_the_place() {
    let source = "fn f(self) {\n    self.g()\n}";
    let error = Diagnostic::new("E0408", Span::new(17, 21), "`self` is not mutable");
    let text = error.fix(Span::new(5, 5), "mut ").render("main.osl", source);
    assert!(text.ends_with("fix: insert `mut ` at 1:6\n"), "{text}");
}

#[test]
fn rust_words_can_be_names() {
    assert_eq!(codes("struct dyn { x: int } fn f(d: dyn) -> dyn { d }"), [""; 0]);
    assert_eq!(codes("#[derive { x: 1 }] struct A {}"), [""; 0]);
    assert_eq!(body_codes("let a = unsafe { x: 1 }; a.await;"), [""; 0]);
    assert_eq!(codes("fn f(d: dyn Show) {}"), ["E0110"]);
    assert_eq!(
        codes("fn f(g: Fn(int) -> int, h: pure fn(int), i: func(int): int) {}"),
        ["E0168"; 4]
    );
    assert_eq!(codes("fn f(g: (a: int) => int) {}"), ["E0168"; 3]);
    assert_eq!(codes("fn f(g: (int, str) => int, h: fn(a: int) -> int) {}"), ["E0168"; 3]);
    assert_eq!(codes("fn f(g: fn(int), h: (int, int)) -> fn(int) -> int {}"), [""; 0]);
}

#[test]
fn test_is_a_name_inside_other_items() {
    assert_eq!(codes("fn test(test: int) -> int { test + 1 } test \"one\" { test(1); }"), [""; 0]);
    let two = parse("fn f( { } test \"a\" { assert(true); } fn g() {}");
    assert_eq!((two.errors.len(), two.module.items.len()), (1, 2));
}

#[test]
fn a_keyword_is_not_a_name() {
    let help = |source: &str| parse(source).errors[0].help.clone().unwrap_or_default();
    assert_eq!(help("fn f() { let match = 1; }"), "`match` is a keyword; use another name");
    assert_eq!(help("fn loop() {}"), "`loop` is a keyword; use another name");
    // A later use is the same mistake.
    assert_eq!(codes("fn f() { let loop = 1; g(loop.a); g(\"{loop}\"); g(loop + 1); }"), ["E0100"]);
    assert_eq!(codes("fn f() { let loop = 1; g(loop); let y = ; }"), ["E0100"; 2]);
    let ty = |value: &str| help(&format!("const A = {value};"));
    assert_eq!(ty("[[-0.5f]]"), "write the type: `A: List<List<float>> = ...`");
    assert_eq!(ty("[\"a\": 1]"), "write the type: `A: Map<str, int> = ...`");
    let raw = "a raw string ends with as many `#` as it starts with: `r#\"...\"#`";
    assert_eq!(help("fn f() { g(r\"}\"#); }"), raw);
    assert_eq!(help("fn f() { g(r#\"a\"##); }"), raw);
    assert_eq!(help("fn f() { let a = b ** 2; }"), "write `a.pow(b)`");
    let division = help("fn f() {\n    let a = b // 2;\n    print(a);\n}");
    assert!(division.contains("`//` starts a comment"), "{division}");
    assert_eq!(
        help("fn f() { let (mut a, b) = c; }"),
        "bind `a` without `mut`, then write `let mut a;`"
    );
    assert_eq!(
        codes("fn f() { let (mut a, mut b) = c; for mut d in e {} let y = ; }"),
        ["E0100"; 4]
    );
    assert!(help("fn f(g: fn(mut int)) {}").contains("function value cannot have `mut`"));
}

#[test]
fn misplaced_parameter_mut_edits_keep_comments_and_other_parameters() {
    let source =
        "fn f(items: mut List<int>, mut n: mut int, s: &mut str, k: & // keep\nmut int) {}";
    let errors = parse(source).errors;
    let codes: Vec<_> = errors.iter().map(|error| error.code).collect();
    assert_eq!(codes, ["E0100", "E0100", "E0111", "E0111"]);
    let mut fixed = source.to_string();
    for error in errors.into_iter().rev() {
        let fix = error.fix.unwrap();
        fixed.replace_range(fix.span.start as usize..fix.span.end as usize, &fix.replacement);
    }
    assert_eq!(
        fixed,
        "fn f(mut items: List<int>, mut n: int, mut s: str, mut k:  // keep\n int) {}"
    );
    assert!(parse(&fixed).errors.is_empty());
    assert!(parse("fn f(g: fn(mut int)) {}").errors[0].fix.is_none());
}

#[test]
fn an_arm_without_a_comma_has_a_fix_and_hides_nothing() {
    let source = "fn f() { match n {\n1 => a\n2 => b\n_ => c\n}; let x = ; }";
    let errors = parse(source).errors;
    let fixes: Vec<_> =
        errors.iter().map(|e| e.fix.as_ref().map(|fix| &*fix.replacement)).collect();
    assert_eq!(fixes, [Some(","), Some(","), None], "{errors:?}");
}

#[test]
fn an_arm_ends_at_the_brace_of_its_block() {
    for next in ["(2, _)", "-1"] {
        let arms = format!("1 => if a {{ 1 }} else {{ 2 }} {next} => 3, _ => 4");
        assert_eq!(body_codes(&format!("match b {{ {arms} }}")), Vec::<&str>::new());
    }
    let source = "fn f() { match b { 1 => if a { 1 } else { 2 } + 1, _ => 4 } }";
    let about_blocks = parse(source).errors[0].help.clone().unwrap_or_default();
    assert!(about_blocks.contains("put the block in `(...)`"), "{about_blocks}");
}

#[test]
fn a_separator_has_one_error() {
    assert_eq!(codes("struct A { fn f(self) {}; fn g(self) {} }"), ["E0100"]);
    assert_eq!(codes("trait T { ; }"), ["E0100"]);
}

#[test]
fn one_run_reports_independent_errors() {
    let source = "fn a() { let x = ; let y = 1 let z = 2; } fn b( {} fn c() { 1 < 2 < 3 }";
    let parsed = parse(source);
    let codes: Vec<_> = parsed.errors.iter().map(|error| error.code).collect();
    assert_eq!(codes, ["E0100", "E0101", "E0100", "E0143"]);
    assert_eq!(parsed.module.items.len(), 2);
}

#[test]
fn interpolations_are_parsed_in_place() {
    let source = r#"const X: str = "a {b.f("}}")} {{c}} {d + 1}";"#;
    let parsed = parse(source);
    assert_eq!(parsed.errors, []);
    let ItemKind::Const(constant) = &parsed.module.items[0].kind else { panic!("not a const") };
    let ExprKind::String(parts) = &constant.value.kind else { panic!("not a string") };
    let parts: Vec<_> = parts
        .iter()
        .map(|part| match part {
            StringPart::Text(span) => span.text(source),
            StringPart::Value(value) => value.span.text(source),
        })
        .collect();
    assert_eq!(parts, ["a ", r#"b.f("}}")"#, " {{c}} ", "d + 1"]);
}

#[test]
fn a_wrong_character_outside_an_interpolation_does_not_hide_its_error() {
    let source = r#"fn main() { let z = §; print("{;}"); }"#;
    let errors = parse(source).errors;
    let diagnostics: Vec<_> =
        errors.iter().map(|error| (error.code, error.span, error.help.as_deref())).collect();
    let wrong_character = source.find('§').unwrap();
    let semicolon = source.find("{;}").unwrap() + 1;
    assert_eq!(
        diagnostics,
        [
            ("E0001", Span::new(wrong_character, wrong_character + '§'.len_utf8()), None),
            ("E0100", Span::new(semicolon, semicolon + 1), Some(crate::lexer::BRACE_HELP)),
        ]
    );
}

#[test]
fn a_wrong_character_in_an_interpolation_hides_only_the_adjacent_error() {
    let source = r#"fn main() { print("{@;}"); print("{;}"); let z = ; }"#;
    let errors = parse(source).errors;
    let locations: Vec<_> =
        errors.iter().map(|error| (error.code, error.span.start as usize)).collect();
    let wrong_character = source.find('@').unwrap();
    let later_interpolation = source.find("{;}").unwrap() + 1;
    let later_statement = source.rfind(';').unwrap();
    assert_eq!(
        locations,
        [("E0001", wrong_character), ("E0100", later_interpolation), ("E0100", later_statement)]
    );
}

#[test]
fn wrong_escapes_are_reported() {
    assert_eq!(body_codes(r#"print("a\q"); print(b"\x4"); print("\xff");"#), ["E0004"; 3]);
    assert_eq!(body_codes(r#"match a { "\q" => 1, _ => 2 }"#), ["E0004"]);
    let message = parse(r#"fn f() { print("caf\u00e9"); }"#).errors.remove(0).message;
    assert_eq!(message, r"write a character as `\u{e9}`");
    assert_eq!(body_codes(r#"print("\u{e9} \\ {a}"); print(b"\xff");"#), [""; 0]);
    assert_eq!(body_codes(r#"match a { "\u{7}" | "{{x}}" => 1, _ => 2 }"#), [""; 0]);
    assert_eq!(body_codes(r#"match a { "{b}" => 1, "}" => 2, _ => 3 }"#), ["E0120", "E0148"]);
    for open in
        ["print(\"é", "print(b\"é", "print(\"", "match a { \"é", "print(\"\\", "print(\"{\""]
    {
        assert_eq!(codes(&format!("fn main() {{ {open}\n b\"; }}")), ["E0003"], "{open}");
    }
    let help = |body: &str| {
        let error = parse(&format!("fn main() {{ {body} }}")).errors.remove(0);
        error.help.unwrap_or_default()
    };
    assert!(help(r#"print("{name: 2}")"#).ends_with(r##"a raw string `r#"..."#`"##));
    assert!(help(r#"print("{name:>8}")"#).starts_with("use a method"));
    assert!(help(r#"print("a }")"#).starts_with("a raw string"));
    assert!(help("print(b\"a\nb\")").ends_with("write `r\"...\".to_bytes()`"));
}

#[test]
fn raw_bytes_get_one_error_and_an_edit_to_a_raw_string() {
    for raw in ["r\"a\\d\"", "r\"a\nb\"", "r#\"a\n\"b\"\n\"#", "r##\"{\"#\"##"] {
        let errors = parse(&format!("fn main() {{ print(b{raw}); }}")).errors;
        let [error] = &errors[..] else { panic!("{raw}: {errors:?}") };
        assert_eq!((error.code, &*error.message), ("E0003", "bytes have no raw form"), "{raw}");
        let fix = error.fix.as_ref().expect("the error has an edit");
        assert_eq!(fix.replacement, format!("{raw}.to_bytes()"));
        assert_eq!(codes(&format!("fn main() {{ print({}); }}", fix.replacement)), [""; 0]);
    }
    assert_eq!(codes("fn main() { print(br#\"a\"); }"), ["E0003"]);
}

#[test]
fn hex_escapes_require_ascii_digits() {
    for literal in
        [r#""\x+4""#, r#""\u{+41}""#, r#"b"\x+4""#, r#"b"\u{+41}""#, r#""\u{}""#, r#""\u{４}""#]
    {
        assert_eq!(body_codes(&format!("print({literal});")), ["E0004"], "{literal}");
    }
    assert_eq!(body_codes(r"print(b'\x+4');"), ["E0002"]);
    assert_eq!(
        body_codes(r#"print("\x4a\u{E9}"); print(b"\xFf\u{E9}"); print(b'\xFf');"#),
        [""; 0]
    );
}

#[test]
fn a_fix_renders_with_its_position() {
    let source = "fn main() {\n    let a = 1\n    print(a);\n}\n";
    let parsed = parse(source);
    let expected = "error[E0101]: expected `;`, found a name\n --> main.osl:2:14\n2 |     let a = 1\n  |              ^\nfix: insert `;`\n";
    assert_eq!(parsed.errors.len(), 1);
    assert_eq!(parsed.errors[0].render("main.osl", source), expected);
}

#[test]
fn a_habit_of_another_language_names_the_osso_form() {
    for (source, text) in [
        ("fn f(x) {}", "`x: int`"),
        ("fn f(x, y: int) {}", "`x: int`"),
        ("const X = 1;", "`X: int = ...`"),
        ("const X = \"a\";", "`X: str = ...`"),
        ("const X = [1];", "`X: List<int> = ...`"),
        ("enum Q { A = 1 }", "a variant has no number"),
        ("fn f() -> int throws E { 1 }", "`-> int ! IoError`"),
        ("fn f<A>(a: A) where A: Show {}", "`fn name<T: Trait>(value: T)`"),
        ("fn f(...xs: int) {}", "take a `List<T>`"),
        ("fn f() { g(fn(x) { x }); }", "write a closure"),
        ("use ./shape;", "`use project::module;`"),
        ("use \"shape\";", "`use project::module;`"),
        ("use a::b as c;", "`module::name`"),
        ("pub use a::b;", "remove `pub`"),
        ("#[test] fn a() {}", "`test \"name\""),
        ("struct Q { #[Json(name = \"b\")] a: int }", "`#[Name { field: value }]`"),
        (
            "fn f(x: int) -> int { x } requires x > 0",
            "`fn f(x: int) -> int requires x > 0 { ... }`",
        ),
        ("fn f(x: int) requires x > 0, x < 5 {}", "requires x > 0 requires x < 5"),
        ("fn f(x: int) requires (x > 0) -> int { x }", "requires x > 0 requires x < 5"),
        ("fn f() { g(xs[0:1]); }", "`list.slice(0..n)`"),
        ("fn f() { g(1 if a else 2); }", "`if condition { a } else { b }`"),
        ("fn f() { g([x for x in xs]); }", "`list.map(x => ...)`"),
        ("fn f(x: [int]) {}", "`List<T>`"),
        ("fn f() { x := 1; }", "`let name = value;`"),
        ("fn f() { int x = 1; }", "`let name = value;`"),
        ("fn f() { let a, b = c; }", "`let (a, b) = ...;`"),
        ("fn f() { if a b(); }", "in braces"),
        ("fn f() { for (let i = 0; i < 3; i += 1) {} }", "`for i in 0..n { ... }`"),
        ("fn f() { for x of xs {} }", "`for x in values { ... }`"),
        ("fn f() { g(a <> b); }", "`!=`"),
        ("fn f() { ++x; }", "`n += 1`"),
        ("fn f() { g(.5); }", "`0.5`"),
        ("fn f() { do {} while a; }", "`loop { ... if !condition { break; } }`"),
    ] {
        let help = parse(source).errors[0].help.clone().unwrap_or_default();
        assert!(help.contains(text), "{source}: {help}");
    }
}

#[test]
fn a_range_pattern_has_its_last_number() {
    let error = |arm: &str| {
        let errors = parse(&format!("fn f(n: int) {{ match n {{ {arm} => 1, _ => 2 }}; }}")).errors;
        assert_eq!(errors.len(), 1, "{errors:?}");
        errors.into_iter().next().unwrap()
    };
    assert_eq!(error("-9..1_000").fix.unwrap().replacement, "..=999");
    assert_eq!(error("0..-4").fix.unwrap().replacement, "..=-5");
    assert!(error("7..").help.unwrap().contains("`n if n >= 7 => ...`"));
}

#[test]
fn a_pattern_names_each_value() {
    let errors = parse("fn f(n: Shape) { match n { Shape::Box(..) => 1, _ => 2 }; }").errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].help.as_ref().unwrap().contains("`Name(_, _)`"));
}

#[test]
fn one_mistake_gives_one_error_and_hides_no_other() {
    for body in [
        "static X: int = 1;",
        "let x = true ? 1 : 2;",
        "let x = 7 ^ 1;",
        "let x = `a${1}`;",
        "match 1 { case 1: print(1) }",
        "try { print(1); } catch (e) {}",
        "if (true) print(1);",
        "print((1;",
        "if true { print(1; }",
        "print(1));",
    ] {
        let source = format!("fn f() {{\n{body}\nlet y = ;\n}}\nfn g() {{ let z = ; }}");
        let errors = parse(&source).errors;
        let rest = source.len() - "let y = ;\n}\nfn g() { let z = ; }".len();
        let is_later = errors.iter().map(|error| error.span.start as usize >= rest);
        assert_eq!(is_later.collect::<Vec<_>>(), [false, true, true], "{body}: {errors:?}");
    }
}

#[test]
fn spaces_do_not_turn_a_decimal_count_into_an_interpolation() {
    for count in [" 4", "4 ", "\t40 "] {
        let source = format!(r#"fn f() {{ print("x{{{count}}}"); }}"#);
        let errors = parse(&source).errors;
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, "E0169");
        assert_eq!(errors[0].fix.as_ref().unwrap().replacement, format!("{{{{{count}}}}}"));
    }
}

#[test]
fn a_nested_text_is_not_a_pair_of_brace_strings() {
    for text in [r#""text""#, r##"r#"text"#"##, r#""""#] {
        let source = format!(r#"fn f() {{ print("before {{{text}}} after"); }}"#);
        let errors = parse(&source).errors;
        assert_eq!(errors.len(), 1, "{source}");
        assert_eq!(errors[0].code, "E0169");
        assert!(errors[0].fix.is_none());
        assert!(errors[0].help.is_some());
    }
}

#[test]
fn two_braces_in_quotes_are_not_one_string() {
    let source =
        r#"fn f() { g(["{", "}"], a == "{" || a == "}", a != "{" && a != "}", "{" + "}"); }"#;
    let errors = parse(source).errors;
    let fixes: Vec<_> =
        errors.iter().map(|e| (e.code, &*e.fix.as_ref().unwrap().replacement)).collect();
    assert_eq!(
        fixes,
        [
            ("E0169", r#"{{", "}}"#),
            ("E0169", r#"{{" || a == "}}"#),
            ("E0169", r#"{{" && a != "}}"#),
            ("E0169", r#"{{" + "}}"#),
        ]
    );
    assert_eq!(body_codes(r#"match a { "(" | "{" | "}" => 1, _ => 2 }"#), ["E0169"]);
    let right = r#"g(["{{", "}}"], "{a.join(", ")}", "{if a { "b" } else { "c" }}", r"{", r"}");"#;
    assert_eq!(body_codes(right), [""; 0]);
}

#[test]
fn a_wrong_field_gives_no_error_for_the_next_one() {
    for next in ["pub b: int,", "#[json { name: \"c\" }] b: int,", "#[json] pub b: int,"] {
        let source =
            format!("struct A {{ a: fn(mut int), {next} }}\n#[json] pub fn f() {{ let y = ; }}");
        let errors = parse(&source).errors;
        let last = source.find("= ;").unwrap() + 2;
        let places: Vec<_> = errors.iter().map(|error| error.span.start as usize).collect();
        assert_eq!(places, [17, last], "{source}: {errors:?}");
    }
}

#[test]
fn a_missing_comma_between_members_has_a_fix() {
    for source in ["struct Q { a: int\n b: int }", "enum Q { A(int) B }"] {
        let error = &parse(source).errors[0];
        assert_eq!(error.fix.as_ref().map(|fix| &*fix.replacement), Some(","), "{source}");
    }
}

#[test]
fn the_end_of_an_interpolation_is_a_brace() {
    let parsed = parse("fn f() { g(\"a{1 + }\"); }");
    assert_eq!(parsed.errors[0].message, "expected an expression, found `}`");
}

#[test]
fn declarations_of_other_languages_have_a_help() {
    for (source, wanted) in [
        ("fn f(x int) {}", "`x: int`"),
        ("fn f(int x) {}", "`x: int`"),
        ("struct A { x int }", "`x: int`"),
        ("fn f(x: {str: int}) {}", "`Map<str, int>`"),
        ("fn f(x: *int) {}", "no pointers"),
        ("fn f() => 1;", "`fn name() -> int { value }`"),
        ("fn f() = 1;", "`fn name() -> int { value }`"),
        ("private fn f() {}", "remove it"),
        ("type Id struct { x: int }", "`struct Id { ... }`"),
        ("struct A(int, int);", "`struct Name { first: int, second: int }`"),
        ("struct A { x: int, new(x) {} }", "`fn new(x: int) -> Self { ... }`"),
        ("struct A { x: int, area() {} }", "`fn area(self) { ... }`"),
        ("trait A { fn f(self) -> int pure fn g(self); }", "`;` for a method"),
        ("trait A extends B {}", "after `:`"),
        ("test a {}", "`test \"name\" { assert(condition); }`"),
    ] {
        let errors = parse(source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        let help = errors[0].help.as_deref().unwrap_or_default();
        assert!(help.contains(wanted), "{source}: {help}");
    }
}

#[test]
fn a_contract_after_the_parameters_is_not_a_result_type() {
    for clause in ["requires !x", "ensures !x", "requires { x }", "ensures { x }"] {
        let source = format!("fn f(x: bool) {clause} {{}}");
        assert!(parse(&source).errors.is_empty(), "{source}");
    }
}

#[test]
fn small_habits_of_other_languages_have_a_fix() {
    for (source, wanted) in [
        ("fn f(x: impl Show) {}", ""),
        ("fn f() int { 1 }", "-> "),
        ("fn f(a: List<str?>) {}", "Option<str>"),
        ("fn f() -> int? ! E { 1 }", "Option<int>"),
        ("fn f() List<int> { [1] }", "-> "),
        ("const fn f() {}", "pure"),
        ("pub(crate) fn f() {}", ""),
        ("struct A { let x: int }", ""),
        ("enum A { case b }", ""),
        ("struct A { #[B, C { d: 1 }] e: int, f: int, }", "] #["),
        ("use std::{fs, io};", "std::fs;\nuse std::io"),
        ("fn f() { if x = 1 {} }", "=="),
        ("fn f() { match 1 { 1 => {}; _ => {} } }", ","),
        ("fn f() { match 1 { 1 => 2; _ => 3 } }", ","),
    ] {
        let errors = parse(source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        let fix = errors[0].fix.as_ref().map(|fix| &*fix.replacement);
        assert_eq!(fix, Some(wanted), "{source}");
    }
    assert_eq!(codes("enum A { case, b } const X: int = 1; pub const Y: int = 2;"), [""; 0]);
}

#[test]
fn a_statement_of_another_language_is_one_error() {
    for (source, help) in [
        ("for (let i = 0; i < 3; i++) {\n a();\n}", "0..n"),
        ("for (int i = 0; i < 3; i++) {\n a();\n}", "0..n"),
        ("for (const x of y) {\n a();\n}", "for x in list"),
        ("foreach (x in y) {\n a();\n}", "for x in values"),
        ("switch (x) {\n case 1: a();\n default: b();\n}", "match value"),
        ("switch x {\n case 1: a()\n}", "match value"),
        ("try {\n a();\n} catch (e) {\n b();\n} finally {\n c();\n}", "Err(error)"),
        ("do {\n a();\n} while (x);", "loop"),
        ("throw new Error(\"x\");", "return Err"),
        ("'a: loop {\n break 'a;\n}", "`return`"),
        ("x =+ 1;", "+= 1"),
    ] {
        // The statement after it has an error of its own, to show where the parser continues.
        let errors = parse(&format!("fn f() {{\n{source}\nlet 1;\n}}")).errors;
        assert_eq!(errors.len(), 2, "{source}: {errors:?}");
        let found = errors[0].help.as_deref().unwrap_or_default();
        assert!(found.contains(help), "{source}: {found}");
    }
    let errors = parse("fn f((a, b): (int, int)) {}").errors;
    assert!(errors[0].help.as_deref().unwrap().contains("let (a, b) = pair;"), "{errors:?}");
    let valid = "fn f() { switch(1); try(2); do(3); let try = 1; for (a, b) in c {} }";
    assert_eq!(codes(valid), [""; 0]);
    assert_eq!(codes("@test\nfn f() {}"), ["E0001"]);
    assert_eq!(codes("pub(in a::b) fn f() {}"), ["E0100"]);
}

#[test]
fn the_arrow_of_other_languages_in_a_closure() {
    for (closure, wanted) in [
        ("(x: int) -> int => { x }", "(x: int)  => { x }"),
        ("(x: int) -> Map<str, int> => [:]", "(x: int)  => [:]"),
        ("(x: int) -> int { x }", "(x: int) => { x }"),
        ("(x: int) -> { x }", "(x: int) => { x }"),
        ("(x, y) -> x + y", "(x, y) => x + y"),
        ("x -> x * 2", "x => x * 2"),
    ] {
        let source = format!("fn main() {{ f({closure}, x => {{ 1 }}); }}");
        let errors = parse(&source).errors;
        assert_eq!(errors.len(), 1, "{closure}: {errors:?}");
        let fix = errors[0].fix.as_ref().expect("a fix");
        let mut fixed = source.clone();
        fixed.replace_range(fix.span.start as usize..fix.span.end as usize, &fix.replacement);
        assert_eq!(fixed, format!("fn main() {{ f({wanted}, x => {{ 1 }}); }}"));
        assert!(parse(&fixed).errors.is_empty(), "{fixed}");
    }
}
