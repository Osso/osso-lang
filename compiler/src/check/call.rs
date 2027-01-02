//! Names with a path, calls and methods.

use super::expression::Want;
use super::infer::any_variable;
use super::{Checker, TraitQuery};
use crate::ast::{self, Name};
use crate::diagnostic::Diagnostic;
use crate::habits::{self, Habit};
use crate::hir::{self, Arg, Callee, Conversion, ExprKind};
use crate::imports::{full_path_error, import_help, possible_imports};
use crate::literal;
use crate::program::ModuleId;
use crate::resolve::{ItemId, Meaning, not_in_module, suggest};
use crate::signature::{
    FunctionSignature, ParamSignature, Signature, TypeBody, TypeSignature, VariantFields, look_up,
};
use crate::span::Span;
use crate::standard::is_standard;
use crate::types::{Named, Type};
use osso_runtime::code::Constant;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

type CheckedArgument<'a> = (&'a ast::Argument, hir::Expr);

#[derive(Clone, Copy, Default)]
struct CallEdit<'a> {
    written: &'a [ast::Type],
    args: &'a [CheckedArgument<'a>],
    grouped: bool,
}

fn needs_implementation(owner: &TypeSignature, method: &FunctionSignature) -> bool {
    matches!(owner.body, TypeBody::Trait) && method.receiver.is_none() && !method.has_body
}

fn abstract_function(owner: &TypeSignature, name: &Name) -> Diagnostic {
    let message = format!("`{}::{}` has no body and no receiver", owner.name, name.text);
    Diagnostic::new("E0432", name.span, message)
        .help("name a concrete type that defines the function, or give the trait function a body")
}

fn member_names(signature: &TypeSignature, sees_private: bool) -> Vec<&str> {
    let mut names: Vec<_> = signature
        .methods
        .iter()
        .filter(|method| {
            method.receiver.is_none()
                && (method.public || sees_private)
                && !needs_implementation(signature, method)
        })
        .map(|method| &*method.name)
        .collect();
    if let TypeBody::Enum(variants) = &signature.body {
        names.extend(variants.iter().map(|(name, _)| &**name));
    }
    names
}

/// What a path in an expression names.
enum Target<'a> {
    Local(hir::LocalId),
    Const(ItemId),
    Function(ItemId, &'a FunctionSignature),
    /// A function of a type that has no receiver, by its position.
    Associated(ItemId, usize, &'a FunctionSignature),
    Type(ItemId),
    Variant(ItemId, usize),
}

#[derive(Clone, Copy)]
enum PathUse<'t> {
    Expression(Option<(Span, Want<'t>)>),
    VariantOrStruct,
}

/// A method and how to reach it.
pub(super) struct Method<'a> {
    callee: Callee,
    signature: &'a FunctionSignature,
}

fn has_open_error_union(ty: &Type) -> bool {
    let Type::Fallible { errors, .. } = ty else { return false };
    errors.len() > 1 && errors.iter().any(|ty| matches!(ty, Type::Variable(_)))
}

fn needs_argument_types(arg: &ast::Argument, param: Option<&Type>) -> bool {
    if matches!(arg.value.kind, ast::ExprKind::Closure { .. }) {
        return true;
    }
    matches!(param, Some(Type::Function { result, .. }) if has_open_error_union(result))
}

/// Build the name index only for a call that uses named arguments.
fn argument_positions(
    signature: &FunctionSignature,
) -> impl FnMut(usize, &ast::Argument) -> Option<usize> {
    let mut names = None;
    move |index, arg| {
        let Some(name) = &arg.name else {
            return (index < signature.params.len()).then_some(index);
        };
        let positions = names.get_or_insert_with(|| {
            super::index_names(signature.params.iter().map(|param| &*param.name))
        });
        positions.get(&*name.text).copied()
    }
}

/// An implicit conversion still reads the whole variable, unlike a field or index.
fn whole_variable(mut value: &hir::Expr) -> Option<hir::LocalId> {
    while let ExprKind::Convert { value: inner, .. } = &value.kind {
        value = inner;
    }
    let ExprKind::Local(local) = value.kind else { return None };
    Some(local)
}

/// Prefer the first argument that reads a stale value, then the first change found for it.
fn stale_argument<'b>(
    receiver: Option<&'b hir::Expr>,
    args: impl Iterator<Item = (&'b hir::Expr, bool)>,
    changes: &[(hir::LocalId, Span)],
) -> Option<(hir::LocalId, Span)> {
    let mut reads = HashMap::new();
    let mut deferred = HashSet::new();
    for (value, mutable) in receiver.into_iter().map(|value| (value, false)).chain(args) {
        if mutable {
            // The callee changes a `mut` argument only after all arguments have been read.
            deferred.insert(value.span);
        } else if let Some(local) = whole_variable(value) {
            reads.entry(local).or_insert(value.span.end);
        }
    }
    let stale = changes.iter().filter_map(|&(local, place)| {
        let &end = reads.get(&local)?;
        (place.start >= end && !deferred.contains(&place)).then_some((end, local, place))
    });
    stale.min_by_key(|&(end, _, _)| end).map(|(_, local, place)| (local, place))
}

/// Whether a change of one place can change or remove the other. Two places are separate only where
/// they part at different fields: two indices can be equal.
fn can_overlap(one: &hir::Expr, other: &hir::Expr) -> bool {
    let (Some((root, fields)), Some((other_root, other_fields))) =
        (place_path(one), place_path(other))
    else {
        return false;
    };
    let is_separate = |(one, other): (&Option<u32>, &Option<u32>)| one != other;
    root == other_root && !fields.iter().zip(&other_fields).any(is_separate)
}

/// The variable of a place, and the steps from it: the number of a field, or `None` for an index.
fn place_path(place: &hir::Expr) -> Option<(hir::LocalId, Vec<Option<u32>>)> {
    let (value, step) = match &place.kind {
        ExprKind::Local(local) => return Some((*local, Vec::new())),
        ExprKind::Field { value, index } => (value, Some(*index)),
        ExprKind::Index { value, .. } => (value, None),
        _ => return None,
    };
    let (local, mut steps) = place_path(value)?;
    steps.push(step);
    Some((local, steps))
}

/// A call with parameter names in place of the arguments. Omit trailing defaults.
fn example_call(method: &FunctionSignature) -> String {
    let count = method.params.iter().rposition(|param| !param.has_default).map_or(0, |i| i + 1);
    let arguments = method.params[..count]
        .iter()
        .map(|param| {
            let prefix = if param.mutable { "mut " } else { "" };
            format!("{prefix}{}", param.name)
        })
        .collect::<Vec<_>>();
    format!("{}({})", method.name, arguments.join(", "))
}

fn method_help(method: &FunctionSignature) -> String {
    let call = example_call(method);
    if method.receiver == Some(true) {
        format!("call `{}` on a mutable variable: `target.{call}`", method.name)
    } else {
        format!("call it as `value.{call}`")
    }
}

impl<'a> Checker<'a> {
    // Paths

    /// The struct, enum or trait that the segments name, without a report.
    pub(super) fn type_at(&self, segments: &[Name]) -> Option<ItemId> {
        if let [name] = segments
            && &*name.text == "Self"
        {
            return self.self_item();
        }
        self.aliased(self.item_at(segments)?)
    }

    fn item_at(&self, segments: &[Name]) -> Option<ItemId> {
        let meaning = match segments {
            [name] => self.meaning(&name.text)?,
            [module, name] => match self.meaning(&module.text)? {
                Meaning::Module(module) => self.visible_item(module, &name.text)?,
                Meaning::Item(_) => return None,
            },
            _ => return None,
        };
        let Meaning::Item(item) = meaning else { return None };
        Some(item)
    }

    /// The constant that the segments name, and its type.
    pub(super) fn const_at(&self, segments: &[Name]) -> Option<(ItemId, &'a Type)> {
        let item = self.item_at(segments)?;
        match self.shared.signatures.get(item) {
            Signature::Const(ty) => Some((item, ty)),
            _ => None,
        }
    }

    /// The type behind an alias, or the type itself.
    fn aliased(&self, item: ItemId) -> Option<ItemId> {
        match self.shared.signatures.get(item) {
            Signature::Type(_) => Some(item),
            Signature::Alias(Type::Named(named), _) => Some(named.item),
            _ => None,
        }
    }

    fn self_item(&self) -> Option<ItemId> {
        match self.self_type? {
            Type::Named(named) => Some(named.item),
            _ => None,
        }
    }

    pub(super) fn meaning(&self, name: &str) -> Option<Meaning> {
        look_up(self.shared.program, self.shared.resolved, self.module, name)
    }

    pub(super) fn visible_item(&self, module: ModuleId, name: &str) -> Option<Meaning> {
        let meaning = self.shared.resolved.scopes[module.0 as usize].get(name)?;
        let Meaning::Item(item) = meaning else { return None };
        let declaration = &self.shared.program.module(item.module).tree.items[item.index as usize];
        let is_visible =
            declaration.public || self.shared.program.sees_private(self.module, module);
        (item.module == module && is_visible).then_some(meaning)
    }

    fn value_accepts(&self, ty: &Type, args: &[CheckedArgument<'_>]) -> bool {
        let Type::Function { params, .. } = self.inference.shallow(ty) else { return false };
        self.positional_arguments_fit(params, args)
    }

    fn positional_arguments_fit(&self, params: &[Type], args: &[CheckedArgument<'_>]) -> bool {
        params.len() == args.len()
            && args.iter().zip(params.iter()).all(|((arg, found), param)| {
                arg.is_plain() && self.argument_fits(Some(&arg.value), &found.ty, param)
            })
    }

    fn callable_name(&self, name: &str, edit: CallEdit<'_>) -> bool {
        if !matches!(name, "Ok" | "Err")
            && let Some(id) = self.local(name)
        {
            return self.value_accepts(&self.locals[id.0 as usize].ty, edit.args);
        }
        if matches!(name, "Ok" | "Err" | "Some") {
            return !edit.grouped && matches!(edit.args, [(arg, _)] if arg.is_plain());
        }
        self.callable_item(self.meaning(name), edit)
    }

    fn callable_item(&self, meaning: Option<Meaning>, edit: CallEdit<'_>) -> bool {
        let Some(Meaning::Item(item)) = meaning else { return false };
        if edit.grouped && (item == self.builtin().assert || self.builtin().includes(item)) {
            return false;
        }
        match self.shared.signatures.get(item) {
            Signature::Function(signature) => self.callable_function(signature, edit),
            Signature::Const(ty) => self.value_accepts(ty, edit.args),
            _ => false,
        }
    }

    fn callable_function(&self, signature: &FunctionSignature, edit: CallEdit<'_>) -> bool {
        let outer = vec![Type::Unknown; signature.outer_generics];
        self.arguments_match(signature, edit, outer, None)
    }

    fn callable_member(&self, signature: &TypeSignature, name: &str, edit: CallEdit<'_>) -> bool {
        if let TypeBody::Enum(variants) = &signature.body
            && let Some((_, fields)) = variants.iter().find(|(variant, _)| &**variant == name)
        {
            let VariantFields::Tuple(params) = fields else { return false };
            let CallEdit { written, args, grouped } = edit;
            if grouped || written.len() > signature.generics.len() {
                return false;
            }
            let types: Vec<_> = written.iter().map(|ty| self.resolve_written(ty).0).collect();
            let params: Vec<_> = params.iter().map(|ty| ty.substitute(&types, None)).collect();
            return self.positional_arguments_fit(&params, args);
        }
        signature.method(name).is_some_and(|method| self.callable_function(method, edit))
    }

    /// Check only a spelling edit for the final name, not a missing prefix or a method rewrite.
    fn check_call_fix(&mut self, index: usize, path: &ast::Path, edit: CallEdit<'_>) {
        let Some(error) = self.errors.get(index) else { return };
        let Some(fix) = &error.fix else { return };
        let (name, before) = path.segments.split_last().expect("a path has a segment");
        if fix.span != name.span {
            return;
        }
        let valid = match before {
            [] => self.callable_name(&fix.replacement, edit),
            [prefix] if error.code == "E0201" => {
                let Some(Meaning::Module(module)) = self.meaning(&prefix.text) else { return };
                self.callable_item(self.visible_item(module, &fix.replacement), edit)
            }
            _ if error.code == "E0404" => {
                let Some(signature) =
                    self.type_at(before).and_then(|item| self.type_signature(item))
                else {
                    return;
                };
                self.callable_member(signature, &fix.replacement, edit)
            }
            _ => return,
        };
        if !valid {
            self.errors[index].fix = None;
            if before.is_empty() {
                self.errors[index].help =
                    Some(import_help(self.shared.program, self.module, &name.text, false));
            }
        }
    }

    /// Resolves a path and reports a name that does not exist.
    fn target(&mut self, path: &ast::Path, usage: PathUse<'_>) -> Option<Target<'a>> {
        let (last, before) = path.segments.split_last().expect("a path has a segment");
        if before.is_empty() {
            return self.single_target(last);
        }
        if let Some(item) = self.type_at(before) {
            let empty_call = match usage {
                PathUse::Expression(call) => call,
                PathUse::VariantOrStruct => None,
            };
            return self.type_member(item, last, empty_call);
        }
        if let Some(item) = self.item_at(before) {
            return self.item_target(item, before[0].span.to(before[before.len() - 1].span));
        }
        let module = match before {
            [module] => self.meaning(&module.text),
            _ => None,
        };
        let Some(Meaning::Module(module)) = module else {
            self.missing_prefix(before, last, usage);
            return None;
        };
        if let Some(Meaning::Item(item)) = self.visible_item(module, &last.text) {
            return match self.aliased(item) {
                Some(item) => Some(Target::Type(item)),
                None => self.item_target(item, path.span),
            };
        }
        self.report(not_in_module(self.shared.program, self.module, module, last));
        None
    }

    fn single_target(&mut self, last: &Name) -> Option<Target<'a>> {
        if let Some(local) = self.local(&last.text) {
            return Some(Target::Local(local));
        }
        if let "Some" | "None" = &*last.text {
            return Some(Target::Variant(
                self.builtin().option,
                usize::from(&*last.text == "Some"),
            ));
        }
        if let Some(item) = self.type_at(std::slice::from_ref(last)) {
            return Some(Target::Type(item));
        }
        match self.meaning(&last.text) {
            Some(Meaning::Item(item)) => self.item_target(item, last.span),
            Some(Meaning::Module(_)) => {
                let message = format!("`{}` is a module, not a value", last.text);
                let help = format!("write a name in it: `{}::name`", last.text);
                self.report(Diagnostic::new("E0400", last.span, message).help(help));
                None
            }
            None => {
                self.unknown_name(last);
                None
            }
        }
    }

    fn missing_prefix(&mut self, before: &[Name], member: &Name, usage: PathUse<'_>) {
        if let [name] = before
            && name.text.as_ref() == "Self"
            && self.self_trait.is_some()
        {
            let message = "`Self` in a trait does not name a concrete type";
            let help = "use the trait name for a function with a body, or call a method on a value";
            self.report(Diagnostic::new("E0400", name.span, message).help(help));
            return;
        }
        if let Some(error) = full_path_error(self.shared.program, self.module, before) {
            self.report(error);
            return;
        }
        // In `fs::Writer::append` without `use std::fs;`, only `fs` is missing.
        let missing = match (self.meaning(&before[0].text), before) {
            (Some(Meaning::Module(module)), [_, name]) => {
                self.report(not_in_module(self.shared.program, self.module, module, name));
                return;
            }
            (Some(_), _) => &before[before.len() - 1],
            (None, _) => &before[0],
        };
        let span = before[0].span.to(missing.span);
        let direct_member = match (usage, before) {
            (PathUse::Expression(_), [_]) => Some(member),
            _ => None,
        };
        self.report(self.unknown_prefix(span, direct_member, usage));
    }

    fn unknown_prefix(&self, span: Span, member: Option<&Name>, usage: PathUse<'_>) -> Diagnostic {
        let name = self.text(span);
        let message = format!("there is no type or module `{name}` here");
        let error = Diagnostic::new("E0400", span, message);
        // A type of the project can have a name that other languages use for something else.
        if let Some(help) = possible_imports(self.shared.program, self.module, name, true) {
            return error.help(help);
        }
        if let Some(member) = member
            && matches!(name, "f64" | "float64" | "double")
            && let Some(help) = habits::function("float", &member.text)
        {
            return error.help(help);
        }
        if let Some(replacement) = habits::type_name(name) {
            let primitive = matches!(replacement, "int" | "float" | "str" | "bool");
            if !primitive || matches!(usage, PathUse::Expression(_)) {
                return error.fix(span, replacement);
            }
        }
        let is_generic = self.generics.positions.contains_key(name);
        let help = if is_generic {
            "a type parameter has no functions; take a function as a parameter, such as `make: fn() -> T`"
                    .to_string()
        } else {
            habits::replacement(name).map_or_else(
                || import_help(self.shared.program, self.module, name, true),
                str::to_string,
            )
        };
        error.help(help)
    }

    /// A function or a constant. An alias has no values of its own.
    fn item_target(&mut self, item: ItemId, span: Span) -> Option<Target<'a>> {
        match self.shared.signatures.get(item) {
            Signature::Function(signature) => Some(Target::Function(item, signature)),
            Signature::Const(_) => Some(Target::Const(item)),
            Signature::Alias(Type::Unknown, _) => None,
            Signature::Alias(ty, _) => {
                let message = format!("`{}` is not a struct or an enum", self.text(span));
                let help = format!("it is another name for `{}`", self.show(ty));
                self.report(Diagnostic::new("E0400", span, message).help(help));
                None
            }
            _ => None,
        }
    }

    /// `Type::Variant` or `Type::function`.
    fn type_member(
        &mut self,
        item: ItemId,
        name: &Name,
        empty_call: Option<(Span, Want)>,
    ) -> Option<Target<'a>> {
        let signature = self.type_signature(item)?;
        if let Some(&index) = self.shared.variants.get(&(item, &name.text)) {
            return Some(Target::Variant(item, index));
        }
        if let Some(&index) = self.shared.methods.get(&(item, &name.text)) {
            let method = &signature.methods[index];
            if method.receiver.is_some() {
                let message = format!("`{}` is a method; call it on a value", name.text);
                let help = if method.receiver == Some(true) {
                    method_help(method)
                } else {
                    let call = example_call(method);
                    format!("write `value.{call}`, or a closure `v => v.{call}`")
                };
                self.report(Diagnostic::new("E0432", name.span, message).help(help));
                return None;
            }
            if needs_implementation(signature, method) {
                self.report(abstract_function(signature, name));
                return None;
            }
            self.check_method_access(item, method, name);
            return Some(Target::Associated(item, index, method));
        }
        self.missing_type_member(item, signature, name, empty_call);
        None
    }

    fn missing_type_member(
        &mut self,
        item: ItemId,
        signature: &TypeSignature,
        name: &Name,
        empty_call: Option<(Span, Want)>,
    ) {
        let message = format!("`{}` has no `{}`", signature.name, name.text);
        let error = Diagnostic::new("E0404", name.span, message);
        let builtin = self.builtin();
        if let Some((help, replacement)) = self.empty_collection(item, &name.text) {
            let mut error = error.help(help);
            if let Some((span, Want::Type(want))) = empty_call
                && self.text(span) == format!("{}::{}()", signature.name, name.text)
                && self.known_collection(want, item)
            {
                error = error.fix(span, replacement);
            }
            self.report(error);
        } else {
            self.report(match habits::function(&signature.name, &name.text) {
                Some(help) if item.module == builtin.str.module => error.help(help),
                _ => {
                    let private = self.shared.program.sees_private(self.module, item.module);
                    suggest(error, name, "names in it", &member_names(signature, private))
                }
            });
        }
    }

    fn empty_collection(&self, item: ItemId, word: &str) -> Option<(&'static str, &'static str)> {
        if !matches!(word, "new" | "empty") {
            return None;
        }
        let builtin = self.builtin();
        if item == builtin.map {
            Some(("the empty map is `[:]`: `let mut map: Map<str, int> = [:];`", "[:]"))
        } else if item == builtin.set {
            Some((
                "write `Set::from([])`: `let mut set: Set<int> = Set::from([]);`",
                "Set::from([])",
            ))
        } else if item == builtin.list {
            Some(("the empty list is `[]`: `let mut list: List<int> = [];`", "[]"))
        } else {
            None
        }
    }

    fn known_collection(&self, want: &Type, item: ItemId) -> bool {
        let ty = self.inference.resolve(self.inference.plain(want));
        let Type::Named(named) = &ty else { return false };
        named.item == item
            && !ty.any(&|part| matches!(part, Type::Variable(_) | Type::Unknown))
            && self.wrong_arguments(named).next().is_none()
    }

    fn check_method_access(&mut self, item: ItemId, method: &FunctionSignature, name: &Name) {
        if !method.public && !self.shared.program.sees_private(self.module, item.module) {
            let message = format!("`{}` is private", name.text);
            let help = "write `pub` before its declaration";
            self.report(Diagnostic::new("E0202", name.span, message).help(help));
        }
    }

    /// The struct, or the enum and variant position, that a record or pattern names.
    pub(super) fn variant_or_struct(
        &mut self,
        path: &ast::Path,
    ) -> Option<(ItemId, Option<usize>)> {
        match self.target(path, PathUse::VariantOrStruct)? {
            Target::Variant(item, index) => Some((item, Some(index))),
            Target::Type(item)
                if matches!(self.type_signature(item)?.body, TypeBody::Struct(_)) =>
            {
                Some((item, None))
            }
            _ => {
                let message = format!("`{}` is not a struct or a variant", self.text(path.span));
                self.report(Diagnostic::new("E0422", path.span, message));
                None
            }
        }
    }

    /// `Self` keeps the parameters of the type; any other name gets new variables.
    pub(super) fn type_arguments(&mut self, item: ItemId, path: &ast::Path) -> Vec<Type> {
        if &*path.segments[0].text == "Self"
            && let Some(Type::Named(named)) = self.self_type
        {
            return named.args.to_vec();
        }
        let Some(signature) = self.type_signature(item) else { return Vec::new() };
        let args: Vec<_> = signature.generics.iter().map(|_| self.inference.fresh()).collect();
        for (arg, generic) in args.iter().zip(&signature.generics) {
            let bounds = generic.bounds.iter().filter(|bound| !bound.args.is_empty());
            let open = bounds.map(|bound| (arg.clone(), bound.substitute(&args, None)));
            self.open_bounds.extend(open);
        }
        args
    }

    /// The type arguments for a function that is called on its type. A value does not know its type
    /// arguments, so one that the signature does not name has no effect: it becomes `()`.
    fn associated_arguments(
        &mut self,
        item: ItemId,
        path: &ast::Path,
        signature: &FunctionSignature,
    ) -> Vec<Type> {
        let args = self.type_arguments(item, path);
        if args.is_empty() {
            return args;
        }
        let mut named = vec![false; args.len()];
        let bounds = signature.generics.iter().flat_map(|generic| &generic.bounds);
        let types = signature.params.iter().map(|param| &param.ty).chain([&signature.result]);
        for ty in types.chain(bounds.flat_map(|bound| bound.args.iter())) {
            ty.visit_until(&mut |part| {
                if let Type::Param(index) = part
                    && let Some(slot) = named.get_mut(*index as usize)
                {
                    *slot = true;
                }
                false
            });
        }
        for (arg, used) in args.iter().zip(named) {
            if !used {
                self.inference.unify(arg, &Type::unit());
            }
        }
        args
    }

    /// The type arguments of an enum, some of them written after a variant: `None::<int>`.
    fn variant_arguments(
        &mut self,
        item: ItemId,
        path: &ast::Path,
        written: &'a [ast::Type],
    ) -> Vec<Type> {
        let args = self.type_arguments(item, path);
        if written.len() > args.len() {
            let (name, count, found) = (self.text(path.span), args.len(), written.len());
            let message = format!("`{name}` takes at most {count} type arguments, found {found}");
            self.report(Diagnostic::new("E0301", path.span, message));
        }
        for (arg, written) in args.iter().zip(written) {
            let written = self.written(written);
            self.inference.unify(arg, &written);
        }
        args
    }

    /// Uses the wanted type to solve type variables early. A difference is reported later.
    pub(super) fn guide(&mut self, ty: &Type, want: Want) {
        let Want::Type(wanted) = want else { return };
        let ty = &self.inference.shallow(ty).clone();
        match (self.inference.shallow(wanted).clone(), ty) {
            // The value converts to the trait later, so the trait must not become its own type.
            (Type::Traits(_), Type::Variable(_)) => {}
            // `T` can be the value or the whole fallible type. The arguments of the call decide.
            (Type::Fallible { value, .. }, Type::Variable(_)) => {
                self.inference.hint(ty, Type::clone(&value));
            }
            // `A | E` can equal `A` both when E is empty and when E is A.
            // Let the arguments decide which errors occur in E.
            (Type::Fallible { value, .. }, Type::Fallible { value: found, .. })
                if has_open_error_union(ty) =>
            {
                self.inference.unify(found, &value);
            }
            (Type::Fallible { value, .. }, _) if !matches!(ty, Type::Fallible { .. }) => {
                self.guide(ty, Want::Type(&value));
            }
            (wanted, _) => {
                if !matches!(ty, Type::Fallible { .. } | Type::Variable(_)) {
                    let hint = self.inference.plain(&wanted).clone();
                    self.inference.unify(ty, &hint);
                }
                self.inference.unify(ty, &wanted);
            }
        }
    }

    /// Apply the expected result after the arguments have resolved any shared errors.
    fn settle(&mut self, result: &Type, want: Want) {
        let Want::Type(wanted) = want else { return };
        let Type::Fallible { value, .. } = self.inference.shallow(wanted).clone() else { return };
        if self.inference.is_open(result) {
            self.guide(result, Want::Type(&value));
        } else if has_open_error_union(result) {
            self.inference.unify(result, wanted);
        }
    }

    pub(super) fn name_value(&mut self, name: &'a Name) -> hir::Expr {
        let path = ast::Path { segments: vec![name.clone()], span: name.span };
        match self.target(&path, PathUse::Expression(None)) {
            Some(target) => self.target_value(target, &path, &[], Want::Any),
            None => self.invalid(name.span),
        }
    }

    pub(super) fn path_value(
        &mut self,
        path: &'a ast::Path,
        type_args: &'a [ast::Type],
        want: Want,
    ) -> hir::Expr {
        if let [name] = &path.segments[..]
            && let "Ok" | "Err" = &*name.text
            && self.local(&name.text).is_none()
        {
            let message = format!("`{}` needs a value: `{}(value)`", name.text, name.text);
            self.report(Diagnostic::new("E0422", name.span, message));
            return self.invalid(path.span);
        }
        match self.target(path, PathUse::Expression(None)) {
            Some(target) => self.target_value(target, path, type_args, want),
            None => self.invalid(path.span),
        }
    }

    fn target_value(
        &mut self,
        target: Target<'a>,
        path: &ast::Path,
        type_args: &'a [ast::Type],
        want: Want,
    ) -> hir::Expr {
        let span = path.span;
        let (kind, ty) = match target {
            Target::Local(local) => {
                self.check_not_in_place(local, span);
                (ExprKind::Local(local), self.local_type(local))
            }
            Target::Const(item) => {
                let Signature::Const(ty) = self.shared.signatures.get(item) else {
                    return self.invalid(span);
                };
                self.constants.push((item, span));
                (ExprKind::Const(item), ty.clone())
            }
            Target::Function(item, _) if self.builtin().includes(item) => {
                return self.included_file(item, &[], span);
            }
            Target::Function(item, signature) => {
                let args = self.function_arguments(signature, Vec::new(), type_args, span);
                let callee = Callee { item, method: None, type_args: args, implementer: None };
                self.function_value(callee, signature, span)
            }
            Target::Associated(item, index, signature) => {
                let outer = self.associated_arguments(item, path, signature);
                let args = self.function_arguments(signature, outer, type_args, span);
                let method = Some(index as u32);
                let callee = Callee { item, method, type_args: args, implementer: None };
                self.function_value(callee, signature, span)
            }
            Target::Variant(item, index) => {
                let signature = self.type_signature(item).expect("the path names an enum");
                let TypeBody::Enum(variants) = &signature.body else { return self.invalid(span) };
                if variants[index].1 != VariantFields::Unit {
                    let name = self.text(span);
                    let form = super::pattern::variant_form(name, &variants[index].1);
                    let message = format!("this variant has values: `{form}`");
                    let mut error = Diagnostic::new("E0422", span, message);
                    if matches!(&variants[index].1, VariantFields::Tuple(types) if types.len() == 1)
                    {
                        error = error.help(format!(
                            "give it the value: `{name}(value)`; as a function it is `value => {name}(value)`"
                        ));
                    }
                    self.report(error);
                    return self.invalid(span);
                }
                let args = self.variant_arguments(item, path, type_args);
                let ty = self.generic(item, args);
                self.guide(&ty, want);
                (ExprKind::Variant { item, variant: index as u32, fields: Vec::new() }, ty)
            }
            Target::Type(item) => {
                let message = format!("`{}` is a type, not a value", self.text(span));
                let help = match self.first_variant(&self.generic(item, Vec::new())) {
                    Some(variant) => format!("write a variant, such as `{variant}`"),
                    None => "build a value with `Type { field: value }`".to_string(),
                };
                self.report(Diagnostic::new("E0400", span, message).help(help));
                return self.invalid(span);
            }
        };
        hir::Expr { kind, ty, span }
    }

    fn function_value(
        &mut self,
        callee: Callee,
        signature: &FunctionSignature,
        span: Span,
    ) -> (ExprKind, Type) {
        self.check_purity(callee.item, signature, span);
        if signature.params.iter().any(|param| param.mutable) {
            let message = "a function with a `mut` parameter cannot be a value";
            self.report(Diagnostic::new("E0433", span, message).help("call it from a closure"));
        }
        if callee.item == self.builtin().assert {
            let help = "call it from a closure: `condition => assert(condition)`";
            self.report(Diagnostic::new("E0433", span, "`assert` cannot be a value").help(help));
        }
        let one = |ty: &Type| ty.substitute(&callee.type_args, None);
        let params = signature.params.iter().map(|param| one(&param.ty)).collect();
        let ty = Type::Function { params, result: one(&signature.result).into() };
        (ExprKind::Function(callee), ty)
    }

    /// The type arguments of a function: `outer` for its type, then its own. Inference finds the
    /// ones that are not written.
    fn function_arguments(
        &mut self,
        signature: &FunctionSignature,
        outer: Vec<Type>,
        written: &'a [ast::Type],
        span: Span,
    ) -> Vec<Type> {
        let mut args = outer;
        if written.len() > signature.generics.len() {
            let (expected, found) = (signature.generics.len(), written.len());
            let message = format!(
                "`{}` takes at most {expected} type arguments, found {found}",
                signature.name
            );
            self.report(Diagnostic::new("E0301", span, message));
        }
        for index in 0..signature.generics.len() {
            args.push(match written.get(index) {
                Some(ty) => self.written(ty),
                None => self.inference.fresh(),
            });
        }
        for (index, generic) in signature.generics.iter().enumerate() {
            let ty = args[signature.outer_generics + index].clone();
            for bound in &generic.bounds {
                self.require(&ty, bound.substitute(&args, None), span);
            }
        }
        args
    }

    /// Reports each function that is not pure once.
    fn check_purity(&mut self, item: ItemId, signature: &FunctionSignature, span: Span) {
        if !self.pure || signature.pure {
            return;
        }
        let name = &signature.name;
        let message = format!("a pure function cannot use `{name}`, which is not pure");
        if self.errors.iter().any(|error| error.message == message) {
            return;
        }
        let help = if is_standard(&self.shared.program.module(item.module).source.name) {
            "call it in a function that is not `pure`".into()
        } else {
            format!(
                "write `pure fn {name}` when it has no input or output; else call it in a function that is not `pure`"
            )
        };
        self.report(Diagnostic::new("E0430", span, message).help(help));
    }

    // Calls

    /// `include_text("data.txt")` is the text of the file, and `include_bytes` its bytes.
    fn included_file(
        &mut self,
        function: ItemId,
        args: &'a [ast::Argument],
        span: Span,
    ) -> hir::Expr {
        let is_text = function == self.builtin().include_text;
        let name = if is_text { "include_text" } else { "include_bytes" };
        let path = match args {
            [arg] if arg.is_plain() => self.text_literal(&arg.value),
            _ => None,
        };
        let Some(path) = path else {
            let message = format!("`{name}` needs the path of a file as a text in quotes");
            let help = format!("write it as `{name}(\"data.txt\")`");
            self.report(Diagnostic::new("E0443", span, message).help(help));
            return self.invalid(span);
        };
        let source = &self.shared.program.module(self.module).source.file;
        let file = source.with_file_name("").join(&*path);
        let data = match std::fs::read(&file) {
            Ok(data) => data,
            Err(error) => {
                let message = format!("cannot read `{}`: {error}", file.display());
                let help = "the path starts from the directory of this source file";
                self.report(Diagnostic::new("E0443", span, message).help(help));
                return self.invalid(span);
            }
        };
        self.shared.included.lock().unwrap().insert(file.clone());
        if !is_text {
            let ty = self.plain(self.builtin().bytes);
            return hir::Expr { kind: ExprKind::Literal(Constant::Bytes(data.into())), ty, span };
        }
        let Ok(text) = String::from_utf8(data) else {
            let message = format!("`{}` is not UTF-8 text", file.display());
            let help = "`include_bytes` gives the file as `bytes`";
            self.report(Diagnostic::new("E0443", span, message).help(help));
            return self.invalid(span);
        };
        let ty = self.plain(self.builtin().str);
        hir::Expr { kind: ExprKind::Literal(Constant::Str(text.into())), ty, span }
    }

    /// The value of a text without interpolation.
    fn text_literal(&self, value: &ast::Expr) -> Option<std::sync::Arc<str>> {
        let constant = match &value.kind {
            ast::ExprKind::Literal(ast::Literal::RawStr) => {
                literal::constant(ast::Literal::RawStr, self.text(value.span))
            }
            ast::ExprKind::String(parts) => match &parts[..] {
                [ast::StringPart::Text(span)] => literal::string(self.text(*span)),
                _ => return None,
            },
            _ => return None,
        };
        let Constant::Str(text) = constant else { return None };
        Some(text)
    }

    pub(super) fn call(
        &mut self,
        callee: &'a ast::Expr,
        args: &'a [ast::Argument],
        span: Span,
        want: Want,
    ) -> hir::Expr {
        let error = self.errors.len();
        let ast::ExprKind::Path { path, type_args } = &callee.kind else {
            let value = self.infer(callee, Want::Any);
            if value.ty == Type::Unknown && self.errors.len() > error {
                let mut inner = callee;
                while let ast::ExprKind::Paren(expr) = &inner.kind {
                    inner = expr;
                }
                if let ast::ExprKind::Path { path, type_args } = &inner.kind {
                    let checked = self.check_stray(args);
                    self.check_call_fix(
                        error,
                        path,
                        CallEdit { written: type_args, args: &checked, grouped: true },
                    );
                    return self.invalid(span);
                }
            }
            return self.call_value(value, args, span);
        };
        if let [name] = &path.segments[..]
            && let "Ok" | "Err" = &*name.text
        {
            return self.result_value(name, args, span, want);
        }
        let empty_call = (args.is_empty() && type_args.is_empty()).then_some((span, want));
        let Some(target) = self.target(path, PathUse::Expression(empty_call)) else {
            let checked = if let ([name], [receiver, others @ ..]) = (&path.segments[..], args)
                && !matches!(receiver.value.kind, ast::ExprKind::Closure { .. })
            {
                let value = self.infer(&receiver.value, Want::Any);
                let mut checked = self.check_stray(others);
                let edit = CallEdit { written: type_args, args: &checked, grouped: false };
                self.suggest_method_call(
                    error,
                    (name, callee.span),
                    (&receiver.value, &value),
                    edit,
                    span,
                );
                checked.insert(0, (receiver, value));
                checked
            } else {
                self.check_stray(args)
            };
            self.check_call_fix(
                error,
                path,
                CallEdit { written: type_args, args: &checked, grouped: false },
            );
            return self.invalid(span);
        };
        let (item, method, signature, outer) = match target {
            Target::Function(item, _) if self.builtin().includes(item) => {
                return self.included_file(item, args, span);
            }
            Target::Function(item, signature) => (item, None, signature, Vec::new()),
            Target::Associated(item, index, signature) => {
                let outer = self.associated_arguments(item, path, signature);
                (item, Some(index as u32), signature, outer)
            }
            Target::Variant(item, index) => {
                let type_args = self.variant_arguments(item, path, type_args);
                return self.variant_call(path, (item, index, type_args), args, span, want);
            }
            Target::Type(item) => return self.type_call(item, path, span),
            other => {
                let callee = self.target_value(other, path, type_args, Want::Any);
                return self.call_value(callee, args, span);
            }
        };
        self.check_purity(item, signature, path.span);
        let type_args = self.function_arguments(signature, outer, type_args, path.span);
        let callee = Callee { item, method, type_args, implementer: None };
        self.finish_call(callee, signature, None, args, span, want)
    }

    fn type_call(&mut self, item: ItemId, path: &ast::Path, span: Span) -> hir::Expr {
        let name = self.text(path.span);
        let builtin = self.builtin();
        let help = if item == builtin.str {
            "write the value in a text: `\"{value}\"`".to_string()
        } else if item == builtin.bool {
            "compare the value, such as `x != 0`".into()
        } else if item == builtin.int {
            "convert a `num` with `x.floor()` or `x.round()`, and a text with `int::parse(text)`"
                .into()
        } else if item == builtin.num {
            "an `int` is a `num` already; convert a `float` with `x.to_num()`, and a text with \
             `num::parse(text)`"
                .into()
        } else if item == builtin.float {
            "convert an `int` or `num` with `x.to_float()`, and a text with `float::parse(text)`"
                .into()
        } else if let Some(help) = habits::function(name, "from") {
            help.into()
        } else {
            format!("build a value with `{name} {{ field: value }}`")
        };
        let message = format!("`{name}` is a type, not a function");
        self.report(Diagnostic::new("E0400", path.span, message).help(help));
        self.invalid(span)
    }

    fn check_payload_argument(&mut self, arg: &ast::Argument) {
        if let Some(name) = &arg.name {
            let message = "the values of this variant have no names";
            self.report(Diagnostic::new("E0406", name.span, message));
        }
        if arg.mutable {
            let message = "a variant takes a value; remove `mut`";
            self.report(Diagnostic::new("E0407", arg.value.span, message));
        }
    }

    /// `Ok(value)` or `Err(error)`.
    fn result_value(
        &mut self,
        name: &Name,
        args: &'a [ast::Argument],
        span: Span,
        want: Want,
    ) -> hir::Expr {
        let [arg] = args else {
            let message = format!("`{}` takes one value", name.text);
            self.report(Diagnostic::new("E0406", span, message));
            return self.invalid(span);
        };
        self.check_payload_argument(arg);
        let wanted = match want {
            Want::Type(ty) => match self.inference.shallow(ty).clone() {
                Type::Fallible { value, errors } => Some((Type::clone(&value), errors.to_vec())),
                _ => None,
            },
            _ => None,
        };
        if &*name.text == "Ok" {
            let (value, errors) = match wanted {
                Some((ty, errors)) => (self.expect(&arg.value, &ty), errors),
                None => (self.infer(&arg.value, Want::Any), Vec::new()),
            };
            let ty = Type::Fallible { value: value.ty.clone().into(), errors: errors.into() };
            return hir::Expr { kind: ExprKind::Ok(Box::new(value)), ty, span };
        }
        let error = self.infer(&arg.value, Want::Any);
        let error_type = self.inference.resolve(&error.ty);
        if error_type == Type::Unknown {
            return self.invalid(span);
        }
        let members = match &error_type {
            Type::Union(members) => members.to_vec(),
            single => vec![single.clone()],
        };
        let Some((value, errors)) = wanted else {
            let ty = Type::fallible(self.inference.fresh(), members);
            return hir::Expr { kind: ExprKind::Err(Box::new(error)), ty, span };
        };
        if !self.widens(&members, &errors) {
            let all = Type::fallible(value.clone(), [&errors[..], &members].concat());
            let error_text = self.show(&error_type);
            let message = format!("the result type does not have the error `{error_text}`");
            let result = self.inference.resolve(&self.result.clone());
            let is_result = matches!(&result, Type::Fallible { errors: declared, .. } if declared[..] == errors[..]);
            let help = if self.depth > 0 {
                "a closure cannot declare its errors: write `Err(...)?` here, and the other results without `Ok`".into()
            } else if is_result {
                self.declare_errors(&members, &errors, &all)
            } else if let Some(text) = self.annotation(&all) {
                format!("write the type before the value: `let name: {text} = ...`")
            } else {
                "include the missing error in the variable type".into()
            };
            self.report(Diagnostic::new("E0411", span, message).help(help));
        }
        let ty = Type::Fallible { value: value.into(), errors: errors.into() };
        hir::Expr { kind: ExprKind::Err(Box::new(error)), ty, span }
    }

    fn variant_call(
        &mut self,
        path: &ast::Path,
        (item, index, type_args): (ItemId, usize, Vec<Type>),
        args: &'a [ast::Argument],
        span: Span,
        want: Want,
    ) -> hir::Expr {
        let signature = self.type_signature(item).expect("the path names an enum");
        let TypeBody::Enum(variants) = &signature.body else { return self.invalid(span) };
        let types = match &variants[index].1 {
            VariantFields::Tuple(types) if types.len() == args.len() => types,
            other => {
                let form = super::pattern::variant_form(self.text(path.span), other);
                let message = format!("this variant has the form `{form}`");
                self.report(Diagnostic::new("E0422", span, message));
                return self.invalid(span);
            }
        };
        let ty = self.generic(item, type_args.clone());
        self.guide(&ty, want);
        let mut fields = Vec::new();
        for (position, (arg, field)) in args.iter().zip(types).enumerate() {
            self.check_payload_argument(arg);
            let field = field.substitute(&type_args, None);
            fields.push((position as u32, self.expect(&arg.value, &field)));
        }
        hir::Expr { kind: ExprKind::Variant { item, variant: index as u32, fields }, ty, span }
    }

    fn call_value(
        &mut self,
        callee: hir::Expr,
        args: &'a [ast::Argument],
        span: Span,
    ) -> hir::Expr {
        let ty = self.inference.shallow(&callee.ty).clone();
        let Type::Function { params, result } = &ty else {
            self.check_stray(args);
            if ty != Type::Unknown {
                let message = format!("`{}` cannot be called", self.show(&ty));
                let mut error = Diagnostic::new("E0434", callee.span, message);
                if let Some(name) = self.local_name(&callee)
                    && let Some(Meaning::Item(item)) = self.meaning(name)
                    && let Signature::Function(_) = self.shared.signatures.get(item)
                {
                    error = error.help(format!(
                        "a variable `{name}` hides the function `{name}`: rename the variable"
                    ));
                }
                self.report(error);
            }
            return self.invalid(span);
        };
        if params.len() != args.len() {
            let message =
                format!("this function takes {}, found {}", arguments(params.len()), args.len());
            self.report(Diagnostic::new("E0406", span, message));
            return self.invalid(span);
        }
        let before = self.changes.len();
        let mut values = Vec::new();
        for (arg, param) in args.iter().zip(params.iter()) {
            if !arg.is_plain() {
                let message = "a function value has only plain positional parameters";
                self.report(Diagnostic::new("E0406", arg.value.span, message));
            }
            values.push(self.expect(&arg.value, param));
        }
        let plain = values.iter().map(|value| (value, false));
        self.check_old_value(None, plain, before..self.changes.len(), self.text(callee.span));
        let kind = ExprKind::CallValue { callee: Box::new(callee), args: values };
        hir::Expr { kind, ty: Type::clone(result), span }
    }

    fn finish_call(
        &mut self,
        callee: Callee,
        signature: &'a FunctionSignature,
        receiver: Option<hir::Expr>,
        args: &'a [ast::Argument],
        span: Span,
        want: Want,
    ) -> hir::Expr {
        let one = |ty: &Type| ty.substitute(&callee.type_args, callee.implementer.as_ref());
        let result = self.join_failures(one(&signature.result), signature);
        let params: Vec<_> = signature.params.iter().map(|param| one(&param.ty)).collect();
        self.guide(&result, want);
        let before = self.changes.len();
        let args = self.arguments(signature, &params, args, span);
        self.settle(&result, want);
        let unchanged = receiver.as_ref().filter(|_| signature.receiver == Some(false));
        let values = args.iter().map(|arg| (&arg.value, arg.mutable));
        self.check_old_value(unchanged, values, before..self.changes.len(), &signature.name);
        let changed = receiver.iter().filter(|_| signature.receiver == Some(true));
        let changed = changed.chain(args.iter().filter(|arg| arg.mutable).map(|arg| &arg.value));
        self.check_separate(&changed.collect::<Vec<_>>(), &signature.name);
        let receiver = receiver.map(Box::new);
        hir::Expr { kind: ExprKind::Call { callee, receiver, args }, ty: result, span }
    }

    /// Reports two places of one call that can overlap. The function could replace one while it still
    /// has the address of the other.
    fn check_separate(&mut self, places: &[&hir::Expr], name: &str) {
        for (at, place) in places.iter().enumerate() {
            let Some(other) = places[..at].iter().find(|other| can_overlap(other, place)) else {
                continue;
            };
            let (other, text) = (self.text(other.span), self.text(place.span));
            let message = format!(
                "`{name}` cannot change `{other}` and `{text}` in one call: they can overlap"
            );
            let help = "pass different fields or variables; or copy one to a `let mut` variable, and \
                        assign it after the call";
            self.report(Diagnostic::new("E0458", place.span, message).help(help));
        }
    }

    /// Reports a whole variable that an argument after it changes: the function would get the value
    /// from before the change. `changes` are those of the arguments.
    fn check_old_value<'b>(
        &mut self,
        receiver: Option<&'b hir::Expr>,
        args: impl Iterator<Item = (&'b hir::Expr, bool)> + Clone,
        changes: Range<usize>,
        name: &str,
    ) {
        if changes.is_empty() {
            return;
        }
        let Some((local, place)) = stale_argument(receiver, args.clone(), &self.changes[changes])
        else {
            return;
        };
        let changing =
            args.map(|(arg, _)| arg.span).find(|span| span.end >= place.end).unwrap_or(place);
        let variable = &self.locals[local.0 as usize].name;
        let message = format!("`{name}` gets `{variable}` from before this argument changes it");
        let help = format!(
            "store this argument in a variable before the call; or, for the old value, write \
             `let old = {variable};` before the call"
        );
        self.report(Diagnostic::new("E0446", changing, message).help(help));
    }

    /// `T ! E` when `T` can fail too: one union of all the errors. A success has no wrapper at run
    /// time, so the value is already right. Osso code must not see this inside a function, because
    /// its patterns for `E` would also match the errors in `T`.
    fn join_failures(&mut self, result: Type, signature: &FunctionSignature) -> Type {
        if !signature.has_body
            && let Type::Fallible { value, errors } = &result
            && let Type::Fallible { value, errors: inner } = self.inference.resolve(value)
        {
            return Type::fallible(Type::clone(&value), [&*inner, &**errors].concat());
        }
        result
    }

    fn match_parameters(
        &mut self,
        signature: &FunctionSignature,
        params: &[Type],
        args: &[ast::Argument],
        span: Span,
    ) -> Option<Vec<Option<usize>>> {
        let mut positions = Vec::with_capacity(args.len());
        let mut given = vec![false; signature.params.len()];
        let mut locate = argument_positions(signature);
        for (index, arg) in args.iter().enumerate() {
            let position = locate(index, arg);
            if position.is_none()
                && let Some(name) = &arg.name
            {
                self.unknown_parameter(signature, name);
            }
            if let Some(position) = position
                && std::mem::replace(&mut given[position], true)
            {
                let message = format!("`{}` already has a value", signature.params[position].name);
                self.report(Diagnostic::new("E0406", arg.value.span, message));
            }
            positions.push(position);
        }
        self.check_argument_count(signature, params, args, &given, span).then_some(positions)
    }

    fn arguments(
        &mut self,
        signature: &'a FunctionSignature,
        params: &[Type],
        args: &'a [ast::Argument],
        span: Span,
    ) -> Vec<Arg> {
        let Some(positions) = self.match_parameters(signature, params, args, span) else {
            self.check_stray(args);
            return Vec::new();
        };
        let mut values: Vec<Option<Arg>> = args.iter().map(|_| None).collect();
        // Other arguments can determine both closure inputs and the errors of a callback.
        for callbacks in [false, true] {
            for (index, arg) in args.iter().enumerate() {
                let param = positions[index].map(|i| &params[i]);
                if needs_argument_types(arg, param) != callbacks {
                    continue;
                }
                let Some(position) = positions[index] else {
                    self.check_stray(std::slice::from_ref(arg));
                    continue;
                };
                let param = &signature.params[position];
                let value = self.argument(arg, &params[position], param);
                values[index] = Some(Arg { param: position as u32, mutable: param.mutable, value });
            }
            self.solve_bounds();
        }
        values.into_iter().flatten().collect()
    }

    fn unknown_parameter(&mut self, signature: &FunctionSignature, name: &Name) {
        let message = format!("`{}` has no parameter `{}`", signature.name, name.text);
        let error = Diagnostic::new("E0406", name.span, message);
        let names: Vec<_> = signature.params.iter().map(|param| &*param.name).collect();
        self.report(suggest(error, name, "parameters", &names));
    }

    fn check_argument_count(
        &mut self,
        signature: &FunctionSignature,
        params: &[Type],
        args: &[ast::Argument],
        given: &[bool],
        span: Span,
    ) -> bool {
        let parameter = |index: usize| {
            format!("{}: {}", signature.params[index].name, self.show(&params[index]))
        };
        let positional = args.iter().filter(|arg| arg.name.is_none()).count();
        if positional > signature.params.len() {
            let count = signature.params.len();
            let message =
                format!("`{}` takes {}, found {positional}", signature.name, arguments(count));
            let help = if &*signature.name == "assert" {
                "remove the text: a failure shows the condition; for your own text, write \
                 `if !condition { panic(\"text\"); }`"
                    .to_string()
            } else if matches!(&*signature.name, "print" | "print_error") {
                format!("write one text: `{}(\"{{a}} {{b}}\")`", signature.name)
            } else {
                let names: Vec<_> = (0..count).map(parameter).collect();
                format!("the parameters are ({})", names.join(", "))
            };
            self.report(Diagnostic::new("E0406", span, message).help(help));
            return false;
        }
        let missing: Vec<_> = signature
            .params
            .iter()
            .enumerate()
            .filter(|(index, param)| !param.has_default && !given[*index])
            .map(|(index, _)| format!("`{}`", parameter(index)))
            .collect();
        if !missing.is_empty() {
            let message = format!("`{}` also needs {}", signature.name, missing.join(", "));
            self.report(Diagnostic::new("E0406", span, message));
        }
        missing.is_empty()
    }

    fn argument(&mut self, arg: &'a ast::Argument, ty: &Type, param: &ParamSignature) -> hir::Expr {
        if !param.mutable {
            if arg.mutable {
                let message = "the function does not change this argument; remove `mut`";
                self.report(Diagnostic::new("E0407", arg.value.span, message));
            }
            return self.expect(&arg.value, ty);
        }
        // The new value goes back to the place, so a conversion is not possible.
        let value = self.infer(&arg.value, Want::Type(ty));
        if !self.inference.unify(&value.ty, ty) {
            self.mismatch(&value.ty.clone(), ty, value.span);
        }
        if !arg.mutable {
            // Do not choose between changing the caller's variable and using a local copy.
            let fixed = self.is_fixed(&value);
            let (message, caller) = if fixed {
                (
                    "the function changes the variable of the caller, and this is not a `let mut` variable",
                    "store it in a `let mut` variable and write `mut` before it".to_string(),
                )
            } else {
                let name = self.text(arg.value.span);
                (
                    "the function changes this argument, so the call must say `mut`",
                    format!("write `mut {name}` when `{name}` must change here too"),
                )
            };
            let help = format!(
                "{caller}; for a local copy, remove `mut` from parameter `{name}` and start the \
                 function with `let mut {name};`",
                name = param.name
            );
            self.report(Diagnostic::new("E0407", arg.value.span, message).help(help));
            if fixed {
                return value;
            }
        }
        self.check_mutable(&value);
        value
    }

    /// Finds the errors in arguments that have no parameter. A type that only the parameter gives,
    /// such as the one of a closure parameter, is not another error.
    fn check_stray(&mut self, args: &'a [ast::Argument]) -> Vec<CheckedArgument<'a>> {
        args.iter().map(|arg| (arg, self.infer(&arg.value, Want::Type(&Type::Unknown)))).collect()
    }

    /// The habit `f(a, b)` for a method `a.f(b)`: changes the error about the unknown function.
    fn suggest_method_call(
        &mut self,
        error: usize,
        (name, callee): (&Name, Span),
        (receiver, value): (&ast::Expr, &hir::Expr),
        edit: CallEdit<'_>,
        span: Span,
    ) {
        let ty = self.inference.resolve(&value.ty);
        if !self.method_names(&ty).contains(&&*name.text) {
            return;
        }
        let Some(method) = self.find_method(&ty, &name.text) else { return };
        let message = format!("`{}` is a method, not a function", name.text);
        let diagnostic = Diagnostic::new("E0400", name.span, message);
        let diagnostic = if self.can_suggest_call(value, &method, edit) {
            diagnostic.fix(span, self.method_rewrite(receiver, callee, edit.args, span))
        } else {
            diagnostic.help(method_help(method.signature))
        };
        if let Some(error) = self.errors.get_mut(error) {
            *error = diagnostic;
        }
    }

    fn method_rewrite(
        &self,
        receiver: &ast::Expr,
        callee: Span,
        others: &[CheckedArgument<'_>],
        span: Span,
    ) -> String {
        let (prefix, others) = match others {
            [] => ("", ""),
            [(first, _), ..] => {
                let start =
                    first.name.as_ref().map_or(first.value.span.start, |name| name.span.start);
                let prefix = if first.name.is_none() && first.mutable { "mut " } else { "" };
                (prefix, self.text(Span { start, end: span.end - 1 }))
            }
        };
        let text = self.text(receiver.span);
        let needs_parentheses = matches!(
            receiver.kind,
            ast::ExprKind::Binary { .. }
                | ast::ExprKind::Unary { .. }
                | ast::ExprKind::Range { .. }
                | ast::ExprKind::If { .. }
                | ast::ExprKind::Match { .. }
        );
        let receiver = if needs_parentheses { format!("({text})") } else { text.to_string() };
        format!("{receiver}.{}({prefix}{others})", self.text(callee))
    }

    // Methods

    pub(super) fn method_call(
        &mut self,
        value: &'a ast::Expr,
        name: &'a Name,
        type_args: &'a [ast::Type],
        args: &'a [ast::Argument],
        span: Span,
        want: Want,
    ) -> hir::Expr {
        if self.refuse_dot_after_type(value, name) {
            self.check_stray(args);
            return self.invalid(span);
        }
        let mut receiver = self.infer(value, Want::Any);
        let mut ty = self.inference.resolve(&receiver.ty);
        let mut found = self.find_method(&ty, &name.text);
        if found.is_none() && self.is(&ty, self.builtin().int) {
            let num = self.num();
            found = self.find_method(&num, &name.text);
            if found.is_some() {
                receiver = self.convert(Conversion::IntToNum, receiver, num.clone());
                ty = num;
            }
        }
        let sliced = &*name.text == "slice"
            && match &found {
                Some(method) => self.takes_open_range(method.callee.item),
                None => ty == Type::Unknown,
            };
        if sliced {
            self.sliced = args.first().map(|range| range.value.span);
        }
        let Some(Method { mut callee, signature }) = found else {
            let checked = self.check_stray(args);
            if ty != Type::Unknown {
                let edit = CallEdit { written: type_args, args: &checked, grouped: false };
                self.unknown_method(&receiver, &ty, name, edit, span);
            }
            return self.invalid(span);
        };
        if callee.implementer.is_none() {
            self.check_method_access(callee.item, signature, name);
        }
        match signature.receiver {
            Some(true) => self.check_mutable(&receiver),
            Some(false) => {}
            None => {
                if let Some(owner) = self.type_signature(callee.item)
                    && needs_implementation(owner, signature)
                {
                    self.report(abstract_function(owner, name));
                    return self.invalid(span);
                }
                let message = format!("`{}` has no `self` parameter", name.text);
                let shown = self.show(&ty);
                let type_name = shown.split('<').next().unwrap_or(&shown);
                let help = format!("call it as `{}::{}(...)`", type_name, name.text);
                self.report(Diagnostic::new("E0432", name.span, message).help(help));
                return self.invalid(span);
            }
        }
        self.check_purity(callee.item, signature, name.span);
        callee.type_args =
            self.function_arguments(signature, callee.type_args, type_args, name.span);
        self.finish_call(callee, signature, Some(receiver), args, span, want)
    }

    /// Whether the `slice` of this type knows the end of `start..`.
    fn takes_open_range(&self, item: ItemId) -> bool {
        let builtin = self.builtin();
        [builtin.str, builtin.bytes, builtin.list].contains(&item)
    }

    /// The habit `Type.name` for a function or a variant of a type.
    pub(super) fn refuse_dot_after_type(&mut self, value: &ast::Expr, name: &Name) -> bool {
        let ast::ExprKind::Path { path, .. } = &value.kind else { return false };
        if path.segments.len() == 1 && self.local(&path.segments[0].text).is_some() {
            return false;
        }
        let Some(item) = self.type_at(&path.segments) else { return false };
        let Some(signature) = self.type_signature(item) else { return false };
        let key = (item, &*name.text);
        let method = self.shared.methods.get(&key).map(|&i| &signature.methods[i]);
        if method.is_some_and(|method| needs_implementation(signature, method)) {
            self.report(abstract_function(signature, name));
            return true;
        }
        let is_function = method.is_some_and(|method| method.receiver.is_none());
        let is_variant = self.shared.variants.contains_key(&key);
        if !is_function && !is_variant {
            return false;
        }
        let what = if is_function { "function" } else { "variant" };
        let message =
            format!("a {what} of a type needs `::`: `{}::{}`", self.text(value.span), name.text);
        let dot = Span::new(value.span.end as usize, name.span.start as usize);
        self.report(Diagnostic::new("E0400", name.span, message).fix(dot, "::"));
        true
    }

    pub(super) fn find_method(&self, ty: &Type, name: &str) -> Option<Method<'a>> {
        let in_type = |item: ItemId, args: &[Type], implementer: Option<Type>| {
            let signature = self.type_signature(item)?;
            let &index = self.shared.methods.get(&(item, name))?;
            let type_args = args.to_vec();
            let callee = Callee { item, method: Some(index as u32), type_args, implementer };
            Some(Method { callee, signature: &signature.methods[index] })
        };
        let from_traits = || {
            self.trait_candidates(ty, TraitQuery::Method(name))
                .iter()
                .find_map(|named| in_type(named.item, &named.args, Some(ty.clone())))
        };
        if let Type::Named(named) = ty
            && let Some(own) = in_type(named.item, &named.args, None)
        {
            // A method of a trait is as public as the trait.
            let hidden = named.item.module != self.module && !own.signature.public;
            return if hidden { from_traits().or(Some(own)) } else { Some(own) };
        }
        if let Type::Fallible { value, errors } = ty {
            let args = [Type::clone(value), Type::union(errors.to_vec())];
            return in_type(self.builtin().fallible, &args, None);
        }
        if matches!(ty, Type::Variable(_) | Type::Unknown) {
            return None;
        }
        let automatic = |item: ItemId| {
            let is_implemented = self.implements(ty, &Named { item, args: [].into() });
            is_implemented.then(|| in_type(item, &[], Some(ty.clone())))?
        };
        let builtin = self.builtin();
        from_traits().or_else(|| automatic(builtin.show)).or_else(|| automatic(builtin.ord))
    }

    /// Reports the use of the method or field at `part` of a value without a known type.
    pub(super) fn report_unknown_type(&mut self, value: &hir::Expr, part: Span) {
        let message =
            format!("the type of the value is not known, so `{}` is not", part.text(self.source));
        let help = self.missing_type_help(value);
        self.report(Diagnostic::new("E0403", part, message).help(help));
    }

    fn local_name(&self, value: &hir::Expr) -> Option<&str> {
        let ExprKind::Local(local) = value.kind else { return None };
        Some(&self.locals[local.0 as usize].name)
    }

    /// Where to write the type of a value.
    fn missing_type_help(&self, value: &hir::Expr) -> String {
        let name = self.local_name(value).unwrap_or("_");
        // The value often comes from a variable that starts empty, such as `let mut items = [];`.
        if let Type::Variable(wanted) = *self.inference.shallow(&value.ty)
            && let Some(source) = self.locals.iter().find(|local| {
                let ty = self.inference.resolve(&local.ty);
                !matches!(ty, Type::Variable(_)) && any_variable(&ty, &|index| index == wanted)
            })
        {
            let start = if source.mutable { "let mut" } else { "let" };
            let ty = self.show(&source.ty).replace('_', "Type");
            return format!(
                "write the type of `{0}` where it starts: `{start} {0}: {ty} = ...`",
                source.name
            );
        }
        // A step of a pipe has no name.
        if name == "_" {
            return "write the type where the value is declared".into();
        }
        format!(
            "write the type of `{name}`: `({name}: Type) => ...` for a closure, or `let {name}: Type = ...`"
        )
    }

    fn unknown_method(
        &mut self,
        receiver: &hir::Expr,
        ty: &Type,
        name: &Name,
        edit: CallEdit<'_>,
        span: Span,
    ) {
        let ty_text = self.show(ty);
        if let Type::Variable(_) = ty {
            self.report_unknown_type(receiver, name.span);
            return;
        }
        let message = format!("`{ty_text}` has no method `{}`", name.text);
        let error = Diagnostic::new("E0404", name.span, message);
        if let Some(variable) = self.hidden_module(receiver, name) {
            let dot = Span { start: receiver.span.end, end: name.span.start };
            let help = format!(
                "`{variable}` is a variable here; `{}` is in the module `{variable}`, and `::` names an item of a module",
                name.text
            );
            self.report(error.help(help).fix(dot, "::"));
            return;
        }
        if let Some(help) = self.function_help(receiver, ty, name) {
            self.report(error.help(help));
            return;
        }
        let redundant = |diagnostic: Diagnostic| {
            if edit.args.is_empty() {
                diagnostic.fix(Span { start: receiver.span.end, end: span.end }, "")
            } else {
                diagnostic
            }
        };
        let error = match (&*name.text, self.method_habit(ty, name)) {
            (
                "clone" | "to_owned" | "iter" | "into_iter" | "collect" | "into" | "as_str"
                | "as_ref",
                _,
            ) => redundant(error.help("values need no copy, borrow or iterator call")),
            ("to_num", _) if self.is(ty, self.builtin().int) => {
                redundant(error.help("an `int` is also a `num`, so it needs no call"))
            }
            (_, Some(Habit::Name(replacement))) => error.fix(name.span, replacement),
            (_, Some(Habit::Help(help))) => error.help(help),
            _ if let Some(help) = self.unhandled_help(receiver) => error.help(help),
            _ if self.is(ty, self.builtin().range) => {
                error.help("`(0..9).to_list()` is a list, which has more methods than a range")
            }
            _ => self.similar_method(error, ty, name),
        };
        let error = self.check_method_fix(error, receiver, ty, edit);
        self.report(error);
    }

    fn mutable_argument(&self, value: &hir::Expr) -> bool {
        let ExprKind::Local(local) = value.root().kind else { return false };
        let index = local.0 as usize;
        self.locals[index].mutable && self.depths[index] == self.depth && !self.is_byte_index(value)
    }

    fn can_suggest_call(&self, receiver: &hir::Expr, method: &Method, edit: CallEdit<'_>) -> bool {
        let signature = method.signature;
        if signature.receiver == Some(true) && !self.mutable_argument(receiver) {
            return false;
        }
        let callee = &method.callee;
        self.arguments_match(signature, edit, callee.type_args.clone(), callee.implementer.as_ref())
    }

    fn explicit_bounds_fit(&self, signature: &FunctionSignature, types: &[Type]) -> bool {
        let known = |ty: &Type| {
            !ty.any(&|part| {
                matches!(part, Type::Unknown | Type::Variable(_) | Type::Param(_) | Type::SelfType)
            })
        };
        let explicit = types.iter().skip(signature.outer_generics);
        explicit.zip(&signature.generics).all(|(ty, generic)| {
            !known(ty)
                || generic.bounds.iter().all(|bound| {
                    let bound = bound.substitute(types, None);
                    !bound.args.iter().all(known) || self.implements(ty, &bound)
                })
        })
    }

    fn arguments_match(
        &self,
        signature: &FunctionSignature,
        edit: CallEdit<'_>,
        mut types: Vec<Type>,
        implementer: Option<&Type>,
    ) -> bool {
        let CallEdit { written, args, grouped } = edit;
        if grouped
            && (args.len() != signature.params.len() || args.iter().any(|(arg, _)| !arg.is_plain()))
        {
            return false;
        }
        if written.len() > signature.generics.len() {
            return false;
        }
        // Method arguments follow the enclosing type's parameters.
        types.extend(written.iter().map(|ty| self.resolve_written(ty).0));
        if !self.explicit_bounds_fit(signature, &types) {
            return false;
        }
        let mut given = vec![false; signature.params.len()];
        let mut locate = argument_positions(signature);
        for (index, (arg, found)) in args.iter().enumerate() {
            let Some(position) = locate(index, arg) else { return false };
            let param = &signature.params[position];
            let target = param.ty.substitute(&types, implementer);
            if given[position]
                || param.mutable != arg.mutable
                || (arg.mutable && !self.mutable_argument(found))
                || !self.argument_fits((!arg.mutable).then_some(&arg.value), &found.ty, &target)
            {
                return false;
            }
            given[position] = true;
        }
        signature.params.iter().zip(given).all(|(param, given)| given || param.has_default)
    }

    /// Widening needs an expression to convert. A list literal has one per item, but
    /// an existing list has none, even when that list occurs inside another literal.
    fn argument_fits(&self, arg: Option<&ast::Expr>, found: &Type, target: &Type) -> bool {
        use Type::{Function, Named, Tuple};
        use ast::ExprKind as E;
        let found = self.inference.shallow(found);
        let target = self.inference.shallow(target);
        if self.is_never(found) || arg.is_some() && self.widens_int(found, target) {
            return true;
        }
        let kind = arg.map(|arg| &arg.kind);
        let items = match kind {
            Some(E::Paren(inner)) => return self.argument_fits(Some(inner), found, target),
            Some(E::Block(block)) => {
                return self.argument_fits(block.value.as_deref(), found, target);
            }
            Some(E::Tuple(items)) => items.as_slice(),
            _ => &[],
        };
        match (found, target) {
            (Named(a), Named(b)) => a.item == b.item && self.type_arguments_fit(kind, a, b),
            (Tuple(a), Tuple(b)) => self.items_fit(items, a, b),
            (Type::Fallible { value: a, .. }, Type::Fallible { value: b, .. }) => {
                self.argument_fits(None, a, b)
            }
            (Function { params: a, result: x }, Function { params: b, result: y }) => {
                let body = match kind {
                    Some(E::Closure { body, .. }) => Some(body.as_ref()),
                    _ => None,
                };
                self.items_fit(&[], a, b) && self.argument_fits(body, x, y)
            }
            (Named(_) | Tuple(_) | Function { .. }, Named(_) | Tuple(_) | Function { .. }) => false,
            _ => true,
        }
    }

    fn items_fit(&self, items: &[ast::Expr], found: &[Type], target: &[Type]) -> bool {
        found.len() == target.len()
            && found
                .iter()
                .zip(target)
                .enumerate()
                .all(|(i, (x, y))| self.argument_fits(items.get(i), x, y))
    }

    /// Only the constructor gives its argument the expected payload type.
    fn constructs_some(&self, callee: &ast::Expr) -> bool {
        let ast::ExprKind::Path { path, type_args } = &callee.kind else { return false };
        let (name, prefix) = path.segments.split_last().expect("a path has a segment");
        type_args.is_empty()
            && &*name.text == "Some"
            && if prefix.is_empty() {
                self.local("Some").is_none()
            } else {
                self.type_at(prefix) == Some(self.builtin().option)
            }
    }

    fn type_arguments_fit(&self, kind: Option<&ast::ExprKind>, a: &Named, b: &Named) -> bool {
        use ast::ExprKind as E;
        let fits =
            |i: usize, arg: &ast::Expr| self.argument_fits(Some(arg), &a.args[i], &b.args[i]);
        match kind {
            Some(E::List(values)) if a.item == self.builtin().list => {
                values.iter().all(|v| fits(0, v))
            }
            Some(E::Map(entries)) if a.item == self.builtin().map => {
                entries.iter().all(|(k, v)| fits(0, k) && fits(1, v))
            }
            Some(E::Call { callee, args })
                if a.item == self.builtin().option
                    && args.len() == 1
                    && self.constructs_some(callee) =>
            {
                fits(0, &args[0].value)
            }
            _ => self.items_fit(&[], &a.args, &b.args),
        }
    }

    /// A rename needs an available method that accepts these arguments.
    fn check_method_fix(
        &mut self,
        mut error: Diagnostic,
        receiver: &hir::Expr,
        ty: &Type,
        edit: CallEdit<'_>,
    ) -> Diagnostic {
        let Some(fix) = &error.fix else { return error };
        if fix.span != error.span {
            return error;
        }
        let method = self.find_method(ty, &fix.replacement);
        error.help = match method {
            Some(method) if self.can_suggest_call(receiver, &method, edit) => {
                return error;
            }
            Some(method) => Some(method_help(method.signature)),
            None => self.unhandled_help(receiver),
        };
        error.fix = None;
        error
    }

    /// The name of a variable that is also the name of a module with the item `name`.
    fn hidden_module(&self, receiver: &hir::Expr, name: &Name) -> Option<Box<str>> {
        let ExprKind::Local(local) = receiver.kind else { return None };
        let variable = &self.locals[local.0 as usize].name;
        let Some(Meaning::Module(module)) = self.meaning(variable) else { return None };
        self.visible_item(module, &name.text).map(|_| (**variable).into())
    }

    pub(super) fn method_as_field(
        &self,
        error: Diagnostic,
        receiver: &hir::Expr,
        name: &Name,
        method: Method,
    ) -> Diagnostic {
        let signature = method.signature;
        if signature.receiver.is_none() {
            let owner = self.type_signature(method.callee.item).expect("a method has a type");
            if needs_implementation(owner, signature) {
                return abstract_function(owner, name);
            }
            return error.help(format!("call it as `{}::{}`", owner.name, example_call(signature)));
        }
        if !self.can_suggest_call(receiver, &method, CallEdit::default()) {
            return error.help(method_help(signature));
        }
        if signature.name == name.text {
            let end = name.span.end as usize;
            error.fix(Span::new(end, end), "()")
        } else {
            error.fix(name.span, example_call(signature))
        }
    }

    pub(super) fn method_habit(&self, ty: &Type, name: &Name) -> Option<Habit> {
        let owner = match ty {
            Type::Fallible { .. } => "Fallible",
            Type::Named(Named { item, .. }) if item.module == self.builtin().str.module => {
                &*self.type_signature(*item)?.name
            }
            // Each type can have `show`.
            _ => "",
        };
        habits::method(owner, &name.text)
    }

    /// How to call a function, not a method, that takes the receiver first.
    fn function_help(&self, receiver: &hir::Expr, ty: &Type, name: &Name) -> Option<String> {
        let Type::Named(Named { item: owner, .. }) = ty else { return None };
        let found =
            self.meaning(&name.text).or_else(|| self.visible_item(owner.module, &name.text));
        let Some(Meaning::Item(item)) = found else { return None };
        let Signature::Function(function) = self.shared.signatures.get(item) else { return None };
        let (first, others) = function.params.split_first()?;
        if !matches!(&first.ty, Type::Named(named) if named.item == *owner) {
            return None;
        }
        let (name, value) = (&name.text, self.text(receiver.span));
        let others = if others.is_empty() { "" } else { ", ..." };
        Some(format!("`{name}` is a function, not a method: write `{name}({value}{others})`"))
    }

    fn has_callable_field(&self, ty: &Type, name: &str) -> bool {
        let Type::Named(named) = ty else { return false };
        let Some(record) = self.shared.records.get(&(named.item, None)) else { return false };
        let Some(&index) = record.positions.get(name) else { return false };
        let field = &record.fields[index];
        if !field.public && !self.shared.program.sees_private(self.module, named.item.module) {
            return false;
        }
        let ty = field.ty.substitute(&named.args, None);
        matches!(self.inference.shallow(&ty), Type::Function { .. })
    }

    fn similar_method(&self, error: Diagnostic, ty: &Type, name: &Name) -> Diagnostic {
        if self.has_callable_field(ty, &name.text) {
            return error.help(format!(
                "to call the function in the field, write `(value.{})(...)`",
                name.text
            ));
        }
        let methods = self.method_names(ty);
        // A spelling neighbor can be a different operation, e.g. atanh and tanh.
        if self.is(ty, self.builtin().float) {
            return error.help(format!("the methods are `{}`", methods.join("`, `")));
        }
        suggest(error, name, "methods", &methods)
    }

    /// The methods that code in this module can call on a value of the type.
    pub(super) fn method_names(&self, ty: &Type) -> Vec<&'a str> {
        let own = if let Type::Named(named) = ty { Some(named.item) } else { None };
        let traits = self.declared_traits(ty);
        let mut names = Vec::new();
        for item in own.into_iter().chain(traits.iter().map(|named| named.item)) {
            let sees_private = self.shared.program.sees_private(self.module, item.module);
            let methods = self.type_signature(item).into_iter().flat_map(|found| &found.methods);
            let callable = methods.filter(|method| {
                method.receiver.is_some() && (method.public || sees_private || Some(item) != own)
            });
            for method in callable {
                if !names.contains(&&*method.name) {
                    names.push(&*method.name);
                }
            }
        }
        names
    }
}

fn arguments(count: usize) -> String {
    format!("{count} argument{}", if count == 1 { "" } else { "s" })
}
