//! An `Option` that the program takes apart at once: the value has its own slot, and no object is
//! made. This is so for `get` of a list, a map and `bytes`, for `first`, `last` and `pop` of a list, for
//! a call of a function of the program, and for `map` of such an `Option`. `map` and `map_err` call the
//! closure here, so release code can put the code of the closure in place of the call.

use super::search::Search;
use super::{Builder, FALSE, NONE, ONE, SOME, TRUE, Target, UNIT, ZERO};
use crate::ast::BinaryOp;
use crate::effect;
use crate::hir::{self, ExprKind};
use crate::ir::{
    Callee, Constant, FunctionId, Helper, Items, Label, Native, Op, Operand, Operands, Slot,
};
use crate::types::Type;

/// The word of an opened `None`. No value has it.
const MISSING: u64 = 0;

/// An expression that gives an `Option` without an object.
pub(super) struct Get<'a> {
    kind: GetKind<'a>,
    /// What is known about the type of the item.
    operands: Operands,
}

enum GetKind<'a> {
    Item {
        collection: &'a hir::Expr,
        index: Index<'a>,
        items: Items,
    },
    /// A call, and what gives its result without an object.
    Call(&'a hir::Expr, Callee),
    Search(Search<'a>),
    Map(Change<'a>),
}

/// `option.map(change)`.
#[derive(Clone, Copy)]
struct Change<'a> {
    call: &'a hir::Expr,
    option: &'a hir::Expr,
    change: &'a hir::Expr,
}

#[derive(Clone, Copy)]
enum Index<'a> {
    Expr(&'a hir::Expr),
    First,
    Last,
}

/// A read of an item whose operands are in slots. `Items::Other` is a map.
struct Read {
    items: Items,
    collection: Operand,
    index: Operand,
}

/// Where the value of an `Option` comes from.
enum Source<'a> {
    Item(Read),
    Call(&'a hir::Expr, Callee),
    Option(Operand),
    Search(Search<'a>),
    /// The function has a slot when it must be made before the `Option` is read.
    Map(Change<'a>, Box<Source<'a>>, Option<Slot>),
}

impl<'a> Builder<'_, 'a> {
    pub(super) fn get_of(&self, expr: &'a hir::Expr) -> Option<Get<'a>> {
        let kind = self
            .map_of(expr)
            .map(GetKind::Map)
            .or_else(|| self.optional_search(expr).map(GetKind::Search))
            .or_else(|| self.item_or_call(expr))?;
        let Type::Named(option) = &expr.ty else { unreachable!("all give an `Option`") };
        Some(Get { kind, operands: self.known_operands(&option.args[0]) })
    }

    fn map_of(&self, expr: &'a hir::Expr) -> Option<Change<'a>> {
        let context = self.shared.context;
        let (option, args) = method_call(expr, |callee| {
            callee.item == context.option && context.is_method(callee, "map")
        })?;
        Some(Change { call: expr, option, change: &args[0].value })
    }

    pub(super) fn chars_source(&self, expr: &'a hir::Expr) -> Option<&'a hir::Expr> {
        self.text_source(expr, "chars")
    }

    pub(super) fn text_source(&self, expr: &'a hir::Expr, method: &str) -> Option<&'a hir::Expr> {
        let context = self.shared.context;
        let (text, _) = method_call(expr, |callee| {
            callee.item == context.str && context.is_method(callee, method)
        })?;
        Some(text)
    }

    /// Read a single scalar or byte without materializing the collection.
    fn text_lookup(&self, expr: &'a hir::Expr) -> Option<(&'a hir::Expr, Index<'a>, &'static str)> {
        let context = self.shared.context;
        let (items, args) = method_call(expr, |callee| {
            [context.list, context.bytes].contains(&callee.item) && context.is_method(callee, "get")
                || callee.item == context.list && context.is_method(callee, "first")
        })?;
        let index = args.first().map_or(Index::First, |arg| Index::Expr(&arg.value));
        if let Some(text) = self.chars_source(items) {
            return Some((text, index, "char_at"));
        }
        Some((self.text_source(items, "to_bytes")?, index, "byte_at"))
    }

    fn text_reader(&self, name: &str, is_opened: bool) -> Callee {
        let context = self.shared.context;
        let method = Some(context.method(context.str, name));
        Callee::Native(Native { item: context.str, method, is_opened })
    }

    fn item_or_call(&self, expr: &'a hir::Expr) -> Option<GetKind<'a>> {
        let context = self.shared.context;
        let mut method = "";
        let item = method_call(expr, |callee| {
            let names: &[_] = if callee.item == context.list {
                &["get", "first", "last", "pop"]
            } else if [context.map, context.bytes].contains(&callee.item) {
                &["get"]
            } else {
                &[]
            };
            let found = names.iter().find(|name| context.is_method(callee, name));
            method = found.copied().unwrap_or_default();
            found.is_some()
        });
        Some(match item {
            Some(_) if method == "pop" => GetKind::Call(expr, Callee::Helper(Helper::Pop)),
            Some((collection, args)) => {
                if let Some((_, _, name)) = self.text_lookup(expr) {
                    return Some(GetKind::Call(expr, self.text_reader(name, true)));
                }
                let index = match method {
                    "first" => Index::First,
                    "last" => Index::Last,
                    _ => Index::Expr(&args[0].value),
                };
                GetKind::Item { collection, index, items: context.items(&collection.ty) }
            }
            None => GetKind::Call(expr, self.opened_function(expr)?),
        })
    }

    /// The opened version of the function that a call names, when its declared result is an `Option`.
    fn opened_function(&self, expr: &hir::Expr) -> Option<Callee> {
        let context = self.shared.context;
        let ExprKind::Call { callee, .. } = &expr.kind else { return None };
        if callee.item == context.assert {
            return None;
        }
        let is_option = matches!(&context.signature(callee).result, Type::Named(named)
            if named.item == context.option);
        match context.callee(callee) {
            Callee::Function(FunctionId::Body(id)) if is_option => {
                Some(Callee::Function(FunctionId::Opened(id)))
            }
            _ => None,
        }
    }

    /// Fills `to` with the word of the value, or with 0 for `None`.
    pub(super) fn open_into(&mut self, value: &'a hir::Expr, to: Slot) {
        match &value.kind {
            ExprKind::Variant { item, fields, .. } if *item == self.shared.context.option => {
                match fields.first() {
                    Some((_, field)) => {
                        let field = self.value(field);
                        self.move_to(to, field);
                    }
                    None => self.op(Op::Word { to, word: MISSING }),
                }
            }
            ExprKind::Block { statements, value: Some(value) } => {
                let depth = self.live.len();
                statements.iter().for_each(|statement| self.statement(statement));
                self.open_into(value, to);
                self.drop_to(depth);
            }
            ExprKind::If { condition, then, otherwise: Some(otherwise) } => {
                self.if_into(condition, then, Some(otherwise), Target::Opened(to));
            }
            ExprKind::Match { value, in_place: false, arms } => {
                self.match_into(value, arms, Target::Opened(to));
            }
            _ => match self.get_of(value) {
                Some(get) => {
                    let source = self.source(&get);
                    self.open_source(&source, to);
                }
                None => {
                    let option = self.value(value);
                    self.open_whole(option, to);
                }
            },
        }
    }

    /// As `open_into`, for an `Option` that has its object. It takes `option`.
    pub(super) fn open_whole(&mut self, option: Slot, to: Slot) {
        self.open_source(&Source::Option(option.into()), to);
    }

    fn open_source(&mut self, source: &Source<'a>, to: Slot) {
        let (missing, end) = (self.label(), self.label());
        self.read_source(source, to, missing);
        self.op(Op::Jump(end));
        self.op(Op::Label(missing));
        self.op(Op::Word { to, word: MISSING });
        self.op(Op::Label(end));
        self.drop_source(source);
    }

    fn source(&mut self, get: &Get<'a>) -> Source<'a> {
        match &get.kind {
            GetKind::Item { collection, index: Index::Expr(index), items } => {
                let (collection, index) = self.operands(collection, index);
                Source::Item(Read { items: *items, collection, index })
            }
            GetKind::Item { collection, index, items } => {
                let kept = self.peek(collection);
                let collection = kept.map_or_else(|| self.value(collection).into(), Operand::kept);
                let index = self.index(*index, collection.slot);
                Source::Item(Read { items: *items, collection, index })
            }
            GetKind::Call(call, callee) => Source::Call(call, callee.clone()),
            GetKind::Search(search) => Source::Search(*search),
            GetKind::Map(map) => self.map_source(*map),
        }
    }

    fn map_source(&mut self, map: Change<'a>) -> Source<'a> {
        let option = self.source_of(map.option, map.change);
        let early = (!self.has_no_effect(map.change)).then(|| self.value(map.change));
        Source::Map(map, Box::new(option), early)
    }

    /// An optimized call where the program needs the whole `Option`.
    pub(super) fn whole_option(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        if let Some((_, _, name)) = self.text_lookup(expr) {
            return Some(self.option_call(expr, self.text_reader(name, false)));
        }
        let source = if let Some(map) = self.map_of(expr) {
            self.map_source(map)
        } else {
            Source::Search(self.optional_search(expr)?)
        };
        let (item, result) = (self.slot(), self.slot());
        let (missing, end) = (self.label(), self.label());
        self.read_source(&source, item, missing);
        let option = self.shared.context.option;
        let fields = vec![item];
        self.op(Op::Record { to: result, item: Some(option), variant: SOME, fields });
        self.op(Op::Jump(end));
        self.op(Op::Label(missing));
        self.op(Op::Tag { to: result, item: option, variant: NONE });
        self.op(Op::Label(end));
        self.drop_source(&source);
        self.live.push(result);
        Some(result)
    }

    /// `is_some`, `is_none`, `is_ok` and `is_err`, or `None` for another expression.
    pub(super) fn tested(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let mut is_wanted = false;
        let (tested, _) = method_call(expr, |callee| {
            let names = match callee.item {
                item if item == context.option => ["is_some", "is_none"],
                item if item == context.fallible => ["is_ok", "is_err"],
                _ => return false,
            };
            is_wanted = context.is_method(callee, names[0]);
            is_wanted || context.is_method(callee, names[1])
        })?;
        let other = self.label();
        let source = match self.get_of(tested) {
            Some(get) => self.source(&get),
            None => {
                let kept = self.peek(tested).map(Operand::kept);
                Source::Option(kept.unwrap_or_else(|| self.value(tested).into()))
            }
        };
        match &source {
            Source::Option(value) if matches!(tested.ty, Type::Fallible { .. }) => {
                self.op(Op::IsOk { value: value.slot, otherwise: other });
            }
            Source::Option(value) => {
                self.op(Op::IsVariant { value: value.slot, variant: SOME, otherwise: other });
            }
            _ => {
                let item = self.slot();
                self.read_source(&source, item, other);
                self.op(Op::Drop { slot: item });
            }
        }
        let result = self.test_result(is_wanted, other);
        self.drop_source(&source);
        Some(result)
    }

    pub(super) fn test_result(&mut self, is_wanted: bool, other: Label) -> Slot {
        let end = self.label();
        let result = self.slot();
        self.op(Op::Word { to: result, word: if is_wanted { TRUE } else { FALSE } });
        self.op(Op::Jump(end));
        self.op(Op::Label(other));
        self.op(Op::Word { to: result, word: if is_wanted { FALSE } else { TRUE } });
        self.op(Op::Label(end));
        self.live.push(result);
        result
    }

    /// `result.map_err(change)`, or `None` for another expression.
    pub(super) fn map_error(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let (fallible, args) = method_call(expr, |callee| {
            callee.item == context.fallible && context.is_method(callee, "map_err")
        })?;
        let change = &args[0].value;
        let value = self.value(fallible);
        let early = (!self.has_no_effect(change)).then(|| self.value(change));
        let result = self.slot();
        let (failed, end) = (self.label(), self.label());
        self.op(Op::IsOk { value, otherwise: failed });
        if let Some(change) = early {
            self.op(Op::Drop { slot: change });
        }
        self.op(Op::Move { to: result, from: value });
        self.op(Op::Jump(end));
        self.op(Op::Label(failed));
        let error = self.fill(|to| Op::Field { to, record: value, index: 0 });
        self.drop(value);
        let change = early.unwrap_or_else(|| self.value(change));
        let error = self.call(Callee::Value, vec![change, error]);
        self.take(error);
        self.op(Op::Err { to: result, error });
        self.op(Op::Label(end));
        self.live.push(result);
        Some(result)
    }

    /// `result.unwrap_or(other)` for a fallible value and `option.or(other)`, or `None` for another
    /// expression. The value stays as it is, or `other` takes its place.
    pub(super) fn same_or(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let mut is_option = false;
        let (first, args) = method_call(expr, |callee| {
            is_option = callee.item == context.option;
            is_option && context.is_method(callee, "or")
                || callee.item == context.fallible && context.is_method(callee, "unwrap_or")
        })?;
        let other = &args[0].value;
        let value = self.value(first);
        let early = (!self.has_no_effect(other)).then(|| self.value(other));
        let result = self.slot();
        let (failed, end) = (self.label(), self.label());
        self.op(if is_option {
            Op::IsVariant { value, variant: SOME, otherwise: failed }
        } else {
            Op::IsOk { value, otherwise: failed }
        });
        if let Some(other) = early {
            self.op(Op::Drop { slot: other });
        }
        self.op(Op::Move { to: result, from: value });
        self.op(Op::Jump(end));
        self.op(Op::Label(failed));
        self.drop(value);
        let other = early.unwrap_or_else(|| self.value(other));
        self.move_to(result, other);
        self.op(Op::Label(end));
        self.live.push(result);
        Some(result)
    }

    /// The index of an item. That of the last item is -1 in an empty list.
    fn index(&mut self, index: Index<'a>, list: Slot) -> Operand {
        match index {
            Index::Expr(index) => self.value(index).into(),
            Index::First => self.word(ZERO).into(),
            Index::Last => {
                let items = Items::List;
                let length = self.fill(|to| Op::Length { to, items, collection: list });
                let one = self.word(ONE);
                self.typed_operation(BinaryOp::Sub, Operands::Ints, length, one).into()
            }
        }
    }

    /// The value of a `match` or a `let`, as `matched_value` gives it: `parts` has the slot of the item,
    /// and `present` the slot that says whether there is one.
    pub(super) fn matched_get(&mut self, get: &Get<'a>) -> Slot {
        let source = self.source(get);
        let (value, item, present) = (self.slot(), self.slot(), self.slot());
        let (missing, end) = (self.label(), self.label());
        self.read_source(&source, item, missing);
        self.op(Op::Word { to: present, word: TRUE });
        self.op(Op::Jump(end));
        self.op(Op::Label(missing));
        // Each path fills the slot, because its drop does not look at `present`.
        self.op(match get.operands {
            Operands::Floats => {
                Op::Constant { to: item, constant: Constant::Float(0_f64.to_bits()) }
            }
            Operands::Ints => Op::Word { to: item, word: ZERO },
            _ => Op::Word { to: item, word: UNIT },
        });
        self.op(Op::Word { to: present, word: FALSE });
        self.op(Op::Label(end));
        self.drop_source(&source);
        self.live.extend([present, item]);
        self.parts.insert(value, vec![item]);
        self.present.insert(value, present);
        value
    }

    /// Calls a function whose `Option` nobody uses, such as `pop`. It is false for another expression.
    pub(super) fn discard(&mut self, expr: &'a hir::Expr) -> bool {
        let Some(Get { kind: GetKind::Call(call, opened), .. }) = self.get_of(expr) else {
            return false;
        };
        let end = self.label();
        let found = self.option_call(call, opened);
        self.op(Op::IsItem { value: found, otherwise: end });
        self.drop(found);
        self.op(Op::Label(end));
        true
    }

    /// `option.unwrap_or(other)` and `option.or_error(other)`, or `None` for another expression. A pure
    /// `other` is made only when the value is missing.
    pub(super) fn or_other(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let mut is_error = false;
        let (optional, args) = method_call(expr, |callee| {
            is_error = context.is_method(callee, "or_error");
            callee.item == context.option && (is_error || context.is_method(callee, "unwrap_or"))
        })?;
        let other = &args[0].value;
        let is_lazy = self.has_no_effect(other);
        let source = self.source_of(optional, other);
        let early = (!is_lazy).then(|| self.value(other));
        let result = self.slot();
        let (missing, end) = (self.label(), self.label());
        self.read_source(&source, result, missing);
        if let Some(other) = early {
            self.op(Op::Drop { slot: other });
        }
        self.op(Op::Jump(end));
        self.op(Op::Label(missing));
        let mut other = early.unwrap_or_else(|| self.value(other));
        if is_error {
            self.take(other);
            other = self.fill(|to| Op::Err { to, error: other });
        }
        self.move_to(result, other);
        self.op(Op::Label(end));
        self.drop_source(&source);
        self.live.push(result);
        Some(result)
    }

    /// Whether nobody sees when this value is made, so it is made only when it is needed.
    fn has_no_effect(&self, expr: &hir::Expr) -> bool {
        effect::has_no_effect(self.shared.context, expr)
    }

    /// The operands of an `Option`. A variable is not copied when `other` cannot change it.
    fn source_of(&mut self, optional: &'a hir::Expr, other: &'a hir::Expr) -> Source<'a> {
        let is_unchanged = self.changes_nothing(other);
        match self.get_of(optional).map(|get| get.kind) {
            Some(GetKind::Item { collection, index, items }) => {
                let is_kept = is_unchanged
                    && !matches!(index, Index::Expr(index) if !self.changes_nothing(index));
                let kept = if is_kept { self.peek(collection) } else { None };
                let collection = kept.map_or_else(|| self.value(collection).into(), Operand::kept);
                let index = self.index(index, collection.slot);
                Source::Item(Read { items, collection, index })
            }
            // The call comes when the result is read, so nothing visible can be between.
            Some(GetKind::Call(call, callee)) if self.has_no_effect(other) => {
                Source::Call(call, callee)
            }
            Some(GetKind::Search(search)) if self.has_no_effect(other) => Source::Search(search),
            Some(GetKind::Map(map)) if self.has_no_effect(other) => self.map_source(map),
            _ => {
                let kept = if is_unchanged { self.peek(optional) } else { None };
                Source::Option(kept.map_or_else(|| self.value(optional).into(), Operand::kept))
            }
        }
    }

    /// Fills `to` with the value, or continues at `missing`. It keeps the operands.
    fn read_source(&mut self, source: &Source<'a>, to: Slot, missing: Label) {
        match source {
            Source::Item(read) => self.read_item(read, to, missing),
            Source::Search(search) => {
                let found = self.search(*search, missing);
                self.move_to(to, found);
            }
            Source::Call(call, opened) => {
                let found = self.option_call(call, opened.clone());
                self.op(Op::IsItem { value: found, otherwise: missing });
                self.move_to(to, found);
            }
            Source::Option(option) => {
                let record = option.slot;
                self.op(Op::IsVariant { value: record, variant: SOME, otherwise: missing });
                self.op(Op::Field { to, record, index: 0 });
            }
            Source::Map(map, option, None) => {
                let item = self.slot();
                self.read_source(option, item, missing);
                let change = self.value(map.change);
                self.change(map, change, item, to);
            }
            Source::Map(map, option, Some(change)) => {
                let (item, unused, end) = (self.slot(), self.label(), self.label());
                self.read_source(option, item, unused);
                self.change(map, *change, item, to);
                self.op(Op::Jump(end));
                self.op(Op::Label(unused));
                self.op(Op::Drop { slot: *change });
                self.op(Op::Jump(missing));
                self.op(Op::Label(end));
            }
        }
    }

    /// Fills `to` with what the function makes from the item.
    fn change(&mut self, map: &Change<'a>, change: Slot, item: Slot, to: Slot) {
        let outer = std::mem::replace(&mut self.span, map.call.span);
        let changed = self.call(Callee::Value, vec![change, item]);
        self.move_to(to, changed);
        self.span = outer;
    }

    fn option_call(&mut self, call: &'a hir::Expr, target: Callee) -> Slot {
        let ExprKind::Call { callee, receiver, args } = &call.kind else {
            unreachable!("`get_of` accepts only calls")
        };
        let outer = std::mem::replace(&mut self.span, call.span);
        let args = if let Some((text, index, _)) = self.text_lookup(call) {
            let text = self.value(text);
            vec![text, self.index(index, text).slot]
        } else {
            self.arguments(callee, receiver.as_deref(), args, call.span)
        };
        let found = self.call(target, args);
        self.span = outer;
        found
    }

    fn drop_source(&mut self, source: &Source<'a>) {
        match source {
            Source::Item(read) => self.drop_operands(read),
            Source::Option(option) if !option.is_kept => self.drop(option.slot),
            Source::Map(_, option, _) => self.drop_source(option),
            Source::Call(..) | Source::Search(_) | Source::Option(_) => {}
        }
    }

    /// Fills `to` with the item, or continues at `missing`. It keeps the operands, but not those of a
    /// map.
    fn read_item(&mut self, read: &Read, to: Slot, missing: Label) {
        if read.items == Items::Other {
            let args = [read.collection, read.index].map(|operand| self.owned(operand)).to_vec();
            let found = self.call(Callee::Helper(Helper::Find), args);
            self.op(Op::IsItem { value: found, otherwise: missing });
            return self.move_to(to, found);
        }
        let (items, collection, index) = (read.items, read.collection.slot, read.index.slot);
        self.op(Op::HasItem { items, collection, index, otherwise: missing });
        let (collection, index) = (Operand::kept(collection), Operand::kept(index));
        self.op(Op::Item { to, items, collection, index, is_peek: false });
    }

    fn owned(&mut self, operand: Operand) -> Slot {
        if operand.is_kept {
            self.fill(|to| Op::Copy { to, from: operand.slot })
        } else {
            operand.slot
        }
    }

    fn drop_operands(&mut self, read: &Read) {
        if read.items == Items::Other {
            return;
        }
        for operand in [read.index, read.collection] {
            if !operand.is_kept {
                self.drop(operand.slot);
            }
        }
    }
}

/// The receiver and the arguments of a method call that `is_wanted` accepts.
pub(super) fn method_call(
    expr: &hir::Expr,
    is_wanted: impl FnOnce(&hir::Callee) -> bool,
) -> Option<(&hir::Expr, &[hir::Arg])> {
    match &expr.kind {
        ExprKind::Call { callee, receiver: Some(receiver), args } if is_wanted(callee) => {
            Some((receiver, args))
        }
        _ => None,
    }
}
