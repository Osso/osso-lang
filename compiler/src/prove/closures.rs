//! Methods that call a function for each item. The function is executed once, for an item that
//! can be any of them, and the facts about the result hold for every item.

use super::{Exit, Flows, Frame, Kind, Prover, State, Step, Term, item_at, one_item, unknown};
use crate::hir::{Expr, ExprKind};
use crate::ir::{Callee, FunctionId};
use crate::types::Type;
use foldhash::HashMap;
use osso_runtime::value::{NONE, SOME};

#[derive(Clone, Copy)]
pub(super) struct Closure<'a> {
    frame: Frame<'a>,
    expr: &'a Expr,
}

impl<'a> Closure<'a> {
    pub(super) fn new(frame: Frame<'a>, expr: &'a Expr) -> Option<Self> {
        match &expr.kind {
            ExprKind::Closure { params, .. } if params.len() == 1 => Some(Self { frame, expr }),
            ExprKind::Function(_) => Some(Self { frame, expr }),
            _ => None,
        }
    }
}

/// The value of a closure, as a term that contains the name of its item.
pub(super) struct ItemValue {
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
                    let each = if matches!(
                        path,
                        "List::any" | "List::all" | "List::find" | "List::position"
                    ) {
                        let outer = this.search_checks.replace(Vec::new());
                        let each = this.item_value(closure, &item, facts, &state)?;
                        let checks = std::mem::replace(&mut this.search_checks, outer).unwrap();
                        for (mut path_to_panic, site) in checks {
                            path_to_panic.push(this.visited(
                                &value,
                                &index,
                                &each,
                                path == "List::all",
                            ));
                            this.check_panic(path_to_panic, site)?;
                        }
                        each
                    } else {
                        this.item_value(closure, &item, facts, &state)?
                    };
                    this.list_result(path, &value, each, ty)?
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
        let outer = std::mem::replace(&mut self.in_closure, true);
        let value = self.apply(closure, item.clone(), state);
        self.in_closure = outer;
        Ok(ItemValue { item, value: value? })
    }

    fn apply(&mut self, closure: Closure<'a>, item: Term, mut state: State) -> Step<Term> {
        let Closure { frame, expr } = closure;
        let function = match &expr.kind {
            ExprKind::Closure { params, body } => {
                state.locals.insert(params[0], item);
                return self.condition(frame, body, state).map(|(_, value)| value);
            }
            ExprKind::Function(function) => self.specialize(frame, function),
            _ => unreachable!("a closure or a named function"),
        };
        let Callee::Function(FunctionId::Body(id)) = self.context.callee(&function) else {
            return unknown("the function passed as an argument has no Osso body");
        };
        let inner = self.frame(id, Vec::leak(self.method_types(&function, id)))?;
        let [param] = inner.body.params[..] else {
            return unknown("the function passed as an argument needs more than one parameter");
        };
        let mut locals = HashMap::default();
        locals.insert(param, item);
        let site = super::Site { frame, span: expr.span };
        let pure = self.context.signature(&function).pure;
        let ty = self.result_type(inner);
        let mut flows = self.run_body(inner, locals, state, &ty, pure, site)?;
        match flows.pop() {
            Some((_, Exit::Value(value))) => Ok(value),
            _ => unknown("the function passed as an argument always panics"),
        }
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

    fn list_result(&mut self, path: &str, list: &str, each: ItemValue, ty: &Type) -> Step<Term> {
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
            "List::filter" => self.filter_facts(list, &each, &result)?,
            "List::find" | "List::position" => {
                let is_some = self.is_variant(ty, SOME as usize, &result)?;
                let found = self.field(ty, SOME as usize, 0, &result)?;
                vec![self.first_match(list, &each, &is_some, |index, item| {
                    let value = if path == "List::find" { item } else { index };
                    format!("(= {found} {value})")
                })?]
            }
            _ => return unknown(format!("`prove` does not know `{path}`")),
        };
        // Every list has such a result, so these are facts everywhere.
        for fact in facts {
            self.tell(&format!("(assert {fact})"))?;
        }
        if path == "List::filter" {
            self.filters.insert(result.clone(), (list.into(), each));
        }
        Ok(result)
    }

    /// Instantiate only the requested membership test. Quantifying over all strings can stall Z3.
    pub(super) fn list_contains(&self, list: &str, item: &str) -> Term {
        match self.filters.get(list) {
            // Inside a callback, use the quantified facts for the callback's index.
            Some((source, each)) if !self.in_closure => {
                format!("(and {} {})", self.list_contains(source, item), each.at(item))
            }
            _ => format!("(seq.contains {list} {})", one_item(item)),
        }
    }

    fn filter_facts(&mut self, list: &str, each: &ItemValue, result: &str) -> Step<Vec<Term>> {
        let present = format!("(> (seq.len {result}) 0)");
        Ok(vec![
            format!("(<= (seq.len {result}) {})", self.length(list)),
            self.for_items(result, |_, item| {
                format!("(and {} (seq.contains {list} {}))", each.at(item), one_item(item))
            }),
            // A lookup by index does not give Z3 a `seq.contains` fact for that item.
            self.for_items(list, |_, item| {
                format!("(=> {} (seq.contains {result} {}))", each.at(item), one_item(item))
            }),
            format!("(=> {} (= {result} {list}))", self.for_items(list, |_, item| each.at(item))),
            self.first_match(list, each, &present, |_, item| {
                format!("(= {} {item})", item_at(result, "0"))
            })?,
        ])
    }

    /// The first panic is reachable only if no earlier item stopped the search.
    fn visited(&self, list: &str, at: &str, each: &ItemValue, all: bool) -> Term {
        self.for_items(list, |index, value| {
            let holds = each.at(value);
            let continues = if all { holds } else { format!("(not {holds})") };
            format!("(=> (< {index} {at}) {continues})")
        })
    }

    /// A match has an index where the predicate holds. All earlier items fail it.
    fn first_match(
        &mut self,
        list: &str,
        each: &ItemValue,
        present: &str,
        found: impl FnOnce(&str, &str) -> Term,
    ) -> Step<Term> {
        let first = self.unused_name();
        self.tell(&format!("(declare-const {first} Int)"))?;
        let item = self.item(list, &first);
        let before = self.visited(list, &first, each, false);
        let absent = self.for_items(list, |_, value| format!("(not {})", each.at(value)));
        let valid = self.has_index(list, &first);
        // Z3 does not infer membership from an indexed read alone.
        let member = format!("(seq.contains {list} {})", one_item(&item));
        let matches = each.at(&item);
        let value = found(&first, &item);
        Ok(format!("(ite {present} (and {valid} {member} {matches} {before} {value}) {absent})"))
    }

    /// Z3 needs an index to use the facts about a mapped list.
    pub(super) fn lists_equal(&self, left: &str, right: &str) -> Term {
        let same =
            self.for_items(left, |index, item| format!("(= {item} {})", self.item(right, index)));
        format!("(and (= {} {}) {same})", self.length(left), self.length(right))
    }

    /// That `condition`, which gets an index and its item, holds for the whole list.
    fn for_items(&self, list: &str, condition: impl Fn(&str, &str) -> Term) -> Term {
        // Z3 knows that two equal conditions are equal only when their names are too. An inner
        // condition gets its item from a `let` outside it, so it never means an outer index.
        let holds = condition("index", &self.item(list, "index"));
        format!("(forall ((index Int)) (=> {} {holds}))", self.has_index(list, "index"))
    }
}
