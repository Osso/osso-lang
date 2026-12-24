//! `std::regex`. A pattern is a text in the program; this keeps its compiled form.

use crate::code::panic;
use crate::native::{Native, native, rest};
use crate::operations::type_named;
use crate::value::{TypeId, Value};
use regex_automata::meta::{BuildError, Config, Regex};
use regex_automata::util::captures::Captures;
use regex_automata::{Anchored, Input, Span};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// More patterns than this come from data. Then the oldest compiled forms are not worth their
/// memory.
const KEPT: usize = 256;

/// A pattern that needs more memory than this is an error, because it can come from a user.
const MOST_BYTES: usize = 10 << 20;

thread_local! {
    static COMPILED: RefCell<HashMap<String, Rc<Regex>>> = RefCell::default();
}

fn compile(pattern: &str) -> Result<Rc<Regex>, String> {
    if let Some(known) = COMPILED.with_borrow(|compiled| compiled.get(pattern).cloned()) {
        return Ok(known);
    }
    // A copy of a `Regex` itself would start without the states that earlier searches found.
    let regex = Rc::new(
        Regex::builder()
            .configure(Config::new().nfa_size_limit(Some(MOST_BYTES)))
            .build(pattern)
            .map_err(|error| message_of(&error))?,
    );
    COMPILED.with_borrow_mut(|compiled| {
        if compiled.len() == KEPT {
            compiled.clear();
        }
        compiled.insert(pattern.to_string(), regex.clone());
    });
    Ok(regex)
}

fn message_of(error: &BuildError) -> String {
    match error.syntax_error() {
        Some(error) => error.to_string(),
        None => format!("the pattern needs more than {MOST_BYTES} bytes"),
    }
}

fn compiled(pattern: &Value) -> Rc<Regex> {
    compile(pattern.as_str()).unwrap_or_else(|message| panic(message))
}

fn found(text: &str, captures: &Captures, ty: TypeId) -> Value {
    let part = |span: Span| Value::str(&text[span.range()]);
    let whole = captures.get_match().expect("the pattern matched").span();
    let groups = captures.iter().skip(1).map(|group| Value::option(group.map(part)));
    let position = |position: usize| Value::int(position as i64);
    let fields =
        [part(whole), position(whole.start), position(whole.end), Value::list(groups.collect())];
    Value::record(ty, 0, fields.into())
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "problem" => native!(|a| Value::option(compile(a.value(0).as_str()).err().map(Value::str))),
        "is_match" => {
            native!(|a| { Value::bool(compiled(&a.value(0)).is_match(a.value(1).as_str())) })
        }
        "matches" => native!(|a| {
            let (regex, text, limit) = (compiled(&a.value(0)), a.value(1), a.value(2));
            let limit = match limit.as_small() {
                Some(limit @ 1..) => limit as usize,
                _ => usize::MAX,
            };
            let ty = type_named("std::regex", "Match");
            let all = regex.captures_iter(text.as_str()).take(limit);
            Value::list(all.map(|captures| found(text.as_str(), &captures, ty)).collect())
        }),
        "match_at" => native!(|a| {
            let (regex, text, start) = (compiled(&a.value(0)), a.value(1), a.value(2));
            let text = text.as_str();
            let start = text.len() - rest(text, &start).len();
            let mut captures = regex.create_captures();
            let input = Input::new(text).range(start..).anchored(Anchored::Yes);
            regex.search_captures(&input, &mut captures);
            let ty = type_named("std::regex", "Match");
            Value::option(captures.is_match().then(|| found(text, &captures, ty)))
        }),
        _ => return None,
    })
}
