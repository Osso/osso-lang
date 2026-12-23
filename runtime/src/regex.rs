//! `std::regex`. A pattern is a text in the program; this keeps its compiled form.

use crate::code::panic;
use crate::native::{Native, native};
use crate::operations::type_named;
use crate::value::{TypeId, Value};
use regex::{Captures, Regex};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// More patterns than this come from data. Then the oldest compiled forms are not worth their
/// memory.
const KEPT: usize = 256;

thread_local! {
    static COMPILED: RefCell<HashMap<String, Rc<Regex>>> = RefCell::default();
}

fn compile(pattern: &str) -> Result<Rc<Regex>, String> {
    if let Some(known) = COMPILED.with_borrow(|compiled| compiled.get(pattern).cloned()) {
        return Ok(known);
    }
    // A copy of a `Regex` itself would start without the states that earlier searches found.
    let regex = Rc::new(Regex::new(pattern).map_err(|error| error.to_string())?);
    COMPILED.with_borrow_mut(|compiled| {
        if compiled.len() == KEPT {
            compiled.clear();
        }
        compiled.insert(pattern.to_string(), regex.clone());
    });
    Ok(regex)
}

fn compiled(pattern: &Value) -> Rc<Regex> {
    compile(pattern.as_str()).unwrap_or_else(|message| panic(message))
}

fn found(captures: &Captures, ty: TypeId) -> Value {
    let whole = captures.get_match();
    let groups = captures.iter().skip(1).map(|group| Value::option(group.map(text_of)));
    let position = |position: usize| Value::int(position as i64);
    let fields = [
        text_of(whole),
        position(whole.start()),
        position(whole.end()),
        Value::list(groups.collect()),
    ];
    Value::record(ty, 0, fields.into())
}

fn text_of(part: regex::Match) -> Value {
    Value::str(part.as_str())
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
            Value::list(all.map(|captures| found(&captures, ty)).collect())
        }),
        _ => return None,
    })
}
