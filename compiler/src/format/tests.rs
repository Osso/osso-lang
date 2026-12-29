use super::doc::WIDTH;
use super::format;
use crate::lexer::{Token, lex};
use crate::parser::parse;

/// Checks the promises that hold for every input, then returns the result.
pub(super) fn formatted(source: &str) -> String {
    let once = format(source).unwrap_or_else(|errors| panic!("{source}\n{errors:#?}"));
    let twice = format(&once).unwrap_or_else(|errors| panic!("{once}\n{errors:#?}"));
    assert_eq!(twice, once, "the second run changed the text");
    assert_eq!(tokens(&once), tokens(source), "a token changed:\n{once}");
    assert_eq!(tree(&once), tree(source), "the meaning changed:\n{source}\n{once}");
    assert_eq!(comments(&once), comments(source), "a comment changed:\n{once}");
    once
}

/// The tokens without commas, which are optional at the end of a list, and parentheses, which `tree` checks.
fn tokens(source: &str) -> Vec<String> {
    let lexed = lex(source);
    let optional = [Token::Comma, Token::OpenParen, Token::CloseParen];
    let tokens = lexed.lexemes.iter().filter(|lexeme| !optional.contains(&lexeme.token));
    tokens.map(|lexeme| lexeme.span.text(source).to_string()).collect()
}

/// The syntax tree without places.
fn tree(source: &str) -> String {
    let module = format!("{:?}", parse(source).module);
    let mut parts = module.split("Span { ");
    let mut tree = parts.next().unwrap_or_default().to_string();
    for part in parts {
        tree += part.split_once('}').unwrap().1;
    }
    tree
}

/// In the order of their text: a comment without a place goes above its statement.
fn comments(source: &str) -> Vec<String> {
    let mut comments: Vec<_> =
        lex(source).comments.iter().map(|span| span.text(source).trim_end().to_string()).collect();
    comments.sort();
    comments
}

fn in_main(body: &str) -> String {
    let text = formatted(&format!("fn main() {{ {body} }}"));
    let lines = text.lines().skip(1).map(|line| line.strip_prefix("    ").unwrap_or(line));
    let mut lines: Vec<_> = lines.collect();
    assert_eq!(lines.pop(), Some("}"));
    lines.join("\n")
}

#[test]
fn tuple_indices_stay_separate_from_numbers() {
    let body = "print(1 . 0, 1.0, p.0 . 1, p.0 . 0_1, p.0 . 0x1);";
    assert_eq!(in_main(body), "print(1 .0, 1.0, p.0.1, p.0.0_1, p.0.0x1);");
}

#[test]
fn attributes_of_a_variant_field_break_between_each_other() {
    let short = "enum A {\n    B { #[Short { letter: \"l\" }] #[Default { value: \"1\" }] limit: int },\n}\n";
    assert_eq!(formatted(short), short);
    let help = "a".repeat(60);
    let long = format!(
        "enum A {{\n    B {{\n        #[Help {{ text: \"{help}\" }}]\n        #[Short {{ letter: \"l\" }}]\n        limit: int,\n        id: int,\n    }},\n}}\n"
    );
    assert_eq!(formatted(&long), long);
}

#[test]
fn long_parameters_break_before_the_result() {
    let name = "a".repeat(60);
    let source = format!("fn f({name}: int, b: int) -> Option<List<(int, str)>> {{ None }}\n");
    let expected = format!(
        "fn f(\n    {name}: int,\n    b: int,\n) -> Option<List<(int, str)>> {{\n    None\n}}\n"
    );
    assert_eq!(formatted(&source), expected);
}

#[test]
fn examples_are_already_formatted() {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples");
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "osl") {
            let source = std::fs::read_to_string(&path).unwrap();
            assert_eq!(formatted(&source), source, "{}", path.display());
            let squeezed: String =
                source.lines().map(|line| format!("{}\n", line.trim_start())).collect();
            assert_eq!(formatted(&squeezed), source, "{} without indentation", path.display());
        }
    }
}

#[test]
fn comments_stay_with_their_code() {
    let source = "\
// file

use a::b; // why

// about f
fn f(
    a: int, // first
    // second
    b: int,
) {
    // start

    g(); // call
    let x = [
        1, // one
        2,
    ];
    if x {
        // nothing
    }
    // end
}

struct S {
    a: int, // field
    // last
}

// tail
";
    assert_eq!(formatted(source), source);
}

#[test]
fn a_comment_inside_an_expression_is_kept() {
    let result = in_main("let a = 1 + // one\n 2; // two\n f();");
    assert_eq!(result, "let a = 1 // one\n    + 2; // two\nf();");
    let result = in_main("let a =\n // one\n 1 + 2;");
    assert_eq!(result, "// one\nlet a = 1 + 2;");
}

#[test]
fn a_comment_between_the_parts_of_an_expression_stays_there() {
    for code in [
        "if let Some(x) = a // one\n    // two\n    && let Some(y) = b\n    // three\n    && x < y\n{\n    f();\n}",
        "while a // one\n    || b\n{\n    f();\n}",
        "let a = b\n    // one\n    && c;",
        "let a = b\n    // one\n    |> f(_);",
        "let a = b\n    // one\n    .c();",
        "let a = b // one\n    .c()\n    // two\n    .d(1)?;",
    ] {
        assert_eq!(in_main(code), code);
    }
    assert_eq!(in_main("if a && // one\n b { f(); }"), "if a // one\n    && b\n{\n    f();\n}");
}

#[test]
fn long_code_breaks_and_short_code_joins() {
    assert_eq!(in_main("f(\n1,\n2,\n);"), "f(1, 2);");
    let long = "a".repeat(40);
    assert_eq!(
        in_main(&format!("let x = call({long}, {long}, {long});")),
        format!("let x = call(\n    {long},\n    {long},\n    {long},\n);")
    );
    assert_eq!(
        in_main(&format!("x.first({long}).second({long}).third(y => y.z);")),
        format!("x\n    .first({long})\n    .second({long})\n    .third(y => y.z);")
    );
    assert_eq!(
        in_main(&format!("{long} |> {long}(_) |> {long}(_)?;")),
        format!("{long}\n    |> {long}(_)\n    |> {long}(_)?;")
    );
}

#[test]
fn the_last_part_of_a_line_breaks_first() {
    let long = "a".repeat(85);
    assert_eq!(
        in_main(&format!("let x: List<str> = [{long}, b];")),
        format!("let x: List<str> = [\n    {long},\n    b,\n];")
    );
    assert_eq!(
        in_main(&format!("[1, 2].f({long}, b);")),
        format!("[1, 2].f(\n    {long},\n    b,\n);")
    );
}

#[test]
fn a_closure_body_opens_on_the_line_of_its_call() {
    assert_eq!(
        in_main("let t = xs.map(x => { let y = x; y }).len();"),
        "let t = xs.map(x => {\n    let y = x;\n    y\n}).len();"
    );
}

#[test]
fn a_body_in_nested_calls_has_one_indentation() {
    for body in ["match x {\n    1 => 2,\n    _ => 3,\n}", "x => {\n    g();\n    x\n}"] {
        let call = format!("Some(f({body}));");
        assert_eq!(in_main(&call), call);
    }
}

#[test]
fn no_line_is_wider_than_the_limit_when_it_can_break() {
    let args = (0..40).map(|n| format!("name_{n} + {n}")).collect::<Vec<_>>().join(", ");
    let result = in_main(&format!(
        "f({args}); let r = R {{ a: [{args}], b: {} }};",
        "c + ".repeat(60) + "d"
    ));
    let widest = result.lines().map(|line| line.len() + 4).max().unwrap();
    assert!(widest <= WIDTH, "{widest} columns:\n{result}");
}

#[test]
fn methods_with_bodies_are_separated() {
    assert_eq!(
        formatted("trait T { fn a(self); fn b(self); fn c(self) {} fn d(self); }"),
        "trait T {\n    fn a(self);\n    fn b(self);\n\n    fn c(self) {}\n\n    fn d(self);\n}\n"
    );
}

#[test]
fn types_keep_the_parentheses_that_matter() {
    let source = "type A = fn(int) -> (int, str) ! E | F;\ntype B = (fn() -> int) ! E;\ntype C = E | app::F;\n";
    assert_eq!(formatted(source), source);
}

#[test]
fn generic_closes_separate_from_equals_without_splitting_comparisons() {
    let source = "type Boxed<T>=Option<T>;
fn compare(a: int, b: int) -> bool { let value: Option<Option<int>>=None; a>=b }
";
    let expected = "type Boxed<T> = Option<T>;

fn compare(a: int, b: int) -> bool {
    let value: Option<Option<int>> = None;
    a >= b
}
";
    let once = format(source).expect("format the adjacent tokens");
    assert_eq!(once, expected);
    let twice = format(&once).expect("format the first result");
    assert_eq!(twice, once);
    assert_eq!(tree(&once), tree(source));
}

#[test]
fn a_file_with_errors_is_not_formatted() {
    assert!(format("fn main( {").is_err());
    assert_eq!(formatted(""), "");
}

#[test]
fn a_string_with_braces_and_no_value_becomes_raw() {
    let source = r#"fn main() { print("a {{ }} b", "{{\n", "{{{n}}}"); }"#;
    let expected = "fn main() {\n    print(r\"a { } b\", \"{{\\n\", \"{{{n}}}\");\n}\n";
    assert_eq!(format(source).unwrap(), expected);
    assert_eq!(formatted(expected), expected);
}

#[test]
fn a_text_over_several_lines_does_not_break_the_line_before_it() {
    let line = "word ".repeat(15);
    let source = format!("const A: List<str> = r\"{line}\n    {line}\".words();\n");
    assert_eq!(formatted(&source), source);
}

#[test]
fn a_long_union_has_one_error_on_each_line() {
    let errors = ["FirstLongError", "SecondLongError", "ThirdLongError", "FourthLongError"];
    let one_line = format!("fn f(a: int) -> int ! {} {{\n    a\n}}\n", errors[..2].join(" | "));
    assert_eq!(formatted(&one_line), one_line);
    let errors = [errors, ["FifthLongError", "SixthLongError", "SeventhError", "EighthError"]];
    let source = format!("fn f(a: int) -> int ! {} {{ a }}", errors.concat().join(" | "));
    let expected = errors.concat().join("\n    | ");
    assert!(formatted(&source).contains(&format!("int ! {expected} {{")));
}

#[test]
fn negative_patterns_keep_the_space_inside_a_byte() {
    formatted("fn main() { match n { - // space\n b' ' => 1, _ => 0 } }");
}

#[test]
fn a_match_in_place_keeps_its_mut() {
    for source in ["match mut a.b {\n    _ => {}\n}", "if let Some(x) = mut a {\n    f(x);\n}"] {
        assert_eq!(in_main(source), source);
    }
}

#[test]
fn the_block_after_a_long_condition_starts_on_its_own_line() {
    let long = "a".repeat(50);
    for operator in ["&&", "||"] {
        assert_eq!(
            in_main(&format!("if {long} {operator} {long} {{ f(); }}")),
            format!("if {long}\n    {operator} {long}\n{{\n    f();\n}}")
        );
    }
    assert_eq!(
        in_main(&format!("while f({long}, {long}) {{ g(); }}")),
        format!("while f(\n    {long},\n    {long},\n) {{\n    g();\n}}")
    );
}

#[test]
fn comments_at_the_end_of_a_list_stay_in_it() {
    let list = "let a = [\n    1, // one\n    // 2,\n\n    // 3,\n].len();";
    assert_eq!(in_main(list), list);
    let empty = "let a = [\n    // 1,\n];";
    assert_eq!(in_main(empty), empty);
    let call = "f(\n    a,\n    // b,\n);";
    assert_eq!(in_main(call), call);
}

#[test]
fn a_long_list_of_numbers_fills_its_lines() {
    let numbers =
        |from: i32, to: i32| (from..to).map(|n| (-n).to_string()).collect::<Vec<_>>().join(", ");
    let expected = format!(
        "const A: List<int> = [\n    {},\n    {},\n];\n",
        numbers(100, 116),
        numbers(116, 120)
    );
    assert_eq!(formatted(&format!("const A: List<int> = [{}];", numbers(100, 120))), expected);
    let short = "const A: List<int> = [1, 2];\n";
    assert_eq!(formatted(short), short);
    let with_comment = "const A: List<int> = [\n    1, // one\n    2,\n    3,\n];\n";
    assert_eq!(formatted(with_comment), with_comment);
}
