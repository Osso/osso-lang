//! Formats random programs that follow `docs/specs/grammar.md`. Their types and names make no sense.

use super::tests::formatted;
use crate::lexer::lex;
use crate::parser::parse;

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }

    fn one_in(&mut self, count: usize) -> bool {
        self.below(count) == 0
    }

    fn pick(&mut self, items: &[&str]) -> String {
        items[self.below(items.len())].to_string()
    }

    fn name(&mut self) -> String {
        self.pick(&["a", "b", "value", "a_long_name_for_a_variable", "self", "item"])
    }

    /// Up to `limit` items with commas, and sometimes one more comma.
    fn list(&mut self, limit: usize, mut item: impl FnMut(&mut Self) -> String) -> String {
        let count = self.below(limit + 1);
        let items: Vec<_> = (0..count).map(|_| item(self)).collect();
        let comma = if count > 0 && self.one_in(3) { "," } else { "" };
        items.join(", ") + comma
    }

    fn literal(&mut self) -> String {
        self.pick(&[
            "1",
            "0x1f",
            "2.5",
            "0.5f",
            "true",
            r#""text""#,
            r##"r#"{a}"#"##,
            r#"b"\x00a""#,
        ])
    }

    fn ty(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.pick(&["int", "str", "app::User", "Self", "()"]);
        }
        let inner = |random: &mut Self| random.ty(depth - 1);
        match self.below(6) {
            0 => format!("List<{}>", inner(self)),
            1 => format!("({}, {})", inner(self), inner(self)),
            2 => format!("fn({}) -> {}", self.list(2, inner), inner(self)),
            3 => format!("({} ! A | B)", self.pick(&["int", "List<str>"])),
            4 => "Show & Ord".into(),
            _ => self.ty(0),
        }
    }

    fn pattern(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.pick(&[
                "_",
                "a",
                "-1",
                "1",
                "- 1..=5",
                "b' '",
                "b' '..=b'~'",
                r#""x""#,
                "None",
                "Color::Red",
                "LIMIT",
            ]);
        }
        let inner = |random: &mut Self| random.pattern(depth - 1);
        match self.below(6) {
            0 => format!("Some({})", inner(self)),
            1 => format!("({}, {})", inner(self), inner(self)),
            2 => format!("User {{ name: {}, id, .. }}", inner(self)),
            3 => format!("Some({} | {})", inner(self), inner(self)),
            4 => format!("{} | {}", self.pattern(0), self.pattern(0)),
            _ => self.pattern(0),
        }
    }

    /// In a head, a record or a closure needs parentheses.
    fn expr(&mut self, depth: usize, is_head: bool) -> String {
        match self.below(if is_head { 10 } else { 14 }) {
            0 if depth > 0 => {
                format!(
                    "{} |> f(_, {})",
                    self.level(depth - 1, 0, is_head),
                    self.expr(depth - 1, false)
                )
            }
            1 if depth > 0 => {
                let sign = self.pick(&["..", "..="]);
                let start = self.level(depth - 1, 0, is_head);
                let end = self.level(depth - 1, 0, is_head);
                format!("{start} {sign} {}", if is_head { self.guarded(end) } else { end })
            }
            10 | 11 if depth > 0 => {
                let params = self.pick(&["x", "_", "()", "(x, y)", "(x: int, y)", "((a, b), _)"]);
                let body = if self.one_in(3) {
                    self.block(depth - 1)
                } else {
                    self.expr(depth - 1, false)
                };
                format!("{params} => {}", self.guarded(body))
            }
            12 if depth > 0 => format!("return {}", self.expr(depth - 1, false)),
            13 => self.pick(&["return", "break", "continue"]),
            _ => self.level(depth, 0, is_head),
        }
    }

    /// An expression with the operators of this level and the stronger ones.
    fn level(&mut self, depth: usize, level: usize, is_head: bool) -> String {
        const LEVELS: [&[&str]; 5] =
            [&["||"], &["&&"], &["==", "!=", "<", "<=", ">", ">="], &["+", "-"], &["*", "/", "%"]];
        if level == LEVELS.len() {
            let sign =
                if self.one_in(6) { self.pick(&["-", "!", "- -", "!!"]) } else { String::new() };
            return sign + &self.postfix(depth, is_head);
        }
        let mut text = self.level(depth, level + 1, is_head);
        if depth > 0 && self.one_in(6) {
            // A comparison does not chain.
            for _ in 0..if level == 2 { 1 } else { 1 + self.below(2) } {
                let sign = self.pick(LEVELS[level]);
                text += &format!(" {sign} {}", self.level(depth - 1, level + 1, is_head));
            }
        }
        text
    }

    fn postfix(&mut self, depth: usize, is_head: bool) -> String {
        let mut text = self.primary(depth, is_head);
        if depth == 0 {
            return text;
        }
        if starts_with_block(&text) && self.one_in(2) {
            text = format!("({text})");
        }
        while self.one_in(3) {
            text += &match self.below(6) {
                0 => "?".into(),
                1 => ".name".into(),
                2 => {
                    if text.ends_with(|end: char| end.is_ascii_digit()) {
                        ".a".into()
                    } else {
                        ".0".into()
                    }
                }
                3 => format!("[{}]", self.expr(depth - 1, false)),
                4 => format!("({})", self.arguments(depth - 1)),
                _ => {
                    let method = self.pick(&["show", "map::<int>", "a_method_with_a_long_name"]);
                    format!(".{method}({})", self.arguments(depth - 1))
                }
            };
        }
        text
    }

    /// Named arguments come last.
    fn arguments(&mut self, depth: usize) -> String {
        let mut items = Vec::new();
        for _ in 0..self.below(3) {
            items.push(if self.one_in(6) { "mut items".into() } else { self.expr(depth, false) });
        }
        if self.one_in(4) {
            items.push(format!("width: {}", self.expr(depth, false)));
        }
        let comma = if !items.is_empty() && self.one_in(3) { "," } else { "" };
        items.join(", ") + comma
    }

    fn primary(&mut self, depth: usize, is_head: bool) -> String {
        if depth == 0 {
            return if self.one_in(2) { self.name() } else { self.literal() };
        }
        let inner = |random: &mut Self| random.expr(depth - 1, false);
        match self.below(if is_head { 12 } else { 14 }) {
            0 => format!("({})", inner(self)),
            1 => format!("({}, {})", inner(self), inner(self)),
            2 => format!("[{}]", self.list(4, inner)),
            3 => format!("[{}: {}]", self.level(depth - 1, 0, false), inner(self)),
            4 => self.pick(&["[:]", "()", "Color::Red", "User::load"]),
            5 => {
                let value = inner(self);
                // A text alone between the braces is an error.
                let is_text = value.starts_with(['"', 'r']) && value.ends_with(['"', '#']);
                let is_plain = !value.contains('\n') && !is_text;
                let value = if is_plain { value } else { "value".into() };
                if value.bytes().all(|b| b.is_ascii_digit()) {
                    return format!("\"a {{ ({value}) }} b\"");
                }
                format!("\"a {{ {value} }} b\"")
            }
            6 => self.block_like(depth - 1),
            12 | 13 => {
                let spread = if self.one_in(3) { "...old, " } else { "" };
                let fields = self.list(2, |random| match random.below(2) {
                    0 => "name".into(),
                    _ => format!("id: {}", random.expr(depth - 1, false)),
                });
                format!("User {{ {spread}{fields} }}")
            }
            _ => self.primary(0, is_head),
        }
    }

    fn block_like(&mut self, depth: usize) -> String {
        match self.below(6) {
            0 => self.block(depth),
            1 | 2 => {
                let head = self.condition(depth);
                let other = match self.below(3) {
                    0 => String::new(),
                    1 => format!(" else {}", self.block(depth)),
                    _ => format!(" else if a {} else {}", self.block(depth), self.block(depth)),
                };
                format!("if {head} {}{other}", self.block(depth))
            }
            3 | 4 => {
                let mut arms = String::new();
                for _ in 0..1 + self.below(3) {
                    arms += &self.arm(depth);
                }
                format!("match {} {{ {arms} }}", self.expr(depth, true))
            }
            _ => match self.below(3) {
                0 => format!("loop {}", self.block(depth)),
                1 => format!("while {} {}", self.condition(depth), self.block(depth)),
                _ => format!(
                    "for {} in {} {}",
                    self.pattern(1),
                    self.expr(depth, true),
                    self.block(depth)
                ),
            },
        }
    }

    fn condition(&mut self, depth: usize) -> String {
        match self.below(3) {
            0 => format!("let Some({}) = {}", self.pattern(0), self.level(depth, 2, true)),
            1 => format!("a && let {} = {}", self.pattern(1), self.level(depth, 2, true)),
            _ => self.level(depth, 0, true),
        }
    }

    fn arm(&mut self, depth: usize) -> String {
        let pattern = self.pattern(2);
        let guard = if self.one_in(4) {
            format!(" if {}", self.level(depth, 0, true))
        } else {
            String::new()
        };
        let body = if self.one_in(2) {
            let comma = if self.one_in(2) { "," } else { "" };
            self.block_like(depth) + comma
        } else {
            let body = self.expr(depth, false);
            self.guarded(body) + ","
        };
        format!("{pattern}{guard} => {body}\n")
    }

    /// Parentheses for an expression that starts with a block, so that it does not end there.
    fn guarded(&mut self, text: String) -> String {
        if starts_with_block(&text) { format!("({text})") } else { text }
    }

    fn block(&mut self, depth: usize) -> String {
        let mut text = String::from("{ ");
        for _ in 0..self.below(3) {
            text += &self.statement(depth);
            text += if self.one_in(8) { " // a comment\n" } else { "\n" };
        }
        if self.one_in(2) {
            let value = self.expr(depth, false);
            text += &self.guarded(value);
        }
        text + " }"
    }

    fn statement(&mut self, depth: usize) -> String {
        match self.below(6) {
            0 => format!("let {}: {} = {};", self.pattern(1), self.ty(1), self.expr(depth, false)),
            1 => format!("let mut a = {};", self.expr(depth, false)),
            2 => format!("let Some(a) = {} else {{ return; }};", self.level(depth, 0, true)),
            3 => format!("self.items[{}] += {};", self.expr(depth, false), self.expr(depth, false)),
            4 => self.block_like(depth),
            _ => {
                let value = self.expr(depth, false);
                self.guarded(value) + ";"
            }
        }
    }

    fn function(&mut self, body: &str) -> String {
        let start = self.pick(&["fn f", "pure fn f", "fn f<T: Show & Ord, U>"]);
        let params = self.list(3, |random| match random.below(3) {
            0 => "mut a: int".into(),
            1 => format!("a: {} = {}", random.ty(1), random.expr(1, false)),
            _ => format!("a: {}", random.ty(2)),
        });
        let contract = self.pick(&["", "", "requires a > 1 ensures result == a"]);
        format!("{start}({params}) -> {} {contract} {body}", self.ty(2))
    }

    fn item(&mut self) -> String {
        let body = self.block(1);
        let method = self.function(&body);
        let field = |random: &mut Self| {
            let start = random.pick(&["", "pub ", "#[Help { text: \"a\" }] ", "/// Text.\n"]);
            format!("{start}a: {}", random.ty(1))
        };
        match self.below(8) {
            0 => format!("pub struct A<T>: Show & Ord {{ {}, {method} }}\n", field(self)),
            1 => {
                let types = self.list(2, |random| random.ty(1));
                format!("enum A {{ B, C({types}), D {{ {} }}, {method} }}\n", self.list(3, field))
            }
            2 => format!("trait A: Show {{ {} {method} }}\n", self.function(";")),
            3 => format!("impl<T: Show> Show for List<T> {{ {method} }}\n"),
            4 => format!("const A: {} = {};\n", self.ty(1), self.expr(2, false)),
            5 => format!("test \"a\" uses files, network {}\n", self.block(2)),
            6 if self.one_in(3) => {
                format!("type A<T> = {} | B<T> | app::C;\n", self.pick(&["A", "app::B"]))
            }
            6 => format!("type A<T> = {};\n", self.ty(2)),
            _ => {
                let body = self.block(3);
                self.function(&body) + "\n"
            }
        }
    }
}

fn starts_with_block(text: &str) -> bool {
    ["{", "if ", "match ", "loop ", "while ", "for "].iter().any(|start| text.starts_with(start))
}

/// Adds comments at the starts of a few tokens.
fn with_comments(source: &str, random: &mut Random) -> String {
    let lexed = lex(source);
    let mut starts: Vec<_> =
        (0..random.below(4)).map(|_| random.below(lexed.lexemes.len())).collect();
    starts.sort_unstable();
    let mut text = source.to_string();
    for (number, place) in starts.iter().enumerate().rev() {
        let start = lexed.lexemes[*place].span.start as usize;
        let before = if random.one_in(2) { "\n" } else { " " };
        if !space_is_an_error(source, start) {
            text.insert_str(start, &format!("{before}// comment {number}\n"));
        }
    }
    text
}

/// `1. name` has a wrong number, and `a ?? b` and `a ?: b` are operators of other languages.
fn space_is_an_error(source: &str, position: usize) -> bool {
    let (before, after) = source.split_at(position);
    let after_number = before
        .strip_suffix('.')
        .is_some_and(|rest| rest.ends_with(|last: char| last.is_ascii_digit()));
    after_number || after.starts_with("??") || after.starts_with("?:")
}

#[test]
fn random_programs_keep_their_meaning() {
    let count = std::env::var("PROGRAMS").map_or(300, |count| count.parse().unwrap());
    let mut random = Random(88172645463325252);
    for _ in 0..count {
        let items = [random.item(), random.item()].concat();
        let source = with_comments(&items, &mut random);
        assert_eq!(parse(&source).errors, [], "{source}");
        formatted(&source);
    }
}
