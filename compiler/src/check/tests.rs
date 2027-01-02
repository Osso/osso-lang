use super::check;
use crate::program::{Program, Source};
use crate::resolve::resolve;
use crate::signature::collect;
use crate::standard;

fn parse_modules(modules: &[(&str, &str)]) -> Program {
    let mut sources: Vec<_> = standard::sources().collect();
    sources.extend(modules.iter().map(|(name, text)| Source {
        name: name.to_string(),
        file: format!("{name}.osl").into(),
        text: text.to_string(),
    }));
    Program::parse(sources)
}

fn check_all(modules: &[(&str, &str)]) -> Vec<String> {
    let program = parse_modules(modules);
    for id in program.ids() {
        assert_eq!(program.module(id).errors, [], "{}", program.module(id).source.name);
    }
    let resolved = resolve(&program);
    assert_eq!(resolved.errors, []);
    let signatures = collect(&program, &resolved);
    assert_eq!(signatures.errors, []);
    let checked = check(&program, &resolved, &signatures);
    let describe = |error: &crate::diagnostic::Diagnostic| {
        let help = error.help.as_ref().map(|help| format!(" [{help}]")).unwrap_or_default();
        let fix =
            error.fix.as_ref().map(|fix| format!(" <{}>", fix.replacement)).unwrap_or_default();
        format!("{} {}{help}{fix}", error.code, error.message)
    };
    checked.errors.iter().map(|(_, error)| describe(error)).collect()
}

fn errors(source: &str) -> Vec<String> {
    check_all(&[("app", source)])
}

fn body_errors(body: &str) -> Vec<String> {
    errors(&format!("fn main() {{ {body} }}"))
}

fn codes(body: &str) -> Vec<String> {
    body_errors(body).iter().map(|error| error[..5].to_string()).collect()
}

fn analysis_codes(source: &str) -> Vec<&'static str> {
    let program = parse_modules(&[("app", source)]);
    let errors = crate::analysis::analyze_without_libraries(&program).err().unwrap_or_default();
    errors.into_iter().map(|(_, error)| error.code).collect()
}

const NONE: [&str; 0] = [];

#[test]
fn the_examples_are_correct() {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples");
    let mut count = 0;
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "osl") {
            let source = std::fs::read_to_string(&path).unwrap();
            assert_eq!(errors(&source), NONE, "{}", path.display());
            count += 1;
        }
    }
    assert!(count >= 10, "found only {count} examples");
}

#[test]
fn numbers_convert_only_where_it_is_exact() {
    assert_eq!(
        body_errors(
            "let a: num = 1; let b = 1 + 0.5; let c: num = 1 / 2; let d = [1, 0.5]; let e = [1] + d + [2]; let f = (a, 2); let g = (1, 2) == f;"
        ),
        NONE
    );
    assert_eq!(
        body_errors("let a: int = 1 / 2;"),
        [
            "E0401 expected `int`, found `num` [use `floor()`, `ceil()`, `round()`, or `a.div(b)` for int division; if the int starts a sum, write its type: `let sum: num = ...`]"
        ]
    );
    assert_eq!(
        check_all(&[(
            "app",
            "enum E { One }\nfn f() { print(E::One == \"One\"); print(Some(1) == 1); print(\"1\" == 1); }"
        )]),
        [
            "E0412 `==` cannot combine `E` and `str` [compare with a variant, such as `E::One`]",
            "E0412 `==` cannot combine `Option<int>` and `int` [compare with `Some(value)` or `None`]",
            "E0412 `==` cannot combine `str` and `int` [if the number is a byte, write `b'1'`]"
        ]
    );
    assert_eq!(
        body_errors("assert(true) == false;"),
        ["E0412 `==` cannot combine `()` and `bool` <assert(true == false)>"]
    );
    assert_eq!(
        body_errors("let mut b = b\"a\"; b.push(\"\\n\"); if b[0] == \"10\" {}"),
        [
            "E0401 expected `int`, found `str` [if the number is a byte, write `b'\\n'`]",
            "E0412 `==` cannot combine `int` and `str` [convert one side to the type of the other]"
        ]
    );
    assert_eq!(
        body_errors("match b\"a\"[0] { \"a\" => {} _ => {} }"),
        [
            "E0401 the pattern is for `str`, but the value is `int` [if the number is a byte, write `b'a'`]"
        ]
    );
    assert_eq!(
        body_errors("let a: str = b\"a\"; let b: bytes = \"a\";"),
        [
            "E0401 expected `str`, found `bytes` [convert with `to_str()`, an `Option`, or with `to_str_lossy()`]",
            "E0401 expected `bytes`, found `str` [convert with `to_bytes()`, or write a literal as `b\"...\"`]"
        ]
    );
    assert_eq!(
        body_errors("let all = [b\"a\"].join(b\"\");"),
        [
            "E0401 expected `str`, found `bytes` [`join` makes a text; for `bytes`, write `bytes::join(parts, separator)`]"
        ]
    );
    assert_eq!(
        body_errors("let a = 0.5f + 1; let b: float = -1.5; let c = 1; let d = c - 2f;"),
        [
            "E0412 `+` cannot combine `float` and `int` <1f>",
            "E0401 expected `float`, found `num` <-1.5f>",
            "E0412 `-` cannot combine `int` and `float` [convert the exact number with `to_float()`]"
        ]
    );
    let help = "write a literal as `1.0f`, or convert the exact number with `to_float()`";
    assert_eq!(
        body_errors(
            "let a = Some(1f) == Some(0.0); let b = [1f] == [1]; let c = (1f, 2) == (1.5, 2); let d = Some(1) == Some(0.5);"
        ),
        [
            format!("E0412 `==` cannot combine `Option<float>` and `Option<num>` [{help}]"),
            format!("E0412 `==` cannot combine `List<float>` and `List<int>` [{help}]"),
            format!("E0412 `==` cannot combine `(float, int)` and `(num, int)` [{help}]"),
            "E0412 `==` cannot combine `Option<int>` and `Option<num>` [convert one side to the type of the other]".into(),
        ]
    );
    assert_eq!(
        body_errors("let a = 1; let b = a.to_num();"),
        ["E0404 `int` has no method `to_num` [an `int` is also a `num`, so it needs no call] <>"]
    );
    assert_eq!(
        body_errors("let mut a = 1; a /= 2 + 1; a /= 0.5;"),
        [
            "E0401 `/=` gives an exact `num`, but the variable is an `int` <a = a.div(2 + 1);>",
            "E0401 expected `int`, found `num` [use `floor()`, `ceil()`, `round()`, or `a.div(b)` for int division; if the int starts a sum, write its type: `let sum: num = ...`]"
        ]
    );
    for (wanted, found, help) in [
        ("List<num>", "[0].repeat(3)", " [convert each item: `value.map(x => x)`]"),
        ("Option<num>", "[1].first()", " [convert each item: `value.map(x => x)`]"),
        ("List<float>", "[1].repeat(3)", " [convert each item: `value.map(x => x.to_float())`]"),
        ("Option<str>", "[1].first()", ""),
    ] {
        let errors = body_errors(&format!("let a: {wanted} = {found};"));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].ends_with(&format!(">`{help}")), "{errors:?}");
    }
    assert_eq!(
        body_errors(
            "let a = [0.5]; let b = (0.5, Some(1)); print(a == [1]); print(a + [2] == a); print(b != (1, None));"
        ),
        NONE
    );
}

#[test]
fn integer_division_assignment_edits_only_pure_indices() {
    assert_eq!(
        errors(
            "fn next(mut i: int) -> int { i += 1; i }
            fn main() {
                let mut i = 0;
                let mut z = [9, 12, 15];
                z[next(mut i)] /= 3;
                z[i + 1] /= 3;
            }"
        ),
        [
            "E0401 `/=` gives an exact `num`, but the variable is an `int` [save the index in a variable first, then use `a[i] = a[i].div(b);` for integer division]",
            "E0401 `/=` gives an exact `num`, but the variable is an `int` <z[i + 1] = z[i + 1].div(3);>"
        ]
    );
}

#[test]
fn a_mixed_list_names_the_trait_of_its_items() {
    let source = "trait Shape { fn area(self) -> int; }
        trait Same { fn same(self, other: Self) -> bool; }
        struct A: Same & Shape { fn area(self) -> int { 1 } fn same(self, other: A) -> bool { true } }
        struct B: Same & Shape { fn area(self) -> int { 2 } fn same(self, other: B) -> bool { true } }
        struct C: Same { fn same(self, other: C) -> bool { true } }";
    let of = |body: &str| errors(&format!("{source} fn f() {{ {body} }}"));
    assert_eq!(
        of("let items = [A {}, B {}];"),
        [
            "E0401 this item is `B`, but the others are `A` [write the type of the list: `let items: List<Shape> = [...];`]"
        ]
    );
    assert_eq!(of("let items: List<Shape> = [A {}, B {}];"), NONE);
    assert_eq!(
        of("let items = [A {}, C {}];"),
        [
            "E0401 this item is `C`, but the others are `A` [all items have one type; for a mix, declare an `enum` with a variant for each type]"
        ]
    );
}

#[test]
fn mixed_list_help_requires_identical_trait_arguments() {
    let source = "trait Label<T> { fn label(self) -> T; }
        struct A: Label<int> { fn label(self) -> int { 1 } }
        struct B: Label<int> { fn label(self) -> int { 2 } }
        struct C: Label<str> { fn label(self) -> str { \"c\" } }";
    let of = |body: &str| errors(&format!("{source} fn f() {{ {body} }}"));
    assert_eq!(of("let items = [A {}, A {}];"), NONE);
    assert_eq!(
        of("let items = [A {}, B {}];"),
        [
            "E0401 this item is `B`, but the others are `A` [write the type of the list: `let items: List<Label<int>> = [...];`]"
        ]
    );
    assert_eq!(of("let items: List<Label<int>> = [A {}, B {}];"), NONE);
    assert_eq!(
        of("let items = [A {}, C {}];"),
        [
            "E0401 this item is `C`, but the others are `A` [all items have one type; for a mix, declare an `enum` with a variant for each type]"
        ]
    );
}

fn mixed_list_in_modules(imports: &str, argument: &str, binding: &str) -> Vec<String> {
    let traits = "pub trait Tag<T> {} pub struct Token {}";
    let items = format!(
        "use traits::{{Tag, Token}}; pub struct A: Tag<{argument}> {{}} pub struct B: Tag<{argument}> {{}}"
    );
    let app =
        format!("use items::{{A, B}}; {imports} fn f() {{ let {binding} = [A {{}}, B {{}}]; }}");
    check_all(&[("traits", traits), ("items", &items), ("app", &app)])
}

#[test]
fn mixed_list_help_names_a_directly_imported_trait() {
    let imports = "use traits::Tag;";
    assert_eq!(
        mixed_list_in_modules(imports, "int", "items"),
        [
            "E0401 this item is `B`, but the others are `A` [write the type of the list: `let items: List<Tag<int>> = [...];`]"
        ]
    );
    assert_eq!(mixed_list_in_modules(imports, "int", "items: List<Tag<int>>"), NONE);
}

#[test]
fn mixed_list_help_qualifies_a_trait_shadowed_by_a_local_trait() {
    let imports = "use traits; trait Tag<T> {}";
    assert_eq!(
        mixed_list_in_modules(imports, "int", "items"),
        [
            "E0401 this item is `B`, but the others are `A` [write the type of the list: `let items: List<traits::Tag<int>> = [...];`]"
        ]
    );
    assert_eq!(mixed_list_in_modules(imports, "int", "items: List<traits::Tag<int>>"), NONE);
}

#[test]
fn mixed_list_help_suggests_an_enum_for_an_inaccessible_trait_argument() {
    assert_eq!(
        mixed_list_in_modules("use traits::Tag;", "Token", "items"),
        [
            "E0401 this item is `B`, but the others are `A` [all items have one type; for a mix, declare an `enum` with a variant for each type]"
        ]
    );
}

#[test]
fn mixed_list_help_qualifies_a_trait_argument_visible_through_its_module() {
    let imports = "use traits; use traits::Tag;";
    assert_eq!(
        mixed_list_in_modules(imports, "Token", "items"),
        [
            "E0401 this item is `B`, but the others are `A` [write the type of the list: `let items: List<Tag<traits::Token>> = [...];`]"
        ]
    );
    assert_eq!(mixed_list_in_modules(imports, "Token", "items: List<Tag<traits::Token>>"), NONE);
}

#[test]
fn mixed_collection_help_requires_one_trait_for_the_whole_list() {
    let source = "trait Tag {} trait Other {}
        struct A: Tag & Other {} struct B: Tag {} struct C: Other {} struct D: Other & Tag {}";
    let of = |body: &str| errors(&format!("{source} fn f() {{ {body} }}"));
    let message =
        |item, help| format!("E0401 this item is `{item}`, but the others are `A` [{help}]");
    let use_enum =
        "all items have one type; for a mix, declare an `enum` with a variant for each type";
    let use_tag = "write the type of the list: `let items: List<Tag> = [...];`";
    assert_eq!(
        of("let items = [A {}, B {}, C {}];"),
        [message("B", use_enum), message("C", use_enum)]
    );
    assert_eq!(
        of("let items = [A {}, D {}, B {}];"),
        [message("D", use_tag), message("B", use_tag)]
    );
    assert_eq!(of("let items: List<Tag> = [A {}, D {}, B {}];"), NONE);
    assert_eq!(of("let items = [A {}: 1, B {}: 2];"), [message("B", use_enum)]);
    assert_eq!(of("let items = [1: A {}, 2: B {}];"), [message("B", use_enum)]);
}

#[test]
fn errors_cannot_be_ignored() {
    let start =
        "struct A {} struct B {} fn a() -> int ! A { 1 } fn b() -> int ! B { return Err(B {}); }";
    assert_eq!(errors(&format!("{start} fn c() -> int ! A | B {{ a()? + b()? }}")), NONE);
    assert_eq!(
        errors(&format!("{start} fn c() -> int ! A {{ a()? + b()? }}")),
        [
            "E0411 `?` returns `B`, which the result type `int ! A` does not have [declare the result as `int ! A | B`, or handle the error]"
        ]
    );
    let choice = "match a { 1 => Ok(1), _ => Err(A {}) }";
    assert_eq!(
        errors(&format!("{start} fn c() -> int ! B {{ Err(A {{}}) }}")),
        ["E0411 the result type does not have the error `A` [declare the result as `int ! A | B`]"]
    );
    let named = |body: &str| {
        let rest =
            format!("struct C {{}} type Failure = A | C; fn c() -> int ! Failure {{ {body} }}");
        errors(&format!("{start} {rest}"))
    };
    assert_eq!(
        named("a()? + b()?"),
        [
            "E0411 `?` returns `B`, which the result type `int ! A | C` does not have [add `B` to the type `Failure`, or handle the error]"
        ]
    );
    assert_eq!(
        named("Err(B {})"),
        ["E0411 the result type does not have the error `B` [add `B` to the type `Failure`]"]
    );
    assert_eq!(errors(&format!("{start} fn c(a: int) {{ let b = {choice}; }}")), NONE);
    assert_eq!(
        errors(&format!("{start} fn c(x: bool) {{ let b = if x {{ a() }} else {{ b() }}; }}")),
        [
            "E0401 expected `int ! A`, found `int ! B` [declare the type `int ! A | B` for the variable or the function result, or handle the error with `match`]"
        ]
    );
    assert_eq!(errors(&format!("{start} fn c(a: int) {{ let b: int ! A = {choice}; }}")), NONE);
    assert_eq!(
        errors(&format!("{start} fn c() {{ let b: int ! B = Err(A {{}}); }}")),
        [
            "E0411 the result type does not have the error `A` [write the type before the value: `let name: int ! A | B = ...`]"
        ]
    );
    assert_eq!(
        errors(&format!("{start} fn c() {{ let b = a => {choice}; b(1); }}")),
        [
            "E0411 the result type does not have the error `A` [a closure cannot declare its errors: write `Err(...)?` here, and the other results without `Ok`]"
        ]
    );
    assert_eq!(
        errors(&format!(
            "{start} fn c() -> int ! A {{ let b = a => match a {{ 1 => 1, _ => Err(A {{}})? }}; b(1)? }}"
        )),
        NONE
    );
    assert_eq!(
        errors(&format!("{start} fn c() {{ a(); }}")),
        ["E0410 the error `A` is not handled [handle it with `match`, or pass it on with `?`]"]
    );
    assert_eq!(
        errors(&format!("{start} fn c() -> int ! A | B {{ a() }}")),
        NONE,
        "a result with fewer errors fits"
    );
    assert_eq!(
        errors(&format!(
            "{start} fn c() -> int ! A | B {{ let r = if true {{ a() }} else {{ b() }}; r? }}"
        )),
        [
            "E0401 expected `int ! A`, found `int ! B` [declare the type `int ! A | B` for the variable or the function result, or handle the error with `match`]"
        ]
    );
}

const COMBINED_EVENT_RESULT: &str = "int ! events::Failure<events::Detail> | str";
const EVENT_FAILURE: &str = "events::Failure { detail: events::Detail {} }";

fn check_with_events(source: &str) -> Vec<String> {
    let app = format!("use app::events; {source}");
    let events = "pub struct Detail {} pub struct Failure<T> { pub detail: T }
        pub fn take() -> int ! Failure<Detail> { 1 }";
    check_all(&[("app", &app), ("app::events", events)])
}

#[test]
fn missing_result_help_requires_a_writable_type() {
    let check = |result: &str| check_with_events(&format!("fn f() {result} {{ {EVENT_FAILURE} }}"));
    assert_eq!(
        check(""),
        [
            "E0401 expected `()`, found `Failure<Detail>` [if this is the result of the function, declare it: `-> events::Failure<events::Detail>`]"
        ]
    );
    assert_eq!(check("-> events::Failure<events::Detail>"), NONE);
    assert_eq!(
        errors("fn f() { [] }"),
        [
            "E0401 expected `()`, found `List<_>` [if this is the result of the function, declare its full type after `->`]"
        ]
    );
    assert_eq!(errors("fn f() -> List<int> { [] }"), NONE);
}

#[test]
fn fallible_mismatch_help_qualifies_the_combined_type() {
    let check = |annotation: &str| {
        check_with_events(&format!(
            "fn other() -> int ! str {{ 2 }}
            fn f(flag: bool) {{ let result{annotation} = if flag {{ events::take() }} else {{ other() }}; }}"
        ))
    };
    assert_eq!(
        check(""),
        [format!(
            "E0401 expected `int ! Failure<Detail>`, found `int ! str` [declare the type `{COMBINED_EVENT_RESULT}` for the variable or the function result, or handle the error with `match`]"
        )]
    );
    assert_eq!(check(&format!(": {COMBINED_EVENT_RESULT}")), NONE);
}

#[test]
fn try_help_qualifies_the_suggested_result_type() {
    let check =
        |result: &str| check_with_events(&format!("fn f() -> {result} {{ events::take()? }}"));
    assert_eq!(
        check("int ! str"),
        [format!(
            "E0411 `?` returns `Failure<Detail>`, which the result type `int ! str` does not have [declare the result as `{COMBINED_EVENT_RESULT}`, or handle the error]"
        )]
    );
    assert_eq!(check(COMBINED_EVENT_RESULT), NONE);
}

#[test]
fn err_return_help_qualifies_the_suggested_result_type() {
    let check = |result: &str| {
        check_with_events(&format!("fn f() -> {result} {{ return Err({EVENT_FAILURE}); }}"))
    };
    assert_eq!(
        check("int ! str"),
        [format!(
            "E0411 the result type does not have the error `Failure<Detail>` [declare the result as `{COMBINED_EVENT_RESULT}`]"
        )]
    );
    assert_eq!(check(COMBINED_EVENT_RESULT), NONE);
}

#[test]
fn err_local_help_qualifies_the_suggested_binding_type() {
    let check = |ty: &str| {
        check_with_events(&format!("fn f() {{ let name: {ty} = Err({EVENT_FAILURE}); }}"))
    };
    assert_eq!(
        check("int ! str"),
        [format!(
            "E0411 the result type does not have the error `Failure<Detail>` [write the type before the value: `let name: {COMBINED_EVENT_RESULT} = ...`]"
        )]
    );
    assert_eq!(check(COMBINED_EVENT_RESULT), NONE);
}

#[test]
fn wrapped_matches_keep_distinct_instantiations_of_the_same_enum() {
    let check = |last: &str| {
        errors(&format!(
            "enum Boxed<T> {{ Value(T) }}
         enum Event {{ Flag(Boxed<bool>), Count(Boxed<int>) }}
         fn f(e: Event) {{ match e {{
            Event::Flag(Boxed::Value(true)) => {{}},
            Event::Count(Boxed::Value(1)) => {{}},
            Event::Flag(Boxed::Value(false)) => {{}},
            {last}
         }} }}"
        ))
    };
    let gap = "Event::Count(Boxed::Value(_))";
    assert_eq!(
        check(""),
        [format!("E0426 the match does not cover `{gap}` [add an arm: `{gap} => ...,`]")]
    );
    assert_eq!(check(&format!("{gap} => {{}}")), NONE);
}

#[test]
fn error_patterns_qualify_nested_arguments() {
    let check = |arm: &str| {
        check_with_events(&format!(
            "fn f(value: {COMBINED_EVENT_RESULT}) {{ match value {{ Ok(_) => {{}}, Err(e: str) => {{}}, {arm} }} }}"
        ))
    };
    let gap = "Err(e: events::Failure<events::Detail>)";
    assert_eq!(
        check(""),
        [format!("E0426 the match does not cover `{gap}` [add an arm: `{gap} => ...,`]")]
    );
    assert_eq!(check(&format!("{gap} => {{}}")), NONE);
}

#[test]
fn imported_functions_do_not_bring_their_error_types_into_scope() {
    let events = "pub enum Bad { Oops, Other } pub fn fail() -> int ! Bad { 1 }
        pub fn read() -> int ! Bad | str { 1 }";
    let app = "use app::events::{fail, read};
        fn f() -> int ! str { fail() }
        fn g() -> int ! str { fail()? }
        fn test_errors() {
            match read() { Ok(_) => {}, Err(e: str) => {} }
            match fail() { Ok(_) => {}, Err(Oops) => {} }
        }";
    assert_eq!(
        check_all(&[("app", app), ("app::events", events)]),
        [
            "E0401 expected `int ! str`, found `int ! Bad` [handle the error with `match`]",
            "E0411 `?` returns `Bad`, which the result type `int ! str` does not have [include the missing error in the result type, or handle the error]",
            "E0426 the match does not cover `Err(e: Bad)` [bring the missing types into scope before adding this arm]",
            "E0420 `Oops` is a variant of `Bad`, not a name here [bring the enum into scope and qualify the variant]",
        ]
    );
}

#[test]
fn a_match_covers_every_value() {
    let start = "enum E { X, Y(int) } struct S { a: int } fn f() -> bool ! E | S { true }";
    let matching = |arms: &str| errors(&format!("{start} fn c() {{ match f() {{ {arms} }} }}"));
    assert_eq!(
        matching("Ok(_) => {} Err(E::X) => {} Err(E::Y(n)) => print(n), Err(s: S) => print(s.a),"),
        NONE
    );
    assert_eq!(matching("Ok(_) => {} Err(_) => {}"), NONE);
    assert_eq!(
        matching("Ok(true) => {} Err(E::X) => {} Err(s: S) => {}"),
        ["E0426 the match does not cover `Ok(false)` [add an arm: `Ok(false) => ...,`]"]
    );
    assert_eq!(
        matching("Ok(_) => {} Err(E::X) => {} Err(s: S) => {}"),
        ["E0426 the match does not cover `Err(E::Y(_))` [add an arm: `Err(E::Y(_)) => ...,`]"]
    );
    assert_eq!(
        matching("Ok(_) => {} Err(e: E) => {}"),
        ["E0426 the match does not cover `Err(e: S)` [add an arm: `Err(e: S) => ...,`]"]
    );
    assert_eq!(matching("Ok(_) => {} Err(_) => {} Err(E::X) => {}")[0][..5], *"E0427");
}

#[test]
fn missing_patterns_render_as_valid_match_arms() {
    let types = "struct State { active: bool }
        enum Event { Status { state: State, count: int }, Empty {}, Ping() }";
    for (ty, arms, missing) in [
        (
            "Event",
            "Event::Status { state: State { active: true }, .. } => {},
             Event::Empty {} => {}, Event::Ping() => {},",
            "Event::Status { state: State { active: false }, .. }",
        ),
        ("(bool,)", "(true,) => {},", "(false,)"),
        ("Option<((), bool)>", "None => {} Some(((), true)) => {}", "Some(((), false))"),
        ("Event", "Event::Status { .. } => {}, Event::Ping() => {},", "Event::Empty {}"),
        ("Event", "Event::Status { .. } => {}, Event::Empty {} => {},", "Event::Ping()"),
    ] {
        let matching =
            |arms: &str| errors(&format!("{types} fn f(x: {ty}) {{ match x {{ {arms} }} }}"));
        assert_eq!(
            matching(arms),
            [format!(
                "E0426 the match does not cover `{missing}` [add an arm: `{missing} => ...,`]"
            )]
        );
        assert_eq!(matching(&format!("{arms} {missing} => {{}},")), NONE, "{missing}");
    }
}

#[test]
fn pattern_suggestions_use_an_imported_module_when_the_type_is_not_in_scope() {
    let check = |arms: &str, errors: &str| {
        let source = format!(
            "use app::event;
            fn take() -> int ! event::Failure | str {{ 1 }}
            fn show(x: event::Item) {{ match x {{ {arms} }}
                match take() {{ Ok(_) => {{}}, Err(e: str) => {{}}, {errors} }} }}"
        );
        check_all(&[
            ("app", &source),
            ("app::event", "pub enum Item { Skip, Set { ready: bool } } pub struct Failure {}"),
        ])
    };
    let missing =
        |pat: &str| format!("E0426 the match does not cover `{pat}` [add an arm: `{pat} => ...,`]");
    assert_eq!(
        check("event::Item::Skip => {}", ""),
        [missing("event::Item::Set { .. }"), missing("Err(e: event::Failure)")]
    );
    let complete = "Err(e: event::Failure) => {}";
    assert_eq!(
        check("Skip => {}", complete),
        ["E0420 `Skip` is a variant of `Item`, not a name here <event::Item::Skip>"]
    );
    assert_eq!(check("event::Item::Skip => {} event::Item::Set { .. } => {}", complete), NONE);
}

#[test]
fn a_refutable_let_renders_its_missing_pattern() {
    assert_eq!(
        errors("fn f(x: (bool,)) { let (true,) = x; }"),
        [
            "E0426 this pattern does not match `(false,)` [add `else { ... }` to a `let`, or use `match`]"
        ]
    );
}

#[test]
fn a_later_empty_field_rules_out_both_sides_of_a_cycle() {
    for variants in ["One(A), Two(B)", "Two(B), One(A)"] {
        let source = format!(
            "enum Void {{}} struct A {{ b: B, v: Void }} struct B {{ a: A }}
            enum Either {{ {variants} }}
            fn f(x: Option<Either>) {{ match x {{ None => {{}} }} }}"
        );
        assert_eq!(errors(&source), NONE, "{variants}");
    }
}

#[test]
fn recursive_payloads_need_a_finite_constructor() {
    let check = |args: &str| {
        errors(&format!(
            "enum Void {{}} enum Lose<A, B> {{ Step(Lose<B, B>), End(A) }}
         fn f(x: Option<Lose<{args}>>) {{ match x {{ None => {{}} }} }}"
        ))
    };
    assert_eq!(check("Void, Void"), NONE);
    for args in ["Void, bool", "bool, Void", "bool, bool"] {
        assert_eq!(
            check(args),
            ["E0426 the match does not cover `Some(_)` [add an arm: `Some(_) => ...,`]"],
            "{args}"
        );
    }
}

#[test]
fn a_later_base_case_can_supply_an_earlier_recursive_field() {
    let types = "enum A { More(B), End } struct B { value: A }";
    for pair in ["(A, B)", "(B, A)"] {
        let source = format!("{types} fn f(x: Option<{pair}>) {{ let Option::None = x; }}");
        assert_eq!(
            errors(&source),
            [
                "E0426 this pattern does not match `Some(_)` [add `else { ... }` to a `let`, or use `match`]"
            ],
            "{pair}"
        );
    }
}

#[test]
fn none_is_exhaustive_when_the_payload_has_no_values() {
    let types = "enum Void {}
        struct Pair { flag: bool, value: Void }
        struct Box<T> { value: T }
        enum Impossible { Record { flag: bool, value: Void }, Tuple(bool, Void) }";
    for payload in ["Void", "Pair", "(bool, Void)", "Box<Box<Void>>", "Impossible"] {
        for body in ["match x { None => {} }", "let Option::None = x;"] {
            let source = format!("{types} fn f(x: Option<{payload}>) {{ {body} }}");
            assert_eq!(errors(&source), NONE, "{payload}: {body}");
        }
    }
}

#[test]
fn a_missing_pattern_names_the_later_possible_unit_case() {
    let matching = |last: &str| {
        errors(&format!(
            "enum Void {{}}
            struct Pair {{ flag: bool, value: Void }}
            enum Mixed {{ Record {{ pair: Pair }}, Tuple((bool, Void)), Covered, Ready }}
            fn f(x: Mixed) {{ match x {{ Mixed::Covered => {{}}, {last} }} }}"
        ))
    };
    assert_eq!(
        matching(""),
        ["E0426 the match does not cover `Mixed::Ready` [add an arm: `Mixed::Ready => ...,`]"]
    );
    assert_eq!(matching("Mixed::Ready => {}"), NONE);
}

#[test]
fn some_is_required_when_the_payload_can_have_values() {
    let types = "enum Void {} enum Stream<T> { More(Stream<List<T>>), End }";
    for (params, payload) in
        [("", "Option<Void>"), ("", "List<Void>"), ("<T>", "T"), ("", "Stream<Void>")]
    {
        let matching = |last: &str| {
            errors(&format!(
                "{types} fn f{params}(x: Option<{payload}>) {{ match x {{ None => {{}}, {last} }} }}"
            ))
        };
        assert_eq!(
            matching(""),
            ["E0426 the match does not cover `Some(_)` [add an arm: `Some(_) => ...,`]"],
            "{payload}"
        );
        assert_eq!(matching("Some(_) => {}"), NONE, "{payload}");
    }
}

#[test]
fn missing_patterns_distinguish_empty_and_nonempty_type_arguments() {
    let matching = |last: &str| {
        errors(&format!(
            "enum Void {{}}
            struct Box<T> {{ value: T }}
            enum Event {{ Impossible(Box<Void>), Possible(Box<bool>), Covered }}
            fn f(x: Event) {{ match x {{ Event::Covered => {{}}, {last} }} }}"
        ))
    };
    assert_eq!(
        matching(""),
        [
            "E0426 the match does not cover `Event::Possible(_)` [add an arm: `Event::Possible(_) => ...,`]"
        ]
    );
    assert_eq!(matching("Event::Possible(_) => {}"), NONE);
}

#[test]
fn earlier_numeric_patterns_make_an_arm_unreachable_only_with_full_coverage() {
    let covered: &[_] =
        &["E0427 this arm never matches, because earlier arms cover it [remove it]"];
    let tuple_arms = "(1..=2, 4..=5) => {} (3..=4, 4) => {}";
    let paired_arms = "(1..=2 | 3..=4, (true, false) | (false, true)) => {}";
    for (ty, earlier, pattern, expected) in [
        ("int", "96..=97 => {}", "b'a'", covered),
        ("int", "1..=5 => {}", "2..=4", covered),
        ("int", "1..=2 => {} 3..=4 => {}", "1..=4", covered),
        ("int", "1..=2 | 3..=4 => {}", "1..=4", covered),
        ("int", "1..=2 | 3..=4 if x > 2 => {}", "1..=4", &NONE),
        ("int", "1 => {} 2 => {}", "1..=2", covered),
        ("num", "1..=2 => {}", "1.5", covered),
        ("num", "1.50 => {}", "1.5", covered),
        ("num", "1..=2 => {} 3..=4 => {}", "1..=4", &NONE),
        ("int", "1..=4 if x > 1 => {}", "2", &NONE),
        ("int", "1..=3 => {}", "3..=5", &NONE),
        ("int", "2 => {}", "1..=3", &NONE),
        ("(int, int)", tuple_arms, "(1..=4, 4..=5)", &NONE),
        ("(int, int)", tuple_arms, "(1..=4, 4)", covered),
        ("(int, (bool, bool))", paired_arms, "(1..=4, (true, false) | (false, true))", covered),
        ("(int, (bool, bool))", paired_arms, "(1..=4, (true, false) | (true, true))", &NONE),
    ] {
        let source =
            format!("fn f(x: {ty}) {{ match x {{ {earlier} {pattern} => {{}} _ => {{}} }} }}");
        assert_eq!(errors(&source), expected, "{source}");
    }
}

#[test]
fn a_range_bound_with_a_mistyped_constant_reports_a_type_error() {
    let source = "const BAD: int = \"text\"; fn f(x: int) { match x { BAD..=2 => {} _ => {} } }";
    let found = errors(source);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].starts_with("E0401 expected `int`, found `str`"), "{found:?}");
    assert_eq!(found[1], "E0436 the value of `BAD` is not an integer range bound");
}

#[test]
fn a_pattern_does_not_decode_a_negated_string_as_a_number() {
    let source = "const X: int = - // invalid\n r#\"xyz\"#;
        fn main() { match 0 { X => {} _ => {} } }";
    assert!(errors(source).iter().any(|error| error.starts_with("E0412 `-` needs a number")));
}

#[test]
fn a_constant_in_a_pattern_stands_for_its_value() {
    let matching = |arms: &str| {
        errors(&format!(
            "const ONE: int = 1; const TWO: int = ONE + 1; const NAME: str = \"a\";
            fn f(n: int) {{ match n {{ {arms} }} }}"
        ))
    };
    assert_eq!(matching("ONE => {} _ => {}"), NONE);
    assert_eq!(matching("ONE => {}")[0][..5], *"E0426");
    assert_eq!(matching("ONE => {} 1 => {} _ => {}")[0][..5], *"E0427");
    assert_eq!(matching("NAME => {} _ => {}")[0][..5], *"E0401");
    assert_eq!(matching("-1..=ONE => {} ONE..=5 => {} _ => {}"), NONE);
    assert_eq!(
        matching("ONE..=NAME => {} _ => {}"),
        ["E0401 the pattern is for `str`, but the value is `int`"]
    );
    assert_eq!(matching("ONE..=TWO => {} _ => {}")[0][..5], *"E0436");
    assert_eq!(matching("n..=5 => {} _ => {}")[0][..5], *"E0436");
    assert_eq!(
        matching("ONE..=-0x1 => {} _ => {}"),
        ["E0121 this range has no values, because it starts after its end"]
    );
    assert_eq!(
        matching("TWO => {} _ => {}"),
        [
            "E0436 the value of `TWO` is not a literal, so it is not a pattern [compare it in a condition: `value if value == TWO => ...`]"
        ]
    );
    assert_eq!(
        matching("OEN => {}"),
        [
            "E0436 there is no constant or variant `OEN` [the name of a new variable starts with a small letter]"
        ]
    );
}

#[test]
fn a_fallible_type_inside_an_option_uses_the_error_operator() {
    let source = "struct Bad {}
        fn f(x: Option<Fallible<List<int>, Bad>>) {
            match x { Some(Ok(a)) => print(a), Some(Err(_)) => {}, None => {} }
        }
        fn g(x: Option<List<int> ! Bad>) { f(x); }";
    let found = errors(source);
    assert_eq!(found.len(), 3, "{found:?}");
    for error in found {
        assert!(error.contains("write `T ! E`"), "{error}");
    }
    assert_eq!(errors(&source.replace("Fallible<List<int>, Bad>", "List<int> ! Bad")), NONE);
}

#[test]
fn an_unqualified_variant_keeps_the_type_of_its_nested_patterns() {
    let types = "enum Qual { Left, Right } enum Node<T> { Wrap(T), Field { value: T } }";
    for (outer, pattern) in [("Wrap", "Wrap(Left)"), ("Field", "Field { value: Left }")] {
        let source =
            format!("{types} fn f(x: Node<Qual>) {{ match x {{ {pattern} => {{}}, _ => {{}} }} }}");
        assert_eq!(
            errors(&source),
            [
                format!("E0420 `{outer}` is a variant of `Node`, not a name here <Node::{outer}>"),
                "E0420 `Left` is a variant of `Qual`, not a name here <Qual::Left>".into(),
            ]
        );
    }
}

#[test]
fn a_record_pattern_rejects_a_repeated_field() {
    let types = "struct Point { x: int, y: bool } enum Shape { Point { x: int, y: bool } }";
    let check = |functions: &str| errors(&format!("{types} {functions}"));
    for source in [
        "fn f(point: Point) { match point { Point { x: 1, x: 2, .. } => {} _ => {} } }",
        "fn f(shape: Shape) { match shape { Shape::Point { x: 1, x: 2, .. } => {} _ => {} } }",
        "fn f(point: Point) -> int { let Point { x, x, .. } = point; x }",
    ] {
        assert_eq!(check(source), ["E0415 the pattern already matches the field `x`"], "{source}");
    }
    assert_eq!(
        check(
            "fn f(point: Point) -> int { let Point { y, x } = point; if y { x } else { 0 } }
            fn g(shape: Shape) { match shape { Shape::Point { y: true, x: 1 } => {} _ => {} } }"
        ),
        NONE
    );
}

#[test]
fn a_variant_name_is_not_a_variable() {
    let source = "enum E { X, Y } fn f(e: E) { match e { X => {} } }";
    assert_eq!(errors(source), ["E0420 `X` is a variant of `E`, not a name here <E::X>"]);
    let source = "enum E { X(int), Y } fn f(e: E) { match e { X(_) => {} E::Y => {} } }";
    assert_eq!(errors(source), ["E0420 `X` is a variant of `E`, not a name here <E::X>"]);
    // The names in a wrong pattern are there, so their uses are not errors.
    let source = "enum E { X(int), Y { a: int } }
        fn f(e: E) -> int { match e { X(b) => b, E::Y { a } => a } }
        fn g(e: E) -> int { match e { E::X(b) => b, Y { a } => a } }";
    assert_eq!(
        errors(source),
        [
            "E0420 `X` is a variant of `E`, not a name here <E::X>",
            "E0420 `Y` is a variant of `E`, not a name here <E::Y>"
        ]
    );
    let source = "struct P { a: int } fn f(p: P) -> int { match p { P(b) => b } }";
    assert_eq!(
        errors(source),
        ["E0422 a struct pattern needs its fields in braces [write `P { field, .. }`]"]
    );
    let source = "fn f(r: int ! str) -> int { match r { Ok(Ok(a)) => a, Err(_) => 0 } }";
    assert_eq!(
        errors(source),
        [
            "E0423 `Ok(...)` holds the value itself, so no `Ok` is in it [all errors are in one union: write `Ok(value) => ...` and `Err(error: str) => ...`]"
        ]
    );
    let source = "fn f(r: int ! str) -> int { match r { Ok(a, b) => a + b, Err(_) => 0 } }";
    assert_eq!(errors(source), ["E0422 `Ok` has one value: `Ok(value)`"]);
    let source = "struct A {}\nstruct B {}\ntype F = A | B;
fn f(x: F) { match x { Err(e: B) => {} _ => {} } }";
    assert_eq!(
        errors(source),
        [
            "E0423 `Err` matches a fallible value, not `A | B` [this is the error itself: write the pattern without `Err(...)`, such as `error: A => ...`]"
        ]
    );
    let source = "fn f(n: Option<int>) -> int { match n { Ok(a) => a, Err(_) => 0 } }";
    assert_eq!(
        errors(source),
        [
            "E0423 `Ok` matches a fallible value, not `Option<int>` [write `Some(value)`]",
            "E0423 `Err` matches a fallible value, not `Option<int>` [write `None`]"
        ]
    );
    let source = "fn f(n: int) -> int { if let Ok(a) = n { a } else { 0 } }";
    let help = "this value cannot fail, for example because a `?` gave the error to the caller: use the value itself";
    assert_eq!(
        errors(source),
        [format!("E0423 `Ok` matches a fallible value, not `int` [{help}]")]
    );
    assert_eq!(
        body_errors("let a = null;"),
        [
            "E0400 there is no `null` here [a value that can be missing is an `Option<T>`; write `None`]"
        ]
    );
    assert_eq!(
        body_errors("eprint(1);"),
        ["E0400 there is no `eprint` here [write `print_error(value)`]"]
    );
    assert_eq!(body_errors("let a = none;"), ["E0400 there is no `none` here <None>"]);
    // `Iterate` is a trait, which is never a value.
    let unknown = "E0400 there is no `iterate` here [declare it, or import it with `use`]";
    assert_eq!(body_errors("iterate([1]);"), [unknown]);
}

#[test]
fn repeated_bindings_in_one_scope_use_the_latest_name() {
    let source = r#"
        fn f() -> str {
            let value = true;
            let value = if value { 1 } else { 0 };
            let value = if value == 1 { "one" } else { "zero" };
            value
        }
    "#;
    assert_eq!(errors(source), NONE);
    let padding = (0..32).map(|i| format!("let n{i} = value;")).collect::<String>();
    let large =
        source.replace("let value = if value ==", &format!("{padding} let value = if value =="));
    assert_eq!(errors(&large), NONE);
}

#[test]
fn leaving_nested_blocks_restores_each_shadowed_binding() {
    let source = r#"
        fn f() -> bool {
            let value = true;
            let _: int = {
                let value = 1;
                let _: str = {
                    let value = "inner";
                    value
                };
                value
            };
            value
        }
    "#;
    assert_eq!(errors(source), NONE);
}

#[test]
fn an_or_pattern_binding_shadows_a_name_in_the_same_scope() {
    let source = "enum Choice { Left(int), Right(int) }
        fn f(choice: Choice) -> int {
            let value = true;
            let Choice::Left(value) | Choice::Right(value) = choice;
            value
        }";
    assert_eq!(errors(source), NONE);
}

#[test]
fn a_variable_of_an_ended_block_is_named() {
    let help = "ended with its block: declare it before that block, or give the value of the \
                block to a variable";
    let source = "fn f(o: Option<int>) -> int {
    match o {
        Some(part) => { let total = part + 1; total }
        None => total,
    }
}";
    let error = format!("E0400 there is no `total` here [the `total` of line 3 {help}]");
    assert_eq!(errors(source), [error]);
    // A name that is only similar is a worse guess than the same name.
    let error = format!("E0400 there is no `item` here [the `item` of line 1 {help}]");
    assert_eq!(errors("fn f(items: List<int>) -> int { for item in items {} item }"), [error]);
}

#[test]
fn a_fallible_closure_can_run_for_ever() {
    let start = "fn both<T, E>(work: fn() -> T ! E) -> T ! E { work() }";
    let check = |body: &str| errors(&format!("{start} fn f() {{ {body} }}"));
    assert_eq!(check("both(() => { loop { print(1); } });"), NONE);
    assert_eq!(check("let n: int = both(() => { loop { return 3; } })?;"), NONE);
    assert_eq!(check("both(() => panic(\"no\"));"), NONE);
    assert_eq!(check("both(() => { print(1); }); print(\"{both(() => 1)}\");"), NONE);
}

#[test]
fn mixed_error_union_callback_infers_the_remaining_errors() {
    for (declarations, failures) in [
        ("struct B {} struct A {}", "A | B"),
        ("struct A {} struct B {}", "A | B"),
        ("struct B {} struct A {} struct C {}", "A | B | C"),
        ("struct A {}", "A"),
    ] {
        let source = format!(
            "{declarations}
            fn take<T>(read: fn() -> int ! A | T) {{}}
            fn read() -> int ! {failures} {{ 1 }}
            fn main() {{ take(read); }}"
        );
        assert_eq!(analysis_codes(&source), NONE, "{source}");
    }
}

#[test]
fn union_diagnostics_sort_names_independently_of_declaration_order() {
    let source = "struct C {} struct B {} struct A {}
        fn read() -> int ! B | A { 0 }
        fn f() -> int ! C { read()? }";
    let found = errors(source);
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("`int ! A | B | C`"), "{found:?}");
}

#[test]
fn callback_error_parameters_come_from_arguments_not_union_order() {
    let start = "struct A {} struct B {} fn read() -> int ! A | B { 1 }
        fn take<X,Y>(read: fn() -> int ! X | Y, x: X, y: Y) {}
        fn pair<X,Y>(read: fn() -> int ! X | Y) {}";
    let call = |text: &str| analysis_codes(&format!("{start} fn main() {{ {text}; }}"));
    assert_eq!(call("take(read, B {}, A {})"), NONE);
    assert_eq!(call("take(read, A {}, B {})"), NONE);
    assert_eq!(call("pair(read)"), ["E0401"]);
    assert_eq!(call("pair::<B,A>(read)"), NONE);
}

#[test]
fn an_error_from_the_callback_can_also_come_from_its_caller() {
    let source = "struct A {} fn read() -> int ! A { 1 }
        fn handle(value: int ! A) {}
        fn wrap<E>(work: fn() -> int ! E) -> int ! A | E { work()? }
        fn main() {
            handle(wrap(() => { read()?; read() }));
            handle(wrap(read));
            handle(wrap(() => 1));
        }";
    assert_eq!(errors(source), NONE);
}

#[test]
fn mixed_error_union_callback_rejects_a_missing_fixed_error() {
    let source = "struct A {} struct B {}
        fn take<T>(read: fn() -> int ! A | T) {}
        fn read() -> int ! B { 1 }
        fn main() { take(read); }";
    assert_eq!(analysis_codes(source), ["E0401"]);
}

#[test]
fn mixed_error_union_callback_respects_the_type_from_another_argument() {
    let source = "struct A {} struct B {} struct C {}
        fn take<T>(other: T, read: fn() -> int ! A | T) {}
        fn read() -> int ! A | B { 1 }
        fn main() { take(C {}, read); }";
    assert_eq!(analysis_codes(source), ["E0401"]);
}

#[test]
fn an_endless_while_as_the_result_is_a_loop() {
    let found = errors("fn f(a: int) -> int { while true { if a > 1 { return a; } } }");
    assert!(
        found.iter().any(|error| error.starts_with("E0401") && error.contains("write `loop`")),
        "{found:?}"
    );
}

#[test]
fn help_for_an_option_fits_the_result_of_the_function() {
    let help = |result: &str| {
        let source = format!(
            "struct E {{ a: int }}\nfn f(a: List<int>){result} {{ let x = a.first()?; stop(\"\") }}"
        );
        let found = errors(&source);
        let own = found.iter().find(|error| error.starts_with("E0418")).unwrap();
        own.split(" [").nth(1).unwrap().trim_end_matches(']').to_string()
    };
    assert_eq!(help(""), "return early with `let Some(x) = value else { return; };`");
    assert_eq!(
        help(" -> Option<int> ! E"),
        "return early with `let Some(x) = value else { return None; };`, or give `None` an error: `value.or_error(MyError { ... })?`"
    );
    assert_eq!(help(" -> int ! E"), "give `None` an error: `value.or_error(MyError { ... })?`");
    assert_eq!(
        help(" -> int"),
        "return early with `let Some(x) = value else { return other; };`, or use another value: `value.unwrap_or(other)`"
    );
}

#[test]
fn a_question_mark_on_an_option_needs_an_option_as_the_result() {
    let check =
        |code: &str| errors(&format!("struct E {{ a: int }} fn g() -> int ! E {{ 1 }} {code}"));
    assert_eq!(check("fn f(a: List<int>) -> Option<int> { Some(a.first()? + 1) }"), NONE);
    assert_eq!(
        check("fn f(a: List<Option<int>>) -> Option<str> { Some(\"{a.first()??}\") }"),
        NONE
    );
    assert_eq!(
        check("fn f(a: List<str>) -> Option<List<int>> { Some(a.map(x => int::parse(x)?)) }"),
        [
            "E0418 `?` gives `None` to the caller, so the closure must give an `Option` [`?` leaves only the closure: use a `for` loop to leave the function, or another value: `value.unwrap_or(other)`]"
        ]
    );
    assert_eq!(
        check("fn f() -> Option<int> { Some(g()?) }"),
        [
            "E0411 `?` returns `E`, which the result type `Option<int>` does not have [declare the result as `Option<int> ! E`, or handle the error]"
        ]
    );
    assert_eq!(
        check("fn f(a: List<int>) -> Option<int> { Some(a?) }"),
        ["E0418 `?` needs a fallible value or an `Option`, found `List<int>` [remove the `?`]"]
    );
    let contract = check("fn f(a: List<int>) -> Option<int> requires a.first()? > 1 { None }");
    assert!(contract[0].starts_with("E0444"), "{contract:?}");
}

#[test]
fn help_for_an_option_in_a_test_makes_the_test_fail() {
    let found = errors("test \"a\" { let a = [1].first()?; }");
    assert!(found[0].contains("else { panic("), "{found:?}");
}

#[test]
fn text_access_distinguishes_characters_from_bytes() {
    assert_eq!(
        body_errors("let _ = \"é\"[0];"),
        [
            "E0417 `str` has no `[index]` [`text.char_at(index)` gives an `Option<str>`; `text.byte_at(index)` gives an `Option<int>`]"
        ]
    );
    assert_eq!(
        body_errors("for c in \"é\" { print(c); }"),
        [
            "E0419 `for` cannot read the values of `str` [use `text.chars()` for characters, `text.lines()` for lines or `text.to_bytes()` for bytes]"
        ]
    );
}

#[test]
fn methods_of_other_languages_have_a_replacement() {
    let check = |value: &str| body_errors(&format!("let x = {value};"));
    assert_eq!(check("\"a\".charAt(0)"), ["E0404 `str` has no method `charAt` <char_at>"]);
    assert_eq!(check("\"a\".toUpperCase()"), ["E0404 `str` has no method `toUpperCase` <upper>"]);
    assert_eq!(check("\"a\".to_lower()"), ["E0404 `str` has no method `to_lower` <lower>"]);
    assert_eq!(
        check("[1: 2].set(1, 3)"),
        ["E0404 `Map<int, int>` has no method `set` [write `map[key] = value;`]"]
    );
    assert_eq!(
        check("(-3).signum()"),
        [
            "E0404 `int` has no method `signum` [write `if x < 0 { -1 } else if x > 0 { 1 } else { 0 }`]"
        ]
    );
    assert_eq!(check("[1: 2].items"), ["E0405 `Map<int, int>` has no field `items` <entries()>"]);
    assert_eq!(
        errors("struct K { a: int, b: int } fn f(k: K) -> int { k.1 }"),
        ["E0405 `K` has no part `1` [only a tuple has numbers; the fields are `a`, `b`]"]
    );
    assert_eq!(
        errors("fn f(k: (int, int)) -> int { k.2 }"),
        ["E0405 `(int, int)` has no part `2` [it has 2 parts, and the first is `.0`]"]
    );
}

#[test]
fn a_method_without_parentheses_only_gets_a_fix_if_no_arguments_are_required() {
    let check = |value: &str| body_errors(&format!("let x = {value};"));
    for name in ["all", "every"] {
        assert_eq!(
            check(&format!("[1].{name}")),
            [format!("E0405 `List<int>` has no field `{name}` [call it as `value.all(matches)`]")]
        );
    }
    assert_eq!(check("[1].len"), ["E0405 `List<int>` has no field `len` <()>"]);
    assert_eq!(
        check("b\"a\".join"),
        ["E0405 `bytes` has no field `join` [call it as `bytes::join(parts)`]"]
    );
    assert_eq!(
        check("List::all"),
        [
            "E0432 `all` is a method; call it on a value [write `value.all(matches)`, or a closure `v => v.all(matches)`]"
        ]
    );
}

#[test]
fn removing_a_redundant_call_must_not_discard_arguments() {
    for call in ["[1].clone", "[1].iter", "1.to_num"] {
        let source =
            format!("fn item() -> int {{ print(42); 1 }} fn f() {{ print({call}(item())); }}");
        let found = errors(&source);
        let empty = body_errors(&format!("print({call}());"));
        assert_eq!(found.len(), 1);
        assert_eq!(empty, [format!("{} <>", found[0])]);
    }
}

#[test]
fn a_mutating_method_fix_needs_a_mutable_receiver() {
    for (call, edit) in
        [("xs.append(2)", "<push>"), ("push(xs, 2)", "<xs.push(2)>"), ("let _ = xs.pop", "<()>")]
    {
        let check = |binding: &str| body_errors(&format!("let {binding} = [1]; {call};"));
        let fixed = check("xs");
        assert!(
            fixed.len() == 1
                && fixed[0].contains("on a mutable variable")
                && fixed[0].ends_with(']'),
            "{fixed:?}"
        );
        let mutable = check("mut xs");
        assert!(mutable.len() == 1 && mutable[0].ends_with(edit), "{mutable:?}");
    }
    let temporary = body_errors("[1].append(2);");
    assert!(temporary[0].ends_with("`target.push(value)`]"));
}

#[test]
fn exact_number_sqrt_suggests_sqrt_float() {
    for ty in ["int", "num"] {
        assert_eq!(
            errors(&format!("fn f(x: {ty}) {{ let _ = x.sqrt(); }}")),
            [format!("E0404 `{ty}` has no method `sqrt` [write `x.sqrt_float()`]")]
        );
    }
    assert_eq!(errors("fn f(x: float) -> float { x.sqrt() }"), NONE);
}

#[test]
fn similar_float_names_are_not_interchangeable() {
    for (alias, name) in [("ln_1p", "log1p"), ("exp_m1", "expm1")] {
        assert_eq!(
            body_errors(&format!("print(0.5f.{alias}());")),
            [format!("E0404 `float` has no method `{alias}` <{name}>")]
        );
    }
    assert_eq!(
        body_errors("print(0.5f.mul_add(2f, 1f));"),
        ["E0404 `float` has no method `mul_add` <fma>"]
    );
    for name in ["atanh", "logb", "log10p1", "logf"] {
        let found = body_errors(&format!("print(0.5f.{name}());"));
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("[the methods are "), "{found:?}");
        assert!(!found[0].contains('<'), "{found:?}");
    }
    assert_eq!(
        body_errors("print(0.5f.to_fixed(2));"),
        ["E0404 `float` has no method `to_fixed` <fixed>"]
    );
}

#[test]
fn a_method_rename_must_fit_the_arguments() {
    for (call, example) in [
        ("append()", "target.push(value)"),
        ("pusch()", "target.push(value)"),
        ("every()", "value.all(matches)"),
        ("length(1)", "value.len()"),
        ("append(item: 2)", "target.push(value)"),
        (r#"append("x")"#, "target.push(value)"),
    ] {
        let found = body_errors(&format!("let mut xs = [1]; xs.{call};"));
        assert!(found.len() == 1 && found[0].ends_with(&format!("`{example}`]")), "{found:?}");
    }
    assert_eq!(
        errors("fn g() -> int ! str { 1 } fn f() { print(g().to_string()); }"),
        [
            "E0404 `int ! str` has no method `to_string` [handle the error first, for example with `?`]"
        ]
    );
    for (call, example) in [
        (r#"b"a".includes((97))"#, "value.contains(part)"),
        (r#"b"a".has("a")"#, "value.contains(part)"),
        (r#""abc".index_of(b"a")"#, "value.find(part)"),
        (r#""abc".index_of(start: true, part: "b")"#, "value.find(part)"),
        ("[1].every(3)", "value.all(matches)"),
        (r#""abc".index_of([1])"#, "value.find(part)"),
        (r#""abc".index_of([1: 1])"#, "value.find(part)"),
        (r#""abc".index_of((1, 2))"#, "value.find(part)"),
        (r#"b"a".includes(-1)"#, "value.contains(part)"),
        ("[1].every((a, b) => true)", "value.all(matches)"),
        ("[1].every((x: str) => true)", "value.all(matches)"),
        ("[1].every(x => 1)", "value.all(matches)"),
    ] {
        let found = body_errors(&format!("let _ = {call};"));
        assert!(found.len() == 1 && found[0].ends_with(&format!("`{example}`]")), "{found:?}");
    }
    for call in ["index_of(\"b\")", "index_of(start: 0, part: \"b\")"] {
        let found = body_errors(&format!("let _ = \"abc\".{call};"));
        assert_eq!(found, ["E0404 `str` has no method `index_of` <find>"]);
    }
}

#[test]
fn method_edits_check_and_keep_explicit_type_arguments() {
    for call in [
        "[1].leng::<int>()",
        "len::<int>([1])",
        "[1].mapp::<int, str>(x => 1)",
        "[1].mapp::<str>(x => 1)",
        "map::<str>([1], x => 1)",
    ] {
        let found = body_errors(&format!("let _ = {call};"));
        assert!(found.len() == 1 && found[0].contains("[call it as `value."), "{found:?}");
    }
    assert_eq!(
        body_errors("let _ = [1].mapp::<num>(x => 1);"),
        ["E0404 `List<int>` has no method `mapp` <map>"]
    );
    assert_eq!(
        body_errors("let _ = map::<num>([1], x => 1);"),
        ["E0400 `map` is a method, not a function <[1].map::<num>(x => 1)>"]
    );
    assert!(body_errors("let xs: List<num> = [1].map::<num>(x => 1);").is_empty());
}

#[test]
fn method_edits_respect_explicit_trait_bounds() {
    let check = |call: &str| {
        errors(&format!(
            "struct P {{}} struct Sender {{ fn send<X: Ord>(self, x: X) {{}} }} fn main() {{ let a = Sender {{}}; {call}; }}"
        ))
    };
    for call in ["send::<P>(a, P {})", "a.sned::<P>(P {})"] {
        let found = check(call);
        assert!(found.len() == 1 && found[0].ends_with("`value.send(x)`]"), "{found:?}");
    }
    assert_eq!(
        check("send::<int>(a, 2)"),
        ["E0400 `send` is a method, not a function <a.send::<int>(2)>"]
    );
    assert!(check("a.send::<int>(2)").is_empty());
}

#[test]
fn method_edits_check_nested_types_without_losing_contextual_conversions() {
    for (setup, item) in [
        ("let mut xs = [[1]];", r#"["a"]"#),
        ("let mut xs = [Some(1)];", r#"Some("a")"#),
        ("let mut xs = [(1, 2)];", r#"("x", 2)"#),
        ("let mut xs = [[1.5]]; let v = [2];", "(v)"),
        ("let mut xs = [[1.5]]; let v = [2];", "{v}"),
        ("let mut xs = [[[1.5]]]; let v = [2];", "[v]"),
        ("let mut xs = [Some([1.5])]; let v = [2];", "Some(v)"),
        ("let mut xs = [(x: int) => [1.5]]; let v = [2];", "(x: int) => v"),
    ] {
        for call in [format!("xs.append({item})"), format!("push(xs, {item})")] {
            let errors = body_errors(&format!("{setup} {call};"));
            assert!(
                errors.len() == 1 && errors[0].ends_with("`target.push(value)`]"),
                "{errors:?}"
            );
        }
    }
    for (values, item) in [
        ("[[1.5]]", "[2]"),
        ("[[1]]", "[]"),
        ("[Some(1)]", "None"),
        ("[Some(1.5)]", "Some(2)"),
        ("[[1: 1.5]]", "[2: 2]"),
    ] {
        let source = format!("let mut xs = {values}; xs.append({item});");
        let errors = body_errors(&source);
        assert!(errors.len() == 1 && errors[0].ends_with("<push>"), "{errors:?}");
        assert!(body_errors(&source.replace("append", "push")).is_empty());
    }
}

#[test]
fn a_call_of_a_method_as_a_function_shows_the_method_call() {
    let check = |call: &str| body_errors(&format!("let x = {call};"));
    let is_method =
        |name: &str, fix: &str| [format!("E0400 `{name}` is a method, not a function <{fix}>")];
    assert_eq!(check("map([1], x => x + 1)"), is_method("map", "[1].map(x => x + 1)"));
    assert_eq!(check("min(1 + 2, 4)"), is_method("min", "(1 + 2).min(4)"));
    assert_eq!(check("len([1])"), is_method("len", "[1].len()"));
    assert_eq!(check("min(1.5, 4)"), is_method("min", "1.5.min(4)"));
    assert_eq!(body_errors("let mut xs = [1.5]; push(xs, 2);"), is_method("push", "xs.push(2)"));
    let wrong = body_errors(r#"let mut xs = [1]; push(xs, "x");"#);
    assert!(wrong.len() == 1 && wrong[0].ends_with("`target.push(value)`]"), "{wrong:?}");
    assert_eq!(
        check(r#"contains(b"a", 97)"#),
        ["E0400 `contains` is a method, not a function [call it as `value.contains(part)`]"]
    );
    assert_eq!(
        check(r#"find("abc", start: 1, part: "c")"#),
        is_method("find", r#""abc".find(start: 1, part: "c")"#)
    );
    assert_eq!(
        check("all([1])"),
        ["E0400 `all` is a method, not a function [call it as `value.all(matches)`]"]
    );
    assert_eq!(
        check("List::push"),
        [
            "E0432 `push` is a method; call it on a value [call `push` on a mutable variable: `target.push(value)`]"
        ]
    );
    assert_eq!(check("Vec::new()"), ["E0400 there is no type or module `Vec` here <List>"]);
    assert_eq!(
        check("fs::Writer::append(\"a\")"),
        ["E0400 there is no type or module `fs` here [add `use std::fs;`, or run `osso fmt`]"]
    );
    let own = "fn min(a: int, b: int) -> int { a } fn f() { min(1, 2); }";
    assert_eq!(errors(own), NONE);
}

#[test]
fn constructors_and_file_literals_need_plain_arguments() {
    assert_eq!(codes("let _ = Some(mut 1);"), ["E0407"]);
    assert_eq!(codes("let _ = Option::Some(mut 2);"), ["E0407"]);
    let source = "enum Boxed { Item(int) }
        fn value() -> int ! str { Ok(wrong: 1) }
        fn fail() -> int ! str { Err(mut \"error\") }
        fn main() { let _ = Boxed::Item(mut 5); }";
    assert_eq!(analysis_codes(source), ["E0406", "E0407", "E0407"]);
    for name in ["include_text", "include_bytes"] {
        let errors = body_errors(&format!("let _ = {name}(mut \"unused\");"));
        assert!(errors[0].starts_with(&format!("E0443 `{name}` needs the path")), "{errors:?}");
    }
    for call in ["some(mut 1)", "ok(x: 1)", "err(mut 2)"] {
        let errors = body_errors(&format!("let _ = {call};"));
        assert!(errors[0].ends_with("[declare it, or import it with `use`]"), "{errors:?}");
    }
}

#[test]
fn a_variant_with_values_is_not_a_function() {
    assert_eq!(
        errors("enum E { One(int) } fn f() { [1].map(E::One); }"),
        [
            "E0422 this variant has values: `E::One(_)` [give it the value: `E::One(value)`; as a function it is `value => E::One(value)`]"
        ]
    );
}

#[test]
fn the_arguments_of_a_type_have_the_traits_that_it_asks_for() {
    let start = "trait Named { pure fn name(self) -> str; }
        struct Box<T: Named> { item: T } enum Maybe<T: Named> { Full(T), Empty }
        trait Sorted<K: Ord> { pure fn key(self) -> K; }
        trait Other<T> { pure fn get(self) -> T; }
        trait Needs<N: Named> { pure fn name(self) -> str; }";
    let int = "E0402 `int` does not implement `Named` [write `impl Named for int { ... }` in the module of the trait]";
    let bound = "E0402 `T` does not implement `Named` [add the bound: `T: Named`]";
    let order = "E0402 `K` does not implement `Ord` [add the bound: `K: Ord`]";
    for (code, error) in [
        ("fn f() { let _ = Box { item: 3 }; }", int),
        ("fn f() { let _ = Maybe::Full(3); }", int),
        ("fn f(box: Box<int>) {}", int),
        ("fn f(value: Other<Box<int>>) {}", int),
        ("fn f(value: Needs<int>) {}", int),
        ("struct Outer { item: Other<Box<int>> }", int),
        ("struct Outer { item: (Box<int>, Maybe<int>) }", int),
        ("enum Outer { One(Needs<int>) }", int),
        ("fn f<T: Needs<int>>(item: T) {}", int),
        ("struct Outer<T: Other<Box<int>>> { item: T }", int),
        ("trait Child: Other<Box<int>> {}", int),
        ("trait Marker<T> {} impl Marker<Box<int>> for int {}", int),
        ("trait Mark {} impl Mark for List<Box<int>> {}", int),
        ("type Both = Other<int> & Needs<int>; trait Child: Both {}", int),
        ("trait UsesBox { pure fn take(self, box: Box<int>); }", int),
        ("trait UsesBox { pure fn give(self) -> Box<int>; }", int),
        ("struct Outer { box: Option<Box<int>> }", int),
        ("enum Outer { One, Two(str, Box<int>) }", int),
        ("fn f<T>(item: T) -> Box<T> { Box { item } }", bound),
        ("struct Outer<T> { box: Box<T> }", bound),
        ("struct Own<K>: Sorted<K> { k: K, pure fn key(self) -> K { self.k } }", order),
    ] {
        assert_eq!(errors(&format!("{start} {code}")), [error], "{code}");
    }
    let pair = "struct Pair<A: Named, B: Named> { a: A, b: B }";
    let string = int.replace("`int`", "`str`").replace("for int", "for str");
    for f in [
        "fn f(x: Pair<int, str>) {}",
        "fn f(x: Box<int>, y: Maybe<str>) {}",
        "trait Q { fn f(self, x: Pair<int, str>); }",
    ] {
        assert_eq!(errors(&format!("{start} {pair} {f}")), [int, &string]);
    }
    let right = "struct Outer<T: Named> { box: Box<T> }
        fn f<T: Named>(item: T) -> Outer<T> { Outer { box: Box { item } } }
        fn use_traits<T: Named>(other: Other<Box<T>>, needs: Needs<T>) {}
        trait UsesBox<T: Named> { pure fn swap(self, box: Box<T>) -> Box<T>; }";
    assert_eq!(errors(&format!("{start} {right}")), NONE);
}

#[test]
fn return_and_question_need_a_function_to_leave() {
    let start = "struct B {} pure fn g() -> int ! B { Err(B {}) }";
    let places = [
        ("a constant", "const A: int = { LEAVE; 1 };"),
        ("a default value", "struct S { a: int = { LEAVE; 1 } }"),
        ("a default value", "fn f(a: int = { LEAVE; 1 }) -> int ! B { a }"),
        ("a default value", "trait P { fn f(self, a: int = { LEAVE; 1 }); }"),
        ("a contract", "fn f(a: int) -> int ! B requires { LEAVE; true } { a }"),
        ("a contract", "fn f(a: int) -> int ! B ensures { LEAVE; true } { a }"),
    ];
    for (place, source) in places {
        for (word, leave) in [("return", "return 1"), ("?", "g()?")] {
            let found = errors(&format!("{start} {}", source.replace("LEAVE", leave)));
            assert_eq!(found.len(), 1, "{found:?}");
            let error = format!("E0444 `{word}` cannot stand in {place}, because");
            assert!(found[0].starts_with(&error), "{found:?}");
        }
    }
    let closure = "requires [a].all(x => { if x > 1 { return false; } true })";
    assert_eq!(errors(&format!("fn f(a: int) -> int {closure} {{ return a; }}")), NONE);
}

#[test]
fn a_literal_cannot_make_a_value_of_a_type_without_fields_to_set() {
    let error = |name: &str, help: &str| {
        format!(
            "E0445 `{name}` has no fields to set, so a literal cannot make a value of it [{help}]"
        )
    };
    assert_eq!(body_errors("let _: int = int {};"), [error("int", "write `0`")]);
    assert_eq!(body_errors("let _: List<int> = List {};"), [error("List", "write `[]`")]);
    assert_eq!(body_errors("let _: Set<int> = Set {};"), [error("Set", "call `Set::from`")]);
    assert_eq!(errors("struct Own {} fn f() -> Own { Own {} }"), NONE);
}

#[test]
fn a_header_names_hash_and_reflect_only_when_the_fields_have_them() {
    let key = "E0402 `float` does not implement `Hash` [a map key cannot contain a `float` or a function]";
    assert_eq!(errors("struct S: Hash { a: int, f: float }"), [key]);
    assert_eq!(errors("trait P: Hash {} enum S: P { A, B(float) }"), [key]);
    let bound = "E0402 `List<T>` does not implement `Hash` [add the bound: `T: Hash`]";
    assert_eq!(errors("struct S<T>: Hash { all: List<T> }"), [bound]);
    assert_eq!(errors("struct S<T: Hash>: Hash { all: List<T>, next: Option<S<T>> }"), NONE);
    let function = errors("struct S: Reflect { f: fn(int) -> int }");
    assert!(function[0].starts_with("E0402 `fn(int) -> int` does not implement `Reflect`"));
}

#[test]
fn recursive_structural_bounds_do_not_depend_on_conditional_child_impls() {
    let check = |extra: &str, call: &str| {
        errors(&format!(
            "trait Marker: Hash {{}} impl<T: Hash> Marker for Option<T> {{}}
         struct Node {{ next: Option<Node>, {extra} }}
         fn check_key<T: Hash>() {{}} fn main() {{ {call}::<Node>(); }}"
        ))
    };
    assert_eq!(check("", "check_key"), NONE);
    assert_eq!(check("", "chek_key"), ["E0400 there is no `chek_key` here <check_key>"]);
    assert_eq!(
        check("x: float", "check_key"),
        [
            "E0402 `Node` does not implement `Hash` [a map key cannot contain a `float` or a function]"
        ]
    );
}

#[test]
fn errors_of_one_union_have_different_declarations() {
    let start = "struct E<T> { v: T } fn f<T>(v: T) -> int ! E<T> { Err(E { v }) }";
    let error = "E0310 `match` cannot tell the errors `E<int>` and `E<str>` apart: a value does not know its type arguments [use another struct or enum for one of them, such as with `map_err`]";
    let union = "fn g() -> int ! E<int> | E<str> { 1 }";
    assert_eq!(errors(&format!("{start} {union}")), [error]);
    let closure = "fn g() { let _ = () => f(1)? + f(\"x\")?; }";
    assert_eq!(errors(&format!("{start} {closure}")), [error]);
    assert_eq!(errors(&format!("{start} fn g() -> int ! E<int> {{ f(1)? + f(2)? }}")), NONE);
}

#[test]
fn a_written_generic_error_union_requires_distinct_declarations() {
    let source = "struct E<T> { v: T }
        struct Direct<X, Y> { result: int ! E<X> | E<Y> }";
    assert_eq!(analysis_codes(source), ["E0310"]);
}

#[test]
fn a_union_used_as_a_value_parameter_has_distinct_declarations() {
    let source = "struct E<T> { v: T }
        type F = E<int> | E<str>;
        fn take(value: F) {}";
    assert_eq!(analysis_codes(source), ["E0310"]);
}

fn collapsed_alias_codes(source: &str) -> Vec<&'static str> {
    analysis_codes(&format!("type G<T> = T | T; {source}"))
}

#[test]
fn collapsed_alias_requires_a_named_error_in_an_inferred_parameter() {
    let source = "fn take<T>(e: G<T>) {} fn main() { take(()); }";
    assert_eq!(collapsed_alias_codes(source), ["E0310"]);
}

#[test]
fn collapsed_alias_requires_a_named_error_in_an_inferred_result() {
    let source = "fn echo<T>(e: T) -> G<T> { e } fn main() { print(echo(())); }";
    assert_eq!(collapsed_alias_codes(source), ["E0310"]);
}

#[test]
fn collapsed_alias_requires_a_named_error_in_a_local_annotation() {
    let source = "fn show<T>(e: T) { let value: G<T> = e; print(value); }
        fn main() { show(()); }";
    assert_eq!(collapsed_alias_codes(source), ["E0310"]);
}

#[test]
fn collapsed_alias_requires_a_named_error_in_an_unused_generic_field() {
    let source = "struct Holder<T> { value: G<T> } fn take(item: Holder<()>) {}";
    assert_eq!(collapsed_alias_codes(source), ["E0310"]);
}

#[test]
fn collapsed_alias_requires_a_named_error_in_a_named_function_value() {
    let source = "fn take<T>(e: G<T>) {} fn main() { let _ = take::<()>; }";
    assert_eq!(collapsed_alias_codes(source), ["E0310"]);
}

#[test]
fn collapsed_alias_requires_a_named_error_through_another_alias() {
    let source = "type H<T> = G<T>; fn take<T>(e: H<T>) {} fn main() { take(()); }";
    assert_eq!(collapsed_alias_codes(source), ["E0310"]);
}

#[test]
fn collapsed_alias_accepts_a_named_error_and_an_unrelated_plain_type() {
    let source = "struct Failure {}
        fn take<T, U>(plain: T, e: G<U>) {}
        fn main() { take((), Failure {}); }";
    assert_eq!(collapsed_alias_codes(source), NONE);
}

#[test]
fn a_generic_failure_call_requires_a_named_error_even_when_matched() {
    let call = |argument| {
        analysis_codes(&format!(
            "struct Failure {{}}
            fn fail<T>(t: T) -> int ! T {{ Err(t) }}
            fn recover() -> int {{ match fail({argument}) {{ Ok(value) => value, Err(_) => 0 }} }}"
        ))
    };
    assert_eq!(call("()"), ["E0310"]);
    assert_eq!(call("Failure {}"), NONE);
}

fn default_error_codes(declarations: &str, body: &str) -> Vec<&'static str> {
    analysis_codes(&format!(
        "struct Failure {{}}
        pure fn use_it<T>() -> int {{
            let _result: int ! T = Ok(0);
            0
        }}
        {declarations}
        fn main() {{ {body} }}"
    ))
}

#[test]
fn generic_record_defaults_check_only_omitted_fields() {
    let declarations = "struct Record<T, U> {
        marker: T,
        other_marker: U,
        value: int = use_it::<T>(),
        other_value: int = use_it::<U>(),
    }";
    let check =
        |fields| default_error_codes(declarations, &format!("let _ = Record {{ {fields} }};"));
    assert_eq!(check("marker: (1, 2), other_marker: Failure {}"), ["E0310"]);
    assert_eq!(check("marker: (1, 2), other_marker: Failure {}, value: 0"), NONE);
    assert_eq!(check("marker: Failure {}, other_marker: (1, 2)"), ["E0310"]);
    assert_eq!(check("marker: Failure {}, other_marker: (1, 2), other_value: 0"), NONE);
    assert_eq!(check("marker: Failure {}, other_marker: Failure {}"), NONE);
}

#[test]
fn generic_function_defaults_check_only_omitted_arguments() {
    let declarations = "fn f<T>(x: T, n: int = use_it::<T>()) {}";
    let check = |call| default_error_codes(declarations, &format!("{call};"));
    assert_eq!(check("f((1, 2))"), ["E0310"]);
    assert_eq!(check("f((1, 2), 0)"), NONE);
    assert_eq!(check("f(n: 0, x: (1, 2))"), NONE);
    assert_eq!(check("f(x: Failure {})"), NONE);
}

#[test]
fn generic_trait_method_defaults_check_only_omitted_arguments() {
    let declarations = "trait Sink { fn send<T>(self, x: T, n: int = use_it::<T>()); }
        impl Sink for int { fn send<T>(self, x: T, n: int) {} }";
    let check = |call| default_error_codes(declarations, &format!("{call};"));
    assert_eq!(check("0.send((1, 2))"), ["E0310"]);
    assert_eq!(check("0.send((1, 2), 0)"), NONE);
    assert_eq!(check("0.send(n: 0, x: (1, 2))"), NONE);
    assert_eq!(check("0.send(x: Failure {})"), NONE);
}

#[test]
fn invalid_body_errors_name_the_callers_type_parameters() {
    let start = "fn fail<T>(x: T) { let result: int ! T = Err(x); print(result); }";
    for (caller, expected) in [
        ("fn send<U>(x: U) { fail((x, 1)); }", "(U, int)"),
        ("struct S<A> { a: A, fn send<B>(self, b: B) { fail((self.a, b)); } }", "(A, B)"),
    ] {
        let found = errors(&format!("{start} {caller}"));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains(&format!("; found `{expected}`")), "{found:?}");
    }
}

#[test]
fn calls_check_generic_errors_used_only_in_the_body() {
    let start = "struct Failure {}
        fn use_it<T>(x: T) { let result: int ! T = Err(x); print(result); }";
    let check = |source| analysis_codes(&format!("{start} {source}"));
    for source in [
        "fn main() { use_it(()); }",
        "fn forward<U>(x: U) { use_it(x); } fn main() { forward(()); }",
        "fn main() { let call = use_it::<()>; call(()); }",
    ] {
        assert_eq!(check(source), ["E0310"], "{source}");
    }
    assert_eq!(check("fn main() { use_it(Failure {}); }"), NONE);
}

#[test]
fn concrete_trait_dispatch_checks_a_method_type_argument_used_as_a_body_error() {
    let start = "struct Failure {}
        trait Sink { fn send<T>(self, value: T); }
        impl Sink for int {
            fn send<T>(self, value: T) {
                let result: int ! T = Err(value);
                print(result);
            }
        }
        impl Sink for bool { fn send<T>(self, _value: T) {} }
        trait Child: Sink {}
        impl Child for int {}";
    let check = |call| analysis_codes(&format!("{start} fn main() {{ {call}; }}"));
    assert_eq!(check("0.send((1, 2))"), ["E0310"]);
    assert_eq!(check("0.send(Failure {})"), NONE);
    assert_eq!(check("true.send((1, 2))"), NONE);
}

#[test]
fn concrete_trait_dispatch_checks_an_impl_target_type_argument_used_as_a_body_error() {
    let start = "struct Failure {}
        trait Sink { fn send(self); }
        impl<T> Sink for List<T> {
            fn send(self) {
                let result: int ! T = Ok(0);
                print(result);
            }
        }
        impl<T> Sink for Option<T> { fn send(self) {} }";
    let check = |receiver| {
        analysis_codes(&format!("{start} fn main() {{ let sink = {receiver}; sink.send(); }}"))
    };
    assert_eq!(check("[(1, 2)]"), ["E0310"]);
    assert_eq!(check("[Failure {}]"), NONE);
    assert_eq!(check("Some((1, 2))"), NONE);
}

fn assert_implicit_body_error_codes(declaration: &str, body: &str, tuple_codes: &[&str]) {
    for (value, expected) in [("(1, 2)", tuple_codes), ("Failure {}", &NONE)] {
        let direct = format!("fn main() {{ let value = {value}; {body} }}");
        let forwarded =
            format!("fn forward<U>(value: U) {{ {body} }} fn main() {{ forward({value}); }}");
        for entry in [direct, forwarded] {
            let source = format!("struct Failure {{}} {declaration} {entry}");
            assert_eq!(analysis_codes(&source), expected, "{entry}");
        }
    }
}

#[test]
fn ordering_checks_generic_errors_used_only_in_compare() {
    let declaration = "struct A<T>: Ord {
        x: T,
        pub pure fn compare(self, other: A<T>) -> int { let _a: int ! T = Ok(0); 0 }
    }
    fn less<T: Ord>(x: T, y: T) -> bool { x < y }
    pure fn first<T, L: OrderedList<T>>(xs: L) -> Option<T> { xs.min() }
    fn ignore<T: Ord>(_x: T) -> int { 0 }";
    let check = |expression, tuple_codes: &[&str]| {
        let body = format!("let a = A {{ x: value }}; let _ = {expression};");
        assert_implicit_body_error_codes(declaration, &body, tuple_codes);
    };
    for expression in [
        "a < a",
        "a <= a",
        "a > a",
        "a >= a",
        "(a, 0) < (a, 0)",
        "a.compare(a)",
        "[a, a].sorted_by(x => x)",
        "[a, a].min_by(x => x)",
        "[a, a].max_by(x => x)",
        "[a, a].sorted()",
        "[a, a].min()",
        "[a, a].max()",
        "first([a, a])",
        "less(a, a)",
    ] {
        check(expression, &["E0310"]);
    }
    for expression in ["a == a", "ignore(a)", "[a, a].sorted_by(x => 0)"] {
        check(expression, &NONE);
    }
}

#[test]
fn custom_for_checks_generic_errors_used_only_in_next() {
    let declaration = "struct A<T>: Iterate<int> {
        x: T,
        pub fn next(mut self) -> Option<int> { let _a: int ! T = Ok(0); None }
    }
    fn relay<U: Iterate<int>>(u: U) { for _ in u {} }";
    for action in ["for _ in a {}", "relay(a);"] {
        let body = format!("let mut a = A {{ x: value }}; {action}");
        assert_implicit_body_error_codes(declaration, &body, &["E0310"]);
    }
}

#[test]
fn generic_trait_receiver_checks_errors_used_only_in_the_impl() {
    let declaration = "trait Sink { fn send(self); }
    struct A<T>: Sink {
        x: T,
        pub fn send(self) { let _error: int ! T = Ok(0); }
    }
    fn relay<U: Sink>(sink: U) { sink.send(); }
    fn reorder<X: Sink, Y>(_other: Y, sink: X) { relay(sink); }";
    for call in ["relay(a);", "reorder((3, 4), a);"] {
        let body = format!("let mut a = A {{ x: value }}; {call}");
        assert_implicit_body_error_codes(declaration, &body, &["E0310"]);
    }
}

#[test]
fn generic_trait_receiver_forwards_generic_method_errors() {
    let start = "trait Sink { fn send<T>(self, value: T); }
        impl Sink for int {
            fn send<T>(self, value: T) {
                let result: int ! T = Err(value);
                print(result);
            }
        }
        impl Sink for bool { fn send<T>(self, _value: T) {} }";
    let check = |relay, call| analysis_codes(&format!("{start} {relay} fn main() {{ {call}; }}"));
    let forwarded = "fn relay<U: Sink, T>(u: U, x: T) { u.send(x); }";
    for (relay, call) in [
        ("fn relay<U: Sink>(u: U) { u.send((1, 2)); }", "relay(0)"),
        (forwarded, "relay(0, (1, 2))"),
        ("fn relay<U: Sink, T>(u: U, x: T) { u.send(x); relay(u, (x, 2)); }", "relay(0, 1)"),
        ("fn relay<U: Sink, T>(u: U, x: T) { u.send(x); relay(u, [x]); }", "relay(0, (1, 2))"),
    ] {
        assert_eq!(check(relay, call), ["E0310"], "{relay} {call}");
    }
    assert_eq!(check(forwarded, "relay(true, (1, 2))"), NONE);
}

#[test]
fn nested_trait_receivers_forward_generic_method_errors() {
    let start = "struct Failure {}
        trait Sink { fn send<X>(self, x: X); }
        impl Sink for int { fn send<X>(self, x: X) { let _result: int ! X = Ok(0); } }
        impl Sink for bool { fn send<X>(self, x: X) {} }
        struct Mid<U: Sink>: Sink {
            s: U,
            pub fn send<X>(self, x: X) { self.s.send(x); }
        }
        fn relay<U: Sink, T>(u: U, t: T) { u.send(t); }
        fn wrap<U: Sink, T>(u: U, t: T) { relay(Mid { s: u }, t); }";
    let check = |call, sink, value| {
        analysis_codes(&format!("{start} fn main() {{ {call}({sink}, {value}); }}"))
    };
    for (call, sink) in
        [("relay", "Mid { s: 0 }"), ("relay", "Mid { s: Mid { s: Mid { s: 0 } } }"), ("wrap", "0")]
    {
        assert_eq!(check(call, sink, "(1, 2)"), ["E0310"], "{call}({sink}, (1, 2))");
        assert_eq!(check(call, sink, "Failure {}"), NONE, "{call}({sink}, Failure {{}})");
    }
    assert_eq!(check("relay", "Mid { s: Mid { s: Mid { s: true } } }", "(1, 2)"), NONE);
    assert_eq!(check("wrap", "true", "(1, 2)"), NONE);
}

#[test]
fn recursive_trait_receivers_check_errors_after_three_wrapper_layers() {
    let check = |third_arg, entry: &str| {
        let [mid, other] = ["Mid", "Other"].map(|name| {
            format!(
                "struct {name}<U: Sink>: Sink {{
                    s: U,
                    pub fn send<X, Y, Z>(self, x: X, y: Y, z: Z) {{ self.s.send(y, z, {third_arg}); }}
                }}"
            )
        });
        analysis_codes(&format!(
            "trait Sink {{ fn send<X, Y, Z>(self, x: X, y: Y, z: Z); }}
            impl Sink for int {{
                fn send<X, Y, Z>(self, x: X, y: Y, z: Z) {{ let _result: int ! X = Ok(0); }}
            }}
            {mid} {other} {entry}"
        ))
    };
    let two = "fn main() { let sink = Mid { s: Mid { s: 0 } }; sink.send(1, 2, 3); }";
    let three = "fn main() { let sink = Mid { s: Mid { s: Mid { s: 0 } } }; sink.send(1, 2, 3); }";

    // One layer inserts a tuple. Two more move it to the first position.
    assert_eq!(check("(x, 1)", two), NONE);
    assert_eq!(check("(x, 1)", three), ["E0310"]);

    let assert_recursive = |case: &str, entry: &str| {
        assert_eq!(check("x", entry), NONE, "{case}: permutation only");
        assert_eq!(check("(x, 1)", entry), ["E0310"], "{case}: tuple conflict");
    };
    let wrapped = "Mid { s: u }";
    let grow = format!("wrap({wrapped});");
    let bare = "wrap(u);";
    let via = "fn via<U: Sink>(u: U) { u.send(1, 2, 3); }";
    let bool_sink = "impl Sink for bool { fn send<X, Y, Z>(self, x: X, y: Y, z: Z) {} }";
    for (calls, extra_call, helpers) in [
        ("u.send(1, 2, 3);", "", ""),
        ("via(u);", "", via),
        ("u.send(1, 2, 3); via(u);", "", via),
        ("u.send(1, 2, 3); wrap(true);", "", bool_sink),
        ("u.send(1, 2, 3);", grow.as_str(), bool_sink),
        ("u.send(1, 2, 3);", bare, bool_sink),
    ] {
        let recursive = format!(
            "fn wrap<U: Sink>(u: U) {{ {calls} {grow} {extra_call} }}
            fn main() {{ wrap(0); }}
            {helpers}"
        );
        assert_recursive(&format!("{calls} {extra_call}"), &recursive);
    }

    let step_mid = format!("step({wrapped});");
    let other = "Other { s: u }";
    for (wrap_calls, wrap_arg) in [
        (step_mid.as_str(), "u"),
        ("step(u);", wrapped),
        (&step_mid, wrapped),
        (&step_mid, other),
        (&format!("{step_mid} {step_mid}"), other),
        (&format!("{step_mid} {bare}"), other),
        (&format!("{bare} {step_mid}"), other),
    ] {
        let recursive = format!(
            "fn wrap<U: Sink>(u: U) {{ u.send(1, 2, 3); {wrap_calls} }}
            fn main() {{ wrap(0); }}
            fn step<U: Sink>(u: U) {{ wrap({wrap_arg}); }}"
        );
        assert_recursive(&format!("{wrap_calls} -> wrap({wrap_arg})"), &recursive);
    }
}

fn nested_transparent_receiver_source(branch: &str, entry: &str) -> String {
    let wrappers = [
        ("Left", "x, y, z"),
        ("Right", "x, y, z"),
        ("Insert", "x, (y, 1), z"),
        ("Rotate", "y, x, z"),
    ]
    .map(|(name, args)| {
        format!(
            "struct {name}<U: Sink>: Sink {{
                s: U,
                pub fn send<X, Y, Z>(self, x: X, y: Y, z: Z) {{ self.s.send({args}); }}
            }}"
        )
    })
    .join("\n");
    format!(
        "trait Sink {{ fn send<X, Y, Z>(self, x: X, y: Y, z: Z); }}
        impl Sink for int {{
            fn send<X, Y, Z>(self, x: X, y: Y, z: Z) {{ let _result: int ! X = Ok(0); }}
        }}
        impl Sink for bool {{ fn send<X, Y, Z>(self, x: X, y: Y, z: Z) {{}} }}
        {wrappers}
        fn wrap<U: Sink>(u: U) {{
            u.send(1, 2, 3);
            wrap(Left {{ s: u }});
            wrap(Right {{ s: u }});
            {branch}
        }}
        {entry}"
    )
}

#[test]
fn nested_transparent_receivers_on_an_outer_helper_preserve_wrapper_order() {
    let check = |receiver| {
        analysis_codes(&nested_transparent_receiver_source(
            "",
            &format!("fn enter<U: Sink>(u: U) {{ wrap({receiver}); }} fn main() {{ enter(0); }}"),
        ))
    };
    assert_eq!(check("Insert { s: Rotate { s: u } }"), ["E0310"], "tuple reaches X");
    assert_eq!(check("Rotate { s: Insert { s: u } }"), NONE, "tuple stays in Y");
}

#[test]
fn shared_receiver_graph_reports_only_the_failing_entry_spans() {
    let first = "wrap(Insert { s: Rotate { s: 0 } })";
    let second = "wrap(Insert { s: Rotate { s: 1 } })";
    let concrete = format!(
        "fn main() {{
        {first};
        wrap(Rotate {{ s: Insert {{ s: 0 }} }});
        wrap(0);
        {second};
    }}"
    );
    let source = nested_transparent_receiver_source("", &concrete);
    let program = parse_modules(&[("app", &source)]);
    let errors = crate::analysis::analyze_without_libraries(&program).err().unwrap();
    let spans: Vec<_> = errors.iter().map(|(_, e)| (e.code, e.span.text(&source))).collect();
    assert_eq!(spans, [("E0310", first), ("E0310", second)]);
}

#[test]
fn nested_transparent_receivers_on_a_mixed_recursive_branch_forward_error_demands() {
    let check = |receiver, sink| {
        analysis_codes(&nested_transparent_receiver_source(
            &format!("wrap({receiver});"),
            &format!("fn main() {{ wrap({sink}); }}"),
        ))
    };
    let insert_then_rotate = "Insert { s: Rotate { s: u } }";
    assert_eq!(check(insert_then_rotate, "0"), ["E0310"], "tuple reaches X");
    assert_eq!(check("Insert { s: Left { s: u } }", "0"), NONE, "tuple stays in Y");
    assert_eq!(check("Left { s: Rotate { s: u } }", "0"), NONE, "permutation only");
    assert_eq!(check(insert_then_rotate, "true"), NONE, "bool does not demand X");
}

#[test]
fn mixed_recursive_trait_receiver_branches_forward_error_demands() {
    let check = |arguments: [&str; 6], calls: &str, helpers: &str| {
        let names = ["Mid", "Other", "More0", "More1", "More2", "More3"];
        let wrappers = names
            .into_iter()
            .zip(arguments)
            .map(|(name, args)| {
                format!(
                    "struct {name}<U: Sink>: Sink {{
                        s: U,
                        pub fn send<X, Y, Z>(self, x: X, y: Y, z: Z) {{ self.s.send({args}); }}
                    }}"
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let branches = names.map(|name| format!("step({name} {{ s: u }});")).join("\n");
        analysis_codes(&format!(
            "trait Sink {{ fn send<X, Y, Z>(self, x: X, y: Y, z: Z); }}
            impl Sink for int {{
                fn send<X, Y, Z>(self, x: X, y: Y, z: Z) {{ let _result: int ! X = Ok(0); }}
            }}
            impl Sink for bool {{ fn send<X, Y, Z>(self, x: X, y: Y, z: Z) {{}} }}
            {wrappers}
            fn wrap<U: Sink>(u: U) {{ u.send(1, 2, 3); {branches} }}
            fn step<U: Sink>(u: U) {{ wrap(Other {{ s: u }}); }}
            {helpers}
            fn main() {{ {calls} }}"
        ))
    };

    let entry = "wrap(0);";
    assert_eq!(check(["y, z, x"; 6], entry, ""), NONE, "permutations only");
    assert_eq!(check(["y, z, (x, 1)"; 6], entry, ""), ["E0310"], "tuple on every branch");

    // More2 introduces a tuple in Z. Only More3 can move it to X, which int demands.
    let keep_z = "y, x, z";
    let mut split = [keep_z, keep_z, keep_z, keep_z, "x, y, (z, 1)", keep_z];
    assert_eq!(check(split, entry, ""), NONE, "tuple stays in Z");
    split[5] = "z, x, y";
    assert_eq!(check(split, "wrap(0); wrap(1);", ""), ["E0310", "E0310"]);

    let assert_entries = |helpers: &str, int_call, bool_call| {
        let both_calls = format!("{bool_call} {int_call}");
        assert_eq!(
            check(split, int_call, helpers),
            ["E0310"],
            "{int_call}: tuple reaches X with {helpers}"
        );
        assert_eq!(
            check(split, bool_call, helpers),
            NONE,
            "{bool_call}: bool does not demand X with {helpers}"
        );
        assert_eq!(
            check(split, &both_calls, helpers),
            ["E0310"],
            "{both_calls}: only the int entry demands X with {helpers}"
        );
    };
    assert_entries("", entry, "wrap(true);");

    let pass = "fn pass<U: Sink>(u: U) { wrap(u); }";
    for receiver in ["u", "Mid { s: u }"] {
        let helpers = format!("fn enter<T, U: Sink>(t: T, u: U) {{ pass({receiver}); }} {pass}");
        assert_entries(&helpers, "enter(1, 0);", "enter(1, true);");
    }

    let pair = "fn pair<A: Sink, B: Sink>(a: A, b: B) { pass(a); pass(b); }";
    for (call, expected) in [
        ("pair::<int, Never>(0, n);", ["E0310"].as_slice()),
        ("pair::<Never, Never>(n, n);", NONE.as_slice()),
    ] {
        let helpers = format!("{pass} {pair} fn probe(n: Never) {{ {call} }}");
        assert_eq!(check(split, "", &helpers), expected, "{call}");
    }
}

#[test]
fn forwarded_ordering_checks_errors_used_only_in_compare() {
    let start = "struct Failure {}
        struct A<T>: Ord {
            x: T,
            pub pure fn compare(self, other: A<T>) -> int { let _result: int ! T = Ok(0); 0 }
        }
        trait Sink { fn send<X: Ord>(self, x: X); }
        impl Sink for int { fn send<X: Ord>(self, x: X) { let _ = x < x; } }
        fn relay<U: Sink, T: Ord>(u: U, t: T) { u.send(t); }";
    let check =
        |value| analysis_codes(&format!("{start} fn main() {{ relay(0, A {{ x: {value} }}); }}"));
    assert_eq!(check("(1, 2)"), ["E0310"]);
    assert_eq!(check("Failure {}"), NONE);

    // There is no ordinary relay work to trigger dispatch after the cycle is built.
    let branches = |value| {
        analysis_codes(&format!(
            "{start}
            struct Left<U: Sink>: Sink {{
                s: U, pub fn send<X: Ord>(self, x: X) {{ self.s.send(x); }}
            }}
            struct Right<U: Sink>: Sink {{
                s: U, pub fn send<X: Ord>(self, x: X) {{ self.s.send(x); }}
            }}
            fn wrap<U: Sink>(u: U) {{
                u.send(A {{ x: {value} }});
                wrap(Left {{ s: u }});
                wrap(Right {{ s: u }});
            }}
            fn main() {{ wrap(0); }}"
        ))
    };
    assert_eq!(branches("(1, 2)"), ["E0310"]);
    assert_eq!(branches("Failure {}"), NONE);
}

#[test]
fn forwarded_ordering_checks_generic_method_errors_from_compare() {
    let start = "trait Sink { pure fn send<X>(self, x: X); }
        impl Sink for int { pure fn send<X>(self, x: X) { let _result: int ! X = Ok(0); } }
        impl Sink for bool { pure fn send<X>(self, x: X) {} }
        pure fn inner<U: Sink, V>(u: U, x: V) { u.send(x); }
        struct A<T: Sink>: Ord {
            x: T,
            pub pure fn compare(self, other: A<T>) -> int { inner(self.x, (1, 2)); 0 }
        }
        trait Order { fn sort<X: Ord>(self, x: X); }
        impl Order for int { fn sort<X: Ord>(self, x: X) { let _ = x < x; } }
        fn relay<R: Order, T: Ord>(r: R, x: T) { r.sort(x); }";
    let check =
        |sink| analysis_codes(&format!("{start} fn main() {{ relay(0, A {{ x: {sink} }}); }}"));
    assert_eq!(check("0"), ["E0310"]);
    assert_eq!(check("true"), NONE);
}

#[test]
fn forwarded_named_arguments_check_errors_on_a_concrete_list_receiver() {
    let start = "struct Failure {}
        trait Sink { fn send<T>(self, value: T); }
        impl Sink for List<int> {
            fn send<T>(self, value: T) { let _result: int ! T = Ok(0); }
        }
        fn relay<U: Sink, T>(sink: U, value: T) { sink.send(value: value); }";
    let check = |value| {
        analysis_codes(&format!("{start} fn main() {{ relay(value: {value}, sink: [1]); }}"))
    };
    assert_eq!(check("(1, 2)"), ["E0310"]);
    assert_eq!(check("Failure {}"), NONE);
}

#[test]
fn a_selected_generic_method_can_forward_the_next_receiver_back_to_the_relay() {
    let start = "trait Sink { fn send<R: Sink, T>(self, next: R, value: T); }
        impl Sink for int {
            fn send<R: Sink, T>(self, next: R, value: T) {
                let _result: int ! T = Ok(0);
                relay(next, next, (value, 2));
            }
        }
        impl Sink for bool { fn send<R: Sink, T>(self, next: R, value: T) {} }
        fn relay<U: Sink, R: Sink, T>(sink: U, next: R, value: T) {
            sink.send(next, value);
        }";
    let check = |next| analysis_codes(&format!("{start} fn main() {{ relay(0, {next}, 1); }}"));
    assert_eq!(check("0"), ["E0310"]);
    assert_eq!(check("true"), NONE);
}

#[test]
fn generic_trait_receiver_checks_generic_default_body_only_without_override() {
    let start = "trait Sink {
        fn send<T>(self, _value: T) { let _error: int ! T = Ok(0); }
    }
    impl Sink for int {}
    impl Sink for bool { fn send<T>(self, _value: T) {} }
    fn relay<U: Sink, T>(sink: U, value: T) { sink.send(value); }";
    let check = |sink| analysis_codes(&format!("{start} fn main() {{ relay({sink}, (1, 2)); }}"));
    assert_eq!(check("0"), ["E0310"]);
    assert_eq!(check("true"), NONE);
}

#[test]
fn shared_relay_checks_owner_and_method_error_params_in_only_the_selected_impl() {
    let start = "struct E<T> { v: T }
        trait Sink { fn send<Y>(self, value: Y); }
        impl<X> Sink for List<X> {
            fn send<Y>(self, value: Y) {
                let result: int ! X | Y = Err(value);
                print(result);
            }
        }
        impl<X> Sink for Option<X> { fn send<Y>(self, _value: Y) {} }
        fn relay<U: Sink, Y>(sink: U, value: Y) { sink.send(value); }";
    let check = |body| analysis_codes(&format!("{start} fn main() {{ {body} }}"));
    let valid = r#"relay(Some(E { v: 1 }), E { v: "s" });"#;
    let invalid = r#"relay([E { v: 1 }], E { v: "s" });"#;
    assert_eq!(check("relay([E { v: 1 }], E { v: 2 });"), NONE);
    assert_eq!(check(valid), NONE);
    assert_eq!(check(invalid), ["E0310"]);
    assert_eq!(check(&format!("{valid} {invalid}")), ["E0310"]);
}

#[test]
fn never_satisfies_a_bound_without_selecting_a_trait_body() {
    let source = "trait Sink<T> { fn send(self) { let _error: int ! T = Ok(0); } }
        fn relay<T, U: Sink<T>>(sink: U) { sink.send(); }
        fn bottom(x: Never) { relay::<(int, int), Never>(x); }";
    assert_eq!(analysis_codes(source), NONE);
}

#[test]
fn generic_trait_receiver_checks_default_errors_only_without_an_override() {
    let check = |method| {
        analysis_codes(&format!(
            "trait Sink<T> {{ fn send(self) {{ let _error: int ! T = Ok(0); }} }}
            struct A<T>: Sink<T> {{ x: T, {method} }}
            fn relay<T, U: Sink<T>>(sink: U, _value: T) {{ sink.send(); }}
            fn main() {{ let mut a = A {{ x: (1, 2) }}; relay(a, (1, 2)); }}"
        ))
    };
    assert_eq!(check("pub fn send(self) {}"), NONE);
    assert_eq!(check(""), ["E0310"]);
}

#[test]
fn calls_require_distinct_error_declarations_in_a_generic_body_union() {
    let start = "struct E<T> { v: T }
        fn use_it<X, Y>(x: X, _y: Y) { let result: int ! X | Y = Err(x); print(result); }";
    let check = |source| analysis_codes(&format!("{start} {source}"));
    for source in [
        r#"fn main() { use_it(E { v: 1 }, E { v: "x" }); }"#,
        r#"struct Other {}
           fn forward<Y, Z, X>(y: Y, _other: Z, x: X) { use_it(x, y); }
           fn main() { forward(E { v: "x" }, Other {}, E { v: 1 }); }"#,
        r#"fn main() { let call = use_it::<E<int>, E<str>>; call(E { v: 1 }, E { v: "x" }); }"#,
    ] {
        assert_eq!(check(source), ["E0310"], "{source}");
    }
    assert_eq!(check("fn main() { use_it(E { v: 1 }, E { v: 2 }); }"), NONE);
}

#[test]
fn a_generic_body_union_checks_constructed_errors_after_forwarding() {
    let start = "struct E<T> { v: T }
        fn hide<X, Y>(x: X, _y: Y) { let r: int ! X | Y = Err(x); print(r); }
        fn pass<A, B>(a: A, b: B) { hide(E { v: a }, E { v: b }); }";
    let check = |second| analysis_codes(&format!("{start} fn main() {{ pass(1, {second}); }}"));
    assert_eq!(analysis_codes(start), NONE);
    assert_eq!(check("2"), NONE);
    assert_eq!(check(r#""s""#), ["E0310"]);
}

#[test]
fn a_generic_body_union_checks_a_type_argument_against_a_fixed_error() {
    let start = "struct E<T> { v: T }
        fn use_it<X>(x: X) { let result: int ! X | E<str> = Err(x); print(result); }";
    let check = |source| analysis_codes(&format!("{start} {source}"));
    assert_eq!(check("fn main() { use_it(E { v: 1 }); }"), ["E0310"]);
    assert_eq!(check(r#"fn main() { use_it(E { v: "x" }); }"#), NONE);
}

#[test]
fn a_generic_body_union_keeps_constructed_errors_through_parameter_renaming() {
    let start = "struct E<T> { v: T }
        fn hide<X,Y>(x:X, y:Y) { let r: int ! X | E<Y> = Err(x); print(r); }
        fn pass<A,B>(a:A, b:B) { hide(b,a); }
        fn send<T,U>(x:T,y:U) { pass(y,x); }";
    let check = |args| analysis_codes(&format!("{start} fn main() {{ send({args}); }}"));
    assert_eq!(check(r#"E { v: 1 }, "s""#), ["E0310"]);
    assert_eq!(check("E { v: 1 }, 2"), NONE);
}

#[test]
fn a_generic_body_union_substitutes_nested_arguments_outside_recursion() {
    let start = "struct E<T> { v: T }
        fn hide<X,Y>(x:X, y:Y) { let r: int ! X | E<Y> = Err(x); print(r); }
        fn pass<T,U>(x:T,y:U) { hide(x,Some(y)); }";
    let check = |v| analysis_codes(&format!("{start} fn main() {{ pass(E {{ v: {v} }}, 2); }}"));
    assert_eq!(check("1"), ["E0310"]);
    assert_eq!(check("Some(1)"), NONE);
    let recursive = "struct E<T> { v: T }
        fn repeat<X,Y>(x:X, y:Y) {
            let r: int ! X | E<Y> = Err(x);
            print(r);
            repeat(x,Some(y));
        }";
    assert_eq!(analysis_codes(recursive), NONE);
}

#[test]
fn separate_generic_body_unions_can_use_errors_from_the_same_declaration() {
    let source = r#"struct E<T> { v: T }
        fn use_it<X, Y>(x: X, y: Y) {
            let first: int ! X = Err(x);
            let second: int ! Y = Err(y);
            print(first);
            print(second);
        }
        fn main() { use_it(E { v: 1 }, E { v: "x" }); }"#;
    assert_eq!(analysis_codes(source), NONE);
}

#[test]
fn generic_fields_require_declared_errors() {
    let start = "struct Failure {} struct C<T> { v: int ! T }";
    let check = |source| analysis_codes(&format!("{start} {source}"));
    for source in [
        "fn take(x: C<()>) {}",
        "struct Outer<T> { value: Option<C<T>> }
         fn take(x: Outer<()>) {}",
        "struct Chain<T, U> { next: Option<Chain<U, T>>, value: C<T> }
         fn take(x: Chain<Failure, ()>) {}",
        "enum Wrap<T> { Empty, Value(C<T>) }
         fn empty() -> Wrap<()> { Wrap::Empty }",
        "fn store<T>(x: T) { let _: Option<C<T>> = None; }
         fn forward<U>(x: U) { store(x); }
         fn main() { forward(()); }",
    ] {
        let found = check(source);
        assert!(found.contains(&"E0310"), "{source}: {found:?}");
    }
    assert_eq!(
        check(
            "struct Pair<U, T> { other: U, value: C<T> }
               fn take(x: Pair<(), Failure>) {}"
        ),
        NONE
    );
}

const GENERIC_FIELD_UNION: &str = "struct E<T> { v: T }
    struct Together<X, Y> { result: int ! X | Y }";

#[test]
fn generic_field_unions_require_distinct_error_declarations() {
    let check = |source| analysis_codes(&format!("{GENERIC_FIELD_UNION} {source}"));
    for source in [
        "fn take(x: Together<E<int>, E<str>>) {}",
        "enum Wrap<X, Y> { Empty, Value(Together<X, Y>) }
         fn empty() -> Wrap<E<int>, E<str>> { Wrap::Empty }",
    ] {
        let found = check(source);
        assert!(found.contains(&"E0310"), "{source}: {found:?}");
    }
    assert_eq!(check("fn take(x: Together<E<int>, E<int>>) {}"), NONE);
    assert_eq!(
        check(
            "struct Apart<X, Y> { first: int ! X, second: int ! Y }
             fn take(x: Apart<E<int>, E<str>>) {}"
        ),
        NONE
    );
}

#[test]
fn an_open_member_does_not_hide_a_known_field_union_conflict() {
    let source = "struct E<T> { v: T }
        struct Trio<A, B, C> { result: int ! A | B | C }
        struct Outer<T> { value: Trio<E<T>, E<int>, E<str>> }";
    assert_eq!(analysis_codes(source), ["E0310"]);
}

#[test]
fn a_nested_field_union_checks_constructed_errors_after_substitution() {
    let start =
        format!("{GENERIC_FIELD_UNION} struct Outer<A, B> {{ value: Together<E<A>, E<B>> }}");
    let check = |second| analysis_codes(&format!("{start} fn take(p: Outer<int, {second}>) {{}}"));
    assert_eq!(analysis_codes(&start), NONE);
    assert_eq!(check("int"), NONE);
    assert_eq!(check("str"), ["E0310"]);
}

#[test]
fn a_local_type_checks_constructed_field_errors_after_substitution() {
    let start = format!(
        "{GENERIC_FIELD_UNION}
        fn pass<A, B>(_a: A, _b: B) {{ let _: Option<Together<E<A>, E<B>>> = None; }}"
    );
    let check = |second| analysis_codes(&format!("{start} fn main() {{ pass(1, {second}); }}"));
    assert_eq!(analysis_codes(&start), NONE);
    assert_eq!(check("2"), NONE);
    assert_eq!(check(r#""s""#), ["E0310"]);
}

#[test]
fn a_forwarded_local_type_checks_generic_field_error_unions() {
    let source = r#"
        fn hide<X, Y>(_x: X, _y: Y) { let _: Option<Together<X, Y>> = None; }
        fn forward<X, Y>(x: X, y: Y) { hide(x, y); }
        fn main() { forward(E { v: 1 }, E { v: "s" }); }"#;
    assert_eq!(analysis_codes(&format!("{GENERIC_FIELD_UNION} {source}")), ["E0310"]);
}

#[test]
fn a_method_checks_its_receivers_type_argument_used_only_as_a_body_error() {
    let source = "struct Holder<T> {
        value: T,
        fn show_error(self) { let result: int ! T = Err(self.value); print(result); }
    }
    fn main() { let holder = Holder { value: () }; holder.show_error(); }";
    assert_eq!(analysis_codes(source), ["E0310"]);
}

#[test]
fn a_recursive_call_checks_a_permuted_type_argument_used_as_a_body_error() {
    let source = "struct Failure {}
        fn swap<A, B>(first: A, second: B, again: bool) {
            if again { swap(second, first, false); }
            let result: int ! A = Err(first);
            print(result);
        }
        fn main() { swap(Failure {}, (), true); }";
    assert_eq!(analysis_codes(source), ["E0310"]);
}

const RECURSIVE_EXPANSION_ERRORS: &str = "struct E<T> { v: T } struct Other {}";

fn assert_recursive_union_conflict(source: &str, initial_error: &str, expanded_error: &str) {
    let diagnostics = errors(source);
    let initial_error = format!("`{initial_error}`");
    let expanded_error = format!("`{expanded_error}`");
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.starts_with("E0310 ")
                && diagnostic.contains(&initial_error)
                && diagnostic.contains(&expanded_error)
        }),
        "expected E0310 for {initial_error} and {expanded_error} in {source}, got {diagnostics:?}"
    );
}

#[test]
fn first_recursive_expansion_checks_field_error_unions() {
    for fields in [
        "struct Chain<X, A> { value: int ! X | E<A>, next: Option<Chain<X, List<A>>> }",
        "struct Chain<X, A> { value: int ! X | E<A>, next: Option<Link<X, List<A>>> }
         struct Link<X, A> { next: Option<Chain<X, A>> }",
        "struct Inner<X, Y> { value: int ! X | Y }
         struct Chain<X, A> { value: Inner<X, E<A>>, next: Option<Chain<X, List<A>>> }",
    ] {
        let source = |error| {
            format!("{RECURSIVE_EXPANSION_ERRORS} {fields} fn take(x: Chain<{error}, int>) {{}}")
        };
        assert_recursive_union_conflict(&source("E<int>"), "E<int>", "E<List<int>>");
        assert_eq!(errors(&source("Other")), NONE, "{fields}");
    }
}

#[test]
fn second_recursive_expansion_checks_field_error_unions() {
    let source = |error| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS}
            struct Chain<X, A, B> {{ value: int ! X | E<A>, next: Option<Chain<X, List<B>, List<B>>> }}
            fn take(x: Chain<{error}, List<int>, int>) {{}}"
        )
    };
    let initial_error = "E<List<int>>";
    assert_recursive_union_conflict(&source(initial_error), initial_error, "E<List<List<int>>>");
    assert_eq!(errors(&source("Other")), NONE);
}

#[test]
fn third_recursive_expansion_checks_growing_field_error_union_members() {
    let source = |next_c| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS}
            struct Chain<X, A, B, C> {{
                value: int ! X | E<A>,
                next: Option<Chain<E<List<B>>, List<A>, List<C>, List<{next_c}>>>,
            }}
            fn take(x: Chain<Other, int, int, int>) {{}}"
        )
    };
    assert_recursive_union_conflict(
        &source("str"),
        "E<List<List<List<int>>>>",
        "E<List<List<List<str>>>>",
    );
    assert_eq!(errors(&source("C")), NONE);
}

#[test]
fn recursive_field_union_conflict_is_independent_of_error_declaration_order() {
    let early = "struct Early<T> { v: T }";
    let late = "struct Late<T> { v: T }";
    let expected = "E0310 `match` cannot tell the errors `Late<(List<int>, List<int>)>` and \
        `Late<(List<List<int>>, List<int>)>` apart: a value does not know its type arguments \
        [use another struct or enum for one of them, such as with `map_err`]";
    for (first, second) in [(early, late), (late, early)] {
        let source = |next_c| {
            format!(
                "{first} {second}
                struct Slot<W, X, Y, Z> {{ result: int ! W | X | Y | Z }}
                struct Node<A, B, C, P, Q> {{
                    slot: Slot<Early<P>, Early<Q>, Late<(A, C)>, Late<(B, C)>>,
                    next: List<Node<List<A>, List<C>, {next_c}, List<P>, List<Q>>>,
                }}
                fn probe(root: Node<int, int, int, int, int>) -> int {{ 0 }}"
            )
        };
        assert_eq!(errors(&source("B")), [expected], "{first}");
        assert_eq!(errors(&source("List<B>")), NONE, "{first}");
    }
}

#[test]
fn recursive_growth_checks_the_error_parameter_after_a_swap() {
    let source = format!(
        "{RECURSIVE_EXPANSION_ERRORS}
        struct Chain<X, Y, A> {{ value: int ! X | E<A>, next: Option<Chain<Y, X, List<A>>> }}
        fn take(x: Chain<E<int>, Other, int>) {{}}"
    );
    assert_recursive_union_conflict(&source, "E<int>", "E<List<List<int>>>");
}

#[test]
fn recursive_error_unions_check_growth_after_swapping_named_error_parameters() {
    for example in [
        "struct Node<X, P, Q> {
            value: int ! X | E<P> | F<Q>,
            next: Option<Node<X, List<Q>, List<P>>>,
        }
        fn probe(root: Node<INITIAL_ERROR, List<int>, int>) {}",
        "fn node<X, P, Q>(x: X, p: P, q: Q) {
            let value: int ! X | E<P> | F<Q> = Err(x);
            print(value);
            node(x, [q], [p]);
        }
        fn probe(x: INITIAL_ERROR) { node(x, [1], 1); }",
    ] {
        let source = |error| {
            let example = example.replace("INITIAL_ERROR", error);
            format!("{RECURSIVE_EXPANSION_ERRORS} struct F<T> {{ v: T }} {example}")
        };
        let initial_error = "E<List<int>>";
        assert_recursive_union_conflict(
            &source(initial_error),
            initial_error,
            "E<List<List<List<int>>>>",
        );
        assert_eq!(errors(&source("Other")), NONE, "{example}");
    }
}

#[test]
fn recursive_error_unions_check_growth_after_reset() {
    let cases = [
        (
            "struct Node<X, P> {
                value: int ! X | E<P>,
                grow: Option<Node<X, List<P>>>,
                reset: Option<Node<E<List<P>>, List<P>>>,
            }
            fn probe(root: Node<Other, int>) {}",
            "grow: Option<Node<X, List<P>>>,",
        ),
        (
            "fn node<X, P>(x: X, p: P) {
                let value: int ! X | E<P> = Err(x);
                print(value);
                node(x, [p]);
                node(E { v: [p] }, [p]);
            }
            fn probe() { node(Other {}, 1); }",
            "node(x, [p]);",
        ),
    ];
    for (example, grow_edge) in cases {
        let source = format!("{RECURSIVE_EXPANSION_ERRORS} {example}");
        assert_recursive_union_conflict(&source, "E<List<int>>", "E<List<List<int>>>");
        assert_eq!(errors(&source.replace(grow_edge, "")), NONE, "{example}");
    }
}

#[test]
fn first_recursive_expansion_checks_function_error_unions() {
    let chain = "fn chain<X, A>(x: X, a: A) {
        let result: int ! X | E<A> = Err(x);
        print(result);
        chain(x, Some(a));
    }";
    let source = |error| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS} {chain} fn main() {{ let _ = chain::<{error}, int>; }}"
        )
    };
    assert_recursive_union_conflict(&source("E<int>"), "E<int>", "E<Option<int>>");
    assert_eq!(errors(&source("Other")), NONE);
}

#[test]
fn third_recursive_expansion_checks_function_error_unions() {
    let grow = "fn grow<X, A, B, C>(x: X, a: A, b: B, c: C) {
        let result: int ! X | E<A> = Err(x);
        print(result);
        grow(x, Some(b), Some(c), Some(c));
    }";
    let source = |error| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS} {grow}
            fn main() {{ let _ = grow::<{error}, Option<Option<int>>, Option<int>, int>; }}"
        )
    };
    let initial_error = "E<Option<Option<int>>>";
    assert_recursive_union_conflict(
        &source(initial_error),
        initial_error,
        "E<Option<Option<Option<int>>>>",
    );
    assert_eq!(errors(&source("Other")), NONE);
}

#[test]
fn third_recursive_call_checks_growing_body_error_union_members() {
    let source = |next_c| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS}
            fn chain<X, A, B, C>(x: X, a: A, b: B, c: C) {{
                let result: int ! X | E<A> = Err(x);
                print(result);
                chain(E {{ v: [b] }}, [a], [c], {next_c});
            }}
            fn main() {{ chain(Other {{}}, 1, 2, 3); }}"
        )
    };
    assert_recursive_union_conflict(
        &source(r#"["s"]"#),
        "E<List<List<List<int>>>>",
        "E<List<List<List<str>>>>",
    );
    assert_eq!(errors(&source("[c]")), NONE);
}

fn assert_masked_recursive_union_conflict(
    [left, right]: [&str; 2],
    source: impl Fn(&str) -> String,
) {
    assert_recursive_union_conflict(&source("str"), left, right);
    assert_eq!(errors(&source("int")), NONE);
}

// The first two recursive expansions have equal error types even with `str`.
const GROWING_TUPLE_CONFLICT: [&str; 2] = [
    "E<(List<List<List<str>>>, List<List<List<int>>>, List<List<List<int>>>, List<List<List<int>>>)>",
    "E<(List<List<List<int>>>, List<List<List<str>>>, List<List<List<int>>>, List<List<List<int>>>)>",
];

#[test]
fn recursive_fields_check_changing_comparisons_between_tuple_positions() {
    assert_masked_recursive_union_conflict(GROWING_TUPLE_CONFLICT, |first| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS}
            struct Chain<X, A, B, C, D> {{
                value: int ! X | E<(A, B, C, D)>,
                next: Option<Chain<E<(List<C>, List<B>, List<D>, List<A>)>, List<B>, List<C>, List<D>, List<A>>>,
            }}
            fn take(x: Chain<Other, {first}, int, int, int>) {{}}"
        )
    });
}

#[test]
fn recursive_body_calls_check_changing_comparisons_between_tuple_positions() {
    assert_masked_recursive_union_conflict(GROWING_TUPLE_CONFLICT, |first| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS}
            fn chain<X, A, B, C, D>(x: X, a: A, b: B, c: C, d: D) {{
                let result: int ! X | E<(A, B, C, D)> = Err(x);
                print(result);
                chain(E {{ v: ([c], [b], [d], [a]) }}, [b], [c], [d], [a]);
            }}
            fn take(a: {first}) {{ chain(Other {{}}, a, 1, 2, 3); }}"
        )
    });
}

const ROTATED_TUPLE_CONFLICT: [&str; 2] =
    ["E<(int, int, int, List<List<List<int>>>)>", "E<(str, int, int, List<List<List<int>>>)>"];

#[test]
fn third_recursive_field_expansion_checks_a_rotated_tuple_error() {
    let cases = [
        ("A", "int", ["int", "str"]),
        ("fn(A) -> int", "fn(int) -> int", ["fn(int) -> int", "fn(str) -> int"]),
        ("fn(int) -> A", "fn(int) -> int", ["fn(int) -> int", "fn(int) -> str"]),
        (
            "fn(int) -> A ! Other",
            "fn(int) -> int ! Other",
            ["fn(int) -> int ! Other", "fn(int) -> str ! Other"],
        ),
        (
            "fn() -> A ! Other | A | B | C",
            "fn() -> int ! Other | B | C | A | int",
            ["fn() -> int ! Other | int | str", "fn() -> str ! Other | int | str"],
        ),
        (
            "fn(int) -> int ! Fail<A>",
            "fn(int) -> int ! Fail<int>",
            ["fn(int) -> int ! Fail<int>", "fn(int) -> int ! Fail<str>"],
        ),
        (
            "fn(int) -> int ! Other | Fail<A>",
            "fn(int) -> int ! Fail<int> | Other",
            ["fn(int) -> int ! Fail<int> | Other", "fn(int) -> int ! Fail<str> | Other"],
        ),
        ("Get<A>", "Get<int>", ["Get<int>", "Get<str>"]),
        ("Get<A> & Extra", "Extra & Get<int>", ["Extra & Get<int>", "Extra & Get<str>"]),
        ("Failures<A>", "Failures<int>", ["Fail<int> | Other", "Fail<str> | Other"]),
        ("Either<A>", "Either<int>", ["Other | int", "Other | str"]),
        (
            "fn() -> int ! Other | A",
            "fn() -> int ! Other | int",
            ["fn() -> int ! Other | int", "fn() -> int ! Other | str"],
        ),
    ];
    let error = |head| format!("E<({head}, int, int, List<List<List<int>>>)>");
    for (field_head, next_head, expected_heads) in cases {
        let [initial_error, expanded_error] = expected_heads.map(error);
        assert_masked_recursive_union_conflict([&initial_error, &expanded_error], |first| {
            format!(
                "{RECURSIVE_EXPANSION_ERRORS}
                trait Extra {{}}
                trait Get<T> {{ pure fn get(self) -> T; }}
                struct Fail<T> {{ v: T }}
                type Failures<T> = Fail<T> | Other;
                type Either<T> = T | Other;
                struct Chain<X, A, B, C, D> {{
                    value: int ! X | E<({field_head}, B, C, D)>,
                    next: Option<Chain<E<({next_head}, C, A, List<D>)>, B, C, A, List<D>>>,
                }}
                fn take(x: Chain<Other, {first}, int, int, int>) {{}}"
            )
        });
    }
}

#[test]
fn third_recursive_body_call_checks_a_rotated_tuple_error() {
    assert_masked_recursive_union_conflict(ROTATED_TUPLE_CONFLICT, |first| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS}
            fn chain<X, A, B, C, D>(x: X, a: A, b: B, c: C, d: D) {{
                let r: int ! X | E<(A, B, C, D)> = Err(x);
                print(r);
                chain(E {{ v: (1, c, a, [d]) }}, b, c, a, [d]);
            }}
            fn take(a: {first}) {{ chain(Other {{}}, a, 1, 2, 3); }}"
        )
    });
}

const EXTRA_RECURSIVE_ERROR: &str = "struct Extra {}";
const RECURSIVE_COMPARISON_UNIONS: &str = "
    type U<A, B, C> = Other | A | B | C;
    type V<A, B, C> = Other | A | B | C | int;";

#[test]
fn recursive_fields_keep_error_pairs_separate() {
    assert_masked_recursive_union_conflict(ROTATED_TUPLE_CONFLICT, |first| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS} {RECURSIVE_COMPARISON_UNIONS} {EXTRA_RECURSIVE_ERROR}
            struct F<T> {{ v: T }}
            struct Chain<X, Y, A, B, C, D> {{
                value: int ! X | E<(A, B, C, D)> | Y | F<U<A, B, C>>,
                next: Option<Chain<E<(int, C, A, List<D>)>, F<V<B, C, A>>, B, C, A, List<D>>>,
            }}
            fn take(x: Chain<Other, Extra, {first}, int, int, int>) {{}}"
        )
    });
}

#[test]
fn recursive_calls_keep_error_pairs_separate() {
    assert_masked_recursive_union_conflict(ROTATED_TUPLE_CONFLICT, |first| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS} {RECURSIVE_COMPARISON_UNIONS} {EXTRA_RECURSIVE_ERROR}
            struct F<T> {{}}
            fn chain<X, Y, A, B, C, D>(x: X, y: Y, a: A, b: B, c: C, d: D) {{
                let result: int ! X | E<(A, B, C, D)> | Y | F<U<A, B, C>> = Err(x);
                print(result);
                let next: F<V<B, C, A>> = F {{}};
                chain(E {{ v: (1, c, a, [d]) }}, next, b, c, a, [d]);
            }}
            fn take(a: {first}) {{ chain(Other {{}}, Extra {{}}, a, 2, 3, 4); }}"
        )
    });
}

#[test]
fn recursive_expansions_distinguish_comparisons_within_one_error_pair() {
    let field_chain = r"struct Chain<X, A, B, C, D> {
        value: int ! X | E<(A, B, C, D, U<A, B, C>)>,
        next: Option<Chain<E<(int, C, A, List<D>, V<B, C, A>)>, B, C, A, List<D>>>,
    }";
    let body_chain = r"struct F<T> {}
    fn chain<X, A, B, C, D>(x: X, a: A, b: B, c: C, d: D) {
        let result: int ! X | E<(A, B, C, D, F<U<A, B, C>>)> = Err(x);
        print(result);
        let next: F<V<B, C, A>> = F {};
        chain(E { v: (1, c, a, [d], next) }, b, c, a, [d]);
    }";
    for (chain, probe, tail) in [
        (field_chain, "fn take(x: Chain<Other, FIRST, int, int, int>) {}", "Other | int | str"),
        (body_chain, "fn take(a: FIRST) { chain(Other {}, a, 2, 3, 4); }", "F<Other | int | str>"),
    ] {
        let source = |first: &str| {
            let probe = probe.replace("FIRST", first);
            format!("{RECURSIVE_EXPANSION_ERRORS} {RECURSIVE_COMPARISON_UNIONS} {chain} {probe}")
        };
        let [left, right] = ["int", "str"]
            .map(|head| format!("E<({head}, int, int, List<List<List<int>>>, {tail})>"));
        assert_masked_recursive_union_conflict([&left, &right], source);
    }
}

const RECURSIVE_COMPARISON_EITHER: &str = "type Either<T> = Other | T;";
const RECURSIVE_COMPARISON_PAIR: &str = "type Pair<P, Q, R> = ((int, (P, Q)), R);";

#[test]
fn recursive_fields_distinguish_union_comparisons_within_one_error_pair() {
    for (alias, value, next, expected) in [
        (
            "",
            "(Either<A>, U<A, B, C>, D)",
            "(Either<int>, V<B, C, A>, List<D>)",
            [
                "E<(Other | int, Other | int | str, List<List<List<int>>>)>",
                "E<(Other | str, Other | int | str, List<List<List<int>>>)>",
            ],
        ),
        (
            RECURSIVE_COMPARISON_PAIR,
            "Pair<Either<A>, U<A, B, C>, D>",
            "Pair<Either<int>, V<B, C, A>, List<D>>",
            [
                "E<((int, (Other | int, Other | int | str)), List<List<List<int>>>)>",
                "E<((int, (Other | str, Other | int | str)), List<List<List<int>>>)>",
            ],
        ),
    ] {
        assert_masked_recursive_union_conflict(expected, |first| {
            format!(
                "{RECURSIVE_EXPANSION_ERRORS} {RECURSIVE_COMPARISON_UNIONS} {RECURSIVE_COMPARISON_EITHER}
                {alias}
                struct Chain<X, A, B, C, D> {{
                    value: int ! X | E<{value}>,
                    next: Option<Chain<E<{next}>, B, C, A, List<D>>>,
                }}
                fn take(x: Chain<Other, {first}, int, int, int>) {{}}"
            )
        });
    }
}

#[test]
fn recursive_calls_distinguish_union_comparisons_within_one_error_pair() {
    for (alias, error, value, expected) in [
        (
            "",
            "(F<Either<A>>, F<U<A, B, C>>, D)",
            "(first, second, [d])",
            [
                "E<(F<Other | int>, F<Other | int | str>, List<List<List<int>>>)>",
                "E<(F<Other | str>, F<Other | int | str>, List<List<List<int>>>)>",
            ],
        ),
        (
            RECURSIVE_COMPARISON_PAIR,
            "Pair<F<Either<A>>, F<U<A, B, C>>, D>",
            "((1, (first, second)), [d])",
            [
                "E<((int, (F<Other | int>, F<Other | int | str>)), List<List<List<int>>>)>",
                "E<((int, (F<Other | str>, F<Other | int | str>)), List<List<List<int>>>)>",
            ],
        ),
    ] {
        assert_masked_recursive_union_conflict(expected, |first| {
            format!(
                "{RECURSIVE_EXPANSION_ERRORS} {RECURSIVE_COMPARISON_UNIONS} {RECURSIVE_COMPARISON_EITHER}
                {alias}
                struct F<T> {{}}
                fn chain<X, A, B, C, D>(x: X, a: A, b: B, c: C, d: D) {{
                    let r: int ! X | E<{error}> = Err(x);
                    print(r);
                    let first: F<Either<int>> = F {{}};
                    let second: F<V<B, C, A>> = F {{}};
                    chain(E {{ v: {value} }}, b, c, a, [d]);
                }}
                fn take(a: {first}) {{ chain(Other {{}}, a, 2, 3, 4); }}"
            )
        });
    }
}

#[test]
fn recursive_fields_and_calls_detect_rotating_unions_at_equal_compressed_paths() {
    let aliases = "type Extra<T> = Other | int | str | T;
        type All = Other | int | str;
        type Layout<A, B, C, D> = ((int, (A, (B, C))), D);";
    let fields = "struct Chain<X, A, B, C, D> {
            value: int ! X | E<Layout<Either<A>, Extra<B>, Extra<C>, D>>,
            next: Option<Chain<E<Layout<Either<int>, All, All, List<D>>>, B, C, A, List<D>>>,
        }
        fn take(x: Chain<Other, FIRST, int, int, int>) {}";
    let calls = "struct F<T> {}
        fn chain<X, A, B, C, D>(x: X, a: A, b: B, c: C, d: D) {
            let r: int ! X | E<Layout<F<Either<A>>, F<Extra<B>>, F<Extra<C>>, D>> = Err(x);
            print(r);
            let first: F<Either<int>> = F {};
            let second: F<All> = F {};
            chain(E { v: ((1, (first, (second, second))), [d]) }, b, c, a, [d]);
        }
        fn take(a: FIRST) { chain(Other {}, a, 2, 3, 4); }";
    for (example, wrap) in [(fields, false), (calls, true)] {
        let union = |ty: &str| if wrap { format!("F<{ty}>") } else { ty.to_string() };
        let all = union("Other | int | str");
        let error = |ty: &str| {
            format!("E<((int, ({}, ({all}, {all}))), List<List<List<int>>>)>", union(ty))
        };
        assert_masked_recursive_union_conflict(
            [&error("Other | int"), &error("Other | str")],
            |first| {
                let source = example.replace("FIRST", first);
                format!(
                    "{RECURSIVE_EXPANSION_ERRORS} {RECURSIVE_COMPARISON_EITHER} {aliases} {source}"
                )
            },
        );
    }
}

#[test]
fn recursive_fields_and_calls_detect_a_distinct_union_member_after_rotation() {
    const ALIASES: &str = "type Two<A, B> = Other | A | B;
        type Three<A, B, C> = Other | A | B | C;";
    let fields = "struct Slot<X, Y> { value: int ! X | Y }
        struct Node<A, B, C, P> {
            slot: Slot<E<(Two<A, B>, P)>, E<(Three<A, B, C>, P)>>,
            next: Option<Node<C, A, B, List<P>>>,
        }
        fn probe(root: Node<FIRST, int, int, int>) {}";
    let calls = "struct F<T> {}
        fn slot<X, Y>(x: X, y: Y) {
            let result: int ! X | Y = Err(x);
            print(result);
        }
        fn node<A, B, C, P>(a: A, b: B, c: C, p: P) {
            let left: F<Two<A, B>> = F {};
            let right: F<Three<A, B, C>> = F {};
            slot(E { v: (left, p) }, E { v: (right, p) });
            node(c, a, b, [p]);
        }
        fn probe(t: FIRST) { node(t, 1, 2, 3); }";
    // The unions stay equal until `str` rotates into C.
    for (example, expected) in [
        (fields, ["E<(Other | int, List<List<int>>)>", "E<(Other | int | str, List<List<int>>)>"]),
        (
            calls,
            ["E<(F<Other | int>, List<List<int>>)>", "E<(F<Other | int | str>, List<List<int>>)>"],
        ),
    ] {
        assert_masked_recursive_union_conflict(expected, |first| {
            let source = example.replace("FIRST", first);
            format!("{RECURSIVE_EXPANSION_ERRORS} {ALIASES} {source}")
        });
    }
}

#[test]
fn recursive_fields_and_calls_detect_a_union_opposite_a_single_member_after_two_rotations() {
    let fields = "struct Slot<X, Y> { value: int ! X | Y }
        struct Node<A, B, C, P> {
            slot: Slot<E<(Other, A, B, C, P)>, E<(Either<A>, A, B, C, P)>>,
            next: Option<Node<C, A, B, List<P>>>,
        }
        fn probe(root: Node<Other, SECOND, Other, int>) {}";
    let calls = "struct F<T> {}
        fn slot<X, Y>(x: X, y: Y) {
            let result: int ! X | Y = Err(x);
            print(result);
        }
        fn node<A, B, C, P>(a: A, b: B, c: C, p: P) {
            let left: F<Other> = F {};
            let right: F<Either<A>> = F {};
            slot(E { v: (left, a, b, c, p) }, E { v: (right, a, b, c, p) });
            node(c, a, b, [p]);
        }
        fn probe(t: SECOND) { node(Other {}, t, Other {}, 3); }";
    // `Either<A>` collapses to `Other` until `str` rotates from B through C into A.
    for (example, left, right) in [
        (
            fields,
            "E<(Other, str, Other, Other, List<List<int>>)>",
            "E<(Other | str, str, Other, Other, List<List<int>>)>",
        ),
        (
            calls,
            "E<(F<Other>, str, Other, Other, List<List<int>>)>",
            "E<(F<Other | str>, str, Other, Other, List<List<int>>)>",
        ),
    ] {
        let source = |second| {
            let probe = example.replace("SECOND", second);
            format!("{RECURSIVE_EXPANSION_ERRORS} {RECURSIVE_COMPARISON_EITHER} {probe}")
        };
        assert_recursive_union_conflict(&source("str"), left, right);
        assert_eq!(errors(&source("Other")), NONE, "{example}");
    }
}

#[test]
fn recursive_fields_and_calls_detect_swaps_at_equal_compressed_paths() {
    let fields = "struct Slot<X, Y> { value: int ! X | Y }
        struct Node<A, B, C, P> {
            slot: Slot<E<(A, P)>, E<((((int, C), B), int), P)>>,
            swap: List<Node<A, C, B, List<P>>>,
            reset: List<Node<(((int, T), int), int), int, T, List<P>>>,
        }
        fn probe(root: Node<(((int, int), int), int), int, int, int>) {}";
    let calls = "fn slot<X, Y>(x: X, y: Y) {
            let result: int ! X | Y = Err(x);
            print(result);
        }
        fn node<A, B, C, P>(a: A, b: B, c: C, p: P, t: T) {
            slot(E { v: (a, p) }, E { v: ((((0, c), b), 0), p) });
            node(a, c, b, [p], t);
            node((((0, t), 0), 0), 0, t, [p], t);
        }
        fn probe(t: T) { node((((0, 0), 0), 0), 0, 0, 0, t); }";
    for example in [fields, calls] {
        assert_masked_recursive_union_conflict(
            [
                "E<((((int, int), str), int), List<List<int>>)>",
                "E<((((int, str), int), int), List<List<int>>)>",
            ],
            |ty| format!("{RECURSIVE_EXPANSION_ERRORS} {}", example.replace('T', ty)),
        );
    }
}

#[test]
fn recursive_fields_and_calls_preserve_the_order_of_outer_positions() {
    for (left, right) in [
        ("((int, (T, int)), ((int, int), int))", "((int, (int, int)), ((T, int), int))"),
        ("((int, ((T, int), (int, int))), int)", "((int, ((int, int), (T, int))), int)"),
        ("(int, (((int, int), (int, T)), int))", "(int, (((int, T), (int, int)), int))"),
        (
            "((int, ((int, (T, int)), ((int, int), int))), int)",
            "((int, ((int, (int, int)), ((T, int), int))), int)",
        ),
    ] {
        check_recursive_layouts(left, right);
    }
}

fn check_recursive_layouts(left: &str, right: &str) {
    let aliases = format!("type W<T> = {left}; type V<T> = {right};");
    let fields = "struct Chain<X, Z, A, B> {
            value: int ! X | E<W<Z>>,
            next: Option<Chain<E<W<W<B>>>, A, W<A>, NEXT<B>>>,
        }
        fn take(x: Chain<Other, int, W<int>, int>) {}";
    let value = |layout: &str| layout.replace("int", "1").replace('T', "x");
    let constructors = format!(
        "fn w<T>(x: T) -> W<T> {{ {} }} fn v<T>(x: T) -> V<T> {{ {} }}",
        value(left),
        value(right)
    );
    let calls = "fn chain<X, Z, A, B>(x: X, z: Z, a: A, b: B) {
            let r: int ! X | E<W<Z>> = Err(x);
            print(r);
            chain(E { v: w(w(b)) }, a, w(a), NEXT(b));
        }
        fn take() { chain(Other {}, 1, w(1), 1); }";
    // W<int> and V<int> agree; W<W<int>> and V<W<int>> do not.
    let w = |t: &str| left.replace('T', t);
    let v = |t: &str| right.replace('T', t);
    let error = |t: String| format!("E<{}>", w(&w(&t)));
    for (example, bad, good) in [(fields, "V", "W"), (calls, "v", "w")] {
        let source = format!("{RECURSIVE_EXPANSION_ERRORS} {aliases} {constructors} {example}");
        assert_recursive_union_conflict(
            &source.replace("NEXT", bad),
            &error(w(&w("int"))),
            &error(v(&w("int"))),
        );
        assert_eq!(errors(&source.replace("NEXT", good)), NONE);
    }
}

#[test]
fn third_recursive_field_expansion_checks_a_shifted_nested_parameter() {
    let cases = [
        (
            "(int, int)",
            "(A, int)",
            "(B, int)",
            "(int, B)",
            ["E<((int, (int, int)), int)>", "E<(((int, int), int), int)>"],
        ),
        (
            "List<(int, int)>",
            "List<(A, int)>",
            "List<(B, int)>",
            "List<(int, B)>",
            [
                "E<List<(List<(int, List<(int, int)>)>, int)>>",
                "E<List<(List<(List<(int, int)>, int)>, int)>>",
            ],
        ),
        (
            "Pair<int, int>",
            "Pair<A, int>",
            "Pair<B, int>",
            "Pair<int, B>",
            ["E<Pair<Pair<int, Pair<int, int>>, int>>", "E<Pair<Pair<Pair<int, int>, int>, int>>"],
        ),
        (
            "fn(int) -> int",
            "fn(A) -> int",
            "fn(B) -> int",
            "fn(int) -> B",
            ["E<fn(fn(int) -> fn(int) -> int) -> int>", "E<fn(fn(fn(int) -> int) -> int) -> int>"],
        ),
    ];
    for (seed, next_a, wrap_b, shifted_b, [left, right]) in cases {
        let source = |next_b| {
            format!(
                "{RECURSIVE_EXPANSION_ERRORS}
                struct Pair<T, U> {{ left: T, right: U }}
                struct Chain<X, Z, A, B> {{
                    value: int ! X | E<Z>,
                    next: Option<Chain<E<{wrap_b}>, A, {next_a}, {next_b}>>,
                }}
                fn take(x: Chain<Other, int, {seed}, int>) {{}}"
            )
        };
        assert_recursive_union_conflict(&source(shifted_b), left, right);
        assert_eq!(errors(&source(wrap_b)), NONE, "{seed}");
    }
}

#[test]
fn third_recursive_body_call_checks_a_shifted_nested_parameter() {
    let source = format!(
        "{RECURSIVE_EXPANSION_ERRORS}
        fn chain<X, Z, A, B>(x: X, z: Z, a: A, b: B) {{
            let r: int ! X | E<Z> = Err(x);
            print(r);
            chain(E {{ v: (b, b) }}, a, (a, (b, 1)), (b, 1));
        }}
        fn take() {{ chain(Other {{}}, 1, (1, 1), 1); }}"
    );
    assert_recursive_union_conflict(
        &source,
        "E<(((int, int), int), ((int, int), int))>",
        "E<(((int, int), (int, int)), ((int, int), int))>",
    );
}

#[test]
fn recursive_fields_compare_a_parameter_with_changing_list_elements() {
    let source = |last| {
        format!(
            "{RECURSIVE_EXPANSION_ERRORS}
        struct Slot<X, Y> {{ value: int ! X | Y }}
        struct Node<A, B, C, D, F> {{
            slot: Slot<E<(A, B, C, D, F)>, E<(List<B>, B, C, D, F)>>,
            next: List<Node<A, C, D, B, List<F>>>,
        }}
        fn probe(root: Node<List<int>, int, int, {last}, int>) {{}}"
        )
    };
    assert_recursive_union_conflict(
        &source("str"),
        "E<(List<int>, str, int, int, List<List<int>>)>",
        "E<(List<str>, str, int, int, List<List<int>>)>",
    );
    assert_eq!(errors(&source("int")), NONE);
}

#[test]
fn a_field_gives_the_arguments_of_its_trait() {
    let start = "trait Get<T> { pure fn get(self) -> T; }
        struct Three: Get<int> { pure fn get(self) -> int { 3 } }
        struct Hold<T, G: Get<T>> { get: G, pure fn value(self) -> T { self.get.get() } }
        enum Any<T, G: Get<T>> { One(G), Two { get: G } }";
    let uses = "fn f() -> int { let hold = Hold { get: Three {} }; hold.value() }
        fn g<T, G: Get<T>>(get: G) -> T { let hold = Hold { get }; hold.value() }
        fn h() { let _ = (Any::One(Three {}), Any::Two { get: Three {} }); }";
    assert_eq!(errors(&format!("{start} {uses}")), NONE);
}

#[test]
fn a_type_has_hash_when_its_declaration_and_arguments_have_it() {
    let start = "struct S<A> { a: A } struct F { f: float }
        struct Grow<A> { a: A, next: Option<Grow<(A,)>> }";
    let key = |ty: &str| {
        errors(&format!("{start} fn f<T, K: Hash>() {{ let m: Set<{ty}> = Set::from([]); }}"))
    };
    for ty in ["S<int>", "S<(str, S<bool>)>", "Grow<int>", "Grow<K>", "(S<int>, K)"] {
        assert_eq!(key(ty), NONE, "{ty}");
    }
    for ty in ["S<float>", "S<F>", "Grow<float>", "Grow<T>", "(S<int>, T)", "(S<int>, S<float>)"] {
        let found = key(ty);
        assert!(found.iter().any(|error| error.starts_with("E0402")), "{ty}: {found:?}");
    }
    // Each type uses the one before it two times, which is 2^40 types without a memory.
    let mut many = String::from("struct T0<A> { a: A }");
    for n in 1..40 {
        many += &format!("struct T{n}<A> {{ a: T{0}<A>, b: T{0}<(A,)> }}", n - 1);
    }
    assert_eq!(errors(&format!("{many} fn f() {{ let m: Set<T39<int>> = Set::from([]); }}")), NONE);
}

#[test]
fn assert_is_not_a_value() {
    let help = "[call it from a closure: `condition => assert(condition)`]";
    assert_eq!(
        errors("fn f() { let check = assert; check(true); }"),
        [format!("E0433 `assert` cannot be a value {help}")]
    );
}

#[test]
fn a_pattern_changes_parts_in_place() {
    let start = "let mut a = Some([1]);";
    let body = |code: &str| body_errors(&format!("{start} {code}"));
    assert_eq!(body("if let Some(x) = mut a { x.push(2); } a = None;"), NONE);
    assert_eq!(body("match mut a { Some(x) => x.push(2), None => { a = Some([]); } }"), NONE);
    assert_eq!(body("if let Some(x) = mut a { x.push(2); } else { a = None; }"), NONE);
    assert_eq!(
        body("if let Some(x) = mut a { a = None; x.push(2); }"),
        [
            "E0435 `a` cannot be used while `x` is a part of it [read what you need from `a` before the pattern, or use it after]"
        ]
    );
    assert_eq!(body("if let Some(x) = mut a && a == None { x.push(2); }").len(), 1);
    assert_eq!(body("if let Some(x) = mut a { let f = () => a; }").len(), 1);
    assert_eq!(
        body("match mut a { None if a == None => {} _ => {} }"),
        [
            "E0435 a guard of `match mut` cannot use `a` [read what you need from `a` before the pattern, or use it after]"
        ]
    );
    assert_eq!(
        body("match mut a { Some(x) if x.pop() == None => {} _ => {} }"),
        ["E0408 a guard of `match mut` cannot change `x` [change it in the body of the arm]"]
    );
    assert_eq!(
        body("match a { Some(x) => x.push(2), None => {} }"),
        [
            "E0408 `x` is not mutable [change a copy: `let mut x;`; or change the matched value itself: `match mut value` or `= mut value`]"
        ]
    );
    assert_eq!(
        body_errors("let a = Some(1); if let Some(x) = mut a { x += 1; }"),
        ["E0408 `a` is not mutable <mut >"]
    );
    assert_eq!(codes("if let Some(x) = mut Some(1) { x += 1; }"), ["E0408"]);
}

#[test]
fn a_type_of_the_project_wins_over_a_habit() {
    let ast = "pub struct Array { pub n: int, pub fn new() -> Array { Array { n: 1 } } }";
    let source = "fn f() -> int { Array::new().n }";
    let found = check_all(&[("app", source), ("app::ast", ast)]);
    let help = "[add `use app::ast::Array;`, or run `osso fmt`]";
    assert!(found.len() == 1 && found[0].ends_with(help), "{found:?}");
    let found = errors(source);
    assert!(found.len() == 1 && !found[0].contains("use app"), "{found:?}");
}

#[test]
fn methods_of_other_languages_name_the_osso_form() {
    for (call, form) in [
        ("\"a\".trim_end_matches(\"b\")", "strip_suffix(part).unwrap_or(text)"),
        ("\"a\".removeprefix(\"b\")", "strip_prefix(part).unwrap_or(text)"),
        ("\"a\".parse_float()", "float::parse(text)"),
        ("Some(1).or_else(() => None)", "first.or(second)"),
    ] {
        let found = body_errors(&format!("let _ = {call};"));
        assert!(found.len() == 1 && found[0].contains(form), "{found:?}");
    }
    let forms = "let t = \"ab\"; let a = Some(1); let b: Option<int> = None;
        print(t.strip_suffix(\"b\").unwrap_or(t)); print(a.or(b));";
    assert_eq!(body_errors(forms), NONE);
}

#[test]
fn predicate_and_chain_errors_name_the_matching_method() {
    for (call, method) in [
        ("Some(1).exists(x => x > 0)", "is_some_and"),
        ("Some(1).flat_map(x => Some(x))", "and_then"),
        ("b\"123\".every(x => x > 0)", "all"),
        ("b\"123\".some(x => x > 0)", "any"),
    ] {
        let found = body_errors(&format!("print({call});"));
        assert!(found.len() == 1 && found[0].contains(method), "{found:?}");
    }
}

#[test]
fn direct_call_spelling_suggests_only_callable_names() {
    let no_match = "[declare it, or import it with `use`]";
    for (source, name) in [
        ("struct Printer {} fn main() { printer(); }", "printer"),
        ("fn main() { none(); }", "none"),
        ("enum Colour { Red } fn main() { colour(); }", "colour"),
        ("fn main() { let count = 1; counnt(); }", "counnt"),
        ("fn count() {} fn main() { let count = 1; counnt(); }", "counnt"),
    ] {
        assert_eq!(
            errors(source),
            [format!("E0400 there is no `{name}` here {no_match}")],
            "{source}"
        );
    }
    let fix = "E0400 there is no `counnt` here <count>";
    assert_eq!(errors("fn count() {} fn main() { counnt(); }"), [fix]);
    assert_eq!(errors("fn main() { let count = () => 1; counnt(); }"), [fix]);
}

const LOADD_NO_EDIT: [&str; 1] =
    ["E0400 there is no `loadd` here [declare it, or import it with `use`]"];
const LOADD_EDIT: [&str; 1] = ["E0400 there is no `loadd` here <load>"];

#[test]
fn direct_call_spelling_requires_matching_arguments() {
    let check = |body: &str| {
        errors(&format!("fn load(value: int, extra: int = 2) {{}} fn main() {{ {body} }}"))
    };
    for body in [
        "loadd(extra: 1);",
        "loadd(1, other: 2);",
        "loadd(1, value: 2);",
        "let mut input = 1; loadd(mut input);",
        "loadd(\"x\");",
    ] {
        assert_eq!(check(body), LOADD_NO_EDIT, "{body}");
    }
    assert_eq!(check("loadd(1);"), LOADD_EDIT);
    assert_eq!(check("loadd(extra: 3, value: 1);"), LOADD_EDIT);

    let check_local =
        |call: &str| body_errors(&format!("let load = (value: int) => value; {call};"));
    assert_eq!(check_local("loadd()"), LOADD_NO_EDIT);
    assert_eq!(check_local("loadd(\"x\")"), LOADD_NO_EDIT);
    assert_eq!(check_local("loadd(1)"), LOADD_EDIT);

    for source in [
        "fn load(value: num) {} fn main() { loadd(1); }",
        "fn load<T>(value: T) {} fn main() { loadd(1); }",
        "fn load(callback: fn(int) -> int) {} fn main() { loadd(value => value); }",
    ] {
        assert_eq!(errors(source), LOADD_EDIT, "{source}");
    }
}

#[test]
fn spelling_edits_require_a_mutable_place_without_conversion() {
    let check = |ty: &str, body: &str| {
        errors(&format!("fn load(mut x: {ty}) {{ x = 1; }} fn main() {{ {body} }}"))
    };
    for body in [
        "loadd(mut 3);",
        "let n = 2; loadd(mut n);",
        "let mut data = b\"abc\"; loadd(mut data[0]);",
    ] {
        assert_eq!(check("int", body), LOADD_NO_EDIT, "{body}");
    }
    assert_eq!(check("num", "let mut x = 1; loadd(mut x);"), LOADD_NO_EDIT);
    assert_eq!(check("int", "let mut xs = [1]; loadd(mut xs[0]);"), LOADD_EDIT);
}

#[test]
fn direct_call_spelling_distinguishes_option_constructors_from_factories() {
    let definitions =
        "fn load(value: Option<num>) {} fn wrap(value: int) -> Option<int> { Some(value) }";
    let check = |call: &str| errors(&format!("{definitions} fn main() {{ {call}; }}"));
    assert_eq!(check("loadd(Some(1))"), LOADD_EDIT);
    assert_eq!(check("loadd(Option::Some(1))"), LOADD_EDIT);
    assert_eq!(check("loadd(wrap(1))"), LOADD_NO_EDIT);
}

#[test]
fn direct_call_spelling_checks_fallible_callback_return_types() {
    let definitions = "struct A {} fn load(callback: fn() -> int ! A) {}
        fn read_int() -> int ! A { 1 } fn read_text() -> str ! A { \"text\" }";
    let check = |call: &str| errors(&format!("{definitions} fn main() {{ {call}; }}"));
    assert_eq!(check("loadd(read_text)"), LOADD_NO_EDIT);
    assert_eq!(check("loadd(read_int)"), LOADD_EDIT);
}

#[test]
fn direct_call_spelling_respects_explicit_type_arguments() {
    let check = |call: &str| errors(&format!("fn load<T>(value: T) {{}} fn main() {{ {call}; }}"));
    assert_eq!(check("loadd::<int>(\"text\")"), LOADD_NO_EDIT);
    assert_eq!(check("loadd::<int>(1)"), LOADD_EDIT);
    assert_eq!(check("loadd::<int, int>(1)"), LOADD_NO_EDIT);
    let partial = "fn load<T, U>(x: T, y: U) {} fn main() { loadd::<int>(1, true); }";
    assert_eq!(errors(partial), LOADD_EDIT);
}

#[test]
fn a_module_call_spelling_edit_requires_a_callable_item() {
    let check = |body: &str| {
        let source = format!("use app::m; fn main() {{ {body} }}");
        check_all(&[
            ("app", &source),
            ("app::m", "pub struct Printer {} pub fn logger(value: int) {}"),
        ])
    };
    assert_eq!(check("m::printer();"), ["E0201 there is no `printer` in `app::m`"]);
    let no_edit = ["E0201 there is no `loger` in `app::m`"];
    assert_eq!(check("m::loger();"), no_edit);
    assert_eq!(check("m::loger(\"x\");"), no_edit);
    assert_eq!(check("m::loger(1);"), ["E0201 there is no `loger` in `app::m` <logger>"]);
    assert_eq!(
        check("let p = m::printer {};"),
        ["E0201 there is no `printer` in `app::m` <Printer>"]
    );
}

#[test]
fn self_in_a_trait_is_not_a_concrete_function_owner() {
    let source = "trait Wrap { fn wrap(n: int) -> int { n + 1 }
        fn next(self, n: int) -> int { Self::wrap(n) } }";
    assert_eq!(
        errors(source),
        [
            "E0400 `Self` in a trait does not name a concrete type [use the trait name for a function with a body, or call a method on a value]"
        ]
    );
    assert_eq!(errors(&source.replace("Self::", "Wrap::")), NONE);
    assert_eq!(errors(&source.replace("trait", "struct")), NONE);
}

#[test]
fn a_trait_function_without_a_body_needs_a_concrete_owner() {
    let check = |expr: &str| {
        errors(&format!(
            "trait Wrap {{ fn wrap(n: int) -> int; }}
        struct X: Wrap {{ fn wrap(n: int) -> int {{ n + 1 }} }}
        fn test<T: Wrap>(t: T) {{ let _ = {expr}; }}"
        ))
    };
    let message = "E0432 `Wrap::wrap` has no body and no receiver [name a concrete type that defines the function, or give the trait function a body]";
    for expr in ["Wrap::wrap", "(Wrap::wrap)(41)", "Wrap.wrap(41)", "t.wrap(41)", "t.wrap"] {
        assert_eq!(check(expr), [message], "{expr}");
    }
    assert_eq!(check("Wrap::warp(41)"), ["E0404 `Wrap` has no `warp`"]);
    assert_eq!(check("X::wrap(41)"), NONE);
}

#[test]
fn a_type_member_call_spelling_edit_requires_matching_arguments() {
    let definitions = "struct Point {
            x: int, y: int,
            fn make(x: int, y: int = 0) -> Point { Point { x: x, y: y } }
        }
        enum Shape { Round(int), Square }
        enum Packet<T> { Value(T) }";
    let check = |call: &str| errors(&format!("{definitions} fn main() {{ let _ = {call}; }}"));
    let make = "E0404 `Point` has no `maek`";
    let round = "E0404 `Shape` has no `Roudn`";
    let value = "E0404 `Packet` has no `Vaule`";
    for (call, message, edit) in [
        ("Point::maek(1)", make, " <make>"),
        ("((Point::maek))(1, 2)", make, " <make>"),
        ("(Point::maek)(1)", make, ""),
        ("(Point::maek)(1, false)", make, ""),
        ("(Point::maek)(x: 1, y: 2)", make, ""),
        ("(Shape::Roudn)(1)", round, ""),
        ("(Shape::Sqaure)()", "E0404 `Shape` has no `Sqaure`", ""),
        ("Point::maek(y: 2, x: 1)", make, " <make>"),
        ("Point::maek(y: 2)", make, ""),
        ("Point::maek(\"x\")", make, ""),
        ("Shape::Roudn(1)", round, " <Round>"),
        ("Shape::Roudn(\"x\")", round, ""),
        ("Shape::Roudn()", round, ""),
        ("Shape::Roudn(1, 2)", round, ""),
        ("Shape::Sqaure()", "E0404 `Shape` has no `Sqaure`", ""),
        ("Packet::Vaule::<int>(1)", value, " <Value>"),
        ("Packet::Vaule::<int>(\"x\")", value, ""),
    ] {
        assert_eq!(check(call), [format!("{message}{edit}")], "{call}");
    }
}

#[test]
fn a_variable_can_hide_a_function() {
    let call_errors = |callee: &str| {
        errors(&format!(
            "fn rows(n: int) -> int {{ n }} fn main() {{ let rows = [1]; print({callee}(2)); }}"
        ))
    };
    for callee in ["rows", "(rows)", "((rows))"] {
        assert_eq!(
            call_errors(callee),
            [
                "E0434 `List<int>` cannot be called [a variable `rows` hides the function `rows`: rename the variable]"
            ],
            "{callee}"
        );
    }
    assert_eq!(call_errors("(rows[0])"), ["E0434 `int` cannot be called"]);
    assert_eq!(body_errors("let n = 1; print(n(2));"), ["E0434 `int` cannot be called"]);
}

#[test]
fn a_range_of_a_list_is_a_spread() {
    let help = "E0150 a list has no spread [add the lists: `[first] + others`]";
    for list in ["[\"a\", ..words]", "[..words, \"a\"]", "[..words]"] {
        assert_eq!(errors(&format!("fn f(words: List<str>) {{ print({list}); }}")), [help]);
    }
    assert_eq!(body_errors("print([..3, 1..2]);"), NONE);
}

#[test]
fn an_option_has_no_index() {
    let found = errors("fn f(items: Option<List<int>>) -> int { items[0] }");
    assert!(found.len() == 1 && found[0].ends_with("`let ... else` or `unwrap_or`]"), "{found:?}");
}

#[test]
fn a_function_with_fewer_errors_goes_into_a_closure() {
    let start =
        "struct A {} struct B {} fn narrow(n: int) -> int ! A { n } fn plain(n: int) -> int { n }
        fn other(n: int) -> str { \"a\" } fn run(work: fn(int) -> int ! A | B) {}";
    for name in ["narrow", "plain", "stored"] {
        let found = errors(&format!(
            "{start} fn f() {{ let stored = (n: int) => narrow(n)? + 1; run({name}); }}"
        ));
        let help = format!("[write a closure, which can have more errors: `x => {name}(x)`]");
        assert!(found.len() == 1 && found[0].ends_with(&help), "{found:?}");
        assert_eq!(errors(&format!("{start} fn f() {{ run(x => plain(x)); }}")), [""; 0]);
    }
    let found = errors(&format!("{start} fn f() {{ run(other); }}"));
    assert!(!found[0].contains("more errors"), "{found:?}");
}

#[test]
fn a_variable_with_an_unhandled_error_is_reported_once() {
    let start = "struct Bad {} struct Point { x: int } fn list() -> List<int> ! Bad { [1] }
        fn point() -> Point ! Bad { Point { x: 1 } }";
    let help = "[handle the error where `a` gets its value, for example with `?`]";
    for (value, uses) in [
        ("list()", "print(a[0] + a[1]); print(a.len());"),
        ("list()", "print(a.len()); for x in a { print(x); }"),
        ("list()", "for x in a { print(x); } match a { Ok(_) => {}, Err(_) => {} }"),
        ("point()", "print(a.x); print(a.x);"),
    ] {
        let found = errors(&format!("{start} fn f() {{ let a = {value}; {uses} }}"));
        assert!(found.len() == 1 && found[0].ends_with(help), "{found:?}");
    }
    let found = errors(&format!("{start} fn f() {{ print(list()[0]); }}"));
    assert!(found[0].ends_with("[handle the error first, for example with `?`]"), "{found:?}");
}

#[test]
fn an_operator_on_a_fallible_value_asks_for_the_error() {
    let start = "struct Bad {} fn read() -> int ! Bad { 1 }";
    for body in ["read() == 1", "1 + read()", "read() == \"a\""] {
        let found = errors(&format!("{start} fn f() -> bool {{ let _ = {body}; true }}"));
        assert!(found[0].ends_with("[handle the error first, for example with `?`]"), "{found:?}");
    }
}

#[test]
fn the_type_of_an_unknown_value_is_no_second_error() {
    let count = |body: &str| {
        let errors = body_errors(body);
        assert!(errors[0].starts_with("E0400 there is no `missing` here"), "{errors:?}");
        errors.len()
    };
    assert_eq!(count("let Some(a) = Some(missing(1)) else { return; }; if a <= a {}"), 1);
    assert_eq!(count("let a = [missing(1)]; a[0].round();"), 1);
    assert_eq!(count("let mut a = []; a.push(missing(1)); a[0].round();"), 1);
    assert_eq!(count("let a = [missing(1)]; a.round();"), 2);
}

#[test]
fn bare_result_names_can_read_parameters_but_calls_still_construct_results() {
    for name in ["Ok", "Err"] {
        assert_eq!(
            body_errors(&format!("print({name});")),
            [format!("E0422 `{name}` needs a value: `{name}(value)`")]
        );
    }
    assert_eq!(errors("fn add(Ok: int, Err: int) -> int { let mut Ok; Ok += Err; Ok }"), NONE);
    assert_eq!(
        errors("struct Failure {} fn fail(Err: Failure) -> int ! Failure { Err(Err) }"),
        NONE
    );
}

#[test]
fn a_mutable_copy_requires_a_visible_local() {
    for source in [
        "fn f() { let mut x; }",
        "const x: int = 1; fn f() { let mut x; }",
        "fn x() {} fn f() { let mut x; }",
    ] {
        assert_eq!(
            errors(source),
            [
                "E0152 there is no local `x` to copy [give the new variable a value: `let mut x = ...;`]"
            ]
        );
    }
    let ended = body_errors("if true { let x = 1; } let mut x;");
    assert_eq!(ended.len(), 1);
    assert!(ended[0].contains("the `x` of line 1 ended with its block"));
    assert_eq!(body_errors("let x = 1; let mut x; x += 1;"), NONE);
    assert_eq!(codes("let mut a = Some([1]); if let Some(x) = mut a { let mut a; }"), ["E0435"]);
}

#[test]
fn a_local_copy_uses_the_parameter_not_the_argument_name() {
    let source = "fn fill(tag: int, mut entries: List<int>) { entries.push(tag); }
                  fn f() { let mut data = [1]; fill(entries: data, tag: 2); }";
    let messages = errors(source);
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("write `mut data`"));
    assert!(messages[0].contains("`let mut entries;`"));
    assert_eq!(errors(&source.replace("entries: data", "entries: mut data")), NONE);
    let copy = source
        .replace("mut entries:", "entries:")
        .replace("entries.push", "let mut entries; entries.push");
    assert_eq!(errors(&copy), NONE);
}

#[test]
fn only_mutable_variables_change() {
    assert_eq!(body_errors("let mut a = [1]; a.push(2); a[0] = 3;"), NONE);
    assert_eq!(body_errors("let a = [1]; a.push(2);"), ["E0408 `a` is not mutable <mut >"]);
    assert_eq!(codes("let mut n = 0; [1].map(x => { n += x; x });"), ["E0409"]);
    assert_eq!(codes("[1].push(2);"), ["E0408"]);
    assert_eq!(body_errors("let mut a = b\"a\"; a[0] = 3; a[0] += 1;"), NONE);
    assert_eq!(body_errors("let a = b\"a\"; a[0] = 3;"), ["E0408 `a` is not mutable <mut >"]);
    let start = "fn add(mut xs: List<int>) { xs.push(1); }";
    assert_eq!(
        errors("fn inc(mut n: int) { n += 1; } fn f() { let mut a = b\"a\"; inc(mut a[0]); }"),
        [
            "E0408 only an assignment can change one byte [copy the byte to a `let mut` variable, and assign it after the change]"
        ]
    );
    assert_eq!(errors(&format!("{start} fn f() {{ let mut a = [0]; add(mut a); }}")), NONE);
    assert_eq!(
        errors(&format!("{start} fn f() {{ let mut a = [0]; add(a); }}")),
        [
            "E0407 the function changes this argument, so the call must say `mut` [write `mut a` when `a` must change here too; for a local copy, remove `mut` from parameter `xs` and start the function with `let mut xs;`]"
        ]
    );
    assert_eq!(
        errors(&format!("{start} fn f() {{ add(mut [0]); }}")),
        [
            "E0408 this value is temporary, so a change to it would be lost [store it in a `let mut` variable first]"
        ]
    );
    for call in ["add([0])", "let a = [0]; add(a)", "if let Some(a) = Some([0]) { add(a); }"] {
        assert_eq!(
            errors(&format!("{start} fn f() {{ {call}; }}")),
            [
                "E0407 the function changes the variable of the caller, and this is not a `let mut` variable [store it in a `let mut` variable and write `mut` before it; for a local copy, remove `mut` from parameter `xs` and start the function with `let mut xs;`]"
            ]
        );
    }
    assert_eq!(
        body_errors("let half = 7 / 2; let _ = [1, 2].take(half);"),
        [
            "E0401 expected `int`, found `num` [`/` gives an exact `num`: write `a.div(b)` for a whole number in `half = 7 / 2`]"
        ]
    );
    assert_eq!(
        body_errors("let _ = (7 / 2).div(2);"),
        [
            "E0404 `num` has no method `div` [`/` gives an exact `num`; for whole numbers, write `a.div(b)` in the place of `a / b`]"
        ]
    );
}

#[test]
fn a_dot_after_a_type_gets_the_path() {
    let start =
        "struct S { a: int, fn make() -> S { S { a: 1 } } fn show(self) {} } enum E { A, B(int) }";
    let check = |value: &str| errors(&format!("{start} fn f() {{ let x = {value}; }}"));
    let is_path =
        |what: &str, path: &str| [format!("E0400 a {what} of a type needs `::`: `{path}` <::>")];
    assert_eq!(check("S.make()"), is_path("function", "S::make"));
    assert_eq!(check("E.A"), is_path("variant", "E::A"));
    assert_eq!(check("E.B(1)"), is_path("variant", "E::B"));
    assert_eq!(
        check("S.show()"),
        ["E0400 `S` is a type, not a value [build a value with `Type { field: value }`]"]
    );
}

#[test]
fn generic_calls_infer_their_types() {
    assert_eq!(
        body_errors(
            "let a = [3, 1].map(x => \"{x}\").filter(s => s.is_empty()); let b: List<str> = a;"
        ),
        NONE
    );
    assert_eq!(body_errors("let mut a = []; a.push(1); let b: List<int> = a;"), NONE);
    assert_eq!(codes("let a = [];"), ["E0403"]);
    assert_eq!(body_errors("let a = None::<int>; let b: (int,) = (1,); let c: (int) = 1;"), NONE);
    assert_eq!(codes("let a = Some::<int>(\"x\"); let b = None::<int, int>;"), ["E0401", "E0301"]);
    assert_eq!(
        body_errors("let a: List<List<num>> = [[1, 0.5], [3], []]; let b = [[1, 0.5], [3], []];"),
        NONE
    );
    assert_eq!(codes("let a = [[1], [\"a\"]];"), ["E0401"]);
    assert_eq!(
        errors(
            "struct P {} fn top<T: Ord>(a: T, b: T) -> T { if a > b { a } else { b } } fn f() { top(P {}, P {}); }"
        ),
        [
            "E0402 `P` does not implement `Ord` [name the trait in the header of the type: `struct P: Ord`]"
        ]
    );
    assert_eq!(
        errors("enum E { A } fn f(a: E) -> bool { a < a }"),
        [
            "E0402 `E` does not implement `Ord` [name the trait in the header of the type: `enum E: Ord`]"
        ]
    );
    assert_eq!(
        body_errors("print([Some(1)].max());"),
        [
            "E0404 `List<Option<int>>` has no method `max` [the items need `Ord`; use `sorted_by`, `min_by` or `max_by` with a key that has `Ord`]"
        ]
    );
    assert_eq!(
        body_errors("let _ = [1] < [2];"),
        [
            "E0402 `List<int>` does not implement `Ord` [numbers, `str`, `bytes`, `bool` and tuples of them have an order; compare such a key]"
        ]
    );
    assert_eq!(
        body_errors("let _ = [1].sorted_by(x => (x, [0.5f]));"),
        [
            "E0402 `(int, List<float>)` does not implement `Ord` [`List<float>` has no order: numbers, `str`, `bytes`, `bool` and tuples of them have an order; compare such a key]"
        ]
    );
    assert_eq!(
        errors("trait T {} fn run<A: T>(a: A) {} fn f() { run((1, 2)); }"),
        [
            "E0402 `(int, int)` does not implement `T` [write a struct that holds the value, and name the trait in its header]"
        ]
    );
    assert_eq!(
        errors("fn top<T>(a: T, b: T) -> bool { a > b }"),
        ["E0402 `T` does not implement `Ord` [add the bound: `T: Ord`]"]
    );
}

#[test]
fn concrete_impls_distinguish_target_and_trait_arguments() {
    let source = "trait Mark<T> {}
        impl Mark<str> for List<int> {}
        fn accept<A: Mark<str>>(a: A) {}
        fn other<A: Mark<int>>(a: A) {}";
    assert_eq!(errors(&format!("{source} fn run() {{ accept([1]); }}")), NONE);
    for call in ["accept([true])", "other([1])"] {
        let diagnostics = errors(&format!("{source} fn run() {{ {call}; }}"));
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert!(diagnostics[0].starts_with("E0402 "), "{diagnostics:?}");
    }
}

#[test]
fn a_shared_method_name_uses_the_first_applicable_impl() {
    let source = "trait A { fn pick(self) -> int; } trait B { fn pick(self) -> str; }
        trait Marker {} impl Marker for int {}
        impl<T: Marker> A for List<T> { fn pick(self) -> int { 1 } }
        impl<T> B for List<T> { fn pick(self) -> str { \"b\" } }
        fn number() -> int { [1].pick() } fn text() -> str { [true].pick() }";
    assert_eq!(errors(source), NONE);
}

#[test]
fn recursive_impls_keep_their_own_bounds() {
    let source = "trait A {} trait B {}
        impl<T: A> A for List<T> {} impl<T: B> B for List<T> {}
        impl A for int {} impl B for str {}
        fn accept<T: A>(value: T) {}";
    assert_eq!(errors(&format!("{source} fn run() {{ accept([[[1]]]); }}")), NONE);
    assert_eq!(
        errors(&format!("{source} fn run() {{ accept([[[\"x\"]]]); }}")),
        [
            "E0402 `List<List<List<str>>>` does not implement `A` [`List<List<str>>` must implement `A`]"
        ]
    );
}

#[test]
fn an_impl_with_parameters_needs_its_bounds() {
    let source = "trait T { fn t(self); } impl<A: T> T for List<A> { fn t(self) {} }
        impl T for int { fn t(self) {} } struct P {} fn run<A: T>(a: A) {}";
    let calls = |body: &str| errors(&format!("{source} fn f() {{ {body} }}"));
    assert_eq!(calls("run([1]); run([[1]]); [[1]].t();"), NONE);
    assert_eq!(
        calls("run([P {}]); run(Set::from([1]));"),
        [
            "E0402 `List<P>` does not implement `T` [`P` must implement `T`]",
            "E0402 `Set<int>` does not implement `T` [write `impl T for Set<int> { ... }` in the module of the trait]"
        ]
    );
}

#[test]
fn a_function_of_a_generic_type_can_ignore_its_parameter() {
    let start = "struct S<T> { x: T, pure fn n() -> int { 2 } pure fn both() -> int { Self::n() }
        pure fn empty() -> List<T> { [] } }";
    assert_eq!(errors(&format!("{start} fn f() -> int {{ let n = S::both; n() + S::n() }}")), NONE);
    let unknown = errors(&format!("{start} fn f() {{ let all = S::empty(); }}"));
    assert_eq!(unknown[0][..5], *"E0403");
}

#[test]
fn associated_functions_infer_owner_generics_from_nested_results() {
    let source = "struct Factory<A, Spare, B> {
        first: A, spare: Spare, second: B,
        fn empty<Unused, Key: Ord>(key: Key) -> List<(A, B)> { [] }
    }
    struct Unordered {}";
    let check = |body: &str| errors(&format!("{source} fn run() {{ {body} }}"));
    for body in [
        "let make: fn(int) -> List<(str, bool)> = Factory::empty::<bool>;",
        "let result: List<(str, bool)> = Factory::empty::<bool>(1);",
    ] {
        assert_eq!(check(body), NONE, "{body}");
    }
    for body in [
        "let make: fn(Unordered) -> List<(str, bool)> = Factory::empty::<bool>;",
        "let result: List<(str, bool)> = Factory::empty::<bool>(Unordered {});",
    ] {
        assert_eq!(
            check(body),
            [
                "E0402 `Unordered` does not implement `Ord` [name the trait in the header of the type: `struct Unordered: Ord`]"
            ],
            "{body}"
        );
    }
}

#[test]
fn an_err_as_a_statement_names_return() {
    let start = "fn f(n: int) -> int ! str { if n > 1 {";
    let expected = "E0403 `Err(...)?` is not a statement [write `return Err(...);`]";
    assert_eq!(errors(&format!("{start} Err(\"x\")?; }} n }}")), [expected]);
    assert_eq!(errors(&format!("{start} return Err(\"x\"); }} n }}")), NONE);
}

#[test]
fn a_closure_parameter_without_a_type_gets_the_exact_help() {
    let help = "[write the type of `e`: `(e: Type) => ...` for a closure, or `let e: Type = ...`]";
    for body in ["e.show()", "e.x", "e.0"] {
        let found = errors(&format!("fn f() {{ let g = e => {body}; }}"));
        assert!(found.len() == 1 && found[0].ends_with(help), "{found:?}");
    }
}

#[test]
fn an_item_of_an_empty_variable_names_the_variable() {
    for (body, start) in [
        ("let mut l = []; for e in l { e.x; }", "let mut l: List<Type>"),
        ("let mut l = []; if let Some(e) = l.first() { e.x; }", "let mut l: List<Type>"),
        ("let m = [:]; m[1].x;", "let m: Map<int, Type>"),
        ("let mut o = None; if let Some(e) = o { e.x; }", "let mut o: Option<Type>"),
    ] {
        let found = body_errors(body);
        assert!(found[0].contains(&format!("where it starts: `{start} = ...`")), "{found:?}");
    }
}

#[test]
fn a_wrong_call_gives_no_errors_about_the_types_of_its_arguments() {
    for call in [
        "l.sort_by(e => e.x)",
        "none(e => e.x)",
        "l.map(e => e.x, 1)",
        "l.map(e => e, other: f => f.x)",
        "1(e => e.x)",
        "l.sort_by([])",
    ] {
        let found = errors(&format!("fn f(l: List<int>) {{ let g = {call}; }}"));
        assert_eq!(found.len(), 1, "{call}: {found:?}");
    }
    assert_eq!(codes("let l = [1]; l.sort_by(e => missing);"), ["E0404", "E0400"]);
    let source = "struct Ranked { a: int, b: int }
        fn f(rows: List<Ranked>) { let sorted = rows.sort_by(x => (x.a, x.b)); }";
    let found = errors(source);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("`sorted_by(x => (x.a, x.b))`"), "{found:?}");
    assert!(errors(&source.replace("sort_by", "sorted_by")).is_empty());
}

#[test]
fn constants_cannot_need_each_other() {
    let found =
        errors("const A: int = B + 1; const B: int = [C][0]; const C: int = A; const D: int = A;");
    assert_eq!(
        found,
        [
            "E0442 `A` needs `B`, which needs `C`, which needs `A` [write the value of one of them without the others]"
        ]
    );
    let overlapping = errors(
        "const Entry: int = A + A; const A: int = B + C; const B: int = A; const C: int = A;
         const D: int = D + E; const E: int = F + F; const F: int = A + 1;",
    );
    assert_eq!(overlapping.len(), 3, "{overlapping:?}");
    assert!(overlapping[0].starts_with("E0442 `A` needs `C`, which needs `A`"));
    assert!(overlapping[1].starts_with("E0442 `B` needs `A`, which needs `B`"));
    assert!(overlapping[2].starts_with("E0442 `D` needs `D`"));
    assert_eq!(errors("const A: int = B * B; const B: int = C + C; const C: int = 1;"), NONE);
}

#[test]
fn await_is_a_name_and_a_rust_habit() {
    assert_eq!(errors("struct A { await: int } fn f(a: A) -> int { a.await }"), NONE);
    assert_eq!(codes("print(1.await);"), ["E0145"]);
    assert_eq!(errors("struct A { x: int } fn f(a: A) { a.await; }")[0][..5], *"E0145");
}

#[test]
fn a_value_becomes_a_trait_value() {
    let start = "trait Named { fn name(self) -> str; } struct A: Named { fn name(self) -> str { \"a\" } } struct B {}";
    assert_eq!(
        errors(&format!(
            "{start} fn f(n: Named) -> str {{ n.name() }} fn g() {{ print(f(A {{}})); }}"
        )),
        NONE
    );
    assert_eq!(
        errors(&format!("{start} fn f(n: Named) {{}} fn g() {{ f(B {{}}); }}"))[0][..5],
        *"E0402"
    );
}

#[test]
fn map_keys_can_be_hashed() {
    assert_eq!(body_errors("let m = [(1, \"a\"): 0.5f];"), NONE);
    assert_eq!(codes("let m = [0.5f: 1];"), ["E0402"]);
    assert_eq!(
        errors("struct K { x: float } fn f() { let m = [K { x: 1f }: 1]; }")[0][..5],
        *"E0402"
    );
}

#[test]
fn written_maps_and_sets_need_keys_that_can_be_hashed() {
    let float = "E0402 `float` does not implement `Hash` [a map key cannot contain a `float` or a function]";
    assert_eq!(errors("fn f(m: Map<float, int>) {}"), [float]);
    assert_eq!(errors("struct S { all: Set<float> }"), [float]);
    let parameter = "E0402 `K` does not implement `Hash` [add the bound: `K: Hash`]";
    assert_eq!(errors("fn f<K>(m: Map<K, int>) -> int { m.len() }"), [parameter]);
    assert_eq!(errors("fn f<K: Hash>(m: Map<K, int>) -> int { m.len() }"), NONE);
}

#[test]
fn a_generic_call_cannot_nest_failures() {
    let start =
        "struct E { n: int } fn wrap<T>(value: T) -> T ! E { value } fn g() -> int ! E { 1 }";
    assert_eq!(
        errors(&format!("{start} fn f() {{ let x = wrap(g()); }}")),
        [
            "E0308 this has the type `int ! E ! E`, a failure in a failure [handle the inner error first, with `?` or `match`]"
        ]
    );
    assert_eq!(errors(&format!("{start} fn f() -> int ! E {{ wrap(g()?)? }}")), NONE);
}

#[test]
fn pure_functions_use_only_pure_functions() {
    assert_eq!(
        errors("pure fn f(n: int) -> List<int> { let mut a = []; a.push(n); a.map(x => x + 1) }"),
        NONE
    );
    assert_eq!(
        errors("pure fn f() { print(1); }"),
        [
            "E0430 a pure function cannot use `print`, which is not pure [call it in a function that is not `pure`]"
        ]
    );
    assert_eq!(
        errors("fn add(n: int) -> int { n + 1 } pure fn f() -> int { add(1) + add(2) }"),
        [
            "E0430 a pure function cannot use `add`, which is not pure [write `pure fn add` when it has no input or output; else call it in a function that is not `pure`]"
        ]
    );
    assert_eq!(errors("pure fn f() -> List<()> { [1].map(x => print(x)) }")[0][..5], *"E0430");
    // A received function is as pure as its caller made it.
    assert_eq!(
        errors(
            "pure fn f(g: fn(int) -> int) -> int { g(1) }
            fn main() { f(x => { print(x); x }); }"
        ),
        NONE
    );
}

#[test]
fn a_long_list_of_methods_has_only_the_similar_ones() {
    let errors = body_errors("let a = [1].get_first();");
    assert!(errors[0].ends_with("these have a word of `get_first`: `get`, `first`]"), "{errors:?}");
}

#[test]
fn rust_methods_name_the_replacement() {
    assert_eq!(
        body_errors("let a = [1].iter();"),
        [
            "E0404 `List<int>` has no method `iter` [values need no copy, borrow or iterator call] <>"
        ]
    );
    assert_eq!(
        body_errors("let a = 1.to_string();"),
        ["E0404 `int` has no method `to_string` <show>"]
    );
    assert_eq!(
        body_errors("let mut a = [1]; a.pusch(2);"),
        ["E0404 `List<int>` has no method `pusch` <push>"]
    );
    let own =
        "struct P { x: int, pub fn walk(self, speed: int) {} fn make() {} } enum E { One, Two }";
    let in_own = |body: &str| check_all(&[("app", &format!("{own}\nfn f(p: P) {{ {body} }}"))]);
    assert_eq!(in_own("p.run();"), ["E0404 `P` has no method `run` [the methods are `walk`]"]);
    assert_eq!(
        in_own("p.f();"),
        ["E0404 `P` has no method `f` [`f` is a function, not a method: write `f(p)`]"]
    );
    assert_eq!(
        in_own("p.walk(distance: 2);")[1],
        "E0406 `walk` has no parameter `distance` [the parameters are `speed`]"
    );
    assert_eq!(in_own("P::build();"), ["E0404 `P` has no `build` [the names in it are `make`]"]);
    assert_eq!(
        in_own("print(E::Three);"),
        ["E0404 `E` has no `Three` [the names in it are `One`, `Two`]"]
    );
    assert_eq!(
        body_errors("let a = Some(1).ok_or(2);"),
        ["E0404 `Option<int>` has no method `ok_or` <or_error>"]
    );
    assert_eq!(
        body_errors("let a = [1: 2].contains_key(1); let b = Set::from([1]).contains(1);"),
        [
            "E0404 `Map<int, int>` has no method `contains_key` <has>",
            "E0404 `Set<int>` has no method `contains` <has>"
        ]
    );
    assert_eq!(
        body_errors("let a = [1].includes(1); let b = \"a\".has(\"a\");"),
        [
            "E0404 `List<int>` has no method `includes` <contains>",
            "E0404 `str` has no method `has` <contains>"
        ]
    );
    assert_eq!(
        body_errors("let a = (0..9).enumerate();"),
        [
            "E0404 `Range` has no method `enumerate` [`(0..9).to_list()` is a list, which has more methods than a range]"
        ]
    );
}

#[test]
fn an_alias_of_no_struct_and_no_enum_has_no_values() {
    let used = |target: &str, body: &str| {
        errors(&format!(
            "struct A {{}} struct B {{}} type F = {target}; fn fail() -> int ! F {{ 1 }} fn main() {{ {body} }}"
        ))
    };
    let no_struct = ["E0400 `F` is not a struct or an enum [it is another name for `A | B`]"];
    for body in ["let f = F {};", "let f = F;", "let f = F(A {});", "let f = F::new();"] {
        assert_eq!(used("A | B", body), no_struct, "{body}");
    }
    assert_eq!(used("A", "let f = F {};"), [""; 0]);
    let several = "match fail() { Ok(_) => {}, Err(e: F) => {} }";
    assert_eq!(
        used("A | B", several),
        [
            "E0421 this pattern is not one of the errors `A | B` [write one arm for each error, or a name without a type for all of them]"
        ]
    );
}

#[test]
fn modules_that_import_each_other_are_checked_as_one() {
    let shape = "use app::text;\npub struct Shape { parts: List<Shape>, label: text::Label = text::label(0) }
        pub fn depth(shape: Shape) -> int { text::deepest(shape.parts) + 1 }";
    let text = "use app::shape::{Shape, depth};\npub struct Label { of: Option<Shape> }
        pub pure fn label(n: int) -> Label { Label { of: None } }
        pub fn deepest(parts: List<Shape>) -> int { parts.map(depth).max_by(n => n).unwrap_or(0) }";
    assert_eq!(check_all(&[("app::shape", shape), ("app::text", text)]), NONE);
    let shape = "use app::text;\npub struct Shape { label: text::Label }";
    let text = "pub struct Label {}\nfn f() { let shapes: List<Shape> = []; }";
    let help = "[add `use app::shape::Shape;`, or run `osso fmt`]";
    let errors = check_all(&[("app::shape", shape), ("app::text", text)]);
    assert_eq!(errors, [format!("E0300 there is no type `Shape` {help}")]);
}

#[test]
fn constants_of_several_modules_cannot_need_each_other() {
    let errors = check_all(&[
        ("app::a", "use app::b;\npub const ONE: int = b::TWO - 1;"),
        (
            "app::b",
            "use app::a;\npub const TWO: int = a::ONE + 1;\npub const THREE: int = TWO + 1;",
        ),
    ]);
    let help = "[write the value of one of them without the others]";
    assert_eq!(errors, [format!("E0442 `ONE` needs `TWO`, which needs `ONE` {help}")]);
}

#[test]
fn a_function_of_another_language_names_the_osso_form() {
    assert_eq!(
        body_errors("let a = float::from(3); let b = List::filled(3, 0);"),
        [
            "E0404 `float` has no `from` [convert an `int` or `num` with `x.to_float()`]",
            "E0404 `List` has no `filled` [write `[value].repeat(count)`]"
        ]
    );
    assert_eq!(
        body_errors("let a = 0.5f.asin() + float::INFINITY;"),
        ["E0404 `float` has no `INFINITY` [write `float::infinity()`]"]
    );
    assert_eq!(
        body_errors("let a = b\"a\".includes(b\"b\");"),
        ["E0404 `bytes` has no method `includes` <contains>"]
    );
}

#[test]
fn a_method_error_only_suggests_calling_an_accessible_function_field() {
    let source = "struct Box<T> { apply: T }
        fn f(y: Box<int>, z: Box<fn(int) -> int>) { y.apply(3); z.apply(3); }";
    assert_eq!(
        errors(source),
        [
            "E0404 `Box<int>` has no method `apply`",
            "E0404 `Box<fn(int) -> int>` has no method `apply` [to call the function in the field, write `(value.apply)(...)`]",
        ]
    );
    assert_eq!(
        check_all(&[
            ("store", "pub struct Handler { apply: fn(int) -> int }"),
            ("app", "use store; fn f(h: store::Handler) { h.apply(3); }"),
        ]),
        ["E0404 `Handler` has no method `apply`"]
    );
}

#[test]
fn private_parts_stay_in_their_module() {
    let store = (
        "store",
        "pub struct Item { pub name: str, id: int, fn hidden(self) {} }
        pub fn item() -> Item { Item { name: \"a\", id: 1 } }",
    );
    let using =
        |body: &str| check_all(&[store, ("app", &format!("use store;\nfn f() {{ {body} }}"))]);
    assert_eq!(using("print(store::item().name);"), NONE);
    assert_eq!(
        using(
            r#"let base = store::item();
            let updated = store::Item { ...base, name: "b" };
            let store::Item { name, .. } = updated;
            print(name);"#
        ),
        NONE
    );

    let private_id = "E0202 the field `id` is private [write `pub` before its declaration, or use a method of the type]";
    for body in [
        "print(store::item().id);",
        r#"let _ = store::Item { name: "b", id: 2 };"#,
        "let store::Item { name: _, id: _ } = store::item();",
    ] {
        assert_eq!(using(body), [private_id], "{body}");
    }
    assert_eq!(
        using(r#"let _ = store::Item { id: 1, name: "b", id: 2 };"#),
        [private_id, private_id, "E0415 the field `id` is already set"]
    );
    assert_eq!(
        using("let store::Item { id: _, name: _, id: _ } = store::item();"),
        [private_id, private_id, "E0415 the pattern already matches the field `id`"]
    );
    assert_eq!(using("store::item().hidden();")[0][..5], *"E0202");
}

#[test]
fn argument_count_errors_use_the_types_at_the_call() {
    assert_eq!(
        errors(
            r#"fn fill<V>(n: V) {}
            fn example<Other>(arg: Other) {
                [1, 2].count();
                ["abc"].map();
                ["x": 3].get(1, 2);
                fill::<str>();
                [arg].find();
            }"#
        ),
        [
            "E0406 `count` also needs `matches: fn(int) -> bool`",
            "E0406 `map` also needs `change: fn(str) -> _`",
            "E0406 `get` takes 1 argument, found 2 [the parameters are (key: str)]",
            "E0406 `fill` also needs `n: str`",
            "E0406 `find` also needs `matches: fn(Other) -> bool`",
        ]
    );
}

#[test]
fn named_and_default_arguments() {
    let start = "fn f(a: int, b: int = 2, c: str = \"x\") {}";
    let calling = |call: &str| errors(&format!("{start} fn g() {{ {call}; }}"));
    assert_eq!(calling("f(1); f(1, 2); f(1, c: \"y\"); f(b: 1, a: 2)"), NONE);
    assert_eq!(calling("f(b: 1)"), ["E0406 `f` also needs `a: int`"]);
    assert_eq!(
        calling("f(1, 2, \"\", 4)"),
        ["E0406 `f` takes 3 arguments, found 4 [the parameters are (a: int, b: int, c: str)]"]
    );
    assert_eq!(calling("f(1, a: 2)"), ["E0406 `a` already has a value"]);
    assert_eq!(
        calling("f(b: 1, b: 2)"),
        ["E0406 `f` also needs `a: int`", "E0406 `b` already has a value"]
    );
}

#[test]
fn fields_have_default_values() {
    let start = "struct P { x: int, y: int = 2 } enum E { A { z: int = 1, w: int } }";
    let with = |body: &str| errors(&format!("{start} fn f(p: P) {{ {body} }}"));
    assert_eq!(with("let _ = P { x: 1 }; let _ = P { ...p, x: 1 }; let _ = E::A { w: 1 };"), NONE);
    assert_eq!(with("P { y: 1 };"), ["E0416 `P` needs a value for `x` [add `x: ...`]"]);
    assert_eq!(with("E::A {};"), ["E0416 `E::A` needs a value for `w` [add `w: ...`]"]);
    assert_eq!(
        errors("struct Q { a: int = \"\" }"),
        [
            "E0401 expected `int`, found `str` [`int::parse(text)` reads the number of a text; it gives an `Option`]"
        ]
    );
    assert_eq!(errors("struct Q { a: int, b: int = a }")[0][..5], *"E0400");
    assert_eq!(errors("fn now() -> int { 1 } struct Q { a: int = now() }")[0][..5], *"E0430");
}

#[test]
fn closures_take_tuples_apart() {
    let start = "let m = [\"a\": 1]; ";
    let with = |body: &str| body_errors(&format!("{start}{body}"));
    assert_eq!(with("m.entries().map(((k, v)) => k.byte_len() + v);"), NONE);
    assert_eq!(with("m.entries().fold(0, (sum, (_, v)) => sum + v);"), NONE);
    assert_eq!(
        with("let _ = m.entries().map((k, v) => k.byte_len() + v).len();"),
        ["E0406 this closure has 2 parameters, but gets 1 value: `(str, int)` <(k, v)>"]
    );
    assert_eq!(
        with("[1].fold(0, x => x.y);"),
        ["E0406 this closure has 1 parameter, but gets 2 values: `int`, `int`"]
    );
    assert_eq!(
        with("[1].map(((a, b)) => a.x + b);"),
        ["E0401 the pattern is for `(_, _)`, but the value is `int`"]
    );
    assert_eq!(codes("[Some(1)].map(((a, 1)) => a);"), ["E0401"]);
}

#[test]
fn one_mistake_gives_one_error() {
    assert_eq!(
        body_errors("let a = missing(1); let b = a + 1; print(b.name); for x in b {}").len(),
        1
    );
    assert_eq!(codes("let a: str = 5; print(a.lower());"), ["E0401"]);
    assert_eq!(codes("for (a, (b, c)) in missing() { print(a * b - c); }"), ["E0400"]);
    assert_eq!(codes("[(1, 2)].word(((a, b)) => a * b);"), ["E0404"]);
    assert_eq!(codes("match missing() { Some((a, b)) => print(a * b), None => {} }"), ["E0400"]);
}

#[test]
fn reflection_needs_plain_data() {
    let program = |body: &str| {
        errors(&format!(
            "use std::json;
            use std::task::Channel;
            struct F {{ run: fn() -> int }}
            struct Tree {{ children: List<Tree>, size: float }}
            fn open<T>(value: T) -> str {{ json::encode(value) }}
            fn main() {{ {body} }}"
        ))
    };
    let missing = |ty: &str| {
        format!(
            "E0402 `{ty}` does not implement `Reflect` [only plain data has a description: no \
             functions, trait values, tasks, channels or unions of errors; an enum can hold each of \
             several types]"
        )
    };
    let unbound = "E0402 `T` does not implement `Reflect` [add the bound: `T: Reflect`]";
    assert_eq!(program("let _ = json::encode(Tree { children: [], size: 1f });"), [unbound]);
    assert_eq!(
        program("let _ = json::encode(F { run: () => 1 });"),
        [unbound.into(), missing("F")]
    );
    assert_eq!(
        program("let c: Channel<int> = Channel::new(); let _ = json::encode([c]);"),
        [unbound.into(), missing("List<Channel<int>>")]
    );
}

#[test]
fn tests_declare_known_uses() {
    assert_eq!(errors("test \"a\" uses files, clock {}"), NONE);
    assert_eq!(errors("test \"a\" uses file {}"), ["E0441 a test cannot use `file` <files>"]);
}

#[test]
fn a_test_can_return_every_error() {
    let fails = "struct E {}\nfn f() -> int ! E { 1 }\n";
    assert_eq!(errors(&format!("{fails}test \"a\" {{ assert(f()? == 1); }}")), NONE);
    let closure = errors(&format!("{fails}test \"a\" {{ let g: fn() -> int = () => f()?; g(); }}"));
    assert_eq!(closure.len(), 1);
    assert!(closure[0].starts_with("E0411"), "{closure:?}");
}

#[test]
fn a_closure_with_a_question_mark_returns_its_errors() {
    let start = "struct A {} struct B {} fn a() -> int ! A { 1 } fn b() -> int ! B { 1 }\n";
    let with =
        |result: &str, body: &str| errors(&format!("{start}fn f() -> int{result} {{ {body} }}"));
    assert_eq!(with(" ! A | B", "let g = () => a()? + b()?; g()?"), NONE);
    assert_eq!(with(" ! B", "let g = () => { let h = () => b()?; h()? + 1 }; g()?"), NONE);
    assert_eq!(with("", "let g = () => 1; let h: fn() -> int = g; h() + g()"), NONE);
    assert_eq!(with("", "let g = () => 1?; g() + 1").len(), 1);
    assert_eq!(
        with("", "[1].map(_ => a()?).len()"),
        [
            "E0411 `?` returns `A`, which the result of the closure does not have [handle the error in \
          the closure with `match` or `unwrap_or`, use a `for` loop in place of the closure, or move \
          the body to a function that declares the error]"
        ]
    );
}

#[test]
fn an_error_parameter_can_be_a_union() {
    let source = "struct A {} struct B {}
        fn f() -> int ! A | B { 1 }
        struct Text { text: str }
        fn context<T, E: Show>(result: T ! E) -> T ! Text {
            match result { Ok(v) => v, Err(e: E) => return Err(Text { text: \"{e}\" }) }
        }
        fn g() -> int ! Text { context(f())? }";
    assert_eq!(errors(source), NONE);
}

#[test]
fn attributes_are_structs_of_literals() {
    let field = |attribute: &str| {
        errors(&format!(
            "use std::json::Json; const NAME: str = \"x\"; struct S {{ {attribute} a: int }}"
        ))
    };
    assert_eq!(field("#[Json { name: \"b\" }]"), NONE);
    assert_eq!(
        field("#[Json { name: NAME }]"),
        ["E0440 the attribute field `name` needs a literal as its value"]
    );
    assert_eq!(
        field("#[Json { name: 1 }]"),
        [r#"E0401 expected `str`, found `int` [put the value in a string: `"{value}"`]"#]
    );
    assert_eq!(field("#[Json { }]"), ["E0416 `Json` needs a value for `name` [add `name: ...`]"]);
    assert_eq!(
        errors("struct J<T> { v: T } struct S { #[J { v: 1 }] a: int }"),
        [
            "E0440 the attribute `J` cannot have type parameters [a program finds an attribute only by its name: use a struct for each type]"
        ]
    );
}

#[test]
fn a_pattern_can_have_a_type_without_a_name() {
    let start = "struct A {} struct B {} fn f() -> int ! A | B { 1 }";
    let body = |arms: &str| errors(&format!("{start} fn g() -> int {{ match f() {{ {arms} }} }}"));
    assert_eq!(body("Ok(_: int) => 1, Err(_: A) | Err(_: B) => 2,"), NONE);
    assert!(body("Ok(n) => n, Err(_: A) => 2,")[0].starts_with("E0426"));
    assert!(body("Ok(n) => n, Err(_: str) => 1, Err(_) => 2,")[0].starts_with("E0421"));
    assert_eq!(body_errors("let _: int = 1; let (_: int, _) = (1, 2);"), NONE);
}

#[test]
fn a_pipe_input_is_not_a_direct_slice_argument() {
    assert_eq!(codes(r#"print(1.. |> "abc".slice(_));"#), ["E0413"]);
    assert_eq!(codes(r#"print(.. |> "abc".slice(_));"#), ["E0413"]);
    assert_eq!(codes(r#"print(1..3 |> "abc".slice(_)); print("abc".slice(1..));"#), NONE);
}

#[test]
fn only_a_known_slice_refuses_a_range_without_an_end() {
    assert_eq!(body_errors("print(absent.slice(7..));").len(), 1);
    let errors = body_errors("print([1].take(7..));");
    assert!(errors.iter().any(|error| error.starts_with("E0413")), "{errors:?}");
}

#[test]
fn a_returned_error_needs_err() {
    assert_eq!(
        errors("struct E {} fn f() -> int ! E { return E {}; }"),
        [
            "E0401 expected `int`, found `E` [the function can fail with this error: write `return Err(value);`]"
        ]
    );
}

#[test]
fn missing_binary64_prefixes_give_final_member_help() {
    for (prefix, member, help) in [
        ("f64", "MAX", "write `1.7976931348623157e308f` for the largest finite `float`"),
        ("float64", "MIN", "write `-1.7976931348623157e308f` for the smallest finite `float`"),
        ("double", "inf()", "write `float::infinity()`"),
    ] {
        assert_eq!(
            body_errors(&format!("let _ = {prefix}::{member};")),
            [format!("E0400 there is no type or module `{prefix}` here [{help}]")]
        );
    }
}

#[test]
fn binary64_member_help_preserves_imports_and_other_prefix_diagnostics() {
    let source = "fn main() { let _ = f64::MAX; }";
    let limits = "pub const MAX: int = 1;";
    assert_eq!(
        check_all(&[("app", source), ("app::f64", limits)]),
        ["E0400 there is no type or module `f64` here [add `use app::f64;`, or run `osso fmt`]"]
    );
    let imported = format!("use app::f64; {source}");
    assert_eq!(check_all(&[("app", &imported), ("app::f64", limits)]), NONE);

    for (path, prefix) in [
        ("f64::infinity()", "f64"),
        ("f64::limits::MAX", "f64"),
        ("f32::MAX", "f32"),
        ("float32::MIN", "float32"),
    ] {
        assert_eq!(
            body_errors(&format!("let _ = {path};")),
            [format!("E0400 there is no type or module `{prefix}` here <float>")]
        );
    }
}

#[test]
fn a_record_constructor_does_not_suggest_a_primitive_prefix() {
    let source = "fn main() { let _ = f64::MAX {}; }";
    assert_eq!(
        errors(source),
        ["E0400 there is no type or module `f64` here [declare it, or import it with `use`]"]
    );
    check_record_import(source);
}

#[test]
fn a_record_pattern_prefers_an_import_over_a_primitive_prefix() {
    check_record_import("use app::f64::MAX; fn main() { let f64::MAX {} = MAX {}; }");
}

fn check_record_import(source: &str) {
    let records = "pub struct MAX {}";
    assert_eq!(
        check_all(&[("app", source), ("app::f64", records)]),
        ["E0400 there is no type or module `f64` here [add `use app::f64;`, or run `osso fmt`]"]
    );
    let imported = format!("use app::f64; {source}");
    assert_eq!(check_all(&[("app", &imported), ("app::f64", records)]), NONE);
}

#[test]
fn a_record_or_variant_pattern_does_not_suggest_a_primitive_prefix() {
    for (prefix, member) in [("f64", "MAX {}"), ("f64", "MAX"), ("i64", "MAX(_)")] {
        assert_eq!(
            body_errors(&format!("let {prefix}::{member} = 1;")),
            [format!(
                "E0400 there is no type or module `{prefix}` here [declare it, or import it with `use`]"
            )]
        );
    }
}

/// Each wrong program has one error, and its help or fix has the text.
#[test]
fn a_habit_of_another_language_names_the_osso_form() {
    let types = "enum K { A, B(int) } struct E {} fn e() -> int ! E { 1 }";
    for (body, text) in [
        ("let v = [1].first() + 1;", "handle `None` first"),
        ("let t = (1, 2); print(t[0]);", "`.0`, `.1`"),
        ("for k in [\"a\": 1] { print(k.key); }", "`.0`, `.1`"),
        ("let xs = [1]; print(xs.length);", "<len()>"),
        ("print([1].length());", "<len>"),
        ("assert(1 < 2, \"small\");", "remove the text"),
        ("let mut xs = [1]; xs.append(2);", "<push>"),
        ("print([1].reverse());", "<reversed>"),
        ("print((0..3).rev());", "<reversed>"),
        ("print((0..9).step(3));", "<step_by>"),
        ("print([1].drop(1));", "<skip>"),
        ("print([1].to_bytes());", "`pack(list, Format::U8, Order::Big)?`"),
        ("print(str::from_utf8(b\"a\"));", "`data.to_str()`"),
        ("print(int::MAX);", "an `int` has no limit"),
        ("print(float::MAX);", "`1.7976931348623157e308f` for the largest finite `float`"),
        ("print(float::MIN);", "`-1.7976931348623157e308f` for the smallest finite `float`"),
        ("print(float::NAN);", "`float::nan()`"),
        ("print(1f.is_infinite());", "`x.abs() == float::infinity()`"),
        ("print(bytes::from_list([1]));", "`pack(list, Format::U8, Order::Big)?`"),
        ("let b: bytes = [1];", "`pack(list, Format::U8, Order::Big)?`"),
        ("print(bytes([1]));", "`pack` of `std::binary`"),
        ("print(Set([1]));", "`Set::from(list)`, or `Set::from([])` for an empty set"),
        ("print(Map());", "`[:]`"),
        ("print(1.to_int());", "remove the call"),
        ("expect(1 == 1);", "`assert(condition);`"),
        ("print(bytes::from_bytes([1]));", "`pack(list, Format::U8, Order::Big)?`"),
        ("let mut b = b\"a\"; b.extend(b\"b\");", "`a += b;`"),
        ("print(b\" a \".strip());", "<trim>"),
        ("print(b\" a \".lstrip(b\" \"));", "<trim_start>"),
        ("print(b\" a \".rstrip());", "<trim_end>"),
        ("print(b\"a\".to_uppercase());", "<upper>"),
        ("print(b\"A\".to_lowercase());", "<lower>"),
        ("print(\"abc\".slice_from(1));", "`x.slice(start..)`"),
        ("print([1].slice_to(1));", "`x.slice(..end)`"),
        ("let xs = [1]; print(xs[1..]);", "<xs.slice(1..)>"),
        ("print(\"abc\"[..2]);", "<\"abc\".slice(..2)>"),
        ("print([1].map(5));", "`x => value`"),
        ("print([1].fold(0, print(1)));", "`(a, b) => value`"),
        ("print(\"abc\".take(2));", "`text.chars()`"),
        ("print([1].reduce(0, (a, b) => a + b));", "<fold>"),
        ("print([1].sort());", "`sorted()`"),
        ("[1].for_each(x => print(x));", "for x in list"),
        ("print(\"1\".to_int());", "int::parse(text)"),
        ("for (i, x) in [1] { print(x + i); }", "list.enumerate()"),
        ("print(b\"ab\".map(x => x + 1));", "data.enumerate()"),
        ("if 1 { }", "x != 0"),
        ("return 1;", "`-> int`"),
        ("if true { 1 }", "add `else { ... }`"),
        ("let a: int = if true { 1 };", "add `else { ... }`"),
        ("let (a, b) = [1, 2];", "`get(index)`"),
        ("match Some(1) { 1 => {}, _ => {} }", "`Some(pattern)`"),
        ("match e() { 1 => {}, _ => {} }", "`Ok(pattern)`"),
        ("let a = [1, \"b\"];", "declare an `enum`"),
        ("let a = [\"a\": 1, \"b\": \"c\"];", "declare an `enum`"),
        ("while true { break 1; }", "use `loop`"),
        ("let m = Map::new();", "`[:]`"),
        ("let m: Map<str, int> = {};", "`[:]`"),
        ("let s = Set::new();", "`Set::from([])`"),
        ("let s: Set<int> = [1, 2];", "`Set::from(list)`"),
        ("let n: int = \"5\";", "`int::parse(text)`"),
        ("let n: Option<int> = 5;", "`Some(value)`"),
        ("if \"a\" { }", "`!value.is_empty()`"),
        ("if [1] { }", "`!value.is_empty()`"),
        ("if Some(1) { }", "`value.is_some()`"),
        ("let s = \"a\" * 3;", "`text.repeat(count)`"),
        ("let f: fn() -> int = 1;", "`() => value`"),
        ("print([[b\"a\"]].map(bytes::join));", "`x => bytes::join(x)`"),
        ("print([1].map(e));", "`x => e(...)`"),
        ("let b: bytes = [b\"a\"].join(\"\");", "`bytes::join(parts, separator)`"),
        ("let f: fn() -> int ! E = e();", "`() => value`"),
        ("let k = K.A;", "`K::A`"),
        ("assert_eq(1, 1);", "`assert(a == b);`"),
    ] {
        let found = errors(&format!("{types} fn main() {{ {body} }}"));
        assert!(found.len() == 1 && found[0].contains(text), "{body}: {found:?}");
    }
    for (source, text) in [
        ("use std::random; fn f() { print(random::int(0..5)); }", "random::number(start..end)"),
        ("use std::time; fn f() { print(time::Instant::now()); }", "time::monotonic() - start"),
        ("fn f() -> int { if true { 1 } }", "add `else { ... }`"),
        ("struct Q { a: int, fn b() -> int { self.a } }", "`fn name(self)`"),
        ("fn f<A>(a: A) -> str { a.name }", "`<T: Trait>`"),
        ("fn f<A>(a: A) -> A { A::new() }", "take a function as a parameter"),
    ] {
        let found = errors(source);
        assert!(found.len() == 1 && found[0].contains(text), "{source}: {found:?}");
    }
}

#[test]
fn a_list_can_mix_numbers_and_empty_values() {
    assert_eq!(body_errors("let a = [1, 2.5]; let b = [0.5, 1]; let c = [None, Some(1)];"), NONE);
}

#[test]
fn an_if_without_else_can_leave_the_function() {
    assert_eq!(
        errors("fn f(x: int) -> int { if x > 1 { return 2; } if x > 0 { panic(\"a\") } x }"),
        NONE
    );
}

#[test]
fn default_methods_share_the_trait_arguments_but_not_method_parameters() {
    let source = "trait Pair<A, B> {
        fn first(self) -> A;
        fn second(self) -> B;
        fn pick<C>(self, last: C) -> (A, C) { (self.first(), last) }
        fn swap(self) -> (B, A) { (self.second(), self.first()) }
    }";
    assert_eq!(errors(source), NONE);
}

#[test]
fn a_single_bound_keeps_the_type_arguments_of_its_inherited_trait() {
    let source = "trait Other {} trait Root<T> {} trait Middle<T>: Other & Root<List<T>> {}
        trait Child<T>: Middle<T> {}
        fn use_root<T: Root<List<int>>>(value: T) {}
        fn pass<T: Child<int>>(value: T) { use_root(value); }";
    assert_eq!(errors(source), NONE);
    assert_eq!(
        errors(&source.replace("Child<int>", "Child<str>")),
        ["E0402 `T` does not implement `Root<List<int>>` [add the bound: `T: Root<List<int>>`]"]
    );
}

#[test]
fn a_diamond_reports_each_missing_parent_once_in_expansion_order() {
    let source = "trait Root<T> {}
        trait Left<T>: Root<T> {}
        trait Right<T>: Root<T> {}
        trait Child<T>: Left<T> & Right<T> {}
        impl Child<int> for str {}";
    let expected = ["Left", "Right", "Root"].map(|name| format!(
        "E0316 `str` does not implement `{name}<int>`, which is a parent of `Child<int>` [write `impl {name}<int> for str {{ ... }}` too]"
    ));
    assert_eq!(errors(source), expected);
}

#[test]
fn an_impl_needs_the_parents_of_its_trait() {
    let traits = "trait P { fn p(self); }\ntrait C: P { fn c(self); }\ntrait M {}\n";
    let errors = |rest: &str| errors(&format!("{traits}{rest}"));
    let child = "impl C for str { fn c(self) {} }";
    assert_eq!(
        errors(child),
        [
            "E0316 `str` does not implement `P`, which is a parent of `C` [write `impl P for str { ... }` too]"
        ]
    );
    assert_eq!(errors(&format!("{child}\nimpl P for str {{ fn p(self) {{}} }}")), NONE);
    let list =
        "impl<T: M> P for List<T> { fn p(self) {} }\nimpl<T> C for List<T> { fn c(self) {} }";
    assert_eq!(
        errors(list),
        [
            "E0316 `List<T>` does not implement `P`, which is a parent of `C` [add the bound: `T: M`]"
        ]
    );
    assert_eq!(errors(&list.replace("impl<T> C", "impl<T: M> C")), NONE);
}

#[test]
fn a_value_decides_the_arguments_of_its_trait() {
    let source = "struct One: Iterate<int> { pub fn next(mut self) -> Option<int> { None } }
        fn first<T, I: Iterate<T>>(items: I) -> Option<T> { let mut items = items; items.next() }
        fn main() { let a: Option<int> = first(One {}); WRONG }";
    assert_eq!(errors(&source.replace("WRONG", "let b = first(One {});")), NONE);
    assert_eq!(
        errors(&source.replace("WRONG", "let b: Iterate<str> = One {};")),
        [
            "E0402 `One` does not implement `Iterate<str>` [name the trait in the header of the type: `struct One: Iterate<str>`]"
        ]
    );
}

#[test]
fn a_lost_value_without_an_effect_is_an_error() {
    let body = |body: &str| {
        errors(&format!(
            "fn show(n: int) -> int {{ print(n); n }}
            pure fn twice(n: int) -> int {{ n * 2 }}
            fn main() {{ let mut items = [2, 1]; let mut n = 1; {body} n = 0; }}"
        ))
    };
    let lost = "E0455 this value is lost, and the statement changes nothing";
    let sorted = "`sorted_by` does not change `items`, it gives a new value: \
        write `items = items.sorted_by(x => -x);`, or `let` with a new name";
    for (source, help) in [
        ("items.sorted_by(x => -x);", sorted),
        ("for _ in 0..2 { items.sorted_by(x => -x) }", sorted),
        ("match n { 1 => items.sorted_by(x => -x), _ => {} }", sorted),
        ("n == 2;", "to assign, write `=` in place of `==`"),
        ("n + 1;", "use the value, or remove it"),
        ("Some(n);", "use the value, or remove it"),
        ("() => show(n);", "use the value, or remove it"),
        ("show;", "to call the function, write `show(...)`"),
        ("items.len();", "`len` only gives a value: use it, or remove the call"),
        ("twice(n);", "use the value, or remove it"),
        ("[1].map(twice);", "`map` only gives a value: use it, or remove the call"),
    ] {
        assert_eq!(body(source), [format!("{lost} [{help}]")], "{source}");
    }
    for source in [
        "items.pop();",
        "show(n);",
        "twice(show(n));",
        "Some(show(n));",
        "items.map(show);",
        "items.map(x => show(x));",
        "let f = () => show(1); f();",
        "let f = show; items.map(f);",
        "let _ = items.len();",
        "if n == 1 { items.pop(); }",
        "match n { 1 => items.pop(), _ => 0 }",
    ] {
        assert_eq!(body(source), NONE, "{source}");
    }
}

#[test]
fn a_literal_key_is_in_a_map_once() {
    let twice = |key: &str| {
        format!(
            "E0456 the key `{key}` is in this map twice [remove one of the two entries, or correct its key]"
        )
    };
    assert_eq!(body_errors("let _ = [\"a\": 1, \"b\": 2, \"a\": 3];"), [twice("\"a\"")]);
    assert_eq!(body_errors("let _ = [-1: 1, 1: 2, -1: 3];"), [twice("-1")]);
    for (first, second) in [("1", "01"), ("0", "-0"), ("1", "1.0"), ("1e1", "10.0")] {
        let body = format!("let _ = [{first}: 1, {second}: 2];");
        assert_eq!(body_errors(&body), [twice(second)], "{body}");
    }

    // These exact rationals round to the same f64, but they are different map keys.
    assert_eq!(body_errors("let _ = [9007199254740992.25: 1, 9007199254740992.5: 2];"), NONE);
    for body in [
        "let a = 1; let _ = [a: 1, a: 2, \"{a}\".byte_len(): 3];",
        "let _ = [1: 1, 1 + 0: 2, 1 + 0: 3];",
        "let a = 1; let _ = [\"1\": 1, \"{a}\": 2, \"{a}\": 3];",
    ] {
        assert_eq!(body_errors(body), NONE, "{body}");
    }
}

#[test]
fn a_lost_failure_of_a_program_or_server_is_an_error() {
    let codes = |body: &str| {
        let start = "use std::fs::IoError; use std::http; use std::http::HttpError;
            use std::process::Command;";
        let found = errors(&format!(
            "{start} fn f(c: Command) -> () ! IoError | HttpError {{ {body} print(1); }}"
        ));
        found.iter().map(|error| error[..5].to_string()).collect::<Vec<_>>()
    };
    for source in ["c.status()?;", "c.output()?;", "http::get(\"http://a\")?;"] {
        assert_eq!(codes(source), ["E0457"], "{source}");
    }
    for source in [
        "let _ = c.status()?;",
        "if c.status()? != 0 { print(2); }",
        "let p = c.start()?; p.stop(); p.wait()?;",
    ] {
        assert_eq!(codes(source), NONE, "{source}");
    }
}

#[test]
fn a_condition_in_a_test_needs_assert() {
    assert_eq!(
        errors("test \"a\" { 1 + 1 == 3 }"),
        ["E0401 expected `()`, found `bool` [a test needs `assert(...)` around its condition]"]
    );
}

#[test]
fn an_argument_that_changes_a_variable_before_it() {
    let errors = |call: &str| {
        errors(&format!(
            "struct P {{ at: int = 0, fn next(mut self) -> int {{ self.at += 1; self.at }} \
             fn show(self, n: int) -> int {{ self.at + n }} }} \
             fn both(p: P, n: int) -> int {{ p.at + n }} \
             fn change(p: P, mut q: P, n: int = 0) {{ q.at = p.at + n; }} \
             fn pair(a: P, b: P, x: int, y: int) {{}} \
             fn main() {{ let mut p = P {{}}; let mut q = P {{}}; {call}; q.next(); p.next(); }}"
        ))
    };
    let help = "store this argument in a variable before the call; or, for the old value, write \
                `let old = p;` before the call";
    let error = |name: &str| {
        [format!("E0446 `{name}` gets `p` from before this argument changes it [{help}]")]
    };
    assert_eq!(errors("print(p.show(p.next()))"), error("show"));
    assert_eq!(errors("print(both(p, p.next() + 1))"), error("both"));
    assert_eq!(errors("print(both(p, { p.at = 3; 1 }))"), error("both"));
    assert_eq!(errors("change(p, mut q, p.next())"), error("change"));
    assert_eq!(errors("pair(p, q, q.next(), p.next())"), error("pair"));
    assert_eq!(errors("let f = both; print(f(p, p.next()))"), error("f"));
    assert_eq!(
        errors("let g: fn(P, int) -> int = (value, n) => both(value, n); print(g(p, p.next()))"),
        error("g")
    );
    // A part is read before the change, and `mut` arguments are the variable itself.
    for call in [
        "print(p.at.max(p.next()))",
        "print(both(n: p.next(), p: p))",
        "print(both(p, q.next()))",
        "change(p, mut p)",
        "change(q, mut p, p.next())",
        "let f = both; let old = p; print(f(old, p.next()))",
        "let g: fn(int, P) -> int = (n, value) => both(value, n); print(g(p.next(), p))",
    ] {
        assert_eq!(errors(call), NONE, "{call}");
    }
}

#[test]
fn one_call_cannot_change_overlapping_places() {
    let codes = |call: &str| {
        analysis_codes(&format!(
            "struct V {{ a: List<int>, b: List<int>, all: List<V>, \
               fn with(mut self, mut xs: List<int>) {{ self.b = xs; xs = []; }} \
               fn read(self, mut v: V) {{ v.a = self.a; }} }} \
             fn two<A, B>(mut a: A, mut b: B) {{ let old = a; a = old; let old = b; b = old; }} \
             fn main() {{ let mut v = V {{ a: [1], b: [], all: [] }}; let mut w = v; let mut i = 0; \
               {call}; w.a = []; v.a = []; i += 1; print(\"{{i}}\"); }}"
        ))
    };
    for call in [
        "two(mut v, mut v)",
        "two(mut v, mut v.a)",
        "two(mut v.a, mut v)",
        "two(b: mut v.a, a: mut v)",
        "two(mut v.all[0], mut v.all[i])",
        "two(mut v.all, mut v.all[0].a)",
        "two(mut v.all[i], mut v.all[0].a)",
        "v.with(mut v.a)",
        "v.all[0].with(mut v.all[i].a)",
    ] {
        assert_eq!(codes(call), ["E0458"], "{call}");
    }
    for call in [
        "two(mut v, mut w.a)",
        "two(mut v.a, mut v.b)",
        "two(mut v.all[0].a, mut v.all[i].b)",
        "two(mut v.a, mut v.all[i].a)",
        "v.all[0].with(mut v.a)",
        "v.read(mut v)",
        "v.all[0].read(mut v)",
    ] {
        assert_eq!(codes(call), NONE, "{call}");
    }
}

#[test]
fn implicit_conversions_keep_whole_local_argument_reads() {
    for ty in ["num", "Show"] {
        let check = |value| {
            analysis_codes(&format!(
                "fn bump(mut p: int) -> int {{ p += 1; p }}
                 fn take(value: {ty}, n: int) {{}}
                 fn main() {{ let mut p: int = 0; take({value}, bump(mut p)); }}"
            ))
        };
        assert_eq!(check("p"), ["E0446"], "{ty}");
        assert_eq!(check("p + 1"), NONE, "{ty}");
    }
}
