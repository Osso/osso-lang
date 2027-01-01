//! Expressions and statements.

use super::{Checker, InPlace, LoopContext, Record, literal_key};
use crate::ast::{self, BinaryOp, Literal};
use crate::diagnostic::Diagnostic;
use crate::habits::Habit;
use crate::hir::{self, Conversion, ExprKind, LocalId, Part, Statement};
use crate::literal;
use crate::signature::{FieldSignature, FunctionSignature, TypeBody, TypeSignature, VariantFields};
use crate::span::Span;
use crate::types::{Named, Type};
use foldhash::HashSet;
use osso_runtime::value::{NONE, SOME};
use std::sync::Arc;

/// What the surrounding code does with a value.
#[derive(Clone, Copy)]
pub(super) enum Want<'t> {
    Any,
    /// The value is not used, so branches can have different types.
    Discard,
    /// The value is converted to this type.
    Type(&'t Type),
}

/// The help for an operator on a fallible value.
const HANDLE_FIRST: &str = "handle the error first, for example with `?`";

/// The help for operands of different types that no better help fits.
const CONVERT: &str = "convert one side to the type of the other";

/// The help for a mixed collection when there is no applicable list annotation.
const ENUM_ITEMS: &str =
    "all items have one type; for a mix, declare an `enum` with a variant for each type";

/// Whether both types come from one declaration, so only their arguments differ.
fn same_item(left: &Type, right: &Type) -> bool {
    matches!((left, right), (Type::Named(a), Type::Named(b)) if a.item == b.item)
}

impl Want<'_> {
    /// The wanted type of a plain value, also when the place needs a fallible one.
    fn plain(self, checker: &Checker) -> Option<Type> {
        let Want::Type(ty) = self else { return None };
        Some(checker.inference.plain(ty).clone())
    }
}

const TUPLE_ITEMS: &str =
    "the items of a tuple are `.0`, `.1` and so on; or name them: `let (a, b) = value;`";

impl<'a> Checker<'a> {
    pub(super) fn expect(&mut self, expr: &'a ast::Expr, ty: &Type) -> hir::Expr {
        let value = self.infer(expr, Want::Type(ty));
        self.coerce(value, ty)
    }

    /// Checks an expression. The caller converts the result; `want` only guides the inference,
    /// except that branches and elements are already converted.
    pub(super) fn infer(&mut self, expr: &'a ast::Expr, want: Want) -> hir::Expr {
        use ast::ExprKind as E;
        let span = expr.span;
        let (kind, ty) = match &expr.kind {
            E::Paren(inner) => return hir::Expr { span, ..self.infer(inner, want) },
            E::Literal(literal) => {
                let value = literal::constant(*literal, self.text(span));
                (ExprKind::Literal(value), self.literal_type(*literal))
            }
            E::String(parts) => (ExprKind::String(self.string_parts(parts)), self.str()),
            E::Hole => {
                let Some(&hole) = self.holes.last() else { return self.invalid(span) };
                (ExprKind::Local(hole), self.local_type(hole))
            }
            E::Path { path, type_args } => return self.path_value(path, type_args, want),
            E::Record { path, spread, fields } => {
                return self.record(path, spread.as_deref(), fields, span, want);
            }
            E::Tuple(items) => self.tuple(items, want),
            E::List(items) => self.list(items, want),
            E::Map(entries) => self.map(entries, want, span),
            E::Unary { operator, operand } => return self.unary(*operator, operand, span),
            E::Binary { operator, left, right } => {
                return self.binary(*operator, left, right, span);
            }
            E::Range { start, end, inclusive } => {
                return self.range(start.as_deref(), end.as_deref(), *inclusive, span);
            }
            E::Pipe { value, step } => return self.pipe(value, step, span, want),
            E::Try(value) => return self.try_value(value, span),
            E::Field { value, name } => return self.field(value, name, span),
            E::TupleField { value, index } => return self.tuple_field(value, *index, span),
            E::Index { value, index } => return self.index(value, index, span),
            E::Call { callee, args } => return self.call(callee, args, span, want),
            E::Method { value, name, type_args, args } => {
                return self.method_call(value, name, type_args, args, span, want);
            }
            E::Closure { params, body, has_try } => {
                let result = has_try
                    .then(|| Type::fallible(self.inference.fresh(), vec![self.inference.fresh()]));
                self.closure(params, body, result, span, want)
            }
            E::Block(block) => return self.block(block, want),
            E::If { condition, then, otherwise } => {
                return self.if_expr(condition, then, otherwise.as_deref(), span, want);
            }
            E::Match { value, in_place, arms } => {
                return self.match_expr((value, *in_place), arms, span, want);
            }
            E::Loop(body) => {
                self.loops.push(LoopContext { result: None, has_value: true });
                let body = Box::new(self.block(body, Want::Discard));
                let result = self.loops.pop().expect("the loop is open").result;
                (ExprKind::Loop(body), result.unwrap_or_else(|| self.never()))
            }
            E::While { condition, body } => self.scoped(|checker| {
                let condition = Box::new(checker.condition(condition));
                let body = Box::new(checker.loop_body(body));
                (ExprKind::While { condition, body }, Type::unit())
            }),
            E::For { pattern, values, body } => self.for_loop(pattern, values, body),
            E::Return(value) => {
                if !self.require_body("return", span) {
                    return self.invalid(span);
                }
                (self.return_value(value.as_deref(), span), self.never())
            }
            E::Break(value) => (self.break_value(value.as_deref(), span), self.never()),
            E::Continue => {
                self.require_loop("continue", span);
                (ExprKind::Continue, self.never())
            }
        };
        hir::Expr { kind, ty, span }
    }

    pub(super) fn local_type(&self, local: LocalId) -> Type {
        self.locals[local.0 as usize].ty.clone()
    }

    pub(super) fn literal_type(&self, literal: Literal) -> Type {
        match literal {
            Literal::Int => self.int(),
            Literal::Num => self.num(),
            Literal::Float => self.plain(self.builtin().float),
            Literal::RawStr => self.str(),
            Literal::Bytes => self.plain(self.builtin().bytes),
            Literal::Bool(_) => self.bool(),
        }
    }

    fn string_parts(&mut self, parts: &'a [ast::StringPart]) -> Vec<Part> {
        let mut result = Vec::new();
        for part in parts {
            result.push(match part {
                ast::StringPart::Text(span) => Part::Text(*span),
                ast::StringPart::Value(value) => {
                    let value = self.infer(value, Want::Any);
                    self.reject_fallible(&value);
                    Part::Value(Box::new(value))
                }
            });
        }
        result
    }

    /// A failure must not disappear.
    fn reject_fallible(&mut self, value: &hir::Expr) {
        let ty = self.inference.resolve(&value.ty);
        if let Type::Fallible { errors, .. } = &ty
            && !errors.is_empty()
        {
            let message =
                format!("the error `{}` is not handled", self.show(&Type::union(errors.to_vec())));
            let help = "handle it with `match`, or pass it on with `?`";
            self.report(Diagnostic::new("E0410", value.span, message).help(help));
        }
    }

    // Collections

    fn tuple(&mut self, items: &'a [ast::Expr], want: Want) -> (ExprKind, Type) {
        let wanted = match want.plain(self) {
            Some(Type::Tuple(wanted)) if wanted.len() == items.len() => Some(wanted),
            _ => None,
        };
        let mut values = Vec::new();
        for (index, item) in items.iter().enumerate() {
            values.push(match &wanted {
                Some(wanted) => self.expect(item, &wanted[index]),
                None => self.infer(item, Want::Any),
            });
        }
        let types = values.iter().zip(0..).map(|(value, index): (&hir::Expr, usize)| {
            wanted.as_ref().map_or(value.ty.clone(), |wanted| wanted[index].clone())
        });
        let types = types.collect();
        (ExprKind::Tuple(values), Type::Tuple(types))
    }

    /// The arguments of a wanted `List<T>` or `Map<K, V>`.
    fn wanted_args(&self, want: Want, item: crate::resolve::ItemId) -> Option<Arc<[Type]>> {
        match want.plain(self) {
            Some(Type::Named(named)) if named.item == item => Some(named.args),
            _ => None,
        }
    }

    fn list(&mut self, items: &'a [ast::Expr], want: Want) -> (ExprKind, Type) {
        let list = self.builtin().list;
        let wanted = self.wanted_args(want, list).map(|args| args[0].clone());
        let (values, item) = self.elements(items.iter().collect(), wanted, true);
        (ExprKind::List(values), self.generic(list, vec![item]))
    }

    fn map(
        &mut self,
        entries: &'a [(ast::Expr, ast::Expr)],
        want: Want,
        span: Span,
    ) -> (ExprKind, Type) {
        let builtin = self.builtin();
        let wanted = self.wanted_args(want, builtin.map);
        let part = |index: usize| wanted.as_ref().map(|args| args[index].clone());
        let (keys, key) =
            self.elements(entries.iter().map(|(key, _)| key).collect(), part(0), false);
        self.reject_repeated_keys(&keys);
        let (values, value) =
            self.elements(entries.iter().map(|(_, value)| value).collect(), part(1), false);
        self.require(&key, Named { item: builtin.hash, args: [].into() }, span);
        let entries = keys.into_iter().zip(values).collect();
        (ExprKind::Map(entries), self.generic(builtin.map, vec![key, value]))
    }

    /// The later entry would replace the earlier one.
    fn reject_repeated_keys(&mut self, keys: &[hir::Expr]) {
        let mut seen = HashSet::default();
        for key in keys {
            if let Some(value) = literal_key(key, self.source)
                && !seen.insert(value)
            {
                let message = format!("the key `{}` is in this map twice", self.text(key.span));
                let help = "remove one of the two entries, or correct its key";
                self.report(Diagnostic::new("E0456", key.span, message).help(help));
            }
        }
    }

    /// Values of one type: the wanted type, or the type that fits all of them.
    fn elements(
        &mut self,
        items: Vec<&'a ast::Expr>,
        wanted: Option<Type>,
        is_list: bool,
    ) -> (Vec<hir::Expr>, Type) {
        if let Some(wanted) = wanted {
            let values = items.into_iter().map(|item| self.expect(item, &wanted)).collect();
            return (values, wanted);
        }
        // The first item guides the others, as in `[[1, 0.5], [3]]`. A plain int does not, because
        // a num can follow it.
        let mut values: Vec<hir::Expr> = Vec::new();
        for item in items {
            let guide = values.first().map(|value| value.ty.clone());
            let guide = guide.filter(|ty| !self.is(ty, self.builtin().int) && !self.is_never(ty));
            values.push(self.infer(item, guide.as_ref().map_or(Want::Any, Want::Type)));
        }
        let ty = self.common_type(&values);
        let ty = if self.is_never(&ty) { self.inference.fresh() } else { ty };
        let help = is_list.then(|| self.list_element_help(&values, &ty)).flatten();
        let help = help.as_deref().unwrap_or(ENUM_ITEMS);
        (values.into_iter().map(|value| self.element(value, &ty, help)).collect(), ty)
    }

    /// The types for the mixed-collection diagnostic, rather than a regular coercion.
    fn element_mismatch<'t>(
        &'t self,
        found: &'t Type,
        others: &'t Type,
    ) -> Option<(&'t Type, &'t Type)> {
        let (found, others) = (self.inference.shallow(found), self.inference.shallow(others));
        let (Type::Named(own), Type::Named(other)) = (found, others) else { return None };
        if own.item == other.item || self.is_never(found) {
            return None;
        }
        let both_numbers = self.is_number(found) && self.is_number(others);
        (!both_numbers).then_some((found, others))
    }

    /// An item of a list or map without a wanted type; the other items gave the type.
    fn element(&mut self, value: hir::Expr, ty: &Type, help: &str) -> hir::Expr {
        let Some((found, others)) = self.element_mismatch(&value.ty, ty) else {
            return self.coerce(value, ty);
        };
        let message = format!(
            "this item is `{}`, but the others are `{}`",
            self.show(found),
            self.show(others)
        );
        self.report(Diagnostic::new("E0401", value.span, message).help(help));
        self.invalid(value.span)
    }

    /// Look for an annotation only after a mismatch, using the item types before coercion.
    fn list_element_help(&self, values: &[hir::Expr], ty: &Type) -> Option<String> {
        let index =
            values.iter().position(|value| self.element_mismatch(&value.ty, ty).is_some())?;
        let (before, rest) = values.split_at(index);
        let others = before.iter().chain(&rest[1..]);
        let annotation = self.shared_list_annotation(&rest[0].ty, others.map(|value| &value.ty))?;
        Some(format!("write the type of the list: `let items: {annotation} = [...];`"))
    }

    /// Keep the seed's trait order while intersecting exact traits across the list.
    fn shared_list_annotation<'t>(
        &self,
        seed: &Type,
        others: impl Iterator<Item = &'t Type>,
    ) -> Option<String> {
        let mut shared = self.declared_traits(&self.inference.resolve(seed));
        shared.retain(|named| named.item.module != self.builtin().show.module);
        for other in others {
            if shared.is_empty() {
                return None;
            }
            if self.is_never(other) {
                continue;
            }
            let traits: HashSet<_> =
                self.declared_traits(&self.inference.resolve(other)).into_iter().collect();
            shared.retain(|named| traits.contains(named));
        }
        shared.into_iter().filter(|named| !self.takes_self(named)).find_map(|named| {
            let list = self.generic(self.builtin().list, vec![Type::Traits([named].into())]);
            self.annotation(&list)
        })
    }

    /// Whether a method of the trait or of a parent has a parameter with `Self`.
    fn takes_self(&self, named: &Named) -> bool {
        self.with_parents(vec![named.clone()], super::TraitQuery::All).iter().any(|named| {
            let methods = self.type_signature(named.item).map_or(&[][..], |found| &found.methods);
            let mut params = methods.iter().flat_map(|method| &method.params);
            params.any(|param| param.ty.any(&|ty| *ty == Type::SelfType))
        })
    }

    /// `num` when int and num are mixed, and the fallible type with the most errors, so `Ok(1)` can
    /// stand before `load()`. Else the first type that has values.
    fn common_type(&self, values: &[hir::Expr]) -> Type {
        let num = values.iter().find(|value| self.is(&value.ty, self.builtin().num));
        let first = values.iter().find(|value| !self.is_never(&value.ty));
        let is_int = first.is_some_and(|value| self.is(&value.ty, self.builtin().int));
        let is_fallible = first.is_some_and(|value| self.errors_of(&value.ty).is_some());
        let chosen = if is_int {
            num.or(first)
        } else if is_fallible {
            // The first of those with the most errors: `max_by_key` gives the last one.
            values.iter().rev().max_by_key(|value| self.errors_of(&value.ty))
        } else {
            first
        };
        chosen.map_or_else(|| self.never(), |value| value.ty.clone())
    }

    /// How many errors a fallible type has.
    fn errors_of(&self, ty: &Type) -> Option<usize> {
        match self.inference.shallow(ty) {
            Type::Fallible { errors, .. } => Some(self.inference.members(errors).len()),
            _ => None,
        }
    }

    // Records

    pub(super) fn record(
        &mut self,
        path: &'a ast::Path,
        spread: Option<&'a ast::Expr>,
        fields: &'a [ast::FieldInit],
        span: Span,
        want: Want,
    ) -> hir::Expr {
        let Some((item, variant)) = self.variant_or_struct(path) else {
            fields.iter().filter_map(|field| field.value.as_ref()).for_each(|value| {
                self.infer(value, Want::Any);
            });
            return self.invalid(span);
        };
        let signature = self.type_signature(item).expect("the path names a type");
        let args = self.type_arguments(item, path);
        let ty = self.generic(item, args.clone());
        self.guide(&ty, want);
        let name = path.span.text(self.source);
        let record = match (&signature.body, variant) {
            (TypeBody::Struct(declared), _) => {
                if declared.is_empty() && signature.has_hidden_data() {
                    self.report_hidden_data(signature, span);
                    return self.invalid(span);
                }
                let record = &self.shared.records[&(item, None)];
                self.check_field_access(item, record, fields.iter().map(|field| &field.name));
                record
            }
            (TypeBody::Enum(variants), Some(index)) => match &variants[index].1 {
                VariantFields::Record(_) => &self.shared.records[&(item, variant)],
                other => {
                    let form = super::pattern::variant_form(name, other);
                    let message = format!("this variant has no named fields; write `{form}`");
                    self.report(Diagnostic::new("E0422", span, message));
                    return self.invalid(span);
                }
            },
            _ => return self.invalid(span),
        };
        let spread = spread.map(|value| {
            if variant.is_some() {
                let message = "a spread works only for a struct";
                self.report(Diagnostic::new("E0414", value.span, message));
            }
            Box::new(self.expect(value, &ty))
        });
        let (mut fields, given) =
            self.record_values(name, record, &args, fields, spread.is_some(), span);
        self.solve_bounds();
        if spread.is_none() {
            for (index, field) in record.fields.iter().enumerate() {
                if field.has_default && !given[index] {
                    let kind = ExprKind::Default { item, index: (record.first + index) as u32 };
                    let ty = field.ty.substitute(&args, None);
                    fields.push((index as u32, hir::Expr { kind, ty, span }));
                }
            }
        }
        let kind = match variant {
            None => ExprKind::Struct { item, spread, fields },
            Some(index) => ExprKind::Variant { item, variant: index as u32, fields },
        };
        hir::Expr { kind, ty, span }
    }

    /// Reports a literal of a type such as `List`, whose data is not in fields.
    fn report_hidden_data(&mut self, signature: &TypeSignature, span: Span) {
        let name = &signature.name;
        let creates = |method: &&FunctionSignature| method.public && method.receiver.is_none();
        let help = match &**name {
            "bool" => "write `false`".into(),
            "int" | "num" => "write `0`".into(),
            "float" => "write `0.0f`".into(),
            "str" => "write `\"\"`".into(),
            "bytes" => "write `b\"\"`".into(),
            "List" => "write `[]`".into(),
            "Map" => "write `[:]`".into(),
            "Task" => "call `spawn`".into(),
            _ => match signature.methods.iter().find(creates) {
                Some(method) => format!("call `{name}::{}`", method.name),
                None => "call a function that gives one".into(),
            },
        };
        let message =
            format!("`{name}` has no fields to set, so a literal cannot make a value of it");
        self.report(Diagnostic::new("E0445", span, message).help(help));
    }

    fn record_values(
        &mut self,
        name: &str,
        record: &Record,
        args: &[Type],
        fields: &'a [ast::FieldInit],
        has_spread: bool,
        span: Span,
    ) -> (Vec<(u32, hir::Expr)>, Vec<bool>) {
        let declared = record.fields;
        let mut values = Vec::with_capacity(fields.len());
        let mut given = vec![false; declared.len()];
        for field in fields {
            let Some(&index) = record.positions.get(&*field.name.text) else {
                self.unknown_field(&field.name, declared);
                continue;
            };
            if std::mem::replace(&mut given[index], true) {
                let message = format!("the field `{}` is already set", field.name.text);
                self.report(Diagnostic::new("E0415", field.name.span, message));
            }
            let ty = declared[index].ty.substitute(args, None);
            let value = match &field.value {
                Some(value) => self.expect(value, &ty),
                None => {
                    let value = self.name_value(&field.name);
                    self.coerce(value, &ty)
                }
            };
            values.push((index as u32, value));
        }
        if !has_spread {
            self.check_missing_fields(name, declared, &given, span);
        }
        (values, given)
    }

    fn check_missing_fields(
        &mut self,
        name: &str,
        declared: &[FieldSignature],
        given: &[bool],
        span: Span,
    ) {
        let missing: Vec<_> = declared
            .iter()
            .zip(given)
            .filter_map(|(field, set)| (!field.has_default && !set).then_some(field))
            .collect();
        if !missing.is_empty() {
            let names: Vec<_> = missing.iter().map(|field| format!("`{}`", field.name)).collect();
            let message = format!("`{name}` needs a value for {}", names.join(", "));
            let example: Vec<_> =
                missing.iter().map(|field| format!("{}: ...", field.name)).collect();
            let help = format!("add `{}`", example.join(", "));
            self.report(Diagnostic::new("E0416", span, message).help(help));
        }
    }

    /// Reports private fields of a type from another module.
    pub(super) fn check_field_access<'n>(
        &mut self,
        item: crate::resolve::ItemId,
        record: &Record,
        names: impl Iterator<Item = &'n ast::Name>,
    ) {
        if self.shared.program.sees_private(self.module, item.module) {
            return;
        }
        for name in names {
            if let Some(&index) = record.positions.get(&*name.text)
                && !record.fields[index].public
            {
                let message = format!("the field `{}` is private", name.text);
                let help = "write `pub` before its declaration, or use a method of the type";
                self.report(Diagnostic::new("E0202", name.span, message).help(help));
            }
        }
    }

    // Operators

    fn unary(&mut self, operator: ast::UnaryOp, operand: &'a ast::Expr, span: Span) -> hir::Expr {
        if operator == ast::UnaryOp::Not {
            let bool = self.bool();
            let value = Box::new(self.expect(operand, &bool));
            return hir::Expr { kind: ExprKind::Not(value), ty: bool, span };
        }
        let value = self.infer(operand, Want::Any);
        let ty = self.inference.shallow(&value.ty).clone();
        if ty != Type::Unknown && !self.is_number(&ty) {
            let message = format!("`-` needs a number, found `{}`", self.show(&ty));
            self.report(Diagnostic::new("E0412", span, message));
            return self.invalid(span);
        }
        hir::Expr { kind: ExprKind::Negate(Box::new(value)), ty, span }
    }

    fn is_number(&self, ty: &Type) -> bool {
        let builtin = self.builtin();
        [builtin.int, builtin.num, builtin.float].iter().any(|item| self.is(ty, *item))
    }

    fn binary(
        &mut self,
        operator: BinaryOp,
        left: &'a ast::Expr,
        right: &'a ast::Expr,
        span: Span,
    ) -> hir::Expr {
        if let BinaryOp::And | BinaryOp::Or = operator {
            let bool = self.bool();
            let left = Box::new(self.expect(left, &bool));
            let right = Box::new(self.expect(right, &bool));
            return hir::Expr { kind: ExprKind::Binary { operator, left, right }, ty: bool, span };
        }
        // A literal takes its type from the other side.
        let is_literal = |side: &ast::Expr| {
            matches!(side.kind, ast::ExprKind::List(_) | ast::ExprKind::Tuple(_))
        };
        let (left, right) = if is_literal(left) && !is_literal(right) {
            let (right, left) = self.guided(right, left);
            (left, right)
        } else {
            self.guided(left, right)
        };
        let Some((left, right, ty)) = self.operands(operator, left, right, span) else {
            return self.invalid(span);
        };
        let kind = ExprKind::Binary { operator, left: Box::new(left), right: Box::new(right) };
        hir::Expr { kind, ty, span }
    }

    /// The types of two operands, where the first one says what the second one is.
    fn guided(&mut self, first: &'a ast::Expr, second: &'a ast::Expr) -> (hir::Expr, hir::Expr) {
        let first = self.infer(first, Want::Any);
        // An int in a tuple or a list becomes a num, as in `sums == [(1, 2)]`, and an error becomes
        // one of several, as in `read() == Err(NotFound {})`.
        let guide = self.inference.resolve(&first.ty);
        let has_num = !self.is_number(&guide) && guide.any(&|ty| self.is(ty, self.builtin().num));
        let is_guide =
            has_num || guide.any(&|ty| matches!(ty, Type::Fallible { .. } | Type::Union(_)));
        let second = self.infer(second, if is_guide { Want::Type(&guide) } else { Want::Any });
        (first, second)
    }

    /// Gives both operands one type, and returns the type of the result.
    fn operands(
        &mut self,
        operator: BinaryOp,
        left: hir::Expr,
        right: hir::Expr,
        span: Span,
    ) -> Option<(hir::Expr, hir::Expr, Type)> {
        let (int, num) = (self.builtin().int, self.builtin().num);
        // `/` on two int values is exact, so both become num.
        let divides = operator == BinaryOp::Div;
        let promote = |checker: &Self, value: hir::Expr, other: &Type| {
            let exact = checker.is(other, num) || (divides && checker.is(other, int));
            if checker.is(&value.ty, int) && exact {
                let num = checker.num();
                return checker.convert(Conversion::IntToNum, value, num);
            }
            value
        };
        let types = (left.ty.clone(), right.ty.clone());
        let spans = [left.span, right.span];
        let left = promote(self, left, &types.1);
        let right = promote(self, right, &types.0);
        let (a, b) =
            (self.inference.shallow(&left.ty).clone(), self.inference.shallow(&right.ty).clone());
        if a == Type::Unknown || b == Type::Unknown {
            return None;
        }
        let is_equality = matches!(operator, BinaryOp::Eq | BinaryOp::NotEq);
        let (left, right) = match (&a, &b) {
            // One error of the union, as in `failure == NotFound {}`.
            (Type::Union(all), Type::Named(_)) if is_equality && self.has_error(all, &b) => {
                (left, self.convert(Conversion::Widen, right, a.clone()))
            }
            (Type::Named(_), Type::Union(all)) if is_equality && self.has_error(all, &a) => {
                (self.convert(Conversion::Widen, left, b), right)
            }
            _ if self.inference.unify(&a, &b) => (left, right),
            _ => {
                self.operand_mismatch(operator, [&a, &b], spans, span);
                return None;
            }
        };
        let ty = self.inference.resolve(&left.ty);
        if let Type::Variable(_) = ty {
            let message =
                format!("the types of the operands of `{}` are not known", operator.text());
            let help = "write the type of a closure parameter: `(a: int, b: int) => a + b`";
            self.report(Diagnostic::new("E0403", span, message).help(help));
            return None;
        }
        let result = self.operator_result(operator, &ty, span)?;
        Some((left, right, result))
    }

    fn operator_result(&mut self, operator: BinaryOp, ty: &Type, span: Span) -> Option<Type> {
        let builtin = self.builtin();
        let supported = match operator {
            BinaryOp::Eq | BinaryOp::NotEq => {
                if !matches!(ty, Type::Function { .. }) {
                    return Some(self.bool());
                }
                false
            }
            BinaryOp::Less | BinaryOp::LessEq | BinaryOp::Greater | BinaryOp::GreaterEq => {
                if !self.is(ty, builtin.float) {
                    self.require(ty, Named { item: builtin.ord, args: [].into() }, span);
                }
                return Some(self.bool());
            }
            BinaryOp::Add => {
                let joined = [builtin.str, builtin.bytes, builtin.list];
                self.is_number(ty) || joined.iter().any(|item| self.is(ty, *item))
            }
            _ => self.is_number(ty),
        };
        if supported {
            return Some(ty.clone());
        }
        let message = format!("`{}` does not work on `{}`", operator.text(), self.show(ty));
        let error = Diagnostic::new("E0412", span, message);
        self.report(match ty {
            Type::Fallible { .. } => error.help(HANDLE_FIRST),
            _ if operator == BinaryOp::Add => {
                error.help("`+` joins numbers, `str`, `bytes` and lists")
            }
            _ => error.help(format!("`{}` needs numbers", operator.text())),
        });
        None
    }

    fn operand_mismatch(
        &mut self,
        operator: BinaryOp,
        [left, right]: [&Type; 2],
        operands: [Span; 2],
        span: Span,
    ) {
        let (left_text, right_text) = (self.show(left), self.show(right));
        let message =
            format!("`{}` cannot combine `{left_text}` and `{right_text}`", operator.text());
        let error = Diagnostic::new("E0412", span, message);
        let float = self.builtin().float;
        let has_float = self.is(left, float) || self.is(right, float);
        let is_equality = matches!(operator, BinaryOp::Eq | BinaryOp::NotEq);
        let option = self.builtin().option;
        let is_fallible = |ty: &Type| matches!(ty, Type::Fallible { .. });
        let [first, second] = operands.map(|operand| self.text(operand));
        let asserted = first.strip_prefix("assert(").and_then(|rest| rest.strip_suffix(')'));
        let error = if let Some(condition) = asserted {
            let whole = format!("assert({condition} {} {second})", operator.text());
            error.fix(span, whole)
        } else if is_fallible(left) || is_fallible(right) {
            error.help(HANDLE_FIRST)
        } else if has_float && self.is_number(left) && self.is_number(right) {
            let exact = if self.is(left, float) { operands[1] } else { operands[0] };
            self.with_float(error, exact)
        } else if self.differ_in_float(left, right) {
            error.help("write a literal as `1.0f`, or convert the exact number with `to_float()`")
        } else if is_equality && same_item(left, right) {
            error.help(CONVERT)
        } else if is_equality && (self.is(left, option) || self.is(right, option)) {
            error.help("compare with `Some(value)` or `None`")
        } else if is_equality
            && let Some(variant) = self.first_variant(left).or_else(|| self.first_variant(right))
        {
            error.help(format!("compare with a variant, such as `{variant}`"))
        } else if self.is(left, option) || self.is(right, option) {
            error.help("handle `None` first with `match`, `let ... else` or `unwrap_or`")
        } else if !matches!(operator, BinaryOp::Add | BinaryOp::Mul)
            && [left, right].iter().any(|ty| self.is(ty, self.builtin().int))
            && let Some(help) = operands.into_iter().find_map(|operand| self.byte_help(operand))
        {
            error.help(help)
        } else if operator == BinaryOp::Mul
            && [left, right].iter().any(|ty| self.is(ty, self.builtin().str))
        {
            error.help("write `text.repeat(count)`")
        } else if operator == BinaryOp::Add
            && (self.is(left, self.builtin().str) || self.is(right, self.builtin().str))
        {
            error.help("build text with an interpolation: `\"{first}{second}\"`")
        } else {
            error.help(CONVERT)
        };
        self.report(error);
    }

    /// Whether one type has a `float` where the other one has an exact number.
    fn differ_in_float(&self, left: &Type, right: &Type) -> bool {
        let float = self.builtin().float;
        let (left, right) = (self.inference.shallow(left), self.inference.shallow(right));
        let parts = match (left, right) {
            (Type::Named(a), Type::Named(b)) if a.item == b.item => (&a.args, &b.args),
            (Type::Tuple(a), Type::Tuple(b)) => (a, b),
            _ => {
                let is_float = [left, right].map(|ty| self.is(ty, float));
                return is_float[0] != is_float[1] && self.is_number(left) && self.is_number(right);
            }
        };
        parts.0.iter().zip(parts.1.iter()).any(|(a, b)| self.differ_in_float(a, b))
    }

    /// The first variant without fields of an enum, as the source writes it.
    pub(super) fn first_variant(&self, ty: &Type) -> Option<String> {
        let Type::Named(named) = ty else { return None };
        let TypeBody::Enum(variants) = &self.type_signature(named.item)?.body else { return None };
        let (name, _) =
            variants.iter().find(|(_, fields)| matches!(fields, VariantFields::Unit))?;
        Some(format!("{}::{name}", self.show(ty)))
    }

    // Access

    /// The help for the use of a value that can still be an error. A variable gets the error once,
    /// because the correction is where it gets its value.
    pub(super) fn unhandled_help(&mut self, value: &hir::Expr) -> Option<String> {
        if !matches!(self.inference.shallow(&value.ty), Type::Fallible { .. }) {
            return None;
        }
        if let ExprKind::Local(local) = value.kind {
            let local = &mut self.locals[local.0 as usize];
            local.ty = Type::Unknown;
            // A step of a pipe has no name.
            if &*local.name != "_" {
                let name = &local.name;
                return Some(format!(
                    "handle the error where `{name}` gets its value, for example with `?`"
                ));
            }
        }
        Some(HANDLE_FIRST.into())
    }

    fn field(&mut self, value: &'a ast::Expr, name: &'a ast::Name, span: Span) -> hir::Expr {
        if self.refuse_dot_after_type(value, name) {
            return self.invalid(span);
        }
        let value = self.infer(value, Want::Any);
        let ty = self.inference.shallow(&value.ty).clone();
        if ty == Type::Unknown {
            return self.invalid(span);
        }
        if let Type::Named(named) = &ty
            && let Some(signature) = self.type_signature(named.item)
            && let TypeBody::Struct(fields) = &signature.body
        {
            let record = &self.shared.records[&(named.item, None)];
            if let Some(&index) = record.positions.get(&*name.text) {
                self.check_field_access(named.item, record, std::iter::once(name));
                let ty = fields[index].ty.substitute(&named.args, None);
                let kind = ExprKind::Field { value: Box::new(value), index: index as u32 };
                return hir::Expr { kind, ty, span };
            }
            let is_known = self.shared.methods.contains_key(&(named.item, &name.text))
                || &*name.text == "await";
            if !is_known && !fields.is_empty() {
                self.unknown_field(name, fields);
                return self.invalid(span);
            }
        }
        if matches!(ty, Type::Variable(_)) && &*name.text != "await" {
            self.report_unknown_type(&value, name.span);
            return self.invalid(span);
        }
        let message = format!("`{}` has no field `{}`", self.show(&ty), name.text);
        let error = Diagnostic::new("E0405", name.span, message);
        let error = match (&ty, self.find_method(&ty, &name.text)) {
            (_, None) if &*name.text == "await" => {
                let message = "there is no async code, so nothing to await";
                Diagnostic::new("E0145", name.span, message).help("remove `.await`")
            }
            (_, Some(method)) => self.method_as_field(error, &value, name, method),
            (Type::Fallible { .. }, _) => match self.unhandled_help(&value) {
                Some(help) => error.help(help),
                None => error,
            },
            (Type::Tuple(_), _) => error.help(TUPLE_ITEMS),
            _ if let Some(habit) = self.method_habit(&ty, name) => match habit {
                Habit::Name(replacement) => match self.find_method(&ty, replacement) {
                    Some(method) => self.method_as_field(error, &value, name, method),
                    None => error,
                },
                Habit::Help(help) => error.help(help),
            },
            _ => match self.method_names(&ty) {
                _ if matches!(ty, Type::Param(_)) => error.help(
                    "a type parameter can be any type; declare a trait with a method that gives the \
                     value, and write the bound `<T: Trait>`",
                ),
                methods if methods.is_empty() => error,
                methods => {
                    error.help(format!("it has only methods: `{}`", methods.join("`, `")))
                }
            },
        };
        self.report(error);
        self.invalid(span)
    }

    fn tuple_field(&mut self, value: &'a ast::Expr, index: Span, span: Span) -> hir::Expr {
        let value = self.infer(value, Want::Any);
        let ty = self.inference.shallow(&value.ty).clone();
        let position: Option<usize> = self.text(index).parse().ok();
        if let Type::Tuple(items) = &ty
            && let Some(position) = position
            && let Some(item) = items.get(position)
        {
            let ty = item.clone();
            let kind = ExprKind::Field { value: Box::new(value), index: position as u32 };
            return hir::Expr { kind, ty, span };
        }
        if let Type::Variable(_) = ty {
            self.report_unknown_type(&value, index);
        } else if ty != Type::Unknown {
            let message = format!("`{}` has no part `{}`", self.show(&ty), self.text(index));
            let help = self.help_for_part(&ty);
            self.report(Diagnostic::new("E0405", index, message).help(help));
        }
        self.invalid(span)
    }

    fn help_for_part(&self, ty: &Type) -> String {
        if let Type::Tuple(items) = ty {
            return format!("it has {} parts, and the first is `.0`", items.len());
        }
        if let Type::Named(named) = ty
            && let Some(TypeBody::Struct(fields)) =
                self.type_signature(named.item).map(|it| &it.body)
            && !fields.is_empty()
        {
            let names: Vec<&str> = fields.iter().map(|field| &*field.name).collect();
            return format!("only a tuple has numbers; the fields are `{}`", names.join("`, `"));
        }
        "only a tuple has parts with numbers".into()
    }

    /// `..end` starts at 0. Only `slice` knows the end of `start..`.
    fn range(
        &mut self,
        start: Option<&'a ast::Expr>,
        end: Option<&'a ast::Expr>,
        inclusive: bool,
        span: Span,
    ) -> hir::Expr {
        let int = self.int();
        let without = |kind| hir::Expr { kind, ty: int.clone(), span };
        if end.is_none() && self.sliced != Some(span) {
            let message = "a range without an end is only for `slice`, as in `items.slice(2..)`";
            let help =
                "write the end, for example `0..items.len()`; to count without an end, use `loop`";
            self.report(Diagnostic::new("E0413", span, message).help(help));
            return self.invalid(span);
        }
        let (start, end) = match (start, end) {
            (None, Some(end)) => {
                let end = self.infer(end, Want::Type(&int));
                if self.is(&end.ty, self.builtin().list) {
                    let error = Diagnostic::new("E0150", span, "a list has no spread");
                    self.report(error.help("add the lists: `[first] + others`"));
                    return self.invalid(span);
                }
                (None, Some(self.coerce(end, &int)))
            }
            (start, end) => {
                let start = start.map(|start| self.expect(start, &int));
                (start, end.map(|end| self.expect(end, &int)))
            }
        };
        let zero = || without(ExprKind::Literal(literal::constant(Literal::Int, "0")));
        let start = start.unwrap_or_else(zero);
        let end = end.unwrap_or_else(|| without(ExprKind::Length));
        let kind = ExprKind::Range { start: Box::new(start), end: Box::new(end), inclusive };
        hir::Expr { kind, ty: self.plain(self.builtin().range), span }
    }

    /// Habit of other languages: `list[1..3]`, `list[-1]`.
    fn wrong_index(&self, value: Span, index: &ast::Expr, span: Span) -> Option<Diagnostic> {
        let value = self.text(value);
        match &index.kind {
            ast::ExprKind::Range { .. } => {
                let error = Diagnostic::new("E0417", span, "`[index]` gives one item, not a part");
                Some(error.fix(span, format!("{value}.slice({})", self.text(index.span))))
            }
            ast::ExprKind::Unary { operator: ast::UnaryOp::Negate, operand }
                if matches!(operand.kind, ast::ExprKind::Literal(_)) =>
            {
                let error = Diagnostic::new("E0417", index.span, "an index is not negative");
                Some(error.help("count from the end: `value[value.len() - 1]` is the last item"))
            }
            _ => None,
        }
    }

    fn index(&mut self, value: &'a ast::Expr, index: &'a ast::Expr, span: Span) -> hir::Expr {
        let value_span = value.span;
        let value = self.infer(value, Want::Any);
        let ty = self.inference.shallow(&value.ty).clone();
        let builtin = self.builtin();
        let (key, item) = match &ty {
            Type::Named(named) if named.item == builtin.list => (self.int(), named.args[0].clone()),
            Type::Named(named) if named.item == builtin.map => {
                (named.args[0].clone(), named.args[1].clone())
            }
            Type::Named(named) if named.item == builtin.bytes => (self.int(), self.int()),
            _ => {
                // The error below changes it to a `slice`.
                self.sliced = Some(index.span);
                self.infer(index, Want::Any);
                let part = self.wrong_index(value_span, index, span);
                if self.is(&ty, builtin.str)
                    && let Some(error) = part.filter(|error| error.fix.is_some())
                {
                    self.report(error);
                } else if ty != Type::Unknown {
                    let message = format!("`{}` has no `[index]`", self.show(&ty));
                    let error = Diagnostic::new("E0417", span, message);
                    let unhandled = self.unhandled_help(&value);
                    self.report(if let Some(help) = unhandled {
                        error.help(help)
                    } else if self.is(&ty, builtin.str) {
                        error.help("`text.char_at(index)` gives an `Option<str>`; `text.byte_at(index)` gives an `Option<int>`")
                    } else if self.is(&ty, builtin.option) {
                        error
                            .help("handle `None` first with `match`, `let ... else` or `unwrap_or`")
                    } else if matches!(ty, Type::Tuple(_)) {
                        error.help(TUPLE_ITEMS)
                    } else {
                        error
                    });
                }
                return self.invalid(span);
            }
        };
        let is_map = matches!(&ty, Type::Named(named) if named.item == builtin.map);
        if !is_map && let Some(error) = self.wrong_index(value_span, index, span) {
            self.report(error);
            return self.invalid(span);
        }
        let index = Box::new(self.expect(index, &key));
        hir::Expr { kind: ExprKind::Index { value: Box::new(value), index }, ty: item, span }
    }

    // Control flow

    /// The value goes into a hidden local, so it is evaluated before the rest of the step.
    fn pipe(
        &mut self,
        value: &'a ast::Expr,
        step: &'a ast::Expr,
        span: Span,
        want: Want,
    ) -> hir::Expr {
        self.scoped(|checker| {
            let value = checker.infer(value, Want::Any);
            let local = checker.declare("_", value.ty.clone(), false, value.span);
            checker.holes.push(local);
            let step = checker.infer(step, want);
            checker.holes.pop();
            let kind = hir::PatternKind::Binding(local);
            let pattern = hir::Pattern { kind, ty: value.ty.clone(), span: value.span };
            let ty = step.ty.clone();
            let statements = vec![Statement::Let { pattern, value, otherwise: None }];
            let kind = ExprKind::Block { statements, value: Some(Box::new(step)) };
            hir::Expr { kind, ty, span }
        })
    }

    /// What to write for `?` on an `Option`, by the result of the function.
    fn help_for_none(&self) -> &'static str {
        if self.is_test && self.depth == 0 {
            return "a test fails with `let Some(x) = value else { panic(\"no value\") };`";
        }
        match self.inference.resolve(&self.result) {
            Type::Fallible { value, .. } if self.is(&value, self.builtin().option) => {
                "return early with `let Some(x) = value else { return None; };`, or give `None` an error: `value.or_error(MyError { ... })?`"
            }
            Type::Fallible { .. } => "give `None` an error: `value.or_error(MyError { ... })?`",
            _ if self.depth > 0 => {
                "`?` leaves only the closure: use a `for` loop to leave the function, or another value: `value.unwrap_or(other)`"
            }
            result if result == Type::unit() => {
                "return early with `let Some(x) = value else { return; };`"
            }
            _ => {
                "return early with `let Some(x) = value else { return other; };`, or use another value: `value.unwrap_or(other)`"
            }
        }
    }

    fn item_of_option(&self, ty: &Type) -> Option<Type> {
        match ty {
            Type::Named(option) if option.item == self.builtin().option => {
                Some(option.args[0].clone())
            }
            _ => None,
        }
    }

    /// Whether the function, or the closure, has an `Option` as its result.
    fn gives_option(&self) -> bool {
        self.item_of_option(&self.inference.resolve(&self.result)).is_some()
    }

    /// `value?` is `let Some(item) = value else { return None; };` with a hidden name.
    fn try_option(&mut self, value: hir::Expr, item: Type, span: Span) -> hir::Expr {
        if !self.require_body("?", span) {
            return self.invalid(span);
        }
        let none =
            ExprKind::Variant { item: self.builtin().option, variant: NONE, fields: Vec::new() };
        let none = hir::Expr { kind: none, ty: self.result.clone(), span };
        let leave = ExprKind::Return(Some(Box::new(none)));
        let leave = hir::Expr { kind: leave, ty: self.never(), span };
        self.scoped(|checker| {
            let local = checker.declare("_", item.clone(), false, span);
            let binding = hir::PatternKind::Binding(local);
            let binding = hir::Pattern { kind: binding, ty: item.clone(), span };
            let kind = hir::PatternKind::Variant { variant: SOME, fields: vec![binding] };
            let pattern = hir::Pattern { kind, ty: value.ty.clone(), span };
            let statements = vec![Statement::Let { pattern, value, otherwise: Some(leave) }];
            let found = hir::Expr { kind: ExprKind::Local(local), ty: item.clone(), span };
            let kind = ExprKind::Block { statements, value: Some(Box::new(found)) };
            hir::Expr { kind, ty: item, span }
        })
    }

    fn try_value(&mut self, value: &'a ast::Expr, span: Span) -> hir::Expr {
        let value = self.infer(value, Want::Any);
        let found = self.inference.resolve(&value.ty);
        let Type::Fallible { value: ok, errors } = &found else {
            if let Some(item) = self.item_of_option(&found)
                && self.gives_option()
            {
                return self.try_option(value, item, span);
            }
            if self.item_of_option(&found).is_some() {
                let place = if self.depth > 0 { "closure" } else { "function" };
                let message =
                    format!("`?` gives `None` to the caller, so the {place} must give an `Option`");
                let error = Diagnostic::new("E0418", span, message);
                self.report(error.help(self.help_for_none()));
            } else if found != Type::Unknown {
                let message = format!(
                    "`?` needs a fallible value or an `Option`, found `{}`",
                    self.show(&found)
                );
                self.report(Diagnostic::new("E0418", span, message).help("remove the `?`"));
            }
            return self.invalid(span);
        };
        if !self.require_body("?", span) {
            return self.invalid(span);
        }
        let result = self.inference.shallow(&self.result.clone()).clone();
        let (declared_value, declared) = match &result {
            Type::Fallible { value, errors } => (Type::clone(value), errors.to_vec()),
            other => (other.clone(), Vec::new()),
        };
        let accepts_all = self.is_test && self.depth == 0;
        if result != Type::Unknown && !accepts_all && !self.widens(errors, &declared) {
            let place = match &declared_value {
                Type::Variable(_) if self.depth > 0 => "the result of the closure".into(),
                _ => format!("the result type `{}`", self.show(&result)),
            };
            let all = Type::fallible(declared_value, [&declared[..], errors].concat());
            let message = format!(
                "`?` returns `{}`, which {place} does not have",
                self.show(&Type::union(errors.to_vec())),
            );
            let help = if self.depth == 0 {
                format!("{}, or handle the error", self.declare_errors(errors, &declared, &all))
            } else {
                "handle the error in the closure with `match` or `unwrap_or`, use a `for` loop in place of the closure, or move the body to a function that declares the error".into()
            };
            self.report(Diagnostic::new("E0411", span, message).help(help));
        }
        hir::Expr { ty: Type::clone(ok), kind: ExprKind::Try(Box::new(value)), span }
    }

    fn closure(
        &mut self,
        params: &'a [ast::ClosureParam],
        body: &'a ast::Expr,
        fallible: Option<Type>,
        span: Span,
        want: Want,
    ) -> (ExprKind, Type) {
        let wanted = match want.plain(self) {
            Some(Type::Function { params: wanted, result }) => Some((wanted, result)),
            _ => None,
        };
        // After a wrong count, the closure still has the wanted type, so there is one error.
        let is_stray = matches!(want.plain(self), Some(Type::Unknown));
        let hints = match &wanted {
            Some((wanted, _)) if wanted.len() != params.len() => {
                self.wrong_parameter_count(params, wanted, span)
            }
            Some((wanted, _)) => wanted.to_vec(),
            None if is_stray => vec![Type::Unknown; params.len()],
            None => params.iter().map(|_| self.inference.fresh()).collect(),
        };
        self.depth += 1;
        self.scopes.push(Default::default());
        let (locals, types, parts) = self.closure_params(params, hints);
        let mut result = match &wanted {
            Some((_, result)) => Type::clone(result),
            None => fallible.unwrap_or_else(|| self.inference.fresh()),
        };
        let outer_result = std::mem::replace(&mut self.result, result.clone());
        let outer_loops = std::mem::take(&mut self.loops);
        let errors = self.open_errors_of(&result);
        self.open_errors.extend(errors);
        let body = Box::new(self.expect(body, &result));
        if let Some(errors) = errors {
            self.open_errors.pop();
            // A closure without errors: the variable stands for no error.
            if self.inference.variable(&Type::Variable(errors), &[]).is_some() {
                self.inference.unify(&Type::Variable(errors), &Type::Union([].into()));
                if wanted.is_none() {
                    // Each `?` was wrong, and has its error.
                    result = Type::Unknown;
                }
            }
        }
        match self.inference.shallow(&result).clone() {
            Type::Variable(_) => {
                self.inference.unify(&result, &body.ty);
            }
            // A body that never ends decides no value type, and nothing after it can.
            Type::Fallible { value, .. } if self.is_never(&body.ty) => {
                if let Type::Variable(_) = self.inference.shallow(&value).clone() {
                    self.inference.unify(&value, &body.ty);
                }
            }
            _ => {}
        }
        self.loops = outer_loops;
        self.result = outer_result;
        self.scopes.pop();
        self.depth -= 1;
        let params = match wanted {
            Some((wanted, _)) if wanted.len() != types.len() => wanted,
            _ => types.into(),
        };
        let ty = Type::Function { params, result: Arc::new(result) };
        if parts.is_empty() {
            return (ExprKind::Closure { params: locals, body }, ty);
        }
        let (body_type, span) = (body.ty.clone(), body.span);
        let kind = ExprKind::Block { statements: parts, value: Some(body) };
        let body = Box::new(hir::Expr { kind, ty: body_type, span });
        (ExprKind::Closure { params: locals, body }, ty)
    }

    /// Declares the parameters. The statements take tuples apart.
    fn closure_params(
        &mut self,
        params: &'a [ast::ClosureParam],
        hints: Vec<Type>,
    ) -> (Vec<LocalId>, Vec<Type>, Vec<Statement>) {
        let mut types = Vec::new();
        let mut locals = Vec::new();
        let mut tuples = Vec::new();
        for (param, hint) in params.iter().zip(hints) {
            let ty = match &param.ty {
                Some(written) => {
                    let ty = self.written(written);
                    if !self.inference.unify(&ty, &hint) {
                        self.mismatch(&ty, &hint, written.span);
                    }
                    ty
                }
                None => self.inference.shallow(&hint).clone(),
            };
            let span = param.pattern.span;
            let name = match &param.pattern.kind {
                ast::PatternKind::Binding { name, .. } => &*name.text,
                _ => "_",
            };
            let local = self.declare(name, ty.clone(), false, span);
            if let ast::PatternKind::Group(_) = param.pattern.kind {
                tuples.push((&param.pattern, local));
            }
            locals.push(local);
            types.push(ty);
        }
        let parts = tuples.into_iter().map(|(pattern, local)| self.take_apart(pattern, local));
        let parts = parts.collect();
        (locals, types, parts)
    }

    /// `((a, b)) => ...` is a closure with a hidden parameter that starts with `let (a, b) = ...`.
    fn take_apart(&mut self, pattern: &'a ast::Pattern, local: LocalId) -> Statement {
        let ty = self.locals[local.0 as usize].ty.clone();
        let value = hir::Expr { kind: ExprKind::Local(local), ty: ty.clone(), span: pattern.span };
        let pattern = self.pattern(pattern, &ty, false);
        self.check_always_matches(&pattern);
        Statement::Let { pattern, value, otherwise: None }
    }

    /// Reports the wrong count and gives the most likely types of the parameters.
    fn wrong_parameter_count(
        &mut self,
        params: &'a [ast::ClosureParam],
        wanted: &[Type],
        closure: Span,
    ) -> Vec<Type> {
        let plural = |count: usize| if count == 1 { "" } else { "s" };
        let (found, count) = (params.len(), wanted.len());
        let types: Vec<_> = wanted.iter().map(|ty| format!("`{}`", self.show(ty))).collect();
        let message = format!(
            "this closure has {found} parameter{}, but gets {count} value{}{}{}",
            plural(found),
            plural(count),
            if types.is_empty() { "" } else { ": " },
            types.join(", ")
        );
        let unknown = vec![Type::Unknown; found];
        let (Some(first), Some(last)) = (params.first(), params.last()) else {
            self.report(Diagnostic::new("E0406", closure, message));
            return unknown;
        };
        let end = last.ty.as_ref().map_or(last.pattern.span, |ty| ty.span);
        let span = first.pattern.span.to(end);
        let error = Diagnostic::new("E0406", span, message);
        let single = wanted.first().map(|ty| self.inference.shallow(ty).clone());
        if let (1, Some(Type::Tuple(parts))) = (count, single)
            && parts.len() == found
            && params.iter().all(|param| param.ty.is_none())
        {
            self.report(error.fix(span, format!("({})", span.text(self.source))));
            return parts.to_vec();
        }
        self.report(error);
        unknown
    }

    /// The variable for all errors of a closure with this result, such as `E` in `T ! E`.
    fn open_errors_of(&self, result: &Type) -> Option<u32> {
        let Type::Fallible { errors, .. } = self.inference.shallow(result).clone() else {
            return None;
        };
        errors.iter().find_map(|error| self.inference.variable(error, &[]))
    }

    pub(super) fn block_as(&mut self, block: &'a ast::Block, ty: &Type) -> hir::Expr {
        let value = self.block(block, Want::Type(ty));
        self.coerce(value, ty)
    }

    fn block(&mut self, block: &'a ast::Block, want: Want) -> hir::Expr {
        self.scoped(|checker| {
            let mut statements = Vec::new();
            let mut ends = false;
            for statement in &block.statements {
                let (statement, never) = checker.statement(statement);
                statements.push(statement);
                ends |= never;
            }
            let value = block.value.as_deref().map(|value| Box::new(checker.branch(value, want)));
            let ty = match &value {
                _ if ends => checker.never(),
                Some(value) => value.ty.clone(),
                None => Type::unit(),
            };
            // The end of the block is where a missing value belongs.
            let end = block.span.end as usize;
            let span = if value.is_none() { Span::new(end - 1, end) } else { block.span };
            hir::Expr { kind: ExprKind::Block { statements, value }, ty, span }
        })
    }

    /// One of several ways to the same place.
    fn branch(&mut self, expr: &'a ast::Expr, want: Want) -> hir::Expr {
        match want {
            Want::Any => self.infer(expr, want),
            Want::Type(ty) => self.expect(expr, ty),
            Want::Discard => {
                let errors = self.errors.len();
                let value = self.infer(expr, want);
                self.reject_fallible(&value);
                if self.errors.len() == errors {
                    self.reject_lost_value(&value);
                }
                value
            }
        }
    }

    /// The type of an `if` or `match`, and its branches converted to it.
    fn join(&mut self, branches: Vec<hir::Expr>, want: Want) -> (Vec<hir::Expr>, Type) {
        if branches.iter().all(|branch| self.is_never(&branch.ty)) {
            return (branches, self.never());
        }
        match want {
            Want::Discard => (branches, Type::unit()),
            // A block branch without a value is not converted yet.
            Want::Type(ty) => {
                let ty = ty.clone();
                (branches.into_iter().map(|branch| self.coerce(branch, &ty)).collect(), ty)
            }
            Want::Any => {
                let ty = self.common_type(&branches);
                (branches.into_iter().map(|branch| self.coerce(branch, &ty)).collect(), ty)
            }
        }
    }

    fn condition(&mut self, condition: &'a ast::Condition) -> hir::Condition {
        match condition {
            ast::Condition::Value(value) => {
                let bool = self.bool();
                hir::Condition::Value(self.expect(value, &bool))
            }
            ast::Condition::Let { pattern, value, in_place } => {
                let value = self.matched_value(value, *in_place);
                let pattern = self.matched_pattern(pattern, &value, *in_place);
                hir::Condition::Let { pattern, value: Box::new(value), in_place: *in_place }
            }
            ast::Condition::And(left, right) => {
                let left = Box::new(self.condition(left));
                hir::Condition::And(left, Box::new(self.condition(right)))
            }
        }
    }

    fn if_expr(
        &mut self,
        condition: &'a ast::Condition,
        then: &'a ast::Block,
        otherwise: Option<&'a ast::Expr>,
        span: Span,
        want: Want,
    ) -> hir::Expr {
        let (condition, then) = self.scoped(|checker| {
            let condition = Box::new(checker.condition(condition));
            let then = match otherwise {
                None => checker.block_without_else(then, want),
                Some(_) => checker.block(then, want),
            };
            (condition, then)
        });
        let Some(otherwise) = otherwise else {
            // After an error in the block, the whole `if` must not give a second one.
            let ty = if then.ty == Type::Unknown { Type::Unknown } else { Type::unit() };
            let kind = ExprKind::If { condition, then: Box::new(then), otherwise: None };
            return hir::Expr { kind, ty, span };
        };
        let otherwise = self.infer(otherwise, want);
        let (mut branches, ty) = self.join(vec![then, otherwise], want);
        let otherwise = branches.pop().map(Box::new);
        let then = Box::new(branches.pop().expect("there are two branches"));
        hir::Expr { kind: ExprKind::If { condition, then, otherwise }, ty, span }
    }

    /// The block of an `if` without `else`, which has no value.
    fn block_without_else(&mut self, block: &'a ast::Block, want: Want) -> hir::Expr {
        if let Want::Discard = want {
            return self.block(block, want);
        }
        let then = self.block(block, Want::Any);
        let found = self.inference.resolve(&then.ty);
        if matches!(found, Type::Unknown | Type::Variable(_) | Type::Fallible { .. })
            || self.is_never(&found)
            || found == Type::unit()
        {
            return self.coerce(then, &Type::unit());
        }
        let message = format!("this `if` has the value `{}`, but no `else`", self.show(&found));
        let help = "add `else { ... }` with the other value, or end the last line with `;`";
        self.report(Diagnostic::new("E0401", then.span, message).help(help));
        self.invalid(then.span)
    }

    fn match_expr(
        &mut self,
        (value, in_place): (&'a ast::Expr, bool),
        arms: &'a [ast::Arm],
        span: Span,
        want: Want,
    ) -> hir::Expr {
        let value = self.matched_value(value, in_place);
        let mut heads = Vec::new();
        let mut bodies = Vec::new();
        for arm in arms {
            let (pattern, guard, body) = self.scoped(|checker| {
                let pattern = checker.matched_pattern(&arm.pattern, &value, in_place);
                let guard = checker.guard(arm, &value, in_place);
                (pattern, guard, checker.branch(&arm.body, want))
            });
            heads.push((pattern, guard));
            bodies.push(body);
        }
        // One wrong pattern must not give a second error about the arms.
        let is_wrong = self.errors.iter().any(|error| {
            heads
                .iter()
                .any(|(p, _)| p.span.start <= error.span.start && error.span.end <= p.span.end)
        });
        if !is_wrong && *self.inference.shallow(&value.ty) != Type::Unknown {
            let rows: Vec<_> = heads.iter().map(|(p, guard)| (p, guard.is_some())).collect();
            self.check_arms(&rows, &value.ty, value.span);
        }
        let (bodies, ty) = self.join(bodies, want);
        let arms = heads.into_iter().zip(bodies);
        let arms = arms.map(|((pattern, guard), body)| hir::Arm { pattern, guard, body }).collect();
        hir::Expr { kind: ExprKind::Match { value: Box::new(value), in_place, arms }, ty, span }
    }

    fn guard(&mut self, arm: &'a ast::Arm, value: &hir::Expr, in_place: bool) -> Option<hir::Expr> {
        let guard = arm.guard.as_ref()?;
        let bool = self.bool();
        if !in_place {
            return Some(self.expect(guard, &bool));
        }
        // A change here could give a value that no later arm covers.
        let outer = self.in_place.len();
        if let Some(variable) = place_variable(value) {
            self.in_place.push(InPlace { variable, part: None });
        }
        self.set_parts_mutable(false);
        let guard = self.expect(guard, &bool);
        self.set_parts_mutable(true);
        self.in_place.truncate(outer);
        Some(guard)
    }

    /// Changes the variables of the innermost scope, which are those of a pattern.
    fn set_parts_mutable(&mut self, mutable: bool) {
        for (_, part) in &self.scopes.last().expect("a scope is open").bindings {
            self.locals[part.0 as usize].mutable = mutable;
        }
    }

    fn matched_value(&mut self, value: &'a ast::Expr, in_place: bool) -> hir::Expr {
        let value = self.infer(value, Want::Any);
        if in_place {
            self.check_mutable(&value);
        }
        value
    }

    /// Checks a pattern. With `in_place`, its variables are parts of the value, so the variable with
    /// the value cannot be used in this scope.
    fn matched_pattern(
        &mut self,
        pattern: &'a ast::Pattern,
        value: &hir::Expr,
        in_place: bool,
    ) -> hir::Pattern {
        let first = self.locals.len();
        let pattern = self.pattern(pattern, &value.ty, in_place);
        if !in_place {
            self.matched.extend((first..self.locals.len()).map(|index| LocalId(index as u32)));
        }
        if in_place
            && let Some(part) = self.locals.get(first)
            && let Some(variable) = place_variable(value)
        {
            self.in_place.push(InPlace { variable, part: Some(part.name.clone()) });
        }
        pattern
    }

    /// Reports the use of a variable while a pattern changes a part of it.
    pub(super) fn check_not_in_place(&mut self, local: LocalId, span: Span) {
        let Some(place) = self.in_place.iter().find(|place| place.variable == local) else {
            return;
        };
        let name = &self.locals[local.0 as usize].name;
        let message = match &place.part {
            Some(part) => format!("`{name}` cannot be used while `{part}` is a part of it"),
            None => format!("a guard of `match mut` cannot use `{name}`"),
        };
        let help = format!("read what you need from `{name}` before the pattern, or use it after");
        self.report(Diagnostic::new("E0435", span, message).help(help));
    }

    fn loop_body(&mut self, body: &'a ast::Block) -> hir::Expr {
        self.loops.push(LoopContext { result: None, has_value: false });
        let body = self.block(body, Want::Discard);
        self.loops.pop();
        body
    }

    fn for_loop(
        &mut self,
        pattern: &'a ast::Pattern,
        values: &'a ast::Expr,
        body: &'a ast::Block,
    ) -> (ExprKind, Type) {
        let values = self.infer(values, Want::Any);
        let ty = self.inference.resolve(&values.ty);
        let builtin = self.builtin();
        let mut iterate = None;
        let item = match &ty {
            Type::Named(named) if [builtin.list, builtin.set].contains(&named.item) => {
                named.args[0].clone()
            }
            Type::Named(named) if named.item == builtin.map => Type::Tuple(named.args.clone()),
            Type::Named(named) if [builtin.range, builtin.bytes].contains(&named.item) => {
                self.int()
            }
            Type::Unknown => Type::Unknown,
            _ => {
                iterate = self.declared_traits(&ty).into_iter().find(|t| t.item == builtin.iterate);
                match &iterate {
                    Some(found) => found.args[0].clone(),
                    None => {
                        self.report_not_iterable(&values, &ty);
                        Type::Unknown
                    }
                }
            }
        };
        let item = self.item_of_loop(pattern, &ty, item);
        self.scoped(|checker| {
            let pattern = checker.pattern(pattern, &item, false);
            checker.check_always_matches(&pattern);
            let body = Box::new(checker.loop_body(body));
            (ExprKind::For { pattern, values: Box::new(values), iterate, body }, Type::unit())
        })
    }

    fn report_not_iterable(&mut self, values: &hir::Expr, ty: &Type) {
        let message = format!("`for` cannot read the values of `{}`", self.show(ty));
        let help = if self.is(ty, self.builtin().str) {
            "use `text.chars()` for characters, `text.lines()` for lines or `text.to_bytes()` for bytes".into()
        } else if let Some(help) = self.unhandled_help(values) {
            help
        } else {
            "use a `List`, `Map`, `Set`, `bytes`, range, or a type that implements `Iterate`".into()
        };
        self.report(Diagnostic::new("E0419", values.span, message).help(help));
    }

    /// The type of the items for the pattern of a loop. Other languages give pairs with an index here.
    fn item_of_loop(&mut self, pattern: &ast::Pattern, values: &Type, item: Type) -> Type {
        let is_pair = matches!(&pattern.kind, ast::PatternKind::Group(names) if names.len() == 2);
        let is_plain = matches!(&item, Type::Named(_));
        if !(is_pair && is_plain && self.is(values, self.builtin().list)) {
            return item;
        }
        let message = format!("the items of the list are `{}`, not pairs", self.show(&item));
        let help = "write `for (index, item) in list.enumerate()`";
        self.report(Diagnostic::new("E0401", pattern.span, message).help(help));
        Type::Unknown
    }

    /// Reports a `return` or a `?` in a place without a function to leave.
    fn require_body(&mut self, word: &str, span: Span) -> bool {
        let Some(place) = self.no_body.filter(|_| self.depth == 0) else { return true };
        let message =
            format!("`{word}` cannot stand in {place}, because there is no function to leave");
        let help = if word == "?" {
            "handle the error with `match` or `unwrap_or`, or move the code to a function"
        } else {
            "write the value as the last expression, or move the code to a function"
        };
        self.report(Diagnostic::new("E0444", span, message).help(help));
        false
    }

    fn return_value(&mut self, value: Option<&'a ast::Expr>, span: Span) -> ExprKind {
        let result = self.result.clone();
        let value = match value {
            Some(value) => self.expect(value, &result),
            None => {
                let unit = hir::Expr { kind: ExprKind::Tuple(Vec::new()), ty: Type::unit(), span };
                self.coerce(unit, &result)
            }
        };
        ExprKind::Return(Some(Box::new(value)))
    }

    fn break_value(&mut self, value: Option<&'a ast::Expr>, span: Span) -> ExprKind {
        if !self.require_loop("break", span) {
            return ExprKind::Invalid;
        }
        let context = self.loops.last().expect("a loop is open");
        let (has_value, known) = (context.has_value, context.result.clone());
        let Some(value) = value else {
            if has_value {
                let known = known.unwrap_or_else(Type::unit);
                if !self.inference.unify(&known, &Type::unit()) {
                    self.mismatch(&Type::unit(), &known, span);
                }
                self.loops.last_mut().expect("a loop is open").result = Some(known);
            }
            return ExprKind::Break(None);
        };
        if !has_value {
            let message = "only `loop` can give a value with `break`";
            let help = "set a `let mut` variable before `break`, or use `loop`";
            self.report(Diagnostic::new("E0428", span, message).help(help));
            return ExprKind::Invalid;
        }
        let value = match &known {
            Some(known) => self.expect(value, known),
            None => self.infer(value, Want::Any),
        };
        let result = known.unwrap_or_else(|| value.ty.clone());
        self.loops.last_mut().expect("a loop is open").result = Some(result);
        ExprKind::Break(Some(Box::new(value)))
    }

    fn require_loop(&mut self, word: &str, span: Span) -> bool {
        if self.loops.is_empty() {
            let error = Diagnostic::new("E0429", span, format!("`{word}` is not in a loop"));
            self.report(error.help("it works only in the body of a `loop`, `while` or `for`"));
        }
        !self.loops.is_empty()
    }

    // Statements

    fn rebind(&mut self, name: &'a ast::Name) -> Statement {
        let span = name.span;
        let value = if let Some(local) = self.local(&name.text) {
            self.check_not_in_place(local, span);
            hir::Expr { kind: ExprKind::Local(local), ty: self.local_type(local), span }
        } else {
            let message = format!("there is no local `{}` to copy", name.text);
            let help = self.ended_variable(&name.text).unwrap_or_else(|| {
                format!("give the new variable a value: `let mut {} = ...;`", name.text)
            });
            self.report(Diagnostic::new("E0152", span, message).help(help));
            self.invalid(span)
        };
        let ty = value.ty.clone();
        let copy = self.declare(&name.text, ty.clone(), true, span);
        let pattern = hir::Pattern { kind: hir::PatternKind::Binding(copy), ty, span };
        Statement::Let { pattern, value, otherwise: None }
    }

    /// Also returns whether the code after the statement cannot be reached.
    fn statement(&mut self, statement: &'a ast::Statement) -> (Statement, bool) {
        match &statement.kind {
            ast::StatementKind::Rebind(name) => (self.rebind(name), false),
            ast::StatementKind::Let { mutable, pattern, ty, value, otherwise } => {
                let value = match ty {
                    Some(ty) => {
                        let ty = self.written(ty);
                        let value = self.expect(value, &ty);
                        hir::Expr { ty, ..value }
                    }
                    None => self.infer(value, Want::Any),
                };
                let otherwise = otherwise.as_ref().map(|block| self.leaving_block(block));
                let ty = value.ty.clone();
                let never = self.is_never(&ty);
                let pattern = self.pattern(pattern, &ty, *mutable);
                if otherwise.is_none() {
                    self.check_always_matches(&pattern);
                }
                (Statement::Let { pattern, value, otherwise }, never)
            }
            ast::StatementKind::Assign { place, operator, value } => {
                (self.assign(place, *operator, value, statement.span), false)
            }
            ast::StatementKind::Expr { value, .. } => {
                self.reject_err_statement(value);
                let value = self.branch(value, Want::Discard);
                let never = self.is_never(&value.ty);
                (Statement::Expr(value), never)
            }
        }
    }

    /// `Err(e)?;`: nothing gives the type of the value that is never there.
    fn reject_err_statement(&mut self, statement: &ast::Expr) {
        if let ast::ExprKind::Try(value) = &statement.kind
            && let ast::ExprKind::Call { callee, .. } = &value.kind
            && let ast::ExprKind::Path { path, .. } = &callee.kind
            && let [name] = &path.segments[..]
            && &*name.text == "Err"
        {
            let message = "`Err(...)?` is not a statement";
            let help = "write `return Err(...);`";
            self.report(Diagnostic::new("E0403", statement.span, message).help(help));
        }
    }

    fn leaving_block(&mut self, block: &'a ast::Block) -> hir::Expr {
        let value = self.block(block, Want::Discard);
        if !self.is_never(&value.ty) {
            let message = "the `else` block must leave the code around it";
            let help = "end it with `return`, `break`, `continue` or `panic(...)`";
            self.report(Diagnostic::new("E0431", block.span, message).help(help));
        }
        value
    }

    fn assign(
        &mut self,
        place: &'a ast::Expr,
        operator: Option<BinaryOp>,
        value: &'a ast::Expr,
        span: Span,
    ) -> Statement {
        let place = self.infer(place, Want::Any);
        self.check_changeable(&place);
        let ty = place.ty.clone();
        let Some(op) = operator else {
            let value = self.expect(value, &ty);
            return Statement::Assign { place, operator, value };
        };
        // Only the types matter here; the place is evaluated once.
        let left = hir::Expr { kind: ExprKind::Invalid, ty: ty.clone(), span: place.span };
        let value = self.infer(value, Want::Any);
        let int = self.builtin().int;
        let divides_ints = op == BinaryOp::Div && self.is(&ty, int) && self.is(&value.ty, int);
        let Some((_, value, result)) = self.operands(op, left, value, span) else {
            let value = self.invalid(span);
            return Statement::Assign { place, operator, value };
        };
        if !self.inference.unify(&result, &ty) {
            if divides_ints {
                self.integer_division(&place, value.span, span);
            } else {
                self.mismatch(&result, &ty, span);
            }
        }
        Statement::Assign { place, operator, value }
    }

    fn integer_division(&mut self, place: &hir::Expr, value: Span, span: Span) {
        let message = "`/=` gives an exact `num`, but the variable is an `int`";
        let error = Diagnostic::new("E0401", span, message);
        if !crate::effect::has_no_effect(self, place) {
            let help = "save the index in a variable first, then use `a[i] = a[i].div(b);` for integer division";
            self.report(error.help(help));
            return;
        }
        let (place, value) = (self.text(place.span), self.text(value));
        self.report(error.fix(span, format!("{place} = {place}.div({value});")));
    }

    pub(super) fn is_byte_index(&self, place: &hir::Expr) -> bool {
        matches!(&place.kind, ExprKind::Index { value, .. } if self.is(&value.ty, self.builtin().bytes))
    }

    /// Reports a place that another function or a pattern cannot change.
    pub(super) fn check_mutable(&mut self, place: &hir::Expr) {
        if self.is_byte_index(place) {
            let message = "only an assignment can change one byte";
            let help = "copy the byte to a `let mut` variable, and assign it after the change";
            self.report(Diagnostic::new("E0408", place.span, message).help(help));
            return;
        }
        self.check_changeable(place);
    }

    /// Whether the value is temporary, or a part of an immutable variable of this function.
    pub(super) fn is_fixed(&self, value: &hir::Expr) -> bool {
        match value.root().kind {
            ExprKind::Local(local) => {
                let index = local.0 as usize;
                !self.locals[index].mutable && self.depths[index] == self.depth
            }
            ExprKind::Invalid => false,
            _ => true,
        }
    }

    /// Reports a place that cannot change: an immutable or captured variable, or a temporary.
    fn check_changeable(&mut self, place: &hir::Expr) {
        let root = place.root();
        let local = match root.kind {
            ExprKind::Local(local) => local,
            ExprKind::Invalid => return,
            _ => {
                let message = "this value is temporary, so a change to it would be lost";
                let help = "store it in a `let mut` variable first";
                self.report(Diagnostic::new("E0408", place.span, message).help(help));
                return;
            }
        };
        self.changes.push((local, place.span));
        let declared = &mut self.locals[local.0 as usize];
        declared.changed = true;
        let (name, declared_at) = (declared.name.clone(), declared.span);
        if self.depths[local.0 as usize] < self.depth {
            let message = format!("a closure cannot change `{name}`, because it has its own copy");
            let help = "return the new value from the closure, or use a `for` loop";
            self.report(Diagnostic::new("E0409", place.span, message).help(help));
        } else if !declared.mutable {
            if self.in_place.iter().any(|place| place.part.is_none()) {
                let message = format!("a guard of `match mut` cannot change `{name}`");
                let help = "change it in the body of the arm";
                self.report(Diagnostic::new("E0408", place.span, message).help(help));
                return;
            }
            let start = declared_at.start as usize;
            let message = format!("`{name}` is not mutable");
            let error = Diagnostic::new("E0408", place.span, message);
            let before = self.text(Span::new(0, start)).trim_end();
            // A `mut` parameter would also change the variable of the caller.
            self.report(if &*name == "self" || before.ends_with("let") {
                error.fix(Span::new(start, start), "mut ")
            } else {
                let copy = format!("change a copy: `let mut {name};`");
                error.help(if self.matched.contains(&local) {
                    format!("{copy}; or change the matched value itself: `match mut value` or `= mut value`")
                } else {
                    copy
                })
            });
        }
    }
}

/// The variable that a place is a part of.
fn place_variable(place: &hir::Expr) -> Option<LocalId> {
    match &place.kind {
        ExprKind::Field { value, .. } | ExprKind::Index { value, .. } => place_variable(value),
        ExprKind::Local(local) => Some(*local),
        _ => None,
    }
}
