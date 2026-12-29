//! Runtime functions that call a closure for each item. The closure is executed once, for an item that
//! can be any of them, and the facts about the result hold for every item.

use super::{Exit, Flows, Frame, Kind, Prover, State, Step, Term, item_at, one_item, unknown};
use crate::hir::{Expr, LocalId};
use crate::types::Type;
use osso_runtime::value::{NONE, SOME};

#[derive(Clone, Copy)]
pub(super) struct Closure<'a> {
    pub frame: Frame<'a>,
    pub param: LocalId,
    pub body: &'a Expr,
}

/// The value of a closure, as a term that contains the name of its item.
struct ItemValue {
    item: Term,
    value: Term,
}

impl ItemValue {
    fn at(&self, item: &str) -> Term {
        format!("(let (({} {item})) {})", self.item, self.value)
    }
}

impl<'a> Prover<'a> {
    pub(super) fn call_with_closure(
        &mut self,
        path: &str,
        receiver: &'a Expr,
        closure: Closure<'a>,
        ty: &Type,
        state: State,
    ) -> Step<Flows<Term>> {
        let of = self.ty(closure.frame, &receiver.ty);
        let flows = self.eval(closure.frame, receiver, state)?;
        self.then(flows, |this, state, value| {
            let value = this.short(value, &of)?;
            let result = match (path, this.kind(&of)?) {
                (
                    "Option::map" | "Option::and_then" | "Option::is_some_and",
                    Kind::Data(variants),
                ) => {
                    let inner = &variants[SOME as usize][0];
                    this.option_result(path, &value, (&of, inner), closure, ty, &state)?
                }
                (_, Kind::List(item)) => {
                    let index = this.unused_name();
                    this.tell(&format!("(declare-const {index} Int)"))?;
                    let facts = |item: &str, this: &Self| {
                        vec![
                            this.has_index(&value, &index),
                            format!("(= {item} {})", this.item(&value, &index)),
                        ]
                    };
                    let each = this.item_value(closure, &item, facts, &state)?;
                    this.list_result(path, &value, &each, ty)?
                }
                _ => return unknown(format!("`prove` does not know `{path}`")),
            };
            this.trust(path);
            Ok(vec![(state, Exit::Value(this.short(result, ty)?))])
        })
    }

    /// `facts` says what is known about the item. A panic in the closure is a panic for some item.
    fn item_value(
        &mut self,
        closure: Closure<'a>,
        item_type: &Type,
        facts: impl FnOnce(&str, &Self) -> Vec<Term>,
        state: &State,
    ) -> Step<ItemValue> {
        let item = self.declare(item_type)?;
        let mut state = state.clone();
        state.path.extend(facts(&item, self));
        state.locals.insert(closure.param, item.clone());
        let outer = std::mem::replace(&mut self.in_closure, true);
        let (_, value) = self.condition(closure.frame, closure.body, state)?;
        self.in_closure = outer;
        Ok(ItemValue { item, value })
    }

    fn option_result(
        &mut self,
        path: &str,
        option: &str,
        (of, inner): (&Type, &Type),
        closure: Closure<'a>,
        ty: &Type,
        state: &State,
    ) -> Step<Term> {
        let is_some = self.is_variant(of, SOME as usize, option)?;
        let old = self.field(of, SOME as usize, 0, option)?;
        let facts = |item: &str, _: &Self| vec![is_some.clone(), format!("(= {item} {old})")];
        let new = self.item_value(closure, inner, facts, state)?.at(&old);
        if path == "Option::is_some_and" {
            return Ok(format!("(and {is_some} {new})"));
        }
        let some = if path == "Option::map" { self.data(ty, SOME as usize, &[new])? } else { new };
        let none = self.data(ty, NONE as usize, &[])?;
        Ok(format!("(ite {is_some} {some} {none})"))
    }

    fn list_result(&mut self, path: &str, list: &str, each: &ItemValue, ty: &Type) -> Step<Term> {
        let holds = |item: &str| each.at(item);
        let fails = |item: &str| format!("(not {})", each.at(item));
        match path {
            "List::all" => return Ok(self.for_items(list, |_, item| holds(item))),
            "List::any" => {
                return Ok(format!("(not {})", self.for_items(list, |_, item| fails(item))));
            }
            _ => {}
        }
        let result = self.symbol(ty)?;
        let facts = match path {
            "List::map" => vec![
                format!("(= (seq.len {result}) {})", self.length(list)),
                self.for_items(list, |index, item| {
                    format!("(= {} {})", item_at(&result, index), each.at(item))
                }),
            ],
            "List::filter" => {
                // Z3 does not find by itself where the first item comes from.
                let first = self.unused_name();
                self.tell(&format!("(declare-const {first} Int)"))?;
                vec![
                    format!("(<= (seq.len {result}) {})", self.length(list)),
                    self.for_items(&result, |_, item| {
                        format!("(and {} (seq.contains {list} {}))", holds(item), one_item(item))
                    }),
                    format!(
                        "(=> {} (= {result} {list}))",
                        self.for_items(list, |_, item| holds(item))
                    ),
                    format!(
                        "(ite (= (seq.len {result}) 0) {} (and {} (= {} {})))",
                        self.for_items(list, |_, item| fails(item)),
                        self.has_index(list, &first),
                        item_at(&result, "0"),
                        self.item(list, &first)
                    ),
                ]
            }
            "List::find" => {
                let is_some = self.is_variant(ty, SOME as usize, &result)?;
                let found = self.field(ty, SOME as usize, 0, &result)?;
                vec![format!(
                    "(ite {is_some} (and {} (seq.contains {list} {})) {})",
                    holds(&found),
                    one_item(&found),
                    self.for_items(list, |_, item| fails(item))
                )]
            }
            _ => return unknown(format!("`prove` does not know `{path}`")),
        };
        // Every list has such a result, so these are facts everywhere.
        for fact in facts {
            self.tell(&format!("(assert {fact})"))?;
        }
        Ok(result)
    }

    /// That `condition`, which gets an index and its item, holds for the whole list.
    fn for_items(&self, list: &str, condition: impl Fn(&str, &str) -> Term) -> Term {
        // Z3 knows that two equal conditions are equal only when their names are too. An inner
        // condition gets its item from a `let` outside it, so it never means an outer index.
        let holds = condition("index", &self.item(list, "index"));
        format!("(forall ((index Int)) (=> {} {holds}))", self.has_index(list, "index"))
    }
}
