//! `std::regex`. A pattern is a text in the program; this keeps its compiled form.

use crate::code::panic;
use crate::native::{Args, Native, byte_position, native, optional, pair, rest};
use crate::operations::type_named;
use crate::value::{TypeId, Value};
use foldhash::HashMap;
use regex_automata::meta::{BuildError, Config, Regex};
use regex_automata::util::captures::Captures;
use regex_automata::util::iter::Searcher;
use regex_automata::util::syntax;
use regex_automata::{Anchored, Input, PatternID, Span};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::LazyLock;

/// More patterns than this come from data. Then the oldest compiled forms are not worth their
/// memory.
const KEPT: usize = 256;

/// A pattern that needs more memory than this is an error, because it can come from a user.
const MOST_BYTES: usize = 10 << 20;

struct Pattern {
    regex: Regex,
    /// The place for the groups of a match. A new one for each search costs more than a short search.
    captures: RefCell<Captures>,
}

#[derive(Clone, Copy)]
enum Mode {
    Text,
    Bytes,
}

type Cache = HashMap<String, Rc<Pattern>>;
thread_local! {
    static COMPILED: RefCell<[Cache; 2]> = RefCell::default();
}

static MATCH: LazyLock<TypeId> = LazyLock::new(|| type_named("std::regex", "Match"));
static SPANS: LazyLock<TypeId> = LazyLock::new(|| type_named("std::regex", "Spans"));

fn compile(pattern: &str, mode: Mode) -> Result<Rc<Pattern>, String> {
    let index = mode as usize;
    if let Some(known) = COMPILED.with_borrow(|compiled| compiled[index].get(pattern).cloned()) {
        return Ok(known);
    }
    // A copy of a `Regex` itself would start without the states that earlier searches found.
    let text = matches!(mode, Mode::Text);
    let regex = Regex::builder()
        .syntax(syntax::Config::new().unicode(text).utf8(text))
        .configure(Config::new().utf8_empty(text).nfa_size_limit(Some(MOST_BYTES)))
        .build(pattern)
        .map_err(|error| message_of(&error))?;
    let captures = RefCell::new(regex.create_captures());
    let new = Rc::new(Pattern { regex, captures });
    COMPILED.with_borrow_mut(|compiled| {
        if compiled.iter().map(Cache::len).sum::<usize>() == KEPT {
            for cache in compiled.iter_mut() {
                cache.clear();
            }
        }
        compiled[index].insert(pattern.to_string(), new.clone());
    });
    Ok(new)
}

fn message_of(error: &BuildError) -> String {
    match error.syntax_error() {
        Some(error) => error.to_string(),
        None => format!("the pattern needs more than {MOST_BYTES} bytes"),
    }
}

fn compiled(pattern: &Value) -> Rc<Pattern> {
    compile(pattern.as_str(), Mode::Text).unwrap_or_else(|message| panic(message))
}

fn position(offset: usize) -> Value {
    Value::int(offset as i64)
}

fn parts(captures: &Captures, convert: impl Fn(Span) -> Value) -> (Span, Value) {
    let whole = captures.get_match().expect("the pattern matched").span();
    let groups = captures.iter().skip(1).map(|group| Value::option(group.map(&convert)));
    (whole, Value::list(groups.collect()))
}

fn spans(captures: &Captures) -> Value {
    let (whole, groups) = parts(captures, |span| pair(position(span.start), position(span.end)));
    let fields = [position(whole.start), position(whole.end), groups];
    Value::record(*SPANS, 0, fields.into())
}

fn found(text: &str, captures: &Captures) -> Value {
    let part = |span: Span| Value::str(&text[span.range()]);
    let (whole, groups) = parts(captures, part);
    let fields = [part(whole), position(whole.start), position(whole.end), groups];
    Value::record(*MATCH, 0, fields.into())
}

fn matches(a: Args, emit: fn(&str, &Captures) -> Value) -> Value {
    let (pattern, text) = (compiled(&a.value(0)), a.value(1));
    let text = text.as_str();
    let captures = &mut *pattern.captures.borrow_mut();
    let mut searcher = Searcher::new(Input::new(text));
    let mut all = Vec::new();
    while searcher
        .advance(|input| {
            pattern.regex.search_captures(input, captures);
            Ok(captures.get_match())
        })
        .is_some()
    {
        all.push(emit(text, captures));
    }
    Value::list(all)
}

fn search(a: Args, emit: fn(&str, &Captures) -> Value) -> Option<Value> {
    let anchored = if a.value(3).is_true() { Anchored::Yes } else { Anchored::No };
    let (pattern, text, start) = (compiled(&a.value(0)), a.value(1), a.value(2));
    let text = text.as_str();
    let start = text.len() - rest(text, &start).len();
    let input = Input::new(text).range(start..).anchored(anchored);
    first(&pattern, input, |captures| emit(text, captures))
}

fn search_bytes(a: Args) -> Option<Value> {
    let pattern =
        compile(a.value(0).as_str(), Mode::Bytes).unwrap_or_else(|message| panic(message));
    let data = a.value(1);
    let bytes = data.as_bytes();
    let start = byte_position(&a.value(2), bytes.len());
    first(&pattern, Input::new(bytes).range(start..), spans)
}

fn first(
    pattern: &Pattern,
    input: Input<'_>,
    emit: impl FnOnce(&Captures) -> Value,
) -> Option<Value> {
    let captures = &mut *pattern.captures.borrow_mut();
    pattern.regex.search_captures(&input, captures);
    captures.is_match().then(|| emit(captures))
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "problem" => optional!(|a| compile(a.value(0).as_str(), Mode::Text).err().map(Value::str)),
        "byte_problem" => {
            optional!(|a| compile(a.value(0).as_str(), Mode::Bytes).err().map(Value::str))
        }
        "search_bytes" => optional!(|a| search_bytes(a)),
        "group_names" => native!(|a| {
            let pattern = compiled(&a.value(0));
            let names = pattern.regex.group_info().pattern_names(PatternID::ZERO).skip(1);
            Value::list(names.map(|name| Value::option(name.map(Value::str))).collect())
        }),
        "is_match" => {
            native!(|a| { Value::bool(compiled(&a.value(0)).regex.is_match(a.value(1).as_str())) })
        }
        "matches" => native!(|a| matches(a, found)),
        "all_spans" => native!(|a| matches(a, |_, captures| spans(captures))),
        "search_spans" => optional!(|a| search(a, |_, captures| spans(captures))),
        "search" => optional!(|a| search(a, found)),
        _ => return None,
    })
}
