//! Direct calls of stored functions and methods that call a function for each item.
//! A fold visits items in order. Other methods use an item that can be any of them.

use super::loops::{Header, Rounds};
use super::solver::{Answer, Query};
use super::{
    DistinctBy, Exit, Flows, Frame, Kind, MapView, PairSource, Prover, Replacement, State, Step,
    Term, Verdict, item_at, one_item, unknown,
};
use crate::hir::{Condition, Expr, ExprKind, LocalId, Pattern, Statement};
use crate::ir::{Callee, FunctionId};
use crate::lower::counted::Order;
use crate::types::Type;
use foldhash::HashMap;
use osso_runtime::number;
use osso_runtime::value::{NONE, SOME, Value};

pub(super) const STEP_LIMIT: usize = 64;
/// A loop can still end after a round that the solver cannot decide.
const MAX_UNANSWERED: usize = 2;

fn set_count_bounds(size: &str, length: &str) -> Term {
    format!("(and (<= 0 {size} {length}) (= (= {size} 0) (= {length} 0)))")
}

pub(super) fn loop_exits(paths: Flows<Term>, pending: &mut Vec<State>) -> Flows<Term> {
    let mut exits = Vec::new();
    for (state, exit) in paths {
        match exit {
            Exit::Value(_) | Exit::Continue => pending.push(state),
            Exit::Break(value) => exits.push((state, Exit::Value(value))),
            Exit::Return(_) => exits.push((state, exit)),
        }
    }
    exits
}

#[derive(Clone, Copy)]
pub(super) struct Closure<'a> {
    frame: Frame<'a>,
    expr: &'a Expr,
    arg: &'a Expr,
}

struct Visits {
    exact: Option<(Sequence, usize)>,
    /// Missing for a range that goes down or takes larger steps.
    rounds: Option<Rounds>,
}

const TOO_MANY_STEPS: &str =
    "the proof needs more than 64 steps across loops, folds, extrema and sorts";
const UNDECIDED_END: &str = "the solver cannot decide when a loop ends";

/// Whether one arbitrary round can still say something about the loop.
fn has_many_rounds(verdict: &Verdict) -> bool {
    let reasons = [TOO_MANY_STEPS, UNDECIDED_END, super::TOO_MANY_PATHS];
    matches!(verdict, Verdict::Unknown(reason) if reasons.contains(&reason.as_str()))
}

/// `checked_byte` wraps the integer in a bit-vector conversion. Only constants
/// and terms already held at loop entry are independent of the arbitrary index.
fn invariant_byte(item: &str, state: &State) -> bool {
    let Some(value) = item.strip_prefix("((_ int2bv 8) ").and_then(|term| term.strip_suffix(')'))
    else {
        return false;
    };
    value.parse::<u8>().is_ok() || state.locals.values().any(|local| local == value)
}

fn indexed_assignment(body: &Expr) -> Option<(LocalId, &Type)> {
    let ExprKind::Block { statements, value: None } = &body.kind else { return None };
    let [bindings @ .., Statement::Assign { place, .. }] = &statements[..] else { return None };
    if !bindings.iter().all(|s| matches!(s, Statement::Let { .. })) {
        return None;
    }
    let ExprKind::Index { value, .. } = &place.kind else { return None };
    let ExprKind::Local(id) = value.kind else { return None };
    Some((id, &value.ty))
}

#[derive(Clone)]
pub(super) enum Sequence {
    List(Term),
    Bytes(Term),
    Range { first: Value, step: i64 },
}

/// Follow standalone equalities through solver names. A compound term can be
/// the query or the value, but we never split two arbitrary SMT expressions.
pub(super) fn equated_value<T>(
    term: &str,
    state: &State,
    read: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    equated_by(term, state, std::convert::identity, read)
}

fn equated_by<'b, T>(
    term: &'b str,
    state: &'b State,
    source: impl Fn(&'b str) -> &'b str,
    read: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let term = source(term);
    let first = format!("{term} ");
    let last = format!(" {term}");
    let mut edges: HashMap<&str, Vec<&str>> = HashMap::default();
    for fact in &state.path {
        let Some(sides) = fact.strip_prefix("(= ").and_then(|s| s.strip_suffix(')')) else {
            continue;
        };
        let other = sides.strip_prefix(&first).or_else(|| sides.strip_suffix(&last));
        if let Some(value) = other.and_then(&read) {
            return Some(value);
        }
        let Some((a, b)) = named_equality(sides) else { continue };
        let (a, b) = (source(a), source(b));
        edges.entry(a).or_default().push(b);
        edges.entry(b).or_default().push(a);
    }
    let mut pending = vec![term];
    while let Some(next) = pending.pop() {
        for neighbor in edges.remove(next).unwrap_or_default() {
            if let Some(value) = read(neighbor) {
                return Some(value);
            }
            pending.push(neighbor);
        }
    }
    None
}

fn named_equality(sides: &str) -> Option<(&str, &str)> {
    let name = |word: &str| word.strip_prefix('v')?.parse::<usize>().ok();
    let (left, right) = sides.split_once(' ')?;
    if name(left).is_some() {
        return Some((left, right));
    }
    let (left, right) = sides.rsplit_once(' ')?;
    name(right).map(|_| (left, right))
}

pub(super) fn known_integer(term: &str, state: &State) -> Option<Value> {
    let literal = |term: &str| {
        if let Some(value) = term.strip_prefix("(- ").and_then(|s| s.strip_suffix(')')) {
            return Some(number::negate(&number::parse_int(value)?));
        }
        number::parse_int(term)
    };
    literal(term).or_else(|| equated_value(term, state, literal))
}

fn range_visits(bounds: &[Term], inclusive: bool, order: &Order, state: &State) -> Step<Visits> {
    let (start, end) = (&bounds[0], &bounds[1]);
    let exact = known_integer(start, state)
        .zip(known_integer(end, state))
        .map(|(first, last)| range_sequence(first, last, inclusive, order));
    let end = if inclusive { format!("(+ {end} 1)") } else { end.clone() };
    let rounds =
        matches!(order, Order::Up).then(|| Rounds { start: start.clone(), end, source: None });
    if exact.is_none() && rounds.is_none() {
        return unknown("`prove` needs known integer endpoints for a range loop");
    }
    Ok(Visits { exact, rounds })
}

/// No path can read beyond the first over-budget item, but it can stop earlier.
fn range_sequence(start: Value, end: Value, inclusive: bool, order: &Order) -> (Sequence, usize) {
    let last = if inclusive { end } else { number::subtract(&end, &Value::int(1)) };
    let distance = number::subtract(&last, &start);
    let (first, step) = match order {
        Order::Up => (start, 1),
        Order::Down => (last, -1),
        Order::Steps(step) => (start, i64::from(*step)),
    };
    let count = match distance.as_wide() {
        Some(n) if n < 0 => 0,
        Some(n) => (n / i128::from(step.abs())).min(STEP_LIMIT as i128) as usize + 1,
        None if number::compare(&distance, &Value::int(0)) == Some(std::cmp::Ordering::Less) => 0,
        None => STEP_LIMIT + 1,
    };
    (Sequence::Range { first, step }, count)
}

/// The value of a closure, as a term that contains the name of its item.
pub(super) struct ItemValue {
    item: Term,
    value: Term,
}

pub(super) struct Projection {
    source: Term,
    ty: Type,
    each: ItemValue,
}

/// A callback joins its paths before it returns. A panic can leave no result.
fn callback_result(mut flows: Flows<Term>) -> Option<(State, Term)> {
    let (state, exit) = flows.pop()?;
    Some((state, exit.function_value()))
}

impl ItemValue {
    /// Only a literal suffix is independent of the item by construction.
    fn literal_suffix(&self) -> Option<&str> {
        let suffix =
            self.value.strip_prefix(&format!("(str.++ {} ", self.item))?.strip_suffix(')')?;
        suffix.starts_with('"').then_some(suffix)
    }

    /// Direct `x => other.has(x)` or its negation. Use the receiver only to look
    /// up existing snapshot sources, never as a new solver expression.
    fn membership_source(&self) -> Option<&str> {
        let predicate = self
            .value
            .strip_prefix("(not ")
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(&self.value);
        predicate
            .strip_prefix("(seq.contains ")?
            .strip_suffix(&format!(" {})", one_item(&self.item)))
    }

    /// Match either operand order. The other side must be independent of the item.
    fn compared_value(&self, field: &str, equal: bool) -> Option<&str> {
        let comparison = if equal {
            &self.value
        } else {
            self.value.strip_prefix("(not ")?.strip_suffix(')')?
        };
        let sides = comparison.strip_prefix("(= ")?.strip_suffix(')')?;
        let at = sides
            .strip_prefix(&format!("{field} "))
            .or_else(|| sides.strip_suffix(&format!(" {field}")))?;
        (!at.contains(&self.item)).then_some(at)
    }

    fn at_index(&self, index: &str, item: &str, pair: Option<&str>) -> Term {
        match pair {
            Some(sort) => self.at(&format!("({sort}_0 {index} {item})")),
            None => self.at(item),
        }
    }

    fn at(&self, item: &str) -> Term {
        format!("(let (({} {item})) {})", self.item, self.value)
    }
}

type Less = fn(&str, &str) -> Term;
type StrictOrder = Box<dyn Fn(&str, &str) -> Term>;

enum ListOrder {
    Fixed(StrictOrder),
    Bytes,
}

impl ListOrder {
    fn less(&self, prover: &mut Prover<'_>, state: &mut State, a: &str, b: &str) -> Step<Term> {
        match self {
            Self::Fixed(before) => Ok(before(a, b)),
            Self::Bytes => Ok(prover.byte_order(a, b, state)?.0),
        }
    }
}

/// A later field decides only when neither earlier value ranks before the other.
fn tuple_less(sort: &str, fields: &[Less], left: &str, right: &str) -> Term {
    let mut result = None;
    for (i, less) in fields.iter().enumerate().rev() {
        let a = super::project(sort, 0, i, left);
        let b = super::project(sort, 0, i, right);
        let before = less(&a, &b);
        result = Some(match result {
            None => before,
            Some(rest) => format!("(or {before} (and (not {}) {rest}))", less(&b, &a)),
        });
    }
    result.unwrap_or_else(|| "false".into())
}

impl<'a> Prover<'a> {
    pub(super) fn callback(&self, frame: Frame<'a>, arg: &'a Expr) -> Option<Closure<'a>> {
        let expr = match &arg.kind {
            ExprKind::Local(local) => *self.callbacks.get(&(frame.id, *local))?,
            _ => arg,
        };
        match &expr.kind {
            ExprKind::Closure { .. } | ExprKind::Function(_) => {}
            _ => return None,
        }
        Some(Closure { frame, expr, arg })
    }

    pub(super) fn call_value(
        &mut self,
        frame: Frame<'a>,
        callee: &'a Expr,
        args: &'a [Expr],
        state: State,
    ) -> Step<Flows<Term>> {
        let Some(closure) = self.callback(frame, callee) else {
            return unknown("it uses a function as a value");
        };
        // An immediate closure would capture before evaluating the arguments.
        if !matches!(callee.kind, ExprKind::Local(_)) {
            return unknown("it uses a function as a value");
        }
        let flows = self.eval_all(frame, &args.iter().collect::<Vec<_>>(), state)?;
        self.then(flows, |this, state, values| this.apply(closure, values, state))
    }

    /// A view created in a callback cannot be a single sequence shared by all calls.
    /// Bind the index and item in the inner quantifier instead.
    fn nested_enumeration(
        &self,
        frame: Frame<'a>,
        path: &str,
        receiver: &'a Expr,
    ) -> Option<&'a Expr> {
        if !self.in_closure || !matches!(path, "List::all" | "List::any") {
            return None;
        }
        let ExprKind::Call { callee, receiver: Some(items), .. } = &receiver.kind else {
            return None;
        };
        let code = self.context.callee(&self.specialize(frame, callee));
        (self.closure_path(&code)?.as_str() == "List::enumerate").then_some(items)
    }

    pub(super) fn call_with_closure(
        &mut self,
        path: &str,
        receiver: &'a Expr,
        closure: Closure<'a>,
        ty: &Type,
        state: State,
    ) -> Step<Flows<Term>> {
        let of = self.ty(closure.frame, &receiver.ty);
        let nested = self.nested_enumeration(closure.frame, path, receiver);
        let input = nested.unwrap_or(receiver);
        let flows = self.eval(closure.frame, input, state)?;
        self.then(flows, |this, mut state, value| {
            let value = this.short(value, &this.ty(closure.frame, &input.ty))?;
            let result = match (path, this.kind(&of)?) {
                (
                    "Option::map" | "Option::and_then" | "Option::is_some_and",
                    Kind::Data(variants),
                ) => {
                    let inner = &variants[SOME as usize][0];
                    this.option_result(path, &value, (&of, inner), closure, ty, &state)?
                }
                ("List::min_by" | "List::max_by" | "List::sorted_by", Kind::List(_)) => {
                    this.trust(path);
                    return this.keyed_order(&value, path, closure, ty, state);
                }
                (_, Kind::List(item)) if nested.is_some() => {
                    this.trust("List::enumerate");
                    let pair = this.sort(&item)?;
                    let each = this.list_item(path, &value, closure, &item, Some(&pair), &state)?;
                    this.quantify_enumeration(&value, &pair, each, path == "List::all")
                }
                (_, Kind::List(item)) => {
                    let each = this.list_item(path, &value, closure, &item, None, &state)?;
                    this.list_result(path, &value, each, ty, &mut state)?
                }
                _ => return unknown(format!("`prove` does not know `{path}`")),
            };
            this.trust(path);
            Ok(vec![(state, Exit::Value(this.short(result, ty)?))])
        })
    }

    pub(super) fn literal_length(&self, list: &str) -> Option<usize> {
        let source = self.length_source(list);
        self.literal_lengths
            .get(source)
            .copied()
            .or_else(|| self.known_bytes(source).map(<[u8]>::len))
    }

    /// Only a complete equality on this path gives an exact count. A fact inside
    /// an implication, or one about a previous list before a push, does not.
    pub(super) fn fold_length(&self, list: &str, state: &State) -> Option<usize> {
        self.literal_length(list).or_else(|| Self::exact_count(&self.length(list), state)).or_else(
            || {
                // Writes can hide earlier writes, but all aliases still share one length.
                equated_by(
                    list,
                    state,
                    |term| self.length_source(term),
                    |other| self.literal_length(other),
                )
            },
        )
    }

    /// A missing count is only an error on a path that can reach the loop.
    fn reachable_count(&mut self, list: &str, state: &State, reason: &str) -> Step<Option<usize>> {
        let count = self.visit_count(list, state)?;
        if count.is_none() && self.may_reach(state)? {
            return unknown(reason);
        }
        Ok(count)
    }

    fn visit_count(&mut self, list: &str, state: &State) -> Step<Option<usize>> {
        if let Some(count) = self.fold_length(list, state) {
            return Ok(Some(count));
        }
        let source = self.length_source(list);
        if let Some((PairSource::Without { pairs, at }, _)) = self.pair_views.get(source) {
            let Some(count) = self.fold_length(pairs, state) else { return Ok(None) };
            let removed = self.has_index(pairs, at);
            let mut facts = state.path.clone();
            facts.push(format!("(not {removed})"));
            if !self.possible(&facts)? {
                return Ok(count.checked_sub(1));
            }
            facts.pop();
            facts.push(removed);
            return Ok((!self.possible(&facts)?).then_some(count));
        }
        let Some(view) = self.map_views.get(source) else {
            return Ok(None);
        };
        self.unique_count(&format!("(seq.len {})", view.map), state)
    }

    pub(super) fn exact_count(length: &str, state: &State) -> Option<usize> {
        equated_value(length, state, |term| term.parse().ok())
    }

    pub(super) fn list_step(&mut self) -> Step<()> {
        if self.list_steps == STEP_LIMIT {
            return unknown(TOO_MANY_STEPS);
        }
        self.list_steps += 1;
        Ok(())
    }

    fn fold_item(&mut self, list: &str, index: usize, state: &mut State) -> Step<Term> {
        self.list_step()?;
        let (_, item) = self.list_read(list, &index.to_string(), state)?;
        Ok(item)
    }

    fn scalar_order(&mut self, ty: &Type) -> Step<Less> {
        Ok(match self.kind(ty)? {
            Kind::Int | Kind::Num => |a, b| format!("(< {a} {b})"),
            Kind::Float => {
                |a, b| format!("(or (fp.lt {a} {b}) (and (not (fp.isNaN {a})) (fp.isNaN {b})))")
            }
            Kind::Str => {
                for text in std::mem::take(&mut self.pending_prefixes) {
                    let (left, right) = &self.concatenations[&text];
                    self.tell(&format!(
                        r#"(assert (= (text_before {left} {text}) (distinct {right} "")))"#
                    ))?;
                }
                super::text_before
            }
            Kind::Bool => super::bool_before,
            _ => return unknown("ordering needs numbers, bool, str or flat tuples of these"),
        })
    }

    fn list_order(&mut self, ty: &Type) -> Step<ListOrder> {
        if self.in_closure {
            return unknown("list ordering inside arbitrary-item callbacks is unsupported");
        }
        if matches!(self.kind(ty)?, Kind::Bytes) {
            return Ok(ListOrder::Bytes);
        }
        self.value_order(ty).map(ListOrder::Fixed)
    }

    pub(super) fn value_order(&mut self, ty: &Type) -> Step<StrictOrder> {
        if let Type::Tuple(fields) = ty {
            let orders = fields.iter().map(|ty| self.scalar_order(ty)).collect::<Step<Vec<_>>>()?;
            let sort = self.sort(ty)?;
            return Ok(Box::new(move |a, b| tuple_less(&sort, &orders, a, b)));
        }
        Ok(Box::new(self.scalar_order(ty)?))
    }

    pub(super) fn sorted_list(&mut self, list: &str, ty: &Type, state: &mut State) -> Step<Term> {
        let Some(length) = self.fold_length(list, state) else {
            return unknown("`List::sorted` needs an exact list length");
        };
        let mut items = Vec::new();
        for index in 0..length {
            items.push(self.fold_item(list, index, state)?);
        }
        self.sort_terms(ty, &mut items, None, state)
    }

    fn exchange(&mut self, items: &mut [Term], ty: &Type, right: usize, swap: &str) -> Step<()> {
        let (a, b) = (&items[right - 1], &items[right]);
        let low = self.define(format!("(ite {swap} {b} {a})"), ty)?;
        let high = self.define(format!("(ite {swap} {a} {b})"), ty)?;
        items[right - 1] = low;
        items[right] = high;
        Ok(())
    }

    fn sort_terms(
        &mut self,
        ty: &Type,
        items: &mut [Term],
        mut keys: Option<(&mut [Term], &Type)>,
        state: &mut State,
    ) -> Step<Term> {
        let Kind::List(item_ty) = self.kind(ty)? else { unreachable!("sorted list") };
        let rank = self.list_order(keys.as_ref().map_or(&item_ty, |(_, ty)| *ty))?;
        // Adjacent exchanges preserve the input order of equal keys.
        for index in 1..items.len() {
            for right in (1..=index).rev() {
                self.list_step()?;
                let order = keys.as_ref().map_or(&*items, |(values, _)| &**values);
                let swap = rank.less(self, state, &order[right], &order[right - 1])?;
                self.exchange(items, &item_ty, right, &swap)?;
                if let Some((values, ty)) = &mut keys {
                    self.exchange(values, ty, right, &swap)?;
                }
            }
        }
        let sort = self.sort(ty)?;
        Ok(self.list_literal(&sort, items))
    }

    fn keyed_order(
        &mut self,
        list: &str,
        path: &str,
        closure: Closure<'a>,
        ty: &Type,
        state: State,
    ) -> Step<Flows<Term>> {
        if self.in_closure {
            return unknown("keyed ordering inside arbitrary-item callbacks is unsupported");
        }
        let Some(length) = self.fold_length(list, &state) else {
            return unknown("keyed ordering needs an exact list length");
        };
        let Type::Function { result, .. } = self.ty(closure.frame, &closure.arg.ty) else {
            unreachable!("a key function")
        };
        let mut state = state;
        let mut items = Vec::new();
        let mut keys = Vec::new();
        for index in 0..length {
            let item = self.fold_item(list, index, &mut state)?;
            let flows = self.apply(closure, vec![item.clone()], state)?;
            let Some((next, key)) = callback_result(flows) else { return Ok(Vec::new()) };
            state = next;
            items.push(item);
            keys.push(key);
        }
        let value = if path == "List::sorted_by" {
            self.sort_terms(ty, &mut items, Some((&mut keys, &result)), &mut state)?
        } else {
            self.keyed_extreme(
                ty,
                &result,
                path == "List::min_by",
                keys.into_iter().zip(items),
                &mut state,
            )?
        };
        Ok(vec![(state, Exit::Value(value))])
    }

    fn keyed_extreme(
        &mut self,
        ty: &Type,
        key_ty: &Type,
        minimum: bool,
        pairs: impl Iterator<Item = (Term, Term)>,
        state: &mut State,
    ) -> Step<Term> {
        let rank = self.list_order(key_ty)?;
        let mut best_key: Option<Term> = None;
        let mut best = self.data(ty, NONE as usize, &[])?;
        for (mut key, item) in pairs {
            let mut value = self.data(ty, SOME as usize, &[item])?;
            if let Some(old) = best_key {
                let (a, b) = if minimum { (&key, &old) } else { (&old, &key) };
                let wins = rank.less(self, state, a, b)?;
                key = self.short(format!("(ite {wins} {key} {old})"), key_ty)?;
                value = self.short(format!("(ite {wins} {value} {best})"), ty)?;
            }
            best_key = Some(key);
            best = value;
        }
        Ok(best)
    }

    pub(super) fn list_extreme(
        &mut self,
        list: &str,
        minimum: bool,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let Type::Named(option) = ty else { unreachable!("an extremum returns Option") };
        let item_ty = &option.args[0];
        let rank = self.list_order(item_ty)?;
        let Some(length) = self.fold_length(list, state) else {
            let ListOrder::Fixed(less) = rank else {
                return unknown("byte extrema need an exact list length");
            };
            let better = |a: &str, b: &str| if minimum { less(a, b) } else { less(b, a) };
            return self.extreme_witness(list, better, ty, state);
        };
        if length == 0 {
            return self.data(ty, NONE as usize, &[]);
        }
        let mut best = self.fold_item(list, 0, state)?;
        for index in 1..length {
            let item = self.fold_item(list, index, state)?;
            let (a, b) = if minimum { (&item, &best) } else { (&best, &item) };
            let improves = rank.less(self, state, a, b)?;
            best = self.short(format!("(ite {improves} {item} {best})"), item_ty)?;
        }
        self.data(ty, SOME as usize, &[best])
    }

    /// A nonempty list has an item that no other item improves on.
    fn extreme_witness(
        &mut self,
        list: &str,
        better: impl Fn(&str, &str) -> Term,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let index = self.unused_name();
        self.tell(&format!("(declare-const {index} Int)"))?;
        let (valid, best) = self.list_read(list, &index, state)?;
        let present = format!("(> {} 0)", self.length(list));
        let member = self.list_contains(list, &best);
        // A tied item cannot come earlier. The sign of a zero makes this observable.
        let bound = self.for_items(list, |at, item| {
            let earlier = better(&best, item);
            let later = better(item, &best);
            format!("(ite (< {at} {index}) {earlier} (not {later}))")
        });
        state.path.push(format!("(=> {present} (and {valid} {member} {bound}))"));
        self.option_value(ty, &present, best)
    }

    pub(super) fn fold_list(
        &mut self,
        receiver: &'a Expr,
        start: &'a Expr,
        combine: Closure<'a>,
        state: State,
    ) -> Step<Flows<Term>> {
        // Arbitrary-item callbacks cannot give growing accumulator terms short names.
        if self.in_closure {
            return unknown("it folds a list inside an arbitrary-item callback");
        }
        let frame = combine.frame;
        let flows = self.eval(frame, receiver, state)?;
        self.then(flows, |this, state, list| {
            let list = this.short(list, &this.ty(frame, &receiver.ty))?;
            let reason = "`prove` needs an exact list length for `List::fold`";
            let Some(length) = this.reachable_count(&list, &state, reason)? else {
                return Ok(Vec::new());
            };
            this.trust("List::fold");
            let sums = this.eval(frame, start, state)?;
            this.visit_indices(length, sums, |this, mut state, sum, index| {
                let item = this.fold_item(&list, index, &mut state)?;
                this.apply(combine, vec![sum, item], state)
            })
        })
    }

    fn sequence(
        &mut self,
        frame: Frame<'a>,
        values: &'a Expr,
        state: State,
    ) -> Step<Flows<Visits>> {
        let (range, order) = self.context.range_order(values);
        if let ExprKind::Range { start, end, inclusive } = &range.kind {
            let flows = self.eval_all(frame, &[start, end], state)?;
            return self.then(flows, |_, state, bounds| {
                let sequence = range_visits(&bounds, *inclusive, &order, &state)?;
                Ok(vec![(state, Exit::Value(sequence))])
            });
        }
        let ty = self.ty(frame, &values.ty);
        let source = match self.kind(&ty) {
            Ok(Kind::List(_)) => Sequence::List,
            Ok(Kind::Bytes) => Sequence::Bytes,
            _ => {
                return unknown(
                    "`prove` supports `for` only over lists, `bytes` and direct ranges",
                );
            }
        };
        let flows = self.eval(frame, values, state)?;
        self.then(flows, |this, state, sequence| {
            let sequence = this.short(sequence, &ty)?;
            let count = this.visit_count(&sequence, &state)?;
            let end = count.map_or_else(|| this.length(&sequence), |count| count.to_string());
            let source = source(sequence);
            let rounds = Rounds { start: "0".into(), end, source: Some(source.clone()) };
            let exact = count.map(|count| (source, count));
            Ok(vec![(state, Exit::Value(Visits { exact, rounds: Some(rounds) }))])
        })
    }

    pub(super) fn repeat(
        &mut self,
        frame: Frame<'a>,
        condition: Option<&'a Condition>,
        body: &'a Expr,
        state: State,
    ) -> Step<Flows<Term>> {
        if self.in_closure {
            return unknown("it loops inside an arbitrary-item callback");
        }
        self.unroll_or_generalize(frame, Header::While(condition), body, state, |this, state| {
            this.unroll(frame, condition, body, state)
        })
    }

    /// Follows each round when there are few. Otherwise one arbitrary round stands for all.
    fn unroll_or_generalize(
        &mut self,
        frame: Frame<'a>,
        header: Header<'a, '_>,
        body: &'a Expr,
        state: State,
        unroll: impl FnOnce(&mut Self, State) -> Step<Flows<Term>>,
    ) -> Step<Flows<Term>> {
        let place = (frame.id, body.span);
        if !self.long_loops.contains(&place) {
            let steps = self.list_steps;
            match unroll(self, state.clone()) {
                Err(verdict) if has_many_rounds(&verdict) => {}
                result => return result,
            }
            self.list_steps = steps;
            self.long_loops.push(place);
        }
        self.any_rounds(frame, header, body, state)
    }

    fn unroll(
        &mut self,
        frame: Frame<'a>,
        condition: Option<&'a Condition>,
        body: &'a Expr,
        state: State,
    ) -> Step<Flows<Term>> {
        let unit = self.data(&Type::unit(), 0, &[])?;
        let mut pending = vec![state];
        let mut done = Vec::new();
        let mut unanswered = 0;
        while let Some(state) = pending.pop() {
            // Exits in the guard belong to the enclosing scope, not to this body.
            let mut visit = |this: &mut Self, state: State, holds: bool| {
                match this.probe(&state.path, Query::Brief)? {
                    Answer::Impossible => return Ok(Vec::new()),
                    Answer::Possible => {}
                    Answer::Unknown if holds => unanswered += 1,
                    Answer::Unknown => {}
                }
                if unanswered > MAX_UNANSWERED {
                    return unknown(UNDECIDED_END);
                }
                if !holds {
                    return Ok(vec![(state, Exit::Value(unit.clone()))]);
                }
                this.list_step()?;
                let paths = this.eval(frame, body, state)?;
                let paths = this.loop_paths(paths, &unit)?;
                Ok(loop_exits(paths, &mut pending))
            };
            let exits = match condition {
                Some(guard) => self.hold(frame, guard, state, &mut visit)?,
                None => visit(self, state, true)?,
            };
            done.extend(exits);
            if done.len() + pending.len() > super::MAX_FLOWS {
                return unknown(super::TOO_MANY_PATHS);
            }
        }
        Ok(done)
    }

    pub(super) fn for_sequence(
        &mut self,
        frame: Frame<'a>,
        pattern: &'a Pattern,
        values: &'a Expr,
        body: &'a Expr,
        state: State,
    ) -> Step<Flows<Term>> {
        if self.in_closure {
            return unknown("it loops inside an arbitrary-item callback");
        }
        let flows = self.sequence(frame, values, state)?;
        self.then(flows, |this, state, visits| {
            let Some(rounds) = visits.rounds else {
                let (sequence, length) = visits.exact.expect("other ranges have known endpoints");
                return this.visit_each(frame, pattern, body, &sequence, length, state);
            };
            let header = Header::For { pattern, rounds: &rounds };
            let Some((sequence, length)) = visits.exact else {
                return this.unknown_rounds(frame, pattern, body, state, &rounds);
            };
            this.unroll_or_generalize(frame, header, body, state, |this, state| {
                this.visit_each(frame, pattern, body, &sequence, length, state)
            })
        })
    }

    fn unknown_rounds(
        &mut self,
        frame: Frame<'a>,
        pattern: &'a Pattern,
        body: &'a Expr,
        state: State,
        rounds: &Rounds,
    ) -> Step<Flows<Term>> {
        if rounds.source.is_none() {
            let (start, end) = (rounds.start.clone(), rounds.end.clone());
            let steps = self.list_steps;
            match self.byte_loop(frame, pattern, body, state.clone(), start, end) {
                Ok(state) => {
                    let unit = self.data(&Type::unit(), 0, &[])?;
                    return Ok(vec![(state, Exit::Value(unit))]);
                }
                Err(Verdict::Unknown(_)) => self.list_steps = steps,
                Err(verdict) => return Err(verdict),
            }
        }
        self.any_rounds(frame, Header::For { pattern, rounds }, body, state)
    }

    fn visit_each(
        &mut self,
        frame: Frame<'a>,
        pattern: &'a Pattern,
        body: &'a Expr,
        sequence: &Sequence,
        length: usize,
        state: State,
    ) -> Step<Flows<Term>> {
        let unit = self.data(&Type::unit(), 0, &[])?;
        let start = vec![(state, Exit::Value(unit.clone()))];
        let mut flows = self.visit_indices(length, start, |this, mut state, _, index| {
            this.list_step()?;
            let item = match sequence {
                Sequence::Range { first, step } => {
                    let value = number::add(first, &Value::int(index as i64 * step));
                    super::numeric_term(&value, false)
                }
                _ => this.sequence_item(sequence, &index.to_string(), &mut state)?,
            };
            this.bind(frame, pattern, &item, &mut state)?;
            let paths = this.eval(frame, body, state)?;
            this.loop_paths(paths, &unit)
        })?;
        for (_, exit) in &mut flows {
            if matches!(exit, Exit::Value(_) | Exit::Break(_)) {
                *exit = Exit::Value(unit.clone());
            }
        }
        Ok(flows)
    }

    pub(super) fn sequence_item(
        &mut self,
        sequence: &Sequence,
        index: &str,
        state: &mut State,
    ) -> Step<Term> {
        Ok(match sequence {
            Sequence::List(list) => self.list_read(list, index, state)?.1,
            Sequence::Bytes(data) => self.read_byte(data, index)?.1,
            Sequence::Range { .. } => unreachable!("a range has no items to read"),
        })
    }

    /// The invariant fixes every outer local except the bytes, whose length
    /// stays fixed. Check one arbitrary iteration, not just the first one.
    fn byte_loop(
        &mut self,
        frame: Frame<'a>,
        pattern: &'a Pattern,
        body: &'a Expr,
        mut state: State,
        start: Term,
        end: Term,
    ) -> Step<State> {
        let Some((id, ty)) = indexed_assignment(body).filter(|(id, ty)| {
            state.locals.contains_key(id) && matches!(self.kind(ty), Ok(Kind::Bytes))
        }) else {
            return unknown("`prove` needs known integer endpoints for a range loop");
        };
        let index = self.symbol(&self.ty(frame, &pattern.ty))?;
        let within = format!("(and (<= {start} {index}) (< {index} {end}))");
        state.path.push(within.clone());
        let reachable = self.may_reach(&state)?;
        state.path.pop();
        if !reachable {
            return Ok(state);
        }
        self.list_step()?;
        let bytes = self.symbol(ty)?;
        let old = state.locals.insert(id, bytes.clone()).expect("outer byte local");
        state.path.push(format!("(= {} {})", self.length(&bytes), self.length(&old)));
        let mut iteration = state.clone();
        iteration.path.push(within);
        self.bind(frame, pattern, &index, &mut iteration)?;
        let paths = self.eval(frame, body, iteration)?;
        for (after, exit) in &paths {
            if !matches!(exit, Exit::Value(_)) || !self.preserves_byte_loop(&state, after, id) {
                return unknown(
                    "a symbolic byte loop must preserve its length and other outer variables",
                );
            }
        }
        if let Some(window) = self.write_window(&state, id, &paths, &index, end) {
            self.updates.insert(bytes, (old, start, window));
        }
        Ok(state)
    }

    fn preserves_byte_loop(&self, before: &State, after: &State, id: LocalId) -> bool {
        before.locals.iter().all(|(local, value)| {
            let updated = &after.locals[local];
            if *local == id { self.length_source(updated) == value } else { updated == value }
        })
    }

    fn write_window(
        &self,
        state: &State,
        id: LocalId,
        paths: &Flows<Term>,
        index: &str,
        end: Term,
    ) -> Option<Replacement> {
        let mut writes = paths.iter().map(|(after, _)| {
            let (source, at, Replacement::Item(item)) = self.updates.get(&after.locals[&id])?
            else {
                return None;
            };
            (source == &state.locals[&id] && at == index).then_some(item)
        });
        let first = writes.next()??;
        let mut uniform = invariant_byte(first, state);
        for write in writes {
            uniform &= write? == first;
        }
        Some(Replacement::Window { end, value: uniform.then(|| first.clone()) })
    }

    /// A branch with a loop exit cannot merge its locals with the other branch.
    /// Discard impossible paths before they multiply at the next iteration.
    pub(super) fn loop_paths(&mut self, paths: Flows<Term>, unit: &str) -> Step<Flows<Term>> {
        let split = paths.len() > 1;
        let mut reachable = Vec::new();
        for (state, mut exit) in paths {
            // A returned path cannot multiply in this loop.
            if split && !matches!(exit, Exit::Return(_)) && self.refuted_soon(&state)? {
                continue;
            }
            if matches!(exit, Exit::Continue) {
                exit = Exit::Value(unit.into());
            }
            reachable.push((state, exit));
        }
        Ok(reachable)
    }

    fn visit_indices(
        &mut self,
        length: usize,
        mut flows: Flows<Term>,
        mut visit: impl FnMut(&mut Self, State, Term, usize) -> Step<Flows<Term>>,
    ) -> Step<Flows<Term>> {
        for index in 0..length {
            if !flows.iter().any(|(_, exit)| matches!(exit, Exit::Value(_))) {
                break;
            }
            flows = self.then(flows, |this, state, value| visit(this, state, value, index))?;
        }
        Ok(flows)
    }

    fn list_item(
        &mut self,
        path: &str,
        list: &str,
        closure: Closure<'a>,
        item: &Type,
        pair: Option<&str>,
        state: &State,
    ) -> Step<Option<ItemValue>> {
        let index = self.unused_name();
        self.tell(&format!("(declare-const {index} Int)"))?;
        let mut visit = state.clone();
        let (inside, mut value) = self.list_read(list, &index, &mut visit)?;
        if pair.is_some() {
            value = self.data(item, 0, &[index.clone(), value])?;
        }
        if !matches!(path, "List::any" | "List::all" | "List::find" | "List::position") {
            return self.item_value(closure, item, inside, &value, visit);
        }
        let outer = self.search_checks.replace(Vec::new());
        let each = self.item_value(closure, item, inside, &value, visit);
        let checks = std::mem::replace(&mut self.search_checks, outer).expect("a search");
        if checks.is_empty() {
            return each;
        }
        let earlier = self.view_read_facts(list, state)?;
        for (mut facts, site) in checks {
            facts.extend_from_slice(&earlier);
            // With no predicate result, only the first item is certain to be visited.
            facts.push(match &each {
                Ok(Some(value)) => self.visited(list, &index, value, path == "List::all", pair),
                Ok(None) | Err(_) => format!("(= {index} 0)"),
            });
            self.check_panic(facts, site)?;
        }
        each
    }

    /// Observe a bounded sequence or its first row when only a prefix is needed.
    fn view_read_facts(&mut self, list: &str, state: &State) -> Step<Vec<Term>> {
        if !self.needs_view_read(list) {
            return Ok(Vec::new());
        }
        let count = self.fold_length(list, state).filter(|&n| n <= STEP_LIMIT).unwrap_or(1);
        let mut reads = State::default();
        for i in 0..count {
            self.list_read(list, &i.to_string(), &mut reads)?;
        }
        Ok(reads.path)
    }

    fn item_value(
        &mut self,
        closure: Closure<'a>,
        item_type: &Type,
        present: Term,
        value: &str,
        mut state: State,
    ) -> Step<Option<ItemValue>> {
        let item = self.declare(item_type)?;
        state.path.push(present);
        state.path.push(format!("(= {item} {value})"));
        let outer = std::mem::replace(&mut self.in_closure, true);
        let flows = self.apply(closure, vec![item.clone()], state);
        self.in_closure = outer;
        Ok(callback_result(flows?).map(|(_, value)| ItemValue { item, value }))
    }

    fn apply(
        &mut self,
        closure: Closure<'a>,
        values: Vec<Term>,
        state: State,
    ) -> Step<Flows<Term>> {
        let Closure { frame, expr, arg } = closure;
        let function = match &expr.kind {
            ExprKind::Closure { params, body } => {
                let Type::Function { result, .. } = &expr.ty else { unreachable!() };
                let frame = Frame { closure_result: Some(result), ..frame };
                let mut locals = match arg.kind {
                    ExprKind::Local(local) => (*state.captures[&local]).clone(),
                    _ => state.locals.clone(),
                };
                locals.extend(params.iter().copied().zip(values));
                let start = State { locals, captures: state.captures.clone(), ..State::default() };
                return self.eval_body(frame, body, &self.ty(frame, result), start, state);
            }
            ExprKind::Function(function) => self.specialize(frame, function),
            _ => unreachable!("a closure or a named function"),
        };
        let Callee::Function(FunctionId::Body(id)) = self.context.callee(&function) else {
            return unknown("the function passed as an argument has no Osso body");
        };
        let inner = self.frame(id, Vec::leak(self.method_types(&function, id)))?;
        if inner.body.params.len() != values.len() {
            return unknown("the function value needs a different number of arguments");
        }
        let locals = inner.body.params.iter().copied().zip(values).collect();
        let site = super::Site { frame, span: arg.span };
        let pure = self.context.signature(&function).pure;
        let ty = self.result_type(inner);
        self.run_body(inner, locals, state, &ty, pure, site)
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
        let Some(each) = self.item_value(closure, inner, is_some.clone(), &old, state.clone())?
        else {
            return self.empty_result(path, ty);
        };
        let new = each.at(&old);
        if path == "Option::is_some_and" {
            return Ok(format!("(and {is_some} {new})"));
        }
        let some = if path == "Option::map" { self.data(ty, SOME as usize, &[new])? } else { new };
        let none = self.data(ty, NONE as usize, &[])?;
        Ok(format!("(ite {is_some} {some} {none})"))
    }

    // A callback with no normal exit has already raised a panic check for every reachable
    // call. Only an empty receiver can give a result.
    fn empty_result(&mut self, path: &str, ty: &Type) -> Step<Term> {
        match path {
            "List::all" => Ok("true".into()),
            "List::any" | "Option::is_some_and" => Ok("false".into()),
            "List::map" | "List::filter" => Ok(format!("(as seq.empty {})", self.sort(ty)?)),
            "List::find" | "List::position" | "Option::map" | "Option::and_then" => {
                self.data(ty, NONE as usize, &[])
            }
            _ => unknown(format!("`prove` does not know `{path}`")),
        }
    }

    fn quantify_enumeration(
        &self,
        list: &str,
        pair: &str,
        each: Option<ItemValue>,
        all: bool,
    ) -> Term {
        let Some(each) = each else { return all.to_string() };
        let none = self.for_items(list, |index, input| {
            let test = each.at_index(index, input, Some(pair));
            if all { test } else { format!("(not {test})") }
        });
        if all { none } else { format!("(not {none})") }
    }

    fn quantify_view(
        &mut self,
        list: &str,
        mut each: ItemValue,
        all: bool,
        state: &mut State,
    ) -> Step<Term> {
        // `all` stops on the first failure, `any` on the first success.
        if all {
            each.value = match each.value.strip_prefix("(not ").and_then(|s| s.strip_suffix(')')) {
                Some(inner) => inner.into(),
                None => format!("(not {})", each.value),
            };
        }
        if !self.needs_view_read(list)
            && let Some(target) = each.compared_value(&each.item, true)
        {
            let hit = self.membership(list, target, state);
            return Ok(if all { format!("(not {hit})") } else { hit });
        }
        let none = match self.select_candidate(list, &each, state)? {
            Some(at) => format!("(< {at} 0)"),
            None => self.no_match(list, &each)?,
        };
        Ok(if all { none } else { format!("(not {none})") })
    }

    fn no_match(&mut self, list: &str, each: &ItemValue) -> Step<Term> {
        // A quantified index is local to the formula. Build the pair from its inputs
        // there, without emitting observations about that index on the outer path.
        if let Some((source, ty)) = self.pair_views.get(list).cloned()
            && !matches!(source, PairSource::Without { .. })
        {
            let pair = self.read_pair(source, &ty, "index", None)?;
            return Ok(self.for_items(list, |_, _| format!("(not {})", each.at(&pair))));
        }
        Ok(self.for_items(list, |_, item| format!("(not {})", each.at(item))))
    }

    fn list_result(
        &mut self,
        path: &str,
        list: &str,
        each: Option<ItemValue>,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let Some(each) = each else { return self.empty_result(path, ty) };
        if matches!(path, "List::all" | "List::any") {
            return self.quantify_view(list, each, path == "List::all", state);
        }
        let result = self.symbol(ty)?;
        let facts = match path {
            "List::map" => {
                self.record_mapped_entries(list, &each, &result, ty)?;
                let count = self.fold_length(list, state);
                self.counted_part(result.clone(), count, ty, state)?;
                let facts = self.map_facts(list, &each, &result);
                let projection = Projection { source: list.into(), ty: ty.clone(), each };
                self.projections.insert(result.clone(), projection);
                facts
            }
            "List::filter" => {
                let facts = self.filter_facts(list, &each, &result, state)?;
                self.filters.insert(result.clone(), (list.into(), each));
                facts
            }
            "List::find" | "List::position" => {
                let is_some = self.is_variant(ty, SOME as usize, &result)?;
                let found = self.field(ty, SOME as usize, 0, &result)?;
                vec![self.first_match(list, &each, &is_some, Some(state), |index, item| {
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
        Ok(result)
    }

    /// Transforming only the values preserves unique keys and insertion order.
    fn record_mapped_entries(
        &mut self,
        list: &str,
        each: &ItemValue,
        result: &str,
        ty: &Type,
    ) -> Step<()> {
        let Some(MapView { key_pair: Some(pair), entries: true, .. }) =
            self.map_views.get(list).cloned()
        else {
            return Ok(());
        };
        let key = self.field(&pair, 0, 0, &each.item)?;
        if let Some(fields) = self.record_fields.get(&each.value)
            && fields.len() == 2
            && fields[0] == key
            && let Kind::List(output) = self.kind(ty)?
        {
            self.map_views.insert(
                result.into(),
                MapView { map: result.into(), key_pair: Some(output), entries: true },
            );
        }
        Ok(())
    }

    fn map_facts(&self, list: &str, each: &ItemValue, result: &str) -> Vec<Term> {
        let mut facts = vec![
            format!("(= (seq.len {result}) {})", self.length(list)),
            self.for_items(list, |index, item| {
                format!("(= {} {})", item_at(result, index), each.at(item))
            }),
        ];
        if let Some(suffix) = each.literal_suffix() {
            let joined = super::with_separator(list, suffix);
            facts.push(format!(r#"(= (join_text {result} "") {joined})"#));
        }
        facts
    }

    fn projected_membership(&self, rows: &str, key: &Projection) -> Term {
        let length = self.length(&key.source);
        let columns = self.for_items(&key.source, |index, input| {
            format!("(= {} {})", key.each.at(input), item_at("row", index))
        });
        // Bind the row before the column quantifier shadows the outer index.
        let miss = self.for_items(rows, |_, item| {
            format!("(let ((row {item})) (not (and (= (seq.len row) {length}) {columns})))")
        });
        format!("(not {miss})")
    }

    /// Compare projected keys at lookup, not every pair of lists a program maps.
    fn projection_equalities(&self, key: &str, current: &Projection) -> Vec<Term> {
        let mut facts = Vec::new();
        for (other, prior) in &self.projections {
            if other == key || prior.ty != current.ty {
                continue;
            }
            let lengths =
                format!("(= {} {})", self.length(&prior.source), self.length(&current.source));
            let same = self.for_items(&current.source, |index, item| {
                let before = self.item(&prior.source, index);
                format!("(= {} {})", prior.each.at(&before), current.each.at(item))
            });
            facts.push(format!("(=> (and {lengths} {same}) (= {other} {key}))"));
        }
        facts
    }

    pub(super) fn set_length(&mut self, ty: &Type, set: &str, state: &mut State) -> Step<Term> {
        let Kind::Set(item) = self.kind(ty)? else { unreachable!("set receiver") };
        if matches!(self.kind(&item)?, Kind::Bool) {
            let yes = self.checked_membership(ty, set, "true", state)?;
            let no = self.checked_membership(ty, set, "false", state)?;
            return Ok(format!("(+ (ite {yes} 1 0) (ite {no} 1 0))"));
        }
        self.check_equality(&item, &mut Vec::new())?;
        let rows = self.undoubled(set).to_owned();
        let set = &self.distinct_source(&rows).to_owned();
        let exact = self.fold_length(set, state).filter(|&n| n <= STEP_LIMIT);
        // A callback retains its result expression, not the path of the sample item.
        if self.in_closure
            && let Some(n) = exact
        {
            return Ok(Self::first_occurrences(set, n));
        }
        let count = self.set_count_function(ty)?;
        let size = format!("({count} {set})");
        let bounds = |size: &str, length: &str| {
            let bounds = set_count_bounds(size, length);
            match self.finite_size(&item, &mut Default::default()) {
                Some(max) => format!("(and {bounds} (<= {size} {max}))"),
                None => bounds,
            }
        };
        if self.in_closure {
            let all_rows = bounds(&format!("({count} rows)"), "(seq.len rows)");
            self.callback_set_counts(ty, &count, &all_rows)?;
            return Ok(size);
        }
        if &rows != set {
            self.record_reversed_count(&rows, &count, &size, state);
        }
        let length = self.length(set);
        state.path.push(bounds(&size, &length));
        if self.distinct_by(set).is_some() {
            // A key snapshot has no duplicate rows, even when its length is symbolic.
            state.path.push(format!("(= {size} {length})"));
        }
        let views = self.union_counts(&rows, &count, state);
        if let Some(n) = exact {
            // Even for distinct views the count constrains the actual rows.
            let occurrences = Self::first_occurrences(set, n);
            state.path.push(format!("(= {size} {occurrences})"));
            self.record_counted_reads(views, state)?;
        }
        self.record_set_counts(ty, &count, state);
        Ok(size)
    }

    /// Writes and nested equality can observe the reversed rows themselves.
    fn record_reversed_count(&self, rows: &str, count: &str, size: &str, state: &mut State) {
        state.path.push(format!("(= ({count} {rows}) {size})"));
        if let Some(n) = self.fold_length(rows, state).filter(|&n| n <= STEP_LIMIT) {
            let occurrences = Self::first_occurrences(rows, n);
            state.path.push(format!("(= {size} {occurrences})"));
        }
    }

    fn record_counted_reads(&mut self, views: Vec<Term>, state: &mut State) -> Step<()> {
        for view in views {
            let reads = self.view_read_facts(&view, state)?;
            state.path.extend(reads);
        }
        Ok(())
    }

    /// Collect pair and reversal views whose rows contribute to the first-occurrence count.
    fn union_counts(&self, set: &str, count: &str, state: &mut State) -> Vec<Term> {
        let mut views = Vec::new();
        let mut pending = vec![set];
        let mut seen = foldhash::HashSet::default();
        while let Some(rows) = pending.pop() {
            if !seen.insert(rows) {
                continue;
            }
            // A nested comparison can observe the reversed order even when
            // the pairs came from more than one zip.
            if let Some(source) = self.reversed.get(rows) {
                views.push(rows.to_owned());
                pending.push(self.undoubled(source));
                continue;
            }
            if self.pair_views.contains_key(self.length_source(rows)) {
                views.push(rows.to_owned());
            }
            let Some((xs, ys)) = self.concatenations.get(rows) else { continue };
            let (a, b) = (self.distinct_source(xs), self.distinct_source(ys));
            let size = format!("({count} {rows})");
            let left = format!("({count} {a})");
            let right = format!("({count} {b})");
            state.path.push(format!(
                "(and (>= {size} {left}) (>= {size} {right}) (<= {size} (+ {left} {right})) \
                 (=> (= {a} {b}) (= {size} {left})))"
            ));
            // A smaller union needs a real overlap for the counterexample to replay.
            let inside = self.has_index(a, "i");
            let shared = one_item(&item_at(a, "i"));
            state.path.push(format!(
                "(=> (< {size} (+ {left} {right})) (exists ((i Int)) (and {inside} (seq.contains {b} {shared}))))"
            ));
            // `requires` can equate the original sequences, not their reduced sources.
            if a != xs || b != ys {
                state.path.push(format!("(=> (= {xs} {ys}) (= {size} {left} {right}))"));
            }
            // The count can ignore order, but reads must still visit inner reversals.
            pending.extend([self.undoubled(xs), self.undoubled(ys)]);
        }
        views
    }

    /// A callback substitutes arbitrary items for its sample. Only unconditional facts apply.
    fn callback_set_counts(&mut self, ty: &Type, count: &str, bounds: &str) -> Step<()> {
        let sort = self.sort(ty)?;
        self.tell(&format!("(assert (forall ((rows {sort})) {bounds}))"))?;
        let mut facts = State::default();
        self.record_set_counts(ty, count, &mut facts);
        for fact in facts.path {
            self.tell(&format!("(assert {fact})"))?;
        }
        Ok(())
    }

    pub(super) fn record_set_counts(&self, ty: &Type, count: &str, state: &mut State) {
        let Some(writes) = self.set_writes.get(ty) else { return };
        for super::SetWrite { before: old, key, after: new, removed } in writes {
            // A skipped write cannot assume that its two operands were equal.
            if let Some((left, right)) = self.concatenations.get(old) {
                let source = self.undoubled(left);
                state.path.push(format!(
                    "(=> (= {left} {right}) (= ({count} {old}) ({count} {source})))"
                ));
            }
            if let Some(n) = self.fold_length(old, state).filter(|&n| n <= STEP_LIMIT) {
                // A recorded write can come from another branch. Its spliced sequence
                // need not have the source length when the write's index is invalid here.
                let exact = Self::first_occurrences(old, n);
                state
                    .path
                    .push(format!("(=> (= (seq.len {old}) {n}) (= ({count} {old}) {exact}))"));
            }
            let present = format!("(seq.contains {old} {})", one_item(key));
            let delta = if *removed {
                for rows in [old, new] {
                    state.path.push(set_count_bounds(
                        &format!("({count} {rows})"),
                        &format!("(seq.len {rows})"),
                    ));
                }
                format!("(ite {present} (- 1) 0)")
            } else {
                format!("(ite {present} 0 1)")
            };
            state.path.push(format!("(= ({count} {new}) (+ ({count} {old}) {delta}))"));
        }
    }

    pub(super) fn set_count_function(&mut self, ty: &Type) -> Step<String> {
        if let Some(name) = self.set_counts.get(ty) {
            return Ok(name.clone());
        }
        let name = self.unused_name();
        let sort = self.sort(ty)?;
        self.tell(&format!("(declare-fun {name} ({sort}) Int)"))?;
        self.set_counts.insert(ty.clone(), name.clone());
        Ok(name)
    }

    fn first_occurrences(set: &str, count: usize) -> Term {
        if count <= 1 {
            return count.to_string();
        }
        // The sequence can have duplicates. Count only the first position for each item.
        let mut sum = String::from("(+ 1");
        for i in 1..count {
            let unit = one_item(&item_at(set, &i.to_string()));
            sum.push_str(&format!(" (ite (= (seq.indexof {set} {unit} 0) {i}) 1 0)"));
        }
        sum + ")"
    }

    /// The rows that `first_occurrences` counts, in order.
    fn first_rows(set: &str, count: usize, sort: &str) -> Term {
        let mut rows = String::from("(seq.++");
        for i in 0..count {
            let unit = one_item(&item_at(set, &i.to_string()));
            rows.push_str(&format!(
                " (ite (= (seq.indexof {set} {unit} 0) {i}) {unit} (as seq.empty {sort}))"
            ));
        }
        rows + ")"
    }

    pub(super) fn set_values(
        &mut self,
        ty: &Type,
        set: &str,
        result: &Type,
        state: &mut State,
    ) -> Step<Term> {
        if let Some(values) = self.literal_set_values.get(set).cloned() {
            self.symbol_allowed()?;
            // Rebuilding a set from its distinct values preserves their order.
            self.literal_set_values.insert(values.clone(), values.clone());
            return Ok(values);
        }
        self.symbol_allowed()?;
        // A set has one order, so a second snapshot has the same rows.
        let known = self.set_views.iter().find(|(_, (of, source))| of == ty && source == set);
        let values = match known.map(|(values, _)| values.clone()) {
            Some(values) => values,
            None => self.symbol(result)?,
        };
        let count = self.set_length(ty, set, state)?;
        if self.set_inputs.contains(set) {
            // Replay uses the parameter's sequence in insertion order.
            state.path.push(format!("(= {values} {set})"));
        }
        state.path.push(format!("(= (seq.len {values}) {count})"));
        // Without duplicates, the values are the source rows in the same order.
        state.path.push(format!("(=> (= {count} (seq.len {set})) (= {values} {set}))"));
        // The snapshot is distinct only on its creation path, not on a skipped branch.
        if let Some(distinct) = self.set_counts.get(ty) {
            state.path.push(format!("(= ({distinct} {values}) {count})"));
        }
        if let Some(n @ 2..=STEP_LIMIT) = self.fold_length(set, state) {
            let sort = self.sort(ty)?;
            state.path.push(format!("(= {values} {})", Self::first_rows(set, n, &sort)));
        }
        // Equal rows, such as after removing an absent item, give equal snapshots.
        // Inserting an item that is already present also keeps them.
        let writes = self.set_writes.get(ty).map_or(&[][..], Vec::as_slice);
        let inserts: Vec<_> = writes
            .iter()
            .filter(|write| !write.removed && (write.before == set || write.after == set))
            .collect();
        for (other, (of, source)) in &self.set_views {
            if of != ty || source == set {
                continue;
            }
            state.path.push(format!("(=> (= {set} {source}) (= {values} {other}))"));
            for write in inserts.iter().filter(|w| w.before == *source || w.after == *source) {
                let present = format!("(seq.contains {} {})", write.before, one_item(&write.key));
                state.path.push(format!("(=> {present} (= {values} {other}))"));
            }
        }
        self.set_views.insert(values.clone(), (ty.clone(), set.into()));
        Ok(values)
    }

    pub(super) fn membership(&self, list: &str, key: &str, state: &mut State) -> Term {
        self.snapshot_membership(list, key, state);
        self.membership_facts(list, key, state)
    }

    /// A filter or concatenation may share snapshots. Visit each source once per key.
    fn snapshot_membership(&self, list: &str, key: &str, state: &mut State) {
        if self.set_views.is_empty() && self.filters.is_empty() && self.reversed.is_empty() {
            return;
        }
        let mut pending = vec![list];
        let mut choices = Vec::new();
        let mut seen = foldhash::HashSet::default();
        while let Some(source) = pending.pop() {
            if !seen.insert(source) {
                continue;
            }
            if let Some((_, left, right)) = self.read_choices.get(source) {
                choices.extend([left.as_str(), right.as_str()]);
            } else if let Some(original) = self.reversed.get(source) {
                self.link_membership(source, original, key, state);
                pending.push(original);
            } else if let Some((ty, set)) = self.set_views.get(source) {
                self.set_write_facts(ty, key, state);
                let member = self.membership_facts(set, key, state);
                let original = self.list_contains(source, key);
                state.path.push(format!("(= {original} {member})"));
                pending.push(set);
            } else if let Some((input, predicate)) = self.filters.get(source) {
                pending.extend(predicate.membership_source());
                // A parent concatenation observes the actual filtered sequence, not
                // the direct membership expression for this filter.
                if !self.in_closure && source != list {
                    self.link_membership(source, source, key, state);
                }
                pending.push(input);
            } else {
                self.collect_list_sources(source, &mut pending);
            }
        }
        self.choice_membership(choices, key, state);
    }

    fn link_membership(&self, rows: &str, source: &str, key: &str, state: &mut State) {
        let unit = one_item(key);
        let hit = self.list_contains(source, key);
        state.path.push(format!("(= (seq.contains {rows} {unit}) {hit})"));
    }

    /// A skipped branch need not satisfy its view facts. Only relate fresh
    /// reversal symbols to their raw inputs; the ite selects the member.
    fn choice_membership<'b>(&'b self, mut pending: Vec<&'b str>, key: &str, state: &mut State) {
        let mut seen = foldhash::HashSet::default();
        while let Some(side) = pending.pop() {
            if !seen.insert(side) {
                continue;
            }
            if let Some(rows) = self.reversed.get(side) {
                let unit = one_item(key);
                state
                    .path
                    .push(format!("(= (seq.contains {side} {unit}) (seq.contains {rows} {unit}))"));
                pending.push(rows);
            } else if let Some((_, left, right)) = self.read_choices.get(side) {
                pending.extend([left.as_str(), right.as_str()]);
            } else {
                self.collect_list_sources(side, &mut pending);
            }
        }
    }

    fn collect_list_sources<'b>(&'b self, list: &str, pending: &mut Vec<&'b str>) {
        if let Some((a, b)) = self.concatenations.get(list) {
            pending.extend([a.as_str(), b.as_str()]);
        } else if let Some((old, _, replacement)) = self.updates.get(list) {
            pending.push(old);
            if let Replacement::Range(part) = replacement {
                pending.push(part);
            }
        } else if let Some(old) =
            self.resize_sources.get(list).or_else(|| self.read_sources.get(list))
        {
            pending.push(old);
        }
    }

    /// Never expand a shared doubling chain just to count its members.
    fn undoubled<'b>(&'b self, mut list: &'b str) -> &'b str {
        while let Some((left, right)) = self.concatenations.get(list)
            && left == right
        {
            list = left;
        }
        list
    }

    /// Reversal and doubling preserve members and their distinct count, not order.
    fn distinct_source<'b>(&'b self, list: &'b str) -> &'b str {
        let mut rows = self.undoubled(list);
        while let Some(source) = self.reversed.get(rows) {
            rows = self.undoubled(source);
        }
        rows
    }

    fn membership_facts(&self, list: &str, key: &str, state: &mut State) -> Term {
        let list = self.distinct_source(list);
        let hit = self.list_contains(list, key);
        if let Some(current) = self.projections.get(key) {
            let matches = self.projected_membership(list, current);
            state.path.push(format!("(= {hit} {matches})"));
            state.path.extend(self.projection_equalities(key, current));
        }
        // Z3 does not always connect seq.contains on boxed values to an indexed read.
        let absent = self.for_items(list, |_, item| format!("(not (= {item} {key}))"));
        state.path.push(format!("(=> (not {hit}) {absent})"));
        hit
    }

    /// Instantiate only the requested membership test. Quantifying over all strings can stall Z3.
    fn list_contains(&self, list: &str, item: &str) -> Term {
        match self.filters.get(list) {
            // Inside a callback, use the quantified facts for the callback's index.
            Some((source, each)) if !self.in_closure => {
                format!("(and {} {})", self.list_contains(source, item), each.at(item))
            }
            _ => format!("(seq.contains {list} {})", one_item(item)),
        }
    }

    fn filter_facts(
        &mut self,
        list: &str,
        each: &ItemValue,
        result: &str,
        state: &mut State,
    ) -> Step<Vec<Term>> {
        let present = format!("(> (seq.len {result}) 0)");
        let length = self.filtered_length(list, each, result)?;
        // Only a snapshot has distinct rows. Keep the bound on the path that took it.
        if let Some((ty, _)) = self.set_views.get(list)
            && let Some(count) = self.set_counts.get(ty)
            && each.value.starts_with("(seq.contains ")
            && let Some(other) = each.membership_source()
            && self.params.iter().any(|param| param == other)
        {
            state.path.push(format!("(<= (seq.len {result}) ({count} {other}) (seq.len {other}))"));
        }
        Ok(vec![
            length,
            self.for_items(result, |_, item| {
                format!("(and {} (seq.contains {list} {}))", each.at(item), one_item(item))
            }),
            // A lookup by index does not give Z3 a `seq.contains` fact for that item.
            self.for_items(list, |_, item| {
                format!("(=> {} (seq.contains {result} {}))", each.at(item), one_item(item))
            }),
            format!("(=> {} (= {result} {list}))", self.for_items(list, |_, item| each.at(item))),
            self.first_match(list, each, &present, Some(state), |_, item| {
                format!("(= {} {item})", item_at(result, "0"))
            })?,
        ])
    }

    fn filtered_length(&mut self, list: &str, each: &ItemValue, result: &str) -> Step<Term> {
        let len = self.length(list);
        if let Some((PairSource::List(_) | PairSource::Bytes(_), pair)) =
            self.pair_views.get(list).cloned()
            && let Some(at) = each.compared_value(&self.field(&pair, 0, 0, &each.item)?, false)
        {
            let removed = self.has_index(list, at);
            let source = PairSource::Without { pairs: list.into(), at: at.into() };
            self.pair_views.insert(result.into(), (source, pair));
            return Ok(format!("(= (seq.len {result}) (- {len} (ite {removed} 1 0)))"));
        }
        Ok(format!("(<= (seq.len {result}) {len})"))
    }

    pub(super) fn map_view(
        &mut self,
        of: &Type,
        map: &str,
        path: &str,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let Kind::Map(pair) = self.kind(of)? else { unreachable!("map receiver") };
        let view = if path == "Map::entries" {
            self.short(map.into(), ty)?
        } else {
            let item = self.unused_name();
            let field = usize::from(path == "Map::values");
            let value = self.field(&pair, 0, field, &item)?;
            self.list_result("List::map", map, Some(ItemValue { item, value }), ty, state)?
        };
        let Type::Tuple(fields) = &pair else { unreachable!("entry pair") };
        if !self.in_closure {
            let keys =
                path != "Map::values" && self.check_equality(&fields[0], &mut Vec::new()).is_ok();
            self.map_views.insert(
                view.clone(),
                MapView {
                    map: map.into(),
                    key_pair: keys.then_some(pair),
                    entries: path == "Map::entries",
                },
            );
        }
        Ok(view)
    }

    fn read_pair_input(
        &mut self,
        list: &str,
        index: &str,
        state: Option<&mut State>,
    ) -> Step<Term> {
        if let Some(state) = state {
            return Ok(self.list_read(list, index, state)?.1);
        }
        match self.pair_views.get(list).cloned() {
            Some((source, ty)) => self.read_pair(source, &ty, index, None),
            None => Ok(self.item(list, index)),
        }
    }

    fn read_pair(
        &mut self,
        source: PairSource,
        ty: &Type,
        index: &str,
        mut state: Option<&mut State>,
    ) -> Step<Term> {
        let fields = match source {
            PairSource::List(items) => [index.into(), self.read_pair_input(&items, index, state)?],
            PairSource::Bytes(data) => {
                let byte = match state {
                    Some(_) => self.read_byte(&data, index)?.1,
                    None => self.byte_item(&data, index),
                };
                [index.into(), byte]
            }
            PairSource::Zip(left, right) => [
                self.read_pair_input(&left, index, state.as_deref_mut())?,
                self.read_pair_input(&right, index, state)?,
            ],
            PairSource::Without { pairs, at } => {
                // A valid result index can reach `at` only if `at` is below the source length.
                let shifted = format!("(and (<= 0 {at}) (<= {at} {index}))");
                let next = format!("(+ {index} 1)");
                // A conditional byte index hides the two bv2int terms from Z3. Split only
                // at bytes: nested list views must not double the reads at every level.
                if matches!(self.pair_views.get(&pairs), Some((PairSource::Bytes(_), _))) {
                    let before = self.read_pair_input(&pairs, index, state.as_deref_mut())?;
                    let after = self.read_pair_input(&pairs, &next, state)?;
                    return Ok(format!("(ite {shifted} {after} {before})"));
                }
                let original = format!("(ite {shifted} {next} {index})");
                return self.read_pair_input(&pairs, &original, state);
            }
        };
        self.data(ty, 0, &fields)
    }

    /// Relate each observed item to its source without quantifying over all indices.
    pub(super) fn list_read(
        &mut self,
        list: &str,
        index: &str,
        state: &mut State,
    ) -> Step<(Term, Term)> {
        if let Some(source) = self.read_sources.get(list).cloned() {
            self.list_read(&source, index, state)?;
        }
        let inside = self.has_index(list, index);
        let item = self.item(list, index);
        if let Some(source) = self.reversed.get(list).cloned() {
            let mirror = format!("(- {} 1 {index})", self.length(&source));
            let (_, original) = self.list_read(&source, &mirror, state)?;
            state.path.push(format!("(=> {inside} (= {item} {original}))"));
        }
        if let Some((source, ty)) = self.pair_views.get(list).cloned() {
            let pair = self.read_pair(source, &ty, index, Some(state))?;
            state.path.push(format!("(=> {inside} (= {item} {pair}))"));
        }
        if let Some(text) = self.character_source(list) {
            state.path.push(format!("(=> {inside} (= {item} (str.at {text} {index})))"));
        }
        if let Some((ty, set)) = self.set_views.get(list) {
            let member = self.checked_membership(ty, set, &item, state)?;
            state.path.push(format!("(=> {inside} {member})"));
        }
        if self.distinct_by(list).is_some() || self.read_choices.contains_key(list) {
            let mut bindings = String::new();
            let mut known = HashMap::default();
            let fact = self.view_position(list, index, &mut known, &mut bindings)?;
            bindings.push_str(&fact);
            bindings.extend(std::iter::repeat_n(')', known.len()));
            state.path.push(bindings);
        }
        Ok((inside, item))
    }

    /// Guard each original view by its branch. A skipped map need not have valid rows.
    fn view_position(
        &mut self,
        list: &str,
        index: &str,
        known: &mut HashMap<Term, Term>,
        bindings: &mut String,
    ) -> Step<Term> {
        if let Some(fact) = known.get(list) {
            return Ok(fact.clone());
        }
        if let Some((condition, left, right)) = self.read_choices.get(list).cloned() {
            let yes = self.view_position(&left, index, known, bindings)?;
            let no = self.view_position(&right, index, known, bindings)?;
            // A path can guard an early return. Keep shared names inside callback substitution.
            let name = self.unused_name();
            bindings.push_str(&format!("(let (({name} (ite {condition} {yes} {no}))) "));
            known.insert(list.into(), name.clone());
            return Ok(name);
        }
        let inside = self.has_index(list, index);
        if let Some(MapView { map, key_pair: Some(pair), .. }) = self.map_views.get(list).cloned() {
            return self.key_position_fact(&pair, &map, index, &inside);
        }
        match self.distinct_by(list) {
            Some(DistinctBy::EntryKey(pair)) => self.key_position_fact(&pair, list, index, &inside),
            Some(DistinctBy::Item) => {
                let unit = one_item(&item_at(list, index));
                Ok(format!("(=> {inside} (= (seq.indexof {list} {unit} 0) {index}))"))
            }
            None => Ok("true".into()),
        }
    }

    fn key_position_fact(
        &mut self,
        pair: &Type,
        map: &str,
        index: &str,
        inside: &str,
    ) -> Step<Term> {
        let key = self.field(pair, 0, 0, &self.item(map, index))?;
        let position = self.position_term(pair, map, &key)?;
        Ok(format!("(=> {inside} (= {position} {index}))"))
    }

    pub(super) fn bound_key_input(&mut self, ty: &Type, rows: &str, state: &mut State) -> Step<()> {
        let kind = self.kind(ty)?;
        let key = match &kind {
            Kind::Map(Type::Tuple(fields)) => &fields[0],
            Kind::Set(item) => {
                self.set_inputs.insert(rows.to_owned());
                if matches!(self.kind(item)?, Kind::Bool) {
                    return Ok(()); // Boolean sets count the two membership flags directly.
                }
                // A direct set parameter can use one row per member, unlike Set::from(list).
                let count = self.set_count_function(ty)?;
                state.path.push(format!("(= ({count} {rows}) (seq.len {rows}))"));
                item
            }
            _ => return Ok(()),
        };
        let Some(count) = self.finite_size(key, &mut Default::default()) else {
            return Ok(());
        };
        state.path.push(format!("(<= (seq.len {rows}) {count})"));
        // A size bound alone still permits solver examples with duplicate keys.
        if count > STEP_LIMIT as u64 {
            return Ok(());
        }
        // One inverse per set parameter enforces uniqueness without a sequence search per row.
        if matches!(kind, Kind::Set(_)) {
            let sort = self.sort(key)?;
            self.tell(&format!("(declare-fun position_{rows} ({sort}) Int)"))?;
        }
        for i in 0..count {
            let index = i.to_string();
            let inside = self.has_index(rows, &index);
            let fact = match &kind {
                Kind::Map(pair) => self.key_position_fact(pair, rows, &index, &inside)?,
                _ => {
                    let item = item_at(rows, &index);
                    format!("(=> {inside} (= (position_{rows} {item}) {index}))")
                }
            };
            state.path.push(fact);
        }
        Ok(())
    }

    pub(super) fn map_lookup(&mut self, ty: &Type, map: &str, key: &str) -> Step<(Term, Term)> {
        let Kind::Map(pair) = self.kind(ty)? else { unreachable!("map receiver") };
        let (present, position) = self.map_position(&pair, map, key)?;
        self.preserve_other_keys(&pair, map, key, &position)?;
        if let Some(input) = self.map_inputs.get(map).cloned() {
            let entry = item_at(map, &position);
            self.input_lookup(&pair, &input, key, &present, &entry)?;
        }
        Ok((present, self.field(&pair, 0, 1, &self.item(map, &position))?))
    }

    fn input_lookup(
        &mut self,
        pair: &Type,
        input: &str,
        key: &str,
        present: &str,
        entry: &str,
    ) -> Step<()> {
        if let Some((left, right)) = self.concatenations.get(input).cloned()
            && self.entry_list(&left)
            && self.entry_list(&right)
        {
            let (in_left, a) = self.map_position(pair, &left, key)?;
            let (in_right, b) = self.map_position(pair, &right, key)?;
            let first = item_at(&left, &a);
            let last = item_at(&right, &b);
            return self.tell(&format!(
                "(assert (and (= {present} (or {in_left} {in_right})) \
                 (=> {present} (= {entry} (ite {in_right} {last} {first})))))"
            ));
        }
        // The selected entry has the requested key. Every occurrence must be at or before it.
        let last = self.unused_name();
        self.tell(&format!("(declare-const {last} Int)"))?;
        let sort = self.sort(pair)?;
        let bound = self.for_items(input, |index, item| {
            let candidate = super::project(&sort, 0, 0, item);
            format!("(=> (= {candidate} {key}) (and {present} (<= {index} {last})))")
        });
        let valid = self.has_index(input, &last);
        let value = self.item(input, &last);
        self.tell(&format!(
            "(assert (and {bound} (=> {present} (and {valid} (= {entry} {value})))))"
        ))
    }

    /// A different key retains its pair. Only removal of an earlier pair shifts it.
    fn preserve_other_keys(
        &mut self,
        pair: &Type,
        map: &str,
        key: &str,
        position: &str,
    ) -> Step<()> {
        let mut after = map.to_owned();
        let mut at = position.to_owned();
        while let Some(write) = self.map_writes.get(&after).cloned() {
            let (before, written) = (write.before, write.key);
            if written == key {
                break;
            }
            let old = self.position_term(pair, &before, key)?;
            let expected = match write.removed_at {
                Some(index) => {
                    let shorter = format!("(< (seq.len {after}) (seq.len {before}))");
                    format!("(ite (and {shorter} (< {index} {old})) (- {old} 1) {old})")
                }
                None => old.clone(),
            };
            let entry = item_at(&after, &at);
            let previous = item_at(&before, &old);
            self.tell(&format!(
                "(assert (=> (distinct {key} {written}) \
                 (and (= (>= {old} 0) (>= {at} 0)) \
                      (=> (>= {old} 0) (and (= {at} {expected}) (= {entry} {previous}))))))"
            ))?;
            after = before;
            at = old;
        }
        Ok(())
    }

    /// Equal sequences and keys must give the same position, even through a field access.
    pub(super) fn position_term(&mut self, pair: &Type, map: &str, key: &str) -> Step<Term> {
        let sort = self.sort(pair)?;
        let name = format!("position_{sort}");
        if !self.position_sorts.contains(&sort) {
            let Type::Tuple(fields) = pair else { unreachable!("entry pair") };
            self.check_equality(&fields[0], &mut Vec::new())?;
            let key_sort = self.sort(&fields[0])?;
            self.tell(&format!("(declare-fun {name} ((Seq (Box {sort})) {key_sort}) Int)"))?;
            self.position_sorts.push(sort);
        }
        Ok(format!("({name} {map} {key})"))
    }

    /// Search the ordered entries. A negative position means the key is absent.
    pub(super) fn map_position(&mut self, pair: &Type, map: &str, key: &str) -> Step<(Term, Term)> {
        self.symbol_allowed()?;
        let position = self.position_term(pair, map, key)?;
        if self.literal_lengths.get(map) == Some(&1)
            && let Some(fields) = self.record_fields.get(&item_at(map, "0"))
            && fields[0] == key
        {
            return Ok(("true".into(), "0".into()));
        }
        if self.record_fields.contains_key(&item_at(map, &position)) {
            return Ok(("true".into(), position));
        }
        if let Some(current) = self.projections.get(key) {
            for fact in self.projection_equalities(key, current) {
                self.tell(&format!("(assert {fact})"))?;
            }
        }
        let item = self.unused_name();
        let value = format!("(= {} {key})", self.field(pair, 0, 0, &item)?);
        let present = format!("(>= {position} 0)");
        let fact =
            self.first_match(map, &ItemValue { item, value }, &present, None, |index, _| {
                format!("(= {position} {index})")
            })?;
        self.tell(&format!("(assert {fact})"))?;
        Ok((present, position))
    }

    /// The first panic is reachable only if no earlier item stopped the search.
    fn visited(
        &self,
        list: &str,
        at: &str,
        each: &ItemValue,
        all: bool,
        pair: Option<&str>,
    ) -> Term {
        self.for_items(list, |index, value| {
            let holds = each.at_index(index, value, pair);
            let continues = if all { holds } else { format!("(not {holds})") };
            format!("(=> (< {index} {at}) {continues})")
        })
    }

    /// Equality on one projection searches that input. The caller clips the hit
    /// to the length of the view because zip can discard a suffix.
    fn projection_hit(
        &mut self,
        source: &PairSource,
        pair: &Type,
        each: &ItemValue,
    ) -> Step<Option<Term>> {
        let left = each.compared_value(&self.field(pair, 0, 0, &each.item)?, true);
        let (items, target) = match (source, left) {
            (PairSource::List(_) | PairSource::Bytes(_), Some(at)) => return Ok(Some(at.into())),
            (PairSource::Zip(items, _), Some(target)) => (items, target),
            (PairSource::List(items) | PairSource::Zip(_, items), None) => {
                let field = self.field(pair, 0, 1, &each.item)?;
                let Some(target) = each.compared_value(&field, true) else { return Ok(None) };
                (items, target)
            }
            _ => return Ok(None),
        };
        // A view's source facts are attached by list_read, not by seq.indexof.
        if self.needs_view_read(items) {
            return Ok(None);
        }
        Ok(Some(format!("(seq.indexof {items} {} 0)", one_item(target))))
    }

    /// On a bounded view, select the first match directly. The length can be
    /// specific to one path, so only that path can fix the witness.
    fn select_candidate(
        &mut self,
        list: &str,
        each: &ItemValue,
        state: &mut State,
    ) -> Step<Option<Term>> {
        if !self.needs_view_read(list) {
            return Ok(None);
        }
        if let Some((source, pair)) = self.pair_views.get(list).cloned()
            && let Some(at) = self.projection_hit(&source, &pair, each)?
        {
            let valid = self.has_index(list, "hit");
            return Ok(Some(format!("(let ((hit {at})) (ite {valid} hit (- 1)))")));
        }
        let Some(count) = self.fold_length(list, state).filter(|&n| n <= STEP_LIMIT) else {
            return Ok(None);
        };
        let mut choice = String::new();
        for i in 0..count {
            let item = self.list_read(list, &i.to_string(), state)?.1;
            choice.push_str(&format!("(ite {} {i} ", each.at(&item)));
        }
        choice.push_str("(- 1)");
        choice.extend(std::iter::repeat_n(')', count));
        Ok(Some(choice))
    }

    /// A match has an index where the predicate holds. All earlier items fail it.
    fn first_match(
        &mut self,
        list: &str,
        each: &ItemValue,
        present: &str,
        state: Option<&mut State>,
        found: impl FnOnce(&str, &str) -> Term,
    ) -> Step<Term> {
        let first = self.unused_name();
        self.tell(&format!("(declare-const {first} Int)"))?;
        // A list search observes the source at its witness, just like a direct read.
        // Map lookup searches the underlying entries, not a list view.
        let (item, selected) = match state {
            Some(state) => {
                let selected = self.select_candidate(list, each, state)?;
                if let Some(at) = &selected {
                    state.path.push(format!("(= {first} {at})"));
                }
                (self.list_read(list, &first, state)?.1, selected.is_some())
            }
            None => (self.item(list, &first), false),
        };
        let valid = self.has_index(list, &first);
        // Z3 does not infer membership from an indexed read alone.
        let member = format!("(seq.contains {list} {})", one_item(&item));
        // Do not ask Z3 to recover the predicate from seq.indexof on a boxed source.
        let matches = each.at(&item);
        let value = found(&first, &item);
        let hit = format!("(and {valid} {member} {matches} {value})");
        if selected {
            return Ok(format!("(ite {present} {hit} (< {first} 0))"));
        }
        let before = self.visited(list, &first, each, false, None);
        let absent = self.for_items(list, |_, value| format!("(not {})", each.at(value)));
        Ok(format!("(ite {present} (and {hit} {before}) {absent})"))
    }

    pub(super) fn join_bytes(
        &self,
        parts: &str,
        separator: Option<&Term>,
        state: &mut State,
    ) -> Term {
        let empty = super::byte_sequence(&[]);
        let sep = separator.unwrap_or(&empty);
        let joined = format!("(join_bytes {parts} {sep})");
        if let Some(data) = self.split_joins.get(&joined) {
            return data.clone();
        }
        if let Some(n) = self.fold_length(parts, state).filter(|&n| n <= STEP_LIMIT) {
            let items = (0..n).map(|i| self.item(parts, &i.to_string())).collect::<Vec<_>>();
            let value = match items.as_slice() {
                [] => empty,
                [one] => one.clone(),
                _ => format!("(seq.++ {})", items.join(&format!(" {sep} "))),
            };
            state.path.push(format!("(= {joined} {value})"));
        }
        joined
    }

    /// Quantify over positions rather than all possible key-value tuples.
    pub(super) fn maps_equal(&self, a: &str, b: &str) -> Term {
        let included =
            |left, right| self.for_items(left, |_, pair| self.list_contains(right, pair));
        let ab = included(a, b);
        let ba = included(b, a);
        format!("(and (= (seq.len {a}) (seq.len {b})) {ab} {ba})")
    }

    /// The sequence behind a set can contain duplicates. Quantifying over members
    /// lets an assumed equality apply directly to later `has` checks.
    pub(super) fn sets_equal(&self, a: &str, b: &str, sort: &str) -> Term {
        for (whole, base) in [(a, b), (b, a)] {
            if let Some((left, right)) = self.concatenations.get(whole) {
                let extra = if left == base {
                    right
                } else if right == base {
                    left
                } else {
                    continue;
                };
                if self.literal_lengths.get(extra) == Some(&1) {
                    return self.list_contains(base, &self.item(extra, "0"));
                }
                return self.for_items(extra, |_, item| self.list_contains(base, item));
            }
        }
        let unit = one_item("member");
        format!(
            "(forall ((member {sort})) (= (seq.contains {a} {unit}) (seq.contains {b} {unit})))"
        )
    }

    fn view_length(&self, view: &str, state: &State) -> Option<usize> {
        // A set's backing list may contain duplicates. Only a map supplies a row count.
        self.fold_length(view, state)
            .or_else(|| self.fold_length(&self.map_views.get(view)?.map, state))
    }

    pub(super) fn shared_view_length(
        &self,
        selected: &str,
        sides: [(&str, &State); 2],
        path: &mut Vec<Term>,
    ) {
        if !self.selected_keys.contains_key(selected) {
            return;
        }
        let [left, right] = sides.map(|(view, state)| self.view_length(view, state));
        if let Some(n) = left
            && right == Some(n)
        {
            path.push(format!("(= (seq.len {selected}) {n})"));
        }
    }

    /// A whole-list comparison need not read any individual row. If the other
    /// list equals this view, its keys must nevertheless all be different.
    pub(super) fn compared_keys(&mut self, view: &str, other: &str, state: &mut State) -> Step<()> {
        let Some(distinct) = self.distinct_by(view) else { return Ok(()) };
        let count = self.fold_length(other, state).or_else(|| self.view_length(view, state));
        // Without an exact count, the first two keys still differ when there are two.
        let (n, condition) = match count {
            Some(0 | 1) => return Ok(()),
            Some(n @ 2..=STEP_LIMIT) => (n, format!("(= {view} {other})")),
            _ => (2, format!("(and (= {view} {other}) (>= (seq.len {other}) 2))")),
        };
        let mut keys = Vec::with_capacity(n);
        for i in 0..n {
            let item = self.item(other, &i.to_string());
            keys.push(match &distinct {
                DistinctBy::EntryKey(pair) => self.field(pair, 0, 0, &item)?,
                DistinctBy::Item => item,
            });
        }
        let keys = keys.join(" ");
        state.path.push(format!("(=> {condition} (distinct {keys}))"));
        Ok(())
    }

    /// Z3 needs an index to use the facts about a mapped list.
    pub(super) fn lists_equal(&self, left: &str, right: &str) -> Term {
        let same =
            self.for_items(left, |index, item| format!("(= {item} {})", self.item(right, index)));
        let by_index = format!("(and (= {} {}) {same})", self.length(left), self.length(right));
        if let Some(same_sources) = self.same_pair_sources(left, right) {
            return format!("(or {same_sources} {by_index})");
        }
        let (Some((xs, a)), Some((ys, b))) = (self.filters.get(left), self.filters.get(right))
        else {
            return by_index;
        };
        // Identical decisions on equal input sequences keep the same occurrences in order.
        let decisions = self.for_items(xs, |_, item| format!("(= {} {})", a.at(item), b.at(item)));
        format!("(or {by_index} (and (= {xs} {ys}) {decisions}))")
    }

    /// Equal sources suffice. Zip can also ignore a different suffix on the longer side.
    fn same_pair_sources(&self, left: &str, right: &str) -> Option<Term> {
        let (a, _) = self.pair_views.get(left)?;
        let (b, _) = self.pair_views.get(right)?;
        match (a, b) {
            (PairSource::List(x), PairSource::List(y))
            | (PairSource::Bytes(x), PairSource::Bytes(y)) => Some(format!("(= {x} {y})")),
            (PairSource::Zip(x, y), PairSource::Zip(u, v)) => {
                Some(format!("(and (= {x} {u}) (= {y} {v}))"))
            }
            _ => None,
        }
    }

    /// That `condition`, which gets an index and its item, holds for the whole list.
    pub(super) fn for_items(&self, list: &str, condition: impl Fn(&str, &str) -> Term) -> Term {
        // Z3 knows that two equal conditions are equal only when their names are too. An inner
        // condition gets its item from a `let` outside it, so it never means an outer index.
        // Quantify in source coordinates so a read of the source can instantiate the rule.
        let (inside, holds) = if let Some((source, start)) = self.slices.get(list) {
            let end = format!("(+ {start} {})", self.length(list));
            let inside = format!("(and (<= {start} index) (< index {end}))");
            let relative = format!("(- index {start})");
            (inside, condition(&relative, &self.item(source, "index")))
        } else {
            (self.has_index(list, "index"), condition("index", &self.item(list, "index")))
        };
        format!("(forall ((index Int)) (=> {inside} {holds}))")
    }
}
