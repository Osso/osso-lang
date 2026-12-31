//! Patterns: their types, their variables, and whether a `match` covers every value.

use super::{Checker, Record};
use crate::ast::{self, Literal, Name};
use crate::diagnostic::Diagnostic;
use crate::exhaustive::{Case, Constructor, Matrix, Missing, Shape, Space};
use crate::hir::{Pattern, PatternKind};
use crate::ir::Constant;
use crate::literal;
use crate::resolve::{ItemId, suggest};
use crate::signature::{FieldSignature, TypeBody, VariantFields};
use crate::span::Span;
use crate::types::{Named, Type};
use foldhash::HashMap;
use osso_runtime::number::compare;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::rc::Rc;

/// Only whether each argument can have a value matters, not its nesting depth.
/// Thus `Next<T>` and `Next<List<T>>` cannot grow the search indefinitely.
type Constructible = HashMap<(ItemId, Vec<bool>), bool>;

impl<'a> Checker<'a> {
    /// Checks a pattern against the type of the value and declares its variables.
    pub(super) fn pattern(
        &mut self,
        pattern: &'a ast::Pattern,
        ty: &Type,
        mutable: bool,
    ) -> Pattern {
        let ty = self.inference.shallow(ty).clone();
        let kind = self.pattern_kind(pattern, &ty, mutable);
        Pattern { kind, ty, span: pattern.span }
    }

    fn pattern_kind(&mut self, pattern: &'a ast::Pattern, ty: &Type, mutable: bool) -> PatternKind {
        use ast::PatternKind as P;
        // A type pattern or a path chooses one member of a union.
        if let Type::Union(members) = ty
            && let Some(kind) = self.member_pattern(pattern, members, mutable)
        {
            return kind;
        }
        if let Some(kind) = self.const_pattern(pattern, ty) {
            return kind;
        }
        match &pattern.kind {
            P::Wildcard => PatternKind::Wildcard,
            P::Literal(literal) => {
                let literal_type = self.literal_type(*literal);
                self.literal_pattern(pattern.span, &literal_type, ty);
                PatternKind::Literal(literal::constant(*literal, self.text(pattern.span)))
            }
            P::String => {
                let str = self.str();
                self.literal_pattern(pattern.span, &str, ty);
                let text = self.text(pattern.span);
                PatternKind::Literal(literal::string(&text[1..text.len() - 1]))
            }
            P::Range { start, end } => {
                let int = self.int();
                self.literal_pattern(pattern.span, &int, ty);
                match [start, end].map(|end| self.range_end(end)) {
                    [Some(start), Some(end)] => {
                        if compare(&start.value(), &end.value()) == Some(Ordering::Greater) {
                            let message =
                                "this range has no values, because it starts after its end";
                            self.report(Diagnostic::new("E0121", pattern.span, message));
                        }
                        PatternKind::Range { start, end }
                    }
                    _ => PatternKind::Wildcard,
                }
            }
            P::Binding { name, ty: written } => {
                if let Some(written) = written {
                    let written = self.written(written);
                    self.same_type(&written, ty, pattern.span);
                } else if self.reject_variant_name(name, ty).is_none() {
                    self.reject_capital(name);
                }
                if &*name.text == "_" {
                    return PatternKind::Wildcard;
                }
                PatternKind::Binding(self.declare(&name.text, ty.clone(), mutable, name.span))
            }
            P::Path(path) => self.path_pattern(path, ty, Fields::None, pattern.span, mutable),
            P::Tuple { path, fields } => {
                self.path_pattern(path, ty, Fields::Tuple(fields), pattern.span, mutable)
            }
            P::Record { path, fields, rest } => {
                self.path_pattern(path, ty, Fields::Record(fields, *rest), pattern.span, mutable)
            }
            P::Group(items) => self.group_pattern(items, ty, pattern.span, mutable),
            P::Or(choices) => self.or_pattern(choices, ty, mutable),
        }
    }

    /// The name of a constant stands for its value.
    fn const_pattern(&mut self, pattern: &ast::Pattern, ty: &Type) -> Option<PatternKind> {
        let segments = match &pattern.kind {
            ast::PatternKind::Binding { name, ty: None } => std::slice::from_ref(name),
            ast::PatternKind::Path(path) => &path.segments,
            _ => return None,
        };
        let (item, const_type) = self.const_at(segments)?;
        self.literal_pattern(pattern.span, const_type, ty);
        Some(
            self.const_value(item, pattern.span)
                .map_or(PatternKind::Wildcard, PatternKind::Literal),
        )
    }

    /// The value of a first or last int of a range.
    fn range_end(&mut self, end: &ast::RangeEnd) -> Option<Constant> {
        let path = match end {
            ast::RangeEnd::Number(span) => {
                return Some(literal::constant(ast::Literal::Int, self.text(*span)));
            }
            ast::RangeEnd::Const(path) => path,
        };
        let Some((item, const_type)) = self.const_at(&path.segments) else {
            let message = format!("there is no constant `{}`", self.text(path.span));
            let help = "a range pattern needs literals or constants; for other values, compare in a guard: `n if n >= low && n <= high => ...`";
            self.report(Diagnostic::new("E0436", path.span, message).help(help));
            return None;
        };
        let int = self.int();
        self.same_type(const_type, &int, path.span);
        if *const_type != int {
            return None;
        }
        // The initializer is checked separately and can disagree with the declared type.
        let value = self.const_value(item, path.span)?;
        if !matches!(value, Constant::Number(_)) {
            let name = self.text(path.span);
            let message = format!("the value of `{name}` is not an integer range bound");
            self.report(Diagnostic::new("E0436", path.span, message));
            return None;
        }
        Some(value)
    }

    /// The value of a constant in a pattern at `span`. It must be a literal.
    fn const_value(&mut self, item: ItemId, span: Span) -> Option<Constant> {
        let module = self.shared.program.module(item.module);
        let ast::ItemKind::Const(declared) = &module.tree.items[item.index as usize].kind else {
            unreachable!("the signature is one of a constant");
        };
        let value = constant_literal(&declared.value, &module.source.text);
        if value.is_none() {
            let name = span.text(self.source);
            let message = format!("the value of `{name}` is not a literal, so it is not a pattern");
            let help = format!("compare it in a condition: `value if value == {name} => ...`");
            self.report(Diagnostic::new("E0436", span, message).help(help));
        }
        value
    }

    /// `WRTIE` with a wrong letter would be a new variable that matches everything.
    fn reject_capital(&mut self, name: &Name) {
        if name.text.starts_with(char::is_uppercase) {
            let message = format!("there is no constant or variant `{}`", name.text);
            let help = "the name of a new variable starts with a small letter";
            self.report(Diagnostic::new("E0436", name.span, message).help(help));
        }
    }

    fn literal_pattern(&mut self, span: Span, literal: &Type, ty: &Type) {
        if !self.widens_int(literal, ty) {
            self.same_type(literal, ty, span);
        }
    }

    fn same_type(&mut self, found: &Type, wanted: &Type, span: Span) {
        if !self.inference.unify(found, wanted) {
            self.pattern_mismatch(found, wanted, span);
        }
    }

    fn pattern_mismatch(&mut self, pattern: &Type, value: &Type, span: Span) {
        let (pattern_text, value_text) = (self.show(pattern), self.show(value));
        let message =
            format!("the pattern is for `{pattern_text}`, but the value is `{value_text}`");
        let error = Diagnostic::new("E0401", span, message);
        let builtin = self.builtin();
        self.report(if self.is(value, builtin.option) {
            error.help("write `Some(pattern)` or `None`")
        } else if self.is(value, builtin.list) {
            error.help("a list has no pattern for its items; read them with `get(index)` or a loop")
        } else if matches!(value, Type::Fallible { .. }) {
            error.help("handle the error first, for example with `?`, or write `Ok(pattern)` or `Err(pattern)`")
        } else if self.is(value, builtin.int)
            && let Some(help) = self.byte_help(span)
        {
            error.help(help)
        } else {
            error
        });
    }

    /// Report the missing prefix but keep the variant so nested patterns get their field types.
    fn reject_variant_name(&mut self, name: &Name, ty: &Type) -> Option<(ItemId, usize)> {
        let Type::Named(named) = ty else { return None };
        let signature = self.type_signature(named.item)?;
        let &index = self.shared.variants.get(&(named.item, &name.text))?;
        let declared = &signature.name;
        let message = format!("`{0}` is a variant of `{declared}`, not a name here", name.text);
        let error = Diagnostic::new("E0420", name.span, message);
        self.report(match self.annotation_name(named.item) {
            Some(prefix) => error.fix(name.span, format!("{prefix}::{}", name.text)),
            None => error.help("bring the enum into scope and qualify the variant"),
        });
        Some((named.item, index))
    }

    fn member_pattern(
        &mut self,
        pattern: &'a ast::Pattern,
        members: &[Type],
        mutable: bool,
    ) -> Option<PatternKind> {
        use ast::PatternKind as P;
        let mut names_several = false;
        let member = match &pattern.kind {
            P::Binding { ty: Some(written), .. } => {
                let written = self.written(written);
                if written == Type::Unknown {
                    return Some(PatternKind::Wildcard);
                }
                names_several = matches!(written, Type::Union(_));
                members.iter().position(|member| self.inference.unify(member, &written))
            }
            P::Path(path) | P::Tuple { path, .. } | P::Record { path, .. } => {
                let item = self.pattern_type(path)?;
                members.iter().position(|m| matches!(m, Type::Named(named) if named.item == item))
            }
            _ => return None,
        };
        let Some(member) = member else {
            let union = self.show(&Type::Union(members.into()));
            let message = format!("this pattern is not one of the errors `{union}`");
            let error = Diagnostic::new("E0421", pattern.span, message);
            self.report(if names_several {
                error.help("write one arm for each error, or a name without a type for all of them")
            } else {
                error
            });
            return Some(PatternKind::Wildcard);
        };
        let inner = self.pattern(pattern, &members[member], mutable);
        Some(PatternKind::Member { member: member as u32, pattern: Box::new(inner) })
    }

    /// The enum or struct that a pattern path names.
    fn pattern_type(&mut self, path: &'a ast::Path) -> Option<ItemId> {
        if let Some(item) = self.type_at(&path.segments) {
            return Some(item);
        }
        let (_, before) = path.segments.split_last()?;
        if before.is_empty() { None } else { self.type_at(before) }
    }

    fn path_pattern(
        &mut self,
        path: &'a ast::Path,
        ty: &Type,
        fields: Fields<'a>,
        span: Span,
        mutable: bool,
    ) -> PatternKind {
        let target = match &path.segments[..] {
            [name]
                if !self.is(ty, self.builtin().option)
                    && let Some((item, index)) = self.reject_variant_name(name, ty) =>
            {
                Some((item, Some(index)))
            }
            [name] if matches!(&*name.text, "Ok" | "Err") => {
                return self.result_pattern(name, ty, fields, mutable);
            }
            _ => self.variant_or_struct(path),
        };
        let Some((item, variant)) = target else {
            self.declare_all(&fields, mutable);
            return PatternKind::Wildcard;
        };
        let signature = self.type_signature(item).expect("the path names a type");
        let args: Vec<_> = signature.generics.iter().map(|_| self.part_type(ty)).collect();
        self.same_type(&self.generic(item, args.clone()), ty, span);
        let name = path.span.text(self.source);
        match (&signature.body, variant) {
            (TypeBody::Struct(_), _) => {
                let Fields::Record(patterns, rest) = fields else {
                    let help = format!("write `{name} {{ field, .. }}`");
                    let message = "a struct pattern needs its fields in braces";
                    self.report(Diagnostic::new("E0422", span, message).help(help));
                    self.declare_all(&fields, mutable);
                    return PatternKind::Wildcard;
                };
                let record = &self.shared.records[&(item, None)];
                self.check_field_access(item, record, patterns.iter().map(|field| &field.name));
                let fields = self.record_fields(record, &args, patterns, rest, span, mutable);
                PatternKind::Product(fields)
            }
            (TypeBody::Enum(variants), Some(index)) => {
                let fields = match (&variants[index].1, fields) {
                    (VariantFields::Unit, Fields::None) => Vec::new(),
                    (VariantFields::Tuple(types), Fields::Tuple(patterns))
                        if types.len() == patterns.len() =>
                    {
                        let types: Vec<_> =
                            types.iter().map(|ty| ty.substitute(&args, None)).collect();
                        let pairs = patterns.iter().zip(&types);
                        pairs.map(|(pattern, ty)| self.pattern(pattern, ty, mutable)).collect()
                    }
                    (VariantFields::Record(_), Fields::Record(patterns, rest)) => {
                        let record = &self.shared.records[&(item, variant)];
                        self.record_fields(record, &args, patterns, rest, span, mutable)
                    }
                    (expected, fields) => {
                        let form = variant_form(name, expected);
                        let message = format!("the pattern does not have the form of `{form}`");
                        self.report(Diagnostic::new("E0422", span, message));
                        self.declare_all(&fields, mutable);
                        return PatternKind::Wildcard;
                    }
                };
                PatternKind::Variant { variant: index as u32, fields }
            }
            _ => PatternKind::Wildcard,
        }
    }

    fn result_pattern(
        &mut self,
        name: &Name,
        ty: &Type,
        fields: Fields<'a>,
        mutable: bool,
    ) -> PatternKind {
        let Type::Fallible { value, errors } = ty else {
            if *ty != Type::Unknown {
                let message =
                    format!("`{}` matches a fallible value, not `{}`", name.text, self.show(ty));
                let help = match ty {
                    Type::Union(members) => format!(
                        "this is the error itself: write the pattern without `{}(...)`, such as `error: {} => ...`",
                        name.text,
                        self.show(&members[0])
                    ),
                    _ if self.is(ty, self.builtin().fallible) => super::FALLIBLE_HELP.into(),
                    _ if self.is(ty, self.builtin().option) => {
                        let form = if &*name.text == "Ok" { "Some(value)" } else { "None" };
                        format!("write `{form}`")
                    }
                    _ => "this value cannot fail, for example because a `?` gave the error to the caller: use the value itself".into(),
                };
                self.report(Diagnostic::new("E0423", name.span, message).help(help));
            }
            self.declare_all(&fields, mutable);
            return PatternKind::Wildcard;
        };
        let Fields::Tuple([inner]) = fields else {
            let message = format!("`{}` has one value: `{}(value)`", name.text, name.text);
            self.report(Diagnostic::new("E0422", name.span, message));
            self.declare_all(&fields, mutable);
            return PatternKind::Wildcard;
        };
        if &*name.text == "Ok" {
            if let Some(nested) = nested_result(inner)
                && !matches!(**value, Type::Fallible { .. } | Type::Unknown)
            {
                let message =
                    format!("`Ok(...)` holds the value itself, so no `{}` is in it", nested.text);
                let error = self.show(errors.first().expect("a fallible type has an error"));
                let help = format!(
                    "all errors are in one union: write `Ok(value) => ...` and `Err(error: {error}) => ...`"
                );
                self.report(Diagnostic::new("E0423", nested.span, message).help(help));
                self.pattern(inner, &Type::Unknown, mutable);
                return PatternKind::Wildcard;
            }
            return PatternKind::Ok(Box::new(self.pattern(inner, value, mutable)));
        }
        let error = Type::union(self.inference.members(errors));
        PatternKind::Err(Box::new(self.pattern(inner, &error, mutable)))
    }

    /// Declares the variables of a wrong pattern, so their uses are not errors too.
    fn declare_all(&mut self, fields: &Fields<'a>, mutable: bool) {
        let unknown = Type::Unknown;
        match fields {
            Fields::None => {}
            Fields::Tuple(patterns) => {
                for pattern in *patterns {
                    self.pattern(pattern, &unknown, mutable);
                }
            }
            Fields::Record(patterns, _) => {
                for field in *patterns {
                    match &field.pattern {
                        Some(pattern) => {
                            self.pattern(pattern, &unknown, mutable);
                        }
                        None => {
                            self.declare(&field.name.text, Type::Unknown, mutable, field.name.span);
                        }
                    }
                }
            }
        }
    }

    fn patterns_in_field_order(
        &mut self,
        record: &Record,
        patterns: &'a [ast::FieldPattern],
    ) -> Vec<Option<&'a ast::FieldPattern>> {
        let declared = record.fields;
        let mut matched = vec![None; declared.len()];
        for field in patterns {
            let Some(&index) = record.positions.get(&*field.name.text) else {
                self.unknown_field(&field.name, declared);
                continue;
            };
            if matched[index].is_some() {
                let message =
                    format!("the pattern already matches the field `{}`", field.name.text);
                self.report(Diagnostic::new("E0415", field.name.span, message));
                continue;
            }
            matched[index] = Some(field);
        }
        matched
    }

    fn record_fields(
        &mut self,
        record: &Record,
        args: &[Type],
        patterns: &'a [ast::FieldPattern],
        rest: bool,
        span: Span,
        mutable: bool,
    ) -> Vec<Pattern> {
        let declared = record.fields;
        let matched = self.patterns_in_field_order(record, patterns);
        let mut result = Vec::with_capacity(declared.len());
        let mut omitted = Vec::new();
        for (field, found) in declared.iter().zip(matched) {
            let ty = field.ty.substitute(args, None);
            let Some(found) = found else {
                if !rest {
                    omitted.push(format!("`{}`", field.name));
                }
                result.push(Pattern { kind: PatternKind::Wildcard, ty, span });
                continue;
            };
            result.push(match &found.pattern {
                Some(pattern) => self.pattern(pattern, &ty, mutable),
                None => {
                    let name = &found.name;
                    let local = self.declare(&name.text, ty.clone(), mutable, name.span);
                    Pattern { kind: PatternKind::Binding(local), ty, span: name.span }
                }
            });
        }
        if !omitted.is_empty() {
            let message = format!("the pattern does not name {}", omitted.join(", "));
            let help = "name every field, or end the pattern with `..`";
            self.report(Diagnostic::new("E0424", span, message).help(help));
        }
        result
    }

    pub(super) fn unknown_field(&mut self, name: &Name, declared: &[FieldSignature]) {
        let message = format!("there is no field `{}`", name.text);
        let error = Diagnostic::new("E0405", name.span, message);
        let names: Vec<_> = declared.iter().map(|field| &*field.name).collect();
        self.report(suggest(error, name, "fields", &names));
    }

    /// The type of a part of a value before its pattern is read. A part of a value with an error is
    /// not a new unknown, which would be reported again.
    fn part_type(&mut self, whole: &Type) -> Type {
        if *whole == Type::Unknown { Type::Unknown } else { self.inference.fresh() }
    }

    fn group_pattern(
        &mut self,
        items: &'a [ast::Pattern],
        ty: &Type,
        span: Span,
        mutable: bool,
    ) -> PatternKind {
        let is_grouping =
            items.len() == 1 && !self.text(span).trim_end_matches(')').trim_end().ends_with(',');
        if is_grouping {
            return self.pattern_kind(&items[0], ty, mutable);
        }
        let types: Vec<_> = items.iter().map(|_| self.part_type(ty)).collect();
        let tuple = Type::Tuple(types.clone().into());
        if !self.inference.unify(&tuple, ty) {
            self.pattern_mismatch(&tuple, ty, span);
            // The names exist, so the code that uses them has no more errors.
            for item in items {
                self.pattern(item, &Type::Unknown, mutable);
            }
            return PatternKind::Wildcard;
        }
        let pairs = items.iter().zip(&types);
        PatternKind::Product(pairs.map(|(item, ty)| self.pattern(item, ty, mutable)).collect())
    }

    /// Every choice declares the same variables, and they share the locals of the first choice.
    fn or_pattern(&mut self, choices: &'a [ast::Pattern], ty: &Type, mutable: bool) -> PatternKind {
        let mut patterns = Vec::new();
        let mut first: Option<Vec<_>> = None;
        for choice in choices {
            self.scopes.push(Default::default());
            let mut pattern = self.pattern(choice, ty, mutable);
            let mut names = self.scopes.pop().expect("the scope is open").bindings;
            names.sort_by_key(|(name, _)| *name);
            let Some(expected) = &first else {
                first = Some(names);
                patterns.push(pattern);
                continue;
            };
            let same = names.iter().map(|(name, _)| name).eq(expected.iter().map(|(name, _)| name));
            if !same {
                let message = "all choices of a pattern must have the same variables";
                self.report(Diagnostic::new("E0425", choice.span, message));
            }
            for ((_, own), (_, shared)) in names.iter().zip(expected) {
                let types = [own, shared].map(|id| self.locals[id.0 as usize].ty.clone());
                self.same_type(&types[0], &types[1], choice.span);
                rename(&mut pattern, *own, *shared);
            }
            patterns.push(pattern);
        }
        let scope = self.scopes.last_mut().expect("a scope is open");
        for (name, id) in first.unwrap_or_default() {
            scope.bind(name, id);
        }
        PatternKind::Or(patterns)
    }

    // Exhaustiveness

    /// Reports values that no arm covers, and arms that cannot match.
    pub(super) fn check_arms(&mut self, arms: &[(&Pattern, bool)], ty: &Type, span: Span) {
        let ty = self.inference.resolve(ty);
        // A case list includes every variant, even when an arm tests just one field.
        let spaces = RefCell::new(HashMap::default());
        let space = |part: &Type| {
            let mut cache = spaces.borrow_mut();
            if let Some(cases) = cache.get(part) {
                return Rc::clone(cases);
            }
            let cases = Rc::new(self.space(part));
            cache.insert(part.clone(), Rc::clone(&cases));
            cases
        };
        let shapes: Vec<_> = arms.iter().map(|(pattern, _)| self.shape(pattern)).collect();
        let mut rows = Matrix::default();
        let mut unused = Vec::new();
        for ((pattern, guarded), row) in arms.iter().zip(&shapes) {
            if !rows.is_useful_in(row, &ty, &space) {
                unused.push(pattern.span);
            }
            if !guarded {
                rows.push(row);
            }
        }
        let gap = self.missing_pattern(&rows, &ty);
        for span in unused {
            let message = "this arm never matches, because earlier arms cover it";
            self.report(Diagnostic::new("E0427", span, message).help("remove it"));
        }
        if let Some((gap, writable)) = gap {
            let message = format!("the match does not cover `{gap}`");
            let help = if writable {
                format!("add an arm: `{gap} => ...,`")
            } else {
                "bring the missing types into scope before adding this arm".into()
            };
            self.report(Diagnostic::new("E0426", span, message).help(help));
        }
    }

    /// Reports a `let` or `for` pattern that some value does not match.
    pub(super) fn check_always_matches(&mut self, pattern: &Pattern) {
        let ty = self.inference.resolve(&pattern.ty);
        let shape = self.shape(pattern);
        let mut rows = Matrix::default();
        rows.push(&shape);
        if let Some((gap, _)) = self.missing_pattern(&rows, &ty) {
            let message = format!("this pattern does not match `{gap}`");
            let help = "add `else { ... }` to a `let`, or use `match`";
            self.report(Diagnostic::new("E0426", pattern.span, message).help(help));
        }
    }

    fn missing_pattern(&self, rows: &Matrix<'_>, ty: &Type) -> Option<(Missing, bool)> {
        // Only the constructors of the selected witness need names in the current scope.
        let writable = Cell::new(true);
        let empty = |part: &Type| !self.has_values(part);
        let gap = rows.missing_with(
            ty,
            &|part| self.space(part),
            &empty,
            &|part, constructor, name, fields| {
                if let (Type::Union(members), Constructor::Variant(index)) = (part, constructor) {
                    let field = fields.into_iter().next().expect("an error case has one field");
                    return self.error_witness(&members[*index], field, &writable);
                }
                if let Type::Named(named) = part {
                    let name = self.constructor_name(named.item, name).unwrap_or_else(|| {
                        writable.set(false);
                        name.into()
                    });
                    let variant = match constructor {
                        Constructor::Variant(index) => Some(*index),
                        _ => None,
                    };
                    if let Some(record) = self.shared.records.get(&(named.item, variant)) {
                        let name = record_pattern(&name, record.fields, &fields);
                        return Missing::Built { name, fields: Vec::new() };
                    }
                    return Missing::Built { name, fields };
                }
                Missing::Built { name: name.into(), fields }
            },
        )?;
        Some((gap, writable.get()))
    }

    fn error_witness(&self, member: &Type, field: Missing, writable: &Cell<bool>) -> Missing {
        if field != Missing::Any {
            return field;
        }
        let text = self.annotation(member).unwrap_or_else(|| {
            writable.set(false);
            self.show(member)
        });
        Missing::Built { name: format!("e: {text}"), fields: Vec::new() }
    }

    fn constructor_name(&self, item: ItemId, name: &str) -> Option<String> {
        if item == self.builtin().option || item == self.builtin().bool {
            return Some(name.into());
        }
        let declared = &self.type_signature(item)?.name;
        let suffix = name.strip_prefix(declared.as_ref())?;
        Some(format!("{}{suffix}", self.annotation_name(item)?))
    }

    fn shape(&self, pattern: &Pattern) -> Shape {
        let all = |patterns: &[Pattern]| patterns.iter().map(|p| self.shape(p)).collect::<Vec<_>>();
        let variant =
            |index: usize, fields| Shape::Constructor(Constructor::Variant(index), fields);
        match &pattern.kind {
            PatternKind::Wildcard | PatternKind::Binding(_) => Shape::Any,
            PatternKind::Literal(Constant::Bool(value)) => variant(usize::from(!value), Vec::new()),
            PatternKind::Literal(value @ Constant::Number(_)) => {
                let point = value.value();
                Shape::Interval(point.clone(), point)
            }
            PatternKind::Literal(value) => {
                Shape::Constructor(Constructor::Literal(value.clone()), Vec::new())
            }
            PatternKind::Range { start, end } => Shape::Interval(start.value(), end.value()),
            PatternKind::Variant { variant: index, fields } => {
                variant(*index as usize, all(fields))
            }
            PatternKind::Product(fields) => Shape::Constructor(Constructor::Product, all(fields)),
            PatternKind::Ok(inner) => variant(0, vec![self.shape(inner)]),
            PatternKind::Err(inner) => variant(1, vec![self.shape(inner)]),
            PatternKind::Member { member, pattern } => {
                variant(*member as usize, vec![self.shape(pattern)])
            }
            PatternKind::Or(choices) => Shape::Or(all(choices)),
        }
    }

    /// A recursive constructor needs a finite base. A later variant can supply one
    /// for a type visited earlier, so retain successes and retry until stable.
    fn has_values(&self, ty: &Type) -> bool {
        let mut cache = Constructible::default();
        loop {
            let known = cache.len();
            if self.can_construct(ty, &[], &mut cache) {
                return true;
            }
            cache.retain(|_, possible| *possible);
            if cache.len() == known {
                return false;
            }
        }
    }

    /// Open parameters, opaque types and callbacks may have values.
    fn can_construct(&self, ty: &Type, params: &[bool], cache: &mut Constructible) -> bool {
        let mut possible = |part: &Type| self.can_construct(part, params, cache);
        match ty {
            Type::Tuple(fields) => fields.iter().all(possible),
            Type::Union(errors) => errors.iter().any(possible),
            Type::Fallible { value, errors } => possible(value) || errors.iter().any(possible),
            Type::Param(index) => params.get(*index as usize) != Some(&false),
            Type::Named(named) => {
                let args = named.args.iter().map(possible).collect();
                self.can_construct_named((named.item, args), cache)
            }
            _ => true,
        }
    }

    fn can_construct_named(&self, key: (ItemId, Vec<bool>), cache: &mut Constructible) -> bool {
        if let Some(&known) = cache.get(&key) {
            return known;
        }
        let Some(signature) = self.type_signature(key.0) else { return true };
        cache.insert(key.clone(), false);
        let mut possible = |ty: &Type| self.can_construct(ty, &key.1, cache);
        let result = match &signature.body {
            TypeBody::Trait => true,
            TypeBody::Struct(fields) => fields.iter().all(|field| possible(&field.ty)),
            TypeBody::Enum(variants) => variants.iter().any(|(_, fields)| match fields {
                VariantFields::Unit => true,
                VariantFields::Tuple(types) => types.iter().all(&mut possible),
                VariantFields::Record(fields) => fields.iter().all(|field| possible(&field.ty)),
            }),
        };
        if result {
            cache.insert(key, true);
        }
        result
    }

    fn space(&self, ty: &Type) -> Space<Type> {
        let named = match ty {
            Type::Tuple(items) => {
                return Space::Product { name: String::new(), fields: items.to_vec() };
            }
            Type::Fallible { value, errors } => {
                let error = Type::union(errors.to_vec());
                let case =
                    |name: &str, field: Type| Case { name: name.into(), fields: vec![field] };
                return Space::Sum(vec![case("Ok", Type::clone(value)), case("Err", error)]);
            }
            Type::Union(members) => {
                let case =
                    |member: &Type| Case { name: String::new(), fields: vec![member.clone()] };
                return Space::Sum(members.iter().map(case).collect());
            }
            Type::Named(named) => named,
            _ => return Space::Open,
        };
        if named.item == self.builtin().int {
            return Space::Integer;
        }
        if named.item == self.builtin().bool {
            let case = |name: &str| Case { name: name.into(), fields: Vec::new() };
            return Space::Sum(vec![case("true"), case("false")]);
        }
        self.declared_space(named)
    }

    fn declared_space(&self, named: &Named) -> Space<Type> {
        let Some(signature) = self.type_signature(named.item) else { return Space::Open };
        let one = |ty: &Type| ty.substitute(&named.args, None);
        let record = |fields: &[FieldSignature]| fields.iter().map(|f| one(&f.ty)).collect();
        match &signature.body {
            // The built-in types without fields have values that no pattern lists.
            TypeBody::Struct(fields)
                if fields.is_empty() && named.item.module == self.builtin().option.module =>
            {
                Space::Open
            }
            TypeBody::Struct(fields) => {
                Space::Product { name: signature.name.to_string(), fields: record(fields) }
            }
            TypeBody::Enum(variants) => {
                let prefix = if named.item == self.builtin().option {
                    String::new()
                } else {
                    format!("{}::", signature.name)
                };
                let case = |(name, fields): &(Box<str>, VariantFields)| Case {
                    name: if matches!(fields, VariantFields::Tuple(types) if types.is_empty()) {
                        format!("{prefix}{name}()")
                    } else {
                        format!("{prefix}{name}")
                    },
                    fields: match fields {
                        VariantFields::Unit => Vec::new(),
                        VariantFields::Tuple(types) => types.iter().map(one).collect(),
                        VariantFields::Record(fields) => record(fields),
                    },
                };
                Space::Sum(variants.iter().map(case).collect())
            }
            TypeBody::Trait => Space::Open,
        }
    }
}

/// Omit unconstrained fields instead of binding them or naming private fields.
fn record_pattern(name: &str, fields: &[FieldSignature], values: &[Missing]) -> String {
    if fields.is_empty() {
        return format!("{name} {{}}");
    }
    let mut parts = Vec::new();
    for (field, value) in fields.iter().zip(values) {
        if *value != Missing::Any {
            parts.push(format!("{}: {value}", field.name));
        }
    }
    if parts.len() < fields.len() {
        parts.push("..".into());
    }
    format!("{name} {{ {} }}", parts.join(", "))
}

/// The name in a pattern `Ok(...)` or `Err(...)`.
fn nested_result(pattern: &ast::Pattern) -> Option<&Name> {
    let ast::PatternKind::Tuple { path, .. } = &pattern.kind else { return None };
    let [name] = &path.segments[..] else { return None };
    matches!(&*name.text, "Ok" | "Err").then_some(name)
}

/// The fields as a pattern writes them.
enum Fields<'a> {
    None,
    Tuple(&'a [ast::Pattern]),
    /// `true` when the pattern ends with `..`.
    Record(&'a [ast::FieldPattern], bool),
}

/// An example of the pattern that a variant needs.
pub(super) fn variant_form(name: &str, fields: &VariantFields) -> String {
    match fields {
        VariantFields::Unit => name.to_string(),
        VariantFields::Tuple(types) => format!("{name}({})", vec!["_"; types.len()].join(", ")),
        VariantFields::Record(fields) => {
            let fields: Vec<_> = fields.iter().map(|field| &*field.name).collect();
            format!("{name} {{ {} }}", fields.join(", "))
        }
    }
}

fn rename(pattern: &mut Pattern, from: crate::hir::LocalId, to: crate::hir::LocalId) {
    match &mut pattern.kind {
        PatternKind::Binding(local) if *local == from => *local = to,
        PatternKind::Variant { fields, .. }
        | PatternKind::Product(fields)
        | PatternKind::Or(fields) => {
            fields.iter_mut().for_each(|field| rename(field, from, to));
        }
        PatternKind::Ok(inner)
        | PatternKind::Err(inner)
        | PatternKind::Member { pattern: inner, .. } => {
            rename(inner, from, to);
        }
        _ => {}
    }
}

/// The value of `5`, `-5`, `true` or `"text"`.
fn constant_literal(value: &ast::Expr, source: &str) -> Option<Constant> {
    let text = value.span.text(source);
    match &value.kind {
        ast::ExprKind::Literal(ast::Literal::Bytes) => None,
        ast::ExprKind::Literal(kind) => Some(literal::constant(*kind, text)),
        ast::ExprKind::Unary { operator: ast::UnaryOp::Negate, operand } => match operand.kind {
            ast::ExprKind::Literal(kind @ (Literal::Int | Literal::Num | Literal::Float)) => {
                Some(literal::constant(kind, text))
            }
            _ => None,
        },
        ast::ExprKind::String(parts)
            if parts.iter().all(|part| matches!(part, ast::StringPart::Text(_))) =>
        {
            Some(literal::string(&text[1..text.len() - 1]))
        }
        _ => None,
    }
}
