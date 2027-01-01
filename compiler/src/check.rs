//! Checks function bodies and builds their typed trees.

mod call;
mod error_params;
mod expression;
mod infer;
mod lost_value;
mod pattern;
#[cfg(test)]
mod tests;

use crate::ast::{self, ItemKind, Name};
use crate::diagnostic::Diagnostic;
use crate::habits;
use crate::hir::{self, Body, Conversion, ExprKind, Local, LocalId};
use crate::imports::{import_help, possible_imports};
use crate::literal;
use crate::program::{ModuleId, Program, map_parallel};
use crate::resolve::{ItemId, Meaning, Resolved, closest, declared_name};
use crate::signature::{
    FieldSignature, FunctionSignature, GenericScope, GenericSignature, Signature, Signatures,
    TypeBody, TypeSignature, error_type_diagnostic, invalid_error_type, resolve_written_type,
};
use crate::span::Span;
use crate::standard::{PRELUDE, is_standard};
use crate::types::{Named, Type};
use expression::Want;
use foldhash::{HashMap, HashSet};
use infer::{Inference, any_variable};
use osso_runtime::code::Constant;
use osso_runtime::effect::Effect;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;

/// A loop that `loop` writes better: only `loop` can be the last value of a function.
const ENDLESS: &str = "while true";
const FALLIBLE_HELP: &str =
    "write `T ! E` for a fallible value; `Fallible<T, E>` only declares its methods in the prelude";
/// The variants that need no name of their type.
const VARIANTS: [&str; 4] = ["None", "Some", "Ok", "Err"];

/// Identifies a function body: a function, a method (by position), a constant or a test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BodyId {
    pub item: ItemId,
    pub method: Option<u32>,
}

/// The data that the source attaches to a struct, a variant or a field.
#[derive(Debug)]
pub struct Attribute {
    pub item: ItemId,
    pub fields: Vec<Constant>,
}

/// What an attribute belongs to. A struct has one variant, with position 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AttributePlace {
    pub item: ItemId,
    pub variant: u32,
    pub field: Option<u32>,
}

#[derive(Default)]
pub struct Checked {
    pub included: BTreeSet<PathBuf>,
    pub bodies: Vec<(BodyId, Body)>,
    pub attributes: Vec<(AttributePlace, Attribute)>,
    pub errors: Vec<(ModuleId, Diagnostic)>,
}

/// Checks all bodies in parallel. The result does not depend on the number of processors.
pub fn check(program: &Program, resolved: &Resolved, signatures: &Signatures) -> Checked {
    let shared = Shared::new(program, resolved, signatures);
    let modules: Vec<_> = program.ids().collect();
    let results = map_parallel(&modules, |module| check_module(&shared, *module));
    let constants: Vec<_> = results.iter().flat_map(|(_, _, constants)| constants).collect();
    let cycles = cycles(program, &constants);
    let body_count = results.iter().map(|(bodies, _, _)| bodies.len()).sum();
    let mut checked = Checked { bodies: Vec::with_capacity(body_count), ..Checked::default() };
    let mut uses = Vec::new();
    for (module, (bodies, mut errors, _)) in modules.into_iter().zip(results) {
        errors
            .extend(cycles.iter().filter(|(of, _)| *of == module).map(|(_, error)| error.clone()));
        for (id, body, params) in bodies {
            checked.bodies.push((id, body));
            if !params.is_empty() {
                uses.push((id, params));
            }
        }
        let (attributes, attribute_errors) = check_attributes(&shared, module);
        checked.attributes.extend(attributes);
        errors.extend(attribute_errors);
        errors.sort_by_key(|error| error.span.start);
        checked.errors.extend(errors.into_iter().map(|error| (module, error)));
    }
    if checked.errors.is_empty() {
        checked.errors = error_params::check(&shared, uses);
    }
    checked.included = shared.included.into_inner().unwrap();
    checked
}

/// Keep the first declaration when a repeated name already has a diagnostic.
fn index_names<'a>(names: impl Iterator<Item = &'a str>) -> HashMap<&'a str, usize> {
    let mut positions = HashMap::default();
    for (index, name) in names.enumerate() {
        positions.entry(name).or_insert(index);
    }
    positions
}

/// The items of the prelude that the language itself uses.
#[derive(Clone, Copy)]
struct Builtin {
    bool: ItemId,
    int: ItemId,
    num: ItemId,
    float: ItemId,
    str: ItemId,
    bytes: ItemId,
    option: ItemId,
    fallible: ItemId,
    range: ItemId,
    list: ItemId,
    map: ItemId,
    set: ItemId,
    never: ItemId,
    show: ItemId,
    ord: ItemId,
    hash: ItemId,
    reflect: ItemId,
    iterate: ItemId,
    include_text: ItemId,
    include_bytes: ItemId,
    assert: ItemId,
}

impl Builtin {
    fn find(program: &Program, resolved: &Resolved) -> Self {
        let prelude = program.find(PRELUDE).expect("the prelude is part of every program");
        let item = |name: &str| match resolved.scopes[prelude.0 as usize].get(name) {
            Some(Meaning::Item(item)) => item,
            _ => panic!("the prelude declares `{name}`"),
        };
        Self {
            bool: item("bool"),
            int: item("int"),
            num: item("num"),
            float: item("float"),
            str: item("str"),
            bytes: item("bytes"),
            option: item("Option"),
            fallible: item("Fallible"),
            range: item("Range"),
            list: item("List"),
            map: item("Map"),
            set: item("Set"),
            never: item("Never"),
            show: item("Show"),
            ord: item("Ord"),
            hash: item("Hash"),
            reflect: item("Reflect"),
            iterate: item("Iterate"),
            include_text: item("include_text"),
            include_bytes: item("include_bytes"),
            assert: item("assert"),
        }
    }

    /// Whether this function puts a file into the program.
    fn includes(&self, item: ItemId) -> bool {
        item == self.include_text || item == self.include_bytes
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TraitQuery<'a> {
    All,
    Trait(ItemId),
    Method(&'a str),
}

struct Shared<'a> {
    /// Parallel module checks can read the same file from bodies and attributes.
    included: Mutex<BTreeSet<PathBuf>>,
    program: &'a Program,
    resolved: &'a Resolved,
    signatures: &'a Signatures,
    builtin: Builtin,
    /// Implementation candidates in declaration order, including inherited traits and methods.
    implementations: HashMap<(ItemId, TraitQuery<'a>), Vec<ItemId>>,
    field_errors: error_params::Fields,
    records: HashMap<(ItemId, Option<usize>), Record<'a>>,
    variants: HashMap<(ItemId, &'a str), usize>,
    methods: HashMap<(ItemId, &'a str), usize>,
}

struct Record<'a> {
    fields: &'a [FieldSignature],
    positions: HashMap<&'a str, usize>,
    /// Default expressions are numbered across all variants of the same enum.
    first: usize,
}

impl<'a> Record<'a> {
    fn index(fields: &'a [FieldSignature], first: usize) -> Self {
        let positions = index_names(fields.iter().map(|field| &*field.name));
        Self { fields, positions, first }
    }
}

impl<'a> Shared<'a> {
    fn new(program: &'a Program, resolved: &'a Resolved, signatures: &'a Signatures) -> Self {
        let mut shared = Self {
            included: Mutex::default(),
            program,
            resolved,
            signatures,
            builtin: Builtin::find(program, resolved),
            field_errors: error_params::Fields::collect(program, signatures),
            implementations: HashMap::default(),
            records: HashMap::default(),
            variants: HashMap::default(),
            methods: HashMap::default(),
        };
        for (item, signature) in signatures.iter() {
            shared.index_item(item, signature);
        }
        shared
    }

    fn index_item(&mut self, item: ItemId, signature: &'a Signature) {
        match signature {
            Signature::Impl { implemented, target: Type::Named(target), .. } => {
                self.index_impl(item, target.item, implemented);
            }
            Signature::Type(ty) => self.index_members(item, ty),
            _ => {}
        }
    }

    fn index_impl(&mut self, item: ItemId, target: ItemId, implemented: &Named) {
        self.implementations.entry((target, TraitQuery::All)).or_default().push(item);
        for id in self.signatures.trait_ids_with_parents(std::slice::from_ref(implemented)) {
            self.implementations.entry((target, TraitQuery::Trait(id))).or_default().push(item);
            let Some(signature) = self.signatures.of_type(id) else { continue };
            for method in &signature.methods {
                let key = (target, TraitQuery::Method(&method.name));
                let items = self.implementations.entry(key).or_default();
                if items.last() != Some(&item) {
                    items.push(item);
                }
            }
        }
    }

    fn candidates<'q>(&'q self, target: &Named, wanted: TraitQuery<'q>) -> &'q [ItemId] {
        self.implementations.get(&(target.item, wanted)).map_or(&[], Vec::as_slice)
    }

    fn index_members(&mut self, item: ItemId, ty: &'a TypeSignature) {
        for (index, method) in ty.methods.iter().enumerate() {
            self.methods.entry((item, &method.name)).or_insert(index);
        }
        match &ty.body {
            TypeBody::Struct(fields) => {
                self.records.insert((item, None), Record::index(fields, 0));
            }
            TypeBody::Enum(variants) => {
                let mut first = 0;
                for (index, (name, variant)) in variants.iter().enumerate() {
                    self.variants.entry((item, name)).or_insert(index);
                    let crate::signature::VariantFields::Record(fields) = variant else { continue };
                    self.records.insert((item, Some(index)), Record::index(fields, first));
                    first += fields.len();
                }
            }
            TypeBody::Trait => {}
        }
    }
}

/// Reports constants that need their own value, each in the module of the first one.
/// The reported set skips roots on earlier traces, but separate searches can
/// still revisit the same part of a component.
fn cycles(program: &Program, constants: &[&Needs]) -> Vec<(ModuleId, Diagnostic)> {
    let uses: HashMap<_, _> = constants.iter().map(|(id, uses)| (*id, &uses[..])).collect();
    let groups = components(&uses);
    let mut reported = HashSet::default();
    let mut errors = Vec::new();
    for (first, edges) in constants {
        if !reported.contains(first)
            && edges.iter().any(|(next, _)| groups[first] == groups[next])
            && let Some(path) = path_to_itself(&uses, &groups, *first)
        {
            reported.extend(path.iter().map(|(item, _)| *item));
            errors.push((first.module, cycle_error(program, &path)));
        }
    }
    errors
}

/// Kosaraju's algorithm. A cycle cannot leave a strongly connected component,
/// even when a long chain of dependencies connects two cycles.
fn components<K: Copy + Eq + std::hash::Hash, A>(
    uses: &HashMap<K, impl AsRef<[(K, A)]>>,
) -> HashMap<K, K> {
    let mut users = HashMap::<K, Vec<K>>::default();
    for (&item, dependencies) in uses {
        for &(dependency, _) in dependencies.as_ref() {
            users.entry(dependency).or_default().push(item);
        }
    }
    let mut groups = HashMap::default();
    let mut open = Vec::new();
    for root in finish_order(uses).into_iter().rev() {
        open.push(root);
        while let Some(item) = open.pop() {
            if groups.contains_key(&item) {
                continue;
            }
            groups.insert(item, root);
            open.extend(users.remove(&item).unwrap_or_default());
        }
    }
    groups
}

fn finish_order<K: Copy + Eq + std::hash::Hash, A>(
    uses: &HashMap<K, impl AsRef<[(K, A)]>>,
) -> Vec<K> {
    let mut seen = HashSet::default();
    let mut order = Vec::new();
    let mut open = Vec::new();
    for &root in uses.keys() {
        open.push((root, false));
        while let Some((item, leaving)) = open.pop() {
            if leaving {
                order.push(item);
            } else if seen.insert(item) {
                open.push((item, true));
                let edges = uses.get(&item).map(AsRef::as_ref).unwrap_or_default();
                open.extend(edges.iter().map(|&(next, _)| (next, false)));
            }
        }
    }
    order
}

/// The uses that lead from a constant back to it. The first entry is the constant itself.
/// Each search saves one parent and reference span per discovered constant.
/// It scans outgoing references at most once per visited constant, including
/// references it rejects at component boundaries. It builds only the final path.
fn path_to_itself(
    uses: &HashMap<ItemId, &[Use]>,
    groups: &HashMap<ItemId, ItemId>,
    first: ItemId,
) -> Option<Vec<Use>> {
    let mut parents = HashMap::default();
    let mut open = vec![first];
    while let Some(last) = open.pop() {
        for &(next, span) in uses[&last] {
            if next == first {
                return Some(cycle_path(&parents, first, last, span));
            }
            if groups[&next] == groups[&first] && !parents.contains_key(&next) {
                parents.insert(next, (last, span));
                open.push(next);
            }
        }
    }
    None
}

fn cycle_path(
    parents: &HashMap<ItemId, Use>,
    first: ItemId,
    mut last: ItemId,
    span: Span,
) -> Vec<Use> {
    let mut path = vec![(first, span)];
    while last != first {
        let (parent, reference) = parents[&last];
        path.push((last, reference));
        last = parent;
    }
    path.push((first, Span::new(0, 0)));
    path.reverse();
    path
}

fn cycle_error(program: &Program, path: &[Use]) -> Diagnostic {
    let name = |(item, _): &Use| {
        let item = &program.module(item.module).tree.items[item.index as usize];
        format!("`{}`", declared_name(&item.kind).expect("a constant has a name").text)
    };
    let names: Vec<_> = path.iter().map(name).collect();
    let message = format!("{} needs {}", names[0], names[1..].join(", which needs "));
    Diagnostic::new("E0442", path[1].1, message)
        .help("write the value of one of them without the others")
}

type BodyCheck = (Body, Vec<Diagnostic>, error_params::Uses);
type CheckedBody = (BodyId, Body, error_params::Uses);

fn check_module(
    shared: &Shared,
    module: ModuleId,
) -> (Vec<CheckedBody>, Vec<Diagnostic>, Vec<Needs>) {
    let mut bodies = Vec::new();
    let mut errors = Vec::new();
    let mut errors_of_uses = Vec::new();
    let mut constants = Vec::new();
    let tree = &shared.program.module(module).tree;
    let mut add = |id: BodyId, (body, new_errors, params): BodyCheck| {
        errors.extend(new_errors);
        bodies.push((id, body, params));
    };
    for (index, item) in tree.items.iter().enumerate() {
        let id = ItemId { module, index: index as u32 };
        let whole = BodyId { item: id, method: None };
        let signature = shared.signatures.get(id);
        let (generics, methods) = match &item.kind {
            ItemKind::Function(function) => {
                let Signature::Function(signature) = signature else { continue };
                let checker = Checker::new(shared, module, None);
                if let Some(checked) =
                    checker.function_or_defaults(function, signature, &mut errors_of_uses)
                {
                    add(whole, checked);
                }
                continue;
            }
            ItemKind::Const(constant) => {
                let Signature::Const(ty) = signature else { continue };
                let mut checker = Checker::new(shared, module, None);
                checker.pure = true;
                let mut uses = Vec::new();
                add(whole, checker.constant(&constant.value, ty, &mut uses));
                constants.push((id, uses));
                continue;
            }
            ItemKind::Test(test) => {
                errors_of_uses.extend(test.uses.iter().filter_map(unknown_effect));
                add(whole, Checker::new(shared, module, None).test(&test.body));
                continue;
            }
            ItemKind::Alias(_) => continue,
            ItemKind::Struct(item) => (&item.generics[..], &item.methods),
            ItemKind::Enum(item) => (&item.generics[..], &item.methods),
            ItemKind::Trait(item) => (&item.generics[..], &item.methods),
            ItemKind::Impl(item) => (&item.generics[..], &item.methods),
        };
        let (signatures, bounds, self_type, self_trait) = match signature {
            Signature::Type(ty) => {
                let (receiver, own) = receiver_types(id, ty);
                (&ty.methods, &ty.generics[..], receiver, own)
            }
            Signature::Impl { generics, target, methods, .. } => {
                (methods, &generics[..], target.clone(), None)
            }
            _ => continue,
        };
        let scope = generics.iter().collect();
        let outer = Outer {
            generics: &scope,
            bounds,
            self_trait: self_trait.as_ref(),
            self_type: &self_type,
        };
        if let Signature::Type(ty) = signature {
            let types = ty.body.records().into_iter().flatten();
            if types.clone().any(|field| field.has_default) {
                let checker = Checker::new(shared, module, Some(&outer));
                let fields = declared_fields(&item.kind);
                let defaults = fields.into_iter().map(|field| field.default.as_deref());
                add(whole, checker.only_defaults(defaults.zip(types.map(|field| &field.ty))));
            }
            let checker = Checker::new(shared, module, Some(&outer));
            errors_of_uses.extend(checker.declared_parts(&item.kind, generics, ty));
        }
        if let (ItemKind::Impl(tree), Signature::Impl { implemented, .. }) = (&item.kind, signature)
        {
            let mut checker = Checker::new(shared, module, Some(&outer));
            checker.require_parents(implemented, &self_type, tree.implemented.span);
            checker.generic_bounds(generics, bounds);
            let mut limited = Vec::new();
            checker.limited_named(implemented, tree.implemented.span, &mut limited);
            checker.limited_types(&self_type, tree.target.span, &mut limited);
            checker.require_bounds(limited);
            errors_of_uses.extend(checker.errors);
        }
        for (index, (method, signature)) in methods.iter().zip(signatures).enumerate() {
            let checker = Checker::new(shared, module, Some(&outer));
            if let Some(checked) =
                checker.function_or_defaults(&method.function, signature, &mut errors_of_uses)
            {
                add(BodyId { item: id, method: Some(index as u32) }, checked);
            }
        }
    }
    errors.extend(errors_of_uses);
    (bodies, errors, constants)
}

fn declared_fields(item: &ItemKind) -> Vec<&ast::Field> {
    match item {
        ItemKind::Struct(item) => item.fields.iter().collect(),
        ItemKind::Enum(item) => item.variants.iter().flat_map(ast::Variant::fields).collect(),
        _ => Vec::new(),
    }
}

fn union_error(errors: &[Type], span: Span, show: impl Fn(&Type) -> String) -> Option<Diagnostic> {
    if let Some(ty) = invalid_error_type(errors) {
        let mut error = error_type_diagnostic(ty, span);
        error.message.push_str(&format!("; found `{}`", show(ty)));
        return Some(error);
    }
    let (_, pair) = conflicting_pairs(errors).next()?;
    let [first, second] = pair.map(show);
    let message = format!(
        "`match` cannot tell the errors `{first}` and `{second}` apart: a value does not know its type arguments"
    );
    let help = "use another struct or enum for one of them, such as with `map_err`";
    Some(Diagnostic::new("E0310", span, message).help(help))
}

/// Two errors of a union that come from one struct or enum with different arguments.
fn conflicting_pairs(errors: &[Type]) -> impl Iterator<Item = (ItemId, [&Type; 2])> {
    errors.iter().enumerate().flat_map(|(index, second)| {
        errors[..index].iter().filter_map(move |first| {
            let (Type::Named(a), Type::Named(b)) = (first, second) else { return None };
            (a.item == b.item && a.args != b.args).then_some((a.item, [first, second]))
        })
    })
}

/// The spans of the types in fields, in the order of `TypeBody::types`.
fn field_type_spans(item: &ItemKind) -> Vec<Span> {
    let of_fields = |fields: &[ast::Field]| fields.iter().map(|field| field.ty.span).collect();
    match item {
        ItemKind::Struct(item) => of_fields(&item.fields),
        ItemKind::Enum(item) => {
            let types = item.variants.iter().flat_map(|variant| match &variant.data {
                ast::VariantData::Tuple(types) => types.iter().map(|ty| ty.span).collect(),
                _ => of_fields(variant.fields()),
            });
            types.collect()
        }
        _ => Vec::new(),
    }
}

/// The traits that the header of a declaration names.
fn header_traits(item: &ItemKind) -> &[ast::PathType] {
    match item {
        ItemKind::Struct(item) => &item.traits,
        ItemKind::Enum(item) => &item.traits,
        ItemKind::Trait(item) => &item.parents,
        _ => &[],
    }
}

fn unknown_effect(name: &Name) -> Option<Diagnostic> {
    if Effect::named(&name.text).is_some() {
        return None;
    }
    let known = || Effect::ALL.into_iter().map(Effect::name);
    let error = Diagnostic::new("E0441", name.span, format!("a test cannot use `{}`", name.text));
    Some(match closest(&name.text, known()) {
        Some(near) => error.fix(name.span, near),
        None => error.help(format!("it can use: {}", known().collect::<Vec<_>>().join(", "))),
    })
}

/// The attributes that reflection can read, and the errors of all attributes.
fn check_attributes(
    shared: &Shared,
    module: ModuleId,
) -> (Vec<(AttributePlace, Attribute)>, Vec<Diagnostic>) {
    let mut found = Vec::new();
    let mut errors = Vec::new();
    for (index, item) in shared.program.module(module).tree.items.iter().enumerate() {
        let id = ItemId { module, index: index as u32 };
        for (place, attribute) in written_attributes(id, item) {
            let checker = Checker::new(shared, module, None);
            let (attribute, new_errors) = checker.attribute(attribute);
            errors.extend(new_errors);
            found.extend(place.zip(attribute));
        }
    }
    (found, errors)
}

/// All attributes of an item and its parts. Only those with a place are data for reflection.
fn written_attributes(
    id: ItemId,
    item: &ast::Item,
) -> Vec<(Option<AttributePlace>, &ast::Attribute)> {
    let place = |variant: usize, field: Option<usize>| {
        let field = field.map(|field| field as u32);
        Some(AttributePlace { item: id, variant: variant as u32, field })
    };
    let mut parts = Vec::new();
    let methods = match &item.kind {
        ItemKind::Struct(tree) => {
            parts.push((place(0, None), &item.attributes));
            for (index, field) in tree.fields.iter().enumerate() {
                parts.push((place(0, Some(index)), &field.attributes));
            }
            &tree.methods[..]
        }
        ItemKind::Enum(tree) => {
            parts.push((None, &item.attributes));
            for (number, variant) in tree.variants.iter().enumerate() {
                parts.push((place(number, None), &variant.attributes));
                if let ast::VariantData::Record(fields) = &variant.data {
                    for (index, field) in fields.iter().enumerate() {
                        parts.push((place(number, Some(index)), &field.attributes));
                    }
                }
            }
            &tree.methods[..]
        }
        kind => {
            parts.push((None, &item.attributes));
            match kind {
                ItemKind::Trait(tree) => &tree.methods[..],
                ItemKind::Impl(tree) => &tree.methods[..],
                _ => &[],
            }
        }
    };
    parts.extend(methods.iter().map(|method| (None, &method.attributes)));
    parts.into_iter().flat_map(|(place, all)| all.iter().map(move |one| (place, one))).collect()
}

impl Shared<'_> {
    /// The default of a struct field, if it is a literal. Its own check reports its errors.
    fn default_literal(&self, item: ItemId, index: u32, ty: &Type) -> Option<Constant> {
        let module = self.program.module(item.module);
        let fields = declared_fields(&module.tree.items[item.index as usize].kind);
        let default = fields[index as usize].default.as_deref()?;
        let mut checker = Checker::new(self, item.module, None);
        let value = checker.expect(default, ty);
        let (body, _, _) = checker.finish(Body::plain(value));
        literal_value(&body.value, &module.source.text)
    }
}

/// Compare literal keys by runtime value, not numeric spelling. A float cannot be hashed.
pub fn literal_key(expr: &hir::Expr, source: &str) -> Option<osso_runtime::value::Value> {
    let constant = literal_value(expr, source)?;
    if matches!(constant, Constant::Float(_)) {
        return None;
    }
    Some(constant.value())
}

/// The value of a literal, also with a minus or as a num.
pub fn literal_value(expr: &hir::Expr, source: &str) -> Option<Constant> {
    match &expr.kind {
        ExprKind::Literal(value) => Some(value.clone()),
        ExprKind::String(parts) => match &parts[..] {
            [] => Some(literal::string("")),
            [hir::Part::Text(span)] => Some(literal::string(span.text(source))),
            _ => None,
        },
        ExprKind::Negate(value) => negate_literal(literal_value(value, source)?),
        ExprKind::Convert { conversion: Conversion::IntToNum, value } => {
            literal_value(value, source)
        }
        _ => None,
    }
}

pub(crate) fn negate_literal(value: Constant) -> Option<Constant> {
    match value {
        Constant::Number(text) => Some(Constant::Number(literal::negate_number(&text))),
        Constant::Float(bits) => Some(Constant::Float((-f64::from_bits(bits)).to_bits())),
        _ => None,
    }
}

fn receiver_types(item: ItemId, signature: &TypeSignature) -> (Type, Option<Named>) {
    let args = (0..signature.generics.len() as u32).map(Type::Param).collect();
    let named = Named { item, args };
    if matches!(signature.body, TypeBody::Trait) {
        (Type::SelfType, Some(named))
    } else {
        (Type::Named(named), None)
    }
}

/// The type or trait around a method.
struct Outer<'a> {
    generics: &'a GenericScope<'a>,
    bounds: &'a [GenericSignature],
    self_trait: Option<&'a Named>,
    self_type: &'a Type,
}

/// A type that must implement a trait, checked when inference is complete.
struct Obligation {
    ty: Type,
    implemented: Named,
    span: Span,
}

/// A use of a constant, and its place.
type Use = (ItemId, Span);

/// A constant and the constants that its value names.
type Needs = (ItemId, Vec<Use>);

struct LoopContext {
    /// The type of the `break` values; `None` before the first `break`.
    result: Option<Type>,
    /// Only `loop` gives a value.
    has_value: bool,
}

#[derive(Default)]
struct LocalScope<'a> {
    /// Pattern alternatives compare all bindings, including repeated names.
    bindings: Vec<(&'a str, LocalId)>,
    visible: HashMap<&'a str, LocalId>,
}

impl<'a> LocalScope<'a> {
    fn bind(&mut self, name: &'a str, id: LocalId) {
        // Scanning small blocks costs less than allocating a table for each one.
        const INDEX_AT: usize = 16;
        self.bindings.push((name, id));
        if self.bindings.len() == INDEX_AT {
            self.visible.extend(self.bindings.iter().copied());
        } else if self.bindings.len() > INDEX_AT {
            self.visible.insert(name, id);
        }
    }

    fn lookup(&self, name: &str) -> Option<LocalId> {
        if self.visible.is_empty() {
            return self.bindings.iter().rev().find(|(key, _)| *key == name).map(|(_, id)| *id);
        }
        self.visible.get(name).copied()
    }
}

struct Checker<'a> {
    shared: &'a Shared<'a>,
    module: ModuleId,
    source: &'a str,
    generics: Cow<'a, GenericScope<'a>>,
    bounds: Cow<'a, [GenericSignature]>,
    self_type: Option<&'a Type>,
    /// The enclosing trait and its type parameters, shared by its method checks.
    /// `Self` trait lookup uses this reference; it does not include method parameters.
    self_trait: Option<&'a Named>,
    inference: Inference,
    locals: Vec<Local>,
    /// The closure depth at which each local is declared.
    depths: Vec<usize>,
    depth: usize,
    scopes: Vec<LocalScope<'a>>,
    /// The variables whose parts the patterns around this point change in place.
    in_place: Vec<InPlace>,
    /// The variables that the body changes, with the place of each change.
    changes: Vec<(LocalId, Span)>,
    /// The variables of patterns that take a value apart without a change to it.
    matched: Vec<LocalId>,
    /// The declared result of the function, or the result of the closure around this point.
    result: Type,
    /// The alias in the declared result that names its errors.
    failure: Option<&'a str>,
    /// The part of a declaration that is checked now, when it is not the body of a function.
    /// `return` and `?` have no function to leave there.
    no_body: Option<&'static str>,
    loops: Vec<LoopContext>,
    /// The value of each open pipe step.
    holes: Vec<LocalId>,
    pure: bool,
    /// The variables that stand for all errors of the closures that are checked now.
    open_errors: Vec<u32>,
    error_uses: error_params::Uses,
    /// `?` in a test accepts every error, which fails the test.
    is_test: bool,
    /// The argument of a `slice`, where a range can have no end.
    sliced: Option<Span>,
    /// The uses of constants in this body.
    constants: Vec<Use>,
    obligations: Vec<Obligation>,
    /// The bounds such as `I: Iterate<T>` whose type is not known yet. They can give the type `T`.
    open_bounds: Vec<(Type, Named)>,
    errors: Vec<Diagnostic>,
}

/// A variable that the program cannot use now, because a pattern has the address of a part of it.
struct InPlace {
    variable: LocalId,
    /// A name for the part.
    part: Option<Box<str>>,
}

impl<'a> Checker<'a> {
    fn new(shared: &'a Shared<'a>, module: ModuleId, outer: Option<&Outer<'a>>) -> Self {
        Self {
            shared,
            module,
            source: &shared.program.module(module).source.text,
            generics: outer.map(|outer| Cow::Borrowed(outer.generics)).unwrap_or_default(),
            bounds: outer.map(|outer| Cow::Borrowed(outer.bounds)).unwrap_or_default(),
            self_type: outer.map(|outer| outer.self_type),
            self_trait: outer.and_then(|outer| outer.self_trait),
            inference: Inference::default(),
            locals: Vec::new(),
            depths: Vec::new(),
            depth: 0,
            scopes: vec![LocalScope::default()],
            in_place: Vec::new(),
            changes: Vec::new(),
            matched: Vec::new(),
            result: Type::unit(),
            failure: None,
            no_body: None,
            loops: Vec::new(),
            holes: Vec::new(),
            pure: false,
            open_errors: Vec::new(),
            error_uses: error_params::Uses::default(),
            is_test: false,
            sliced: None,
            constants: Vec::new(),
            obligations: Vec::new(),
            open_bounds: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn function(mut self, function: &'a ast::Function, signature: &FunctionSignature) -> BodyCheck {
        self.error_uses.collapsed(&signature.collapsed_errors);
        self.pure = signature.pure;
        self.result = signature.result.clone();
        self.failure = function.result.as_ref().and_then(|ty| self.alias_of_errors(ty));
        let mut params = Vec::new();
        if let Some(receiver) = &function.receiver {
            let ty = self.self_type.cloned().unwrap_or(Type::Unknown);
            params.push(self.declare("self", ty, receiver.mutable, receiver.span));
        }
        let arguments = function.params.iter().zip(&signature.params);
        let defaults = self
            .check_defaults(arguments.map(|(param, known)| (param.default.as_deref(), &known.ty)));
        for (param, signature) in function.params.iter().zip(&signature.params) {
            let name = &param.name;
            params.push(self.declare(&name.text, signature.ty.clone(), param.mutable, name.span));
        }
        let shapes = self.shape_params(signature, function.name.span);
        params.extend(shapes.iter().map(|(_, local)| *local));
        let (requires, result, ensures) = self.contracts(function);
        let body = function.body.as_ref().expect("only functions with a body are checked");
        let result_type = self.result.clone();
        let value = self.block_as(body, &result_type);
        self.finish(Body {
            locals: Vec::new(),
            params,
            shapes,
            defaults,
            requires,
            result,
            ensures,
            value,
        })
    }

    /// Declares a hidden parameter for each type parameter with `Reflect`.
    fn shape_params(&mut self, signature: &FunctionSignature, span: Span) -> Vec<(u32, LocalId)> {
        let mut shapes = Vec::new();
        for (index, generic) in signature.generics.iter().enumerate() {
            if generic.bounds.iter().any(|bound| bound.item == self.builtin().reflect) {
                let param = (signature.outer_generics + index) as u32;
                shapes.push((param, self.declare("_", Type::unit(), false, span)));
            }
        }
        shapes
    }

    /// Checks an attribute as a struct literal whose fields are literals.
    fn attribute(mut self, attribute: &'a ast::Attribute) -> (Option<Attribute>, Vec<Diagnostic>) {
        let value =
            self.record(&attribute.path, None, &attribute.fields, attribute.span, Want::Any);
        let (source, shared) = (self.source, self.shared);
        let (body, mut errors, _) = self.finish(Body::plain(value));
        if !errors.is_empty() {
            return (None, errors);
        }
        let ExprKind::Struct { item, mut fields, .. } = body.value.kind else {
            let message = "an attribute must be a struct";
            errors.push(Diagnostic::new("E0440", attribute.span, message));
            return (None, errors);
        };
        fields.sort_by_key(|(index, _)| *index);
        let mut constants = Vec::new();
        let signature = shared.signatures.of_type(item).expect("a struct value has a struct type");
        if !signature.generics.is_empty() {
            let message = format!("the attribute `{}` cannot have type parameters", signature.name);
            let help = "a program finds an attribute only by its name: use a struct for each type";
            errors.push(Diagnostic::new("E0440", attribute.span, message).help(help));
        }
        let names = signature.body.records()[0];
        for (index, value) in &fields {
            let constant = match value.kind {
                ExprKind::Default { item, index } => shared.default_literal(item, index, &value.ty),
                _ => literal_value(value, source),
            };
            match constant {
                Some(constant) => constants.push(constant),
                None => {
                    let name = &names[*index as usize].name;
                    let message =
                        format!("the attribute field `{name}` needs a literal as its value");
                    errors.push(Diagnostic::new("E0440", value.span, message));
                }
            }
        }
        (errors.is_empty().then_some(Attribute { item, fields: constants }), errors)
    }

    fn contracts(
        &mut self,
        function: &'a ast::Function,
    ) -> (Vec<hir::Expr>, Option<LocalId>, Vec<hir::Expr>) {
        let pure = std::mem::replace(&mut self.pure, true);
        let bool = self.bool();
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        self.scopes.push(LocalScope::default());
        self.no_body = Some("a contract");
        for contract in &function.contracts {
            if contract.kind == ast::ContractKind::Requires {
                requires.push(self.expect(&contract.condition, &bool));
            }
        }
        let result = self.declare("result", self.result.clone(), false, function.name.span);
        for contract in &function.contracts {
            if contract.kind == ast::ContractKind::Ensures {
                ensures.push(self.expect(&contract.condition, &bool));
            }
        }
        self.no_body = None;
        self.scopes.pop();
        self.pure = pure;
        let result = (!ensures.is_empty()).then_some(result);
        (requires, result, ensures)
    }

    fn constant(mut self, value: &'a ast::Expr, ty: &Type, uses: &mut Vec<Use>) -> BodyCheck {
        self.no_body = Some("a constant");
        let value = self.expect(value, ty);
        uses.append(&mut self.constants);
        self.finish(Body::plain(value))
    }

    fn check_defaults<'t>(
        &mut self,
        values: impl Iterator<Item = (Option<&'a ast::Expr>, &'t Type)>,
    ) -> Vec<Option<hir::Expr>> {
        let mut defaults = Vec::new();
        self.no_body = Some("a default value");
        for (index, (value, ty)) in values.enumerate() {
            let Some(value) = value else { continue };
            self.error_uses.default_expression(index as u32, value.span);
            // The caller evaluates defaults without the receiver or other parameters.
            let scopes = std::mem::replace(&mut self.scopes, vec![LocalScope::default()]);
            let value = self.expect(value, ty);
            self.scopes = scopes;
            defaults.resize_with(index, || None);
            defaults.push(Some(value));
        }
        self.no_body = None;
        defaults
    }

    /// A body with only the default values of fields or parameters.
    fn only_defaults(
        mut self,
        values: impl Iterator<Item = (Option<&'a ast::Expr>, &'a Type)>,
    ) -> BodyCheck {
        self.pure = true;
        let defaults = self.check_defaults(values);
        let kind = ExprKind::Tuple(Vec::new());
        let unit = hir::Expr { kind, ty: Type::unit(), span: Span::new(0, 0) };
        self.finish(Body { defaults, ..Body::plain(unit) })
    }

    /// Check each written type at its own span before the body repeats it on inferred values.
    fn function_or_defaults(
        mut self,
        function: &'a ast::Function,
        signature: &'a FunctionSignature,
        errors: &mut Vec<Diagnostic>,
    ) -> Option<BodyCheck> {
        if !function.generics.is_empty() {
            self.generics.to_mut().extend(&function.generics);
            self.bounds.to_mut().extend_from_slice(&signature.generics);
        }
        self.generic_bounds(&function.generics, &signature.generics);
        let mut limited = Vec::new();
        for (param, known) in function.params.iter().zip(&signature.params) {
            self.limited_types(&known.ty, param.ty.span, &mut limited);
        }
        if let Some(result) = &function.result {
            self.limited_types(&signature.result, result.span, &mut limited);
        }
        self.require_bounds(limited);
        if function.body.is_some() {
            return Some(self.function(function, signature));
        }
        if !signature.params.iter().any(|param| param.has_default) {
            errors.extend(self.errors);
            return None;
        }
        let params = function.params.iter().zip(&signature.params);
        Some(self.only_defaults(params.map(|(param, known)| (param.default.as_deref(), &known.ty))))
    }

    fn test(mut self, body: &'a ast::Block) -> BodyCheck {
        self.is_test = true;
        let value = self.block_as(body, &Type::unit());
        self.finish(Body::plain(value))
    }

    /// Checks the postponed trait requirements and removes all type variables.
    fn finish(mut self, mut body: Body) -> BodyCheck {
        self.solve_bounds();
        for obligation in std::mem::take(&mut self.obligations) {
            let ty = self.inference.resolve(&obligation.ty);
            let implemented = Type::Traits([obligation.implemented].into());
            let Type::Traits(implemented) = self.inference.resolve(&implemented) else { continue };
            // An unsolved type is reported below.
            if !any_variable(&ty, &|_| true) && !self.implements(&ty, &implemented[0]) {
                self.missing_trait(&ty, &implemented[0], obligation.span);
            }
        }
        body.locals = std::mem::take(&mut self.locals);
        let mut unsolved: Option<Span> = None;
        let mut limited = Vec::new();
        let mut uses = std::mem::take(&mut self.error_uses);
        body.change_types(&mut hir::TypeChanges {
            use_site: &mut |expr| uses.at(expr.span).expression(&self, expr),
            resolve: &mut |ty, span| {
                // Most types are complete, and a copy of them costs more than this test.
                let has_variable = any_variable(ty, &|_| true);
                if has_variable {
                    *ty = self.inference.resolve(ty);
                }
                self.limited_types(ty, span, &mut limited);
                if has_variable && any_variable(ty, &|_| true) && unsolved.is_none() {
                    unsolved = Some(span);
                }
            },
        });
        // An unsolved type is often a result of another error.
        if let Some(span) = unsolved
            && self.errors.is_empty()
        {
            let message = "the type of this value is not known";
            let help = "write the type, such as `let name: List<int> = [];` or `let name: Option<int> = None;`";
            self.errors.push(Diagnostic::new("E0403", span, message).help(help));
        }
        // The same type is at many places.
        for (ty, span) in limited {
            if !self.errors.is_empty() {
                break;
            }
            self.check_part(&ty, span);
            uses.at(span).require(&ty, &self.shared.field_errors);
        }
        (body, self.errors, uses)
    }

    /// Finds the types in `ty` that have a rule for their parts.
    fn limited_types(&self, ty: &Type, span: Span, found: &mut Vec<(Type, Span)>) {
        if matches!(ty, Type::Fallible { .. } | Type::Union(_)) {
            found.push((ty.clone(), span));
        }
        let visit = |part: &Type| self.limited_types(part, span, found);
        match ty {
            Type::Named(named) => self.limited_named(named, span, found),
            Type::Traits(traits) => {
                for named in traits.iter() {
                    self.limited_named(named, span, found);
                }
            }
            Type::Tuple(items) | Type::Union(items) => items.iter().for_each(visit),
            Type::Function { params, result } => params.iter().chain([&**result]).for_each(visit),
            Type::Fallible { value, errors } => {
                std::iter::once(&**value).chain(errors.iter()).for_each(visit);
            }
            _ => {}
        }
    }

    fn limited_named(&self, named: &Named, span: Span, found: &mut Vec<(Type, Span)>) {
        if named.args.is_empty() {
            return;
        }
        if self.shared.field_errors.contains(named.item)
            || self.type_signature(named.item).is_some_and(|signature| {
                signature.generics.iter().any(|generic| !generic.bounds.is_empty())
            })
        {
            found.push((Type::Named(named.clone()), span));
        }
        for arg in named.args.iter() {
            self.limited_types(arg, span, found);
        }
    }

    fn generic_bounds(&mut self, params: &[ast::Generic], generics: &[GenericSignature]) {
        let mut limited = Vec::new();
        for (param, generic) in params.iter().zip(generics) {
            self.limited_traits(&param.bounds, &generic.bounds, &mut limited);
        }
        self.require_bounds(limited);
    }

    fn limited_traits(
        &self,
        paths: &[ast::PathType],
        traits: &[Named],
        found: &mut Vec<(Type, Span)>,
    ) {
        if traits.len() == paths.len() {
            for (named, path) in traits.iter().zip(paths) {
                self.limited_named(named, path.span, found);
            }
            return;
        }
        let spans = crate::signature::expanded_trait_spans(
            self.shared.program,
            self.shared.resolved,
            self.module,
            paths,
            &self.generics,
            self.self_type,
        );
        for (named, span) in traits.iter().zip(spans) {
            self.limited_named(named, span, found);
        }
    }

    fn wrong_arguments(&self, named: &Named) -> impl Iterator<Item = (Type, Named)> {
        let generics = &self.type_signature(named.item).expect("declared type").generics;
        let bounds = named.args.iter().zip(generics).flat_map(move |(arg, generic)| {
            generic.bounds.iter().map(move |bound| (arg, bound.substitute(&named.args, None)))
        });
        bounds
            .filter(|(arg, bound)| !self.implements(arg, bound))
            .map(|(arg, bound)| (arg.clone(), bound))
    }

    /// Checks the type arguments in the fields and in the header of a declaration.
    fn declared_parts(
        mut self,
        item: &ItemKind,
        generics: &[ast::Generic],
        signature: &TypeSignature,
    ) -> Vec<Diagnostic> {
        let mut limited = Vec::new();
        for (ty, span) in signature.body.types().into_iter().zip(field_type_spans(item)) {
            self.limited_types(ty, span, &mut limited);
        }
        self.generic_bounds(generics, &signature.generics);
        self.limited_traits(header_traits(item), &signature.traits, &mut limited);
        self.require_bounds(limited);
        self.require_structural_traits(signature, header_traits(item));
        self.errors
    }

    /// A header can name `Hash` or `Reflect`, itself or as a parent, only when the fields have it.
    fn require_structural_traits(&mut self, signature: &TypeSignature, header: &[ast::PathType]) {
        let Some(first) = header.first() else { return };
        let builtin = self.builtin();
        for wanted in self.with_parents(signature.traits.clone(), TraitQuery::All) {
            if ![builtin.hash, builtin.reflect].contains(&wanted.item) {
                continue;
            }
            let has_it = |part: &&Type| self.has_parts_with(part, &wanted, &mut Vec::new(), false);
            let types = signature.body.types();
            if let Some(part) = types.into_iter().find(|part| !has_it(part)) {
                self.missing_trait(part, &wanted, first.path.span);
            }
        }
    }

    fn require_bounds(&mut self, types: Vec<(Type, Span)>) {
        let mut reported = HashSet::default();
        let mut missing = Vec::new();
        for (ty, span) in types {
            if let Type::Named(named) = ty {
                self.check_field_errors(&named, span);
                missing.extend(self.wrong_arguments(&named).map(|(arg, bound)| (span, arg, bound)));
            } else {
                self.check_part(&ty, span);
            }
        }
        for (span, arg, bound) in &missing {
            if reported.insert((span, arg, bound)) {
                self.missing_trait(arg, bound, *span);
            }
        }
    }

    fn check_field_errors(&mut self, named: &Named, span: Span) {
        if let Some(error) = self.shared.field_errors.check(named, span, |ty| self.show(ty)) {
            self.report(error);
        }
    }

    fn check_part(&mut self, ty: &Type, span: Span) {
        if let Type::Named(named) = ty {
            self.check_field_errors(named, span);
            let first = self.wrong_arguments(named).next();
            if let Some((arg, bound)) = first {
                self.missing_trait(&arg, &bound, span);
            }
            return;
        }
        let errors = match ty {
            Type::Fallible { value, .. } if matches!(**value, Type::Fallible { .. }) => {
                let message =
                    format!("this has the type `{}`, a failure in a failure", self.show(ty));
                let help = "handle the inner error first, with `?` or `match`";
                self.report(Diagnostic::new("E0308", span, message).help(help));
                return;
            }
            Type::Union(errors) | Type::Fallible { errors, .. } => errors,
            _ => return,
        };
        if let Some(error) = union_error(errors, span, |ty| self.show(ty)) {
            self.report(error);
        }
    }

    fn report(&mut self, diagnostic: Diagnostic) {
        self.errors.push(diagnostic);
    }

    fn text(&self, span: Span) -> &'a str {
        span.text(self.source)
    }

    /// Completes the error for an exact number in the place of a float.
    fn with_float(&self, error: Diagnostic, number: Span) -> Diagnostic {
        let text = self.text(number);
        let digits = text.strip_prefix('-').unwrap_or(text);
        if digits.starts_with(|c: char| c.is_ascii_digit())
            && digits.bytes().all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'_'))
        {
            return error.fix(number, format!("{text}f"));
        }
        error.help("convert the exact number with `to_float()`")
    }

    // Types

    fn builtin(&self) -> &'a Builtin {
        &self.shared.builtin
    }

    fn plain(&self, item: ItemId) -> Type {
        Type::Named(Named { item, args: [].into() })
    }

    fn bool(&self) -> Type {
        self.plain(self.builtin().bool)
    }

    fn int(&self) -> Type {
        self.plain(self.builtin().int)
    }

    fn num(&self) -> Type {
        self.plain(self.builtin().num)
    }

    fn str(&self) -> Type {
        self.plain(self.builtin().str)
    }

    fn never(&self) -> Type {
        self.plain(self.builtin().never)
    }

    fn generic(&self, item: ItemId, args: Vec<Type>) -> Type {
        Type::Named(Named { item, args: args.into() })
    }

    fn is(&self, ty: &Type, item: ItemId) -> bool {
        matches!(self.inference.shallow(ty), Type::Named(named) if named.item == item)
    }

    fn widens_int(&self, found: &Type, target: &Type) -> bool {
        self.is(found, self.builtin().int) && self.is(target, self.builtin().num)
    }

    fn is_never(&self, ty: &Type) -> bool {
        self.is(ty, self.builtin().never)
    }

    fn resolve_written(&self, ty: &ast::Type) -> (Type, Vec<u32>, Vec<Diagnostic>) {
        let Shared { program, resolved, .. } = self.shared;
        resolve_written_type(program, resolved, self.module, ty, &self.generics, self.self_type)
    }

    fn written(&mut self, ty: &ast::Type) -> Type {
        let (resolved, collapsed, errors) = self.resolve_written(ty);
        self.error_uses.at(ty.span).collapsed(&collapsed);
        self.errors.extend(errors);
        resolved
    }

    fn type_signature(&self, item: ItemId) -> Option<&'a TypeSignature> {
        self.shared.signatures.of_type(item)
    }

    fn show(&self, ty: &Type) -> String {
        let short = |id| Some(self.type_signature(id).map_or("_", |s| &s.name).into());
        self.render_type(&self.inference.resolve(ty), &short)
            .expect("short names are always available")
    }

    fn show_named(&self, named: &Named) -> String {
        self.show(&Type::Named(named.clone()))
    }

    fn annotation(&self, ty: &Type) -> Option<String> {
        let resolved = self.inference.resolve(ty);
        if resolved.any(&|part| matches!(part, Type::Variable(_) | Type::Unknown)) {
            return None;
        }
        self.render_type(&resolved, &|item| self.annotation_name(item))
    }

    /// Unlike a diagnostic description, a suggested annotation must resolve at the use site.
    fn annotation_name(&self, item: ItemId) -> Option<String> {
        let name = &self.type_signature(item)?.name;
        if !self.generics.positions.contains_key(name.as_ref())
            && self.meaning(name) == Some(Meaning::Item(item))
        {
            return Some(name.to_string());
        }
        let module = &self.shared.program.module(item.module).source.name;
        let prefix = module.rsplit("::").next()?;
        (self.meaning(prefix) == Some(Meaning::Module(item.module))
            && self.visible_item(item.module, name) == Some(Meaning::Item(item)))
        .then(|| format!("{prefix}::{name}"))
    }

    fn render_union(
        &self,
        members: &[Type],
        name: &impl Fn(ItemId) -> Option<String>,
    ) -> Option<String> {
        if members.is_empty() {
            return Some("{}".into());
        }
        let mut texts =
            members.iter().map(|ty| self.render_type(ty, name)).collect::<Option<Vec<_>>>()?;
        // Member order depends on the order in which files were read.
        texts.sort();
        Some(texts.join(" | "))
    }

    fn render_type(&self, ty: &Type, name: &impl Fn(ItemId) -> Option<String>) -> Option<String> {
        let render = |ty: &Type| self.render_type(ty, name);
        let list =
            |types: &[Type]| Some(types.iter().map(render).collect::<Option<Vec<_>>>()?.join(", "));
        let named = |ty: &Named| {
            let text = name(ty.item)?;
            if ty.args.is_empty() {
                return Some(text);
            }
            Some(format!("{text}<{}>", list(&ty.args)?))
        };
        Some(match ty {
            Type::Named(ty) => return named(ty),
            Type::Traits(traits) => {
                traits.iter().map(named).collect::<Option<Vec<_>>>()?.join(" & ")
            }
            Type::Tuple(items) if items.len() == 1 => format!("({},)", render(&items[0])?),
            Type::Tuple(items) => format!("({})", list(items)?),
            Type::Function { params, result } => {
                format!("fn({}) -> {}", list(params)?, render(result)?)
            }
            Type::Fallible { value, errors } => {
                format!("{} ! {}", render(value)?, self.render_union(errors, name)?)
            }
            Type::Union(members) => return self.render_union(members, name),
            Type::Param(index) => {
                self.generics.names.get(*index as usize).copied().unwrap_or("_").to_string()
            }
            Type::SelfType => "Self".into(),
            Type::Variable(_) | Type::Unknown => "_".into(),
        })
    }

    // Traits

    fn with_parents(&self, traits: Vec<Named>, query: TraitQuery<'_>) -> Vec<Named> {
        let wanted = match query {
            TraitQuery::Trait(item) => Some(item),
            TraitQuery::All | TraitQuery::Method(_) => None,
        };
        self.shared.signatures.expand_parents(
            traits,
            wanted,
            |named| named.item,
            |named, parent| parent.substitute(&named.args, None),
        )
    }

    /// An `impl` gives only the methods of its own trait, so the type needs each parent without it.
    fn require_parents(&mut self, implemented: &Named, target: &Type, span: Span) {
        let Type::Named(named) = target else { return };
        for parent in self.with_parents(vec![implemented.clone()], TraitQuery::All).iter().skip(1) {
            if self.has_directly(target, named, parent) {
                continue;
            }
            let texts = [self.show(target), self.show_named(implemented), self.show_named(parent)];
            let [ty, child, parent_text] = texts;
            let message = format!(
                "`{ty}` does not implement `{parent_text}`, which is a parent of `{child}`"
            );
            let help = match self.missing_bound(named, parent) {
                Some((arg, bound)) => {
                    format!("add the bound: `{}: {}`", self.show(&arg), self.show_named(&bound))
                }
                None => format!("write `impl {parent_text} for {ty} {{ ... }}` too"),
            };
            self.report(Diagnostic::new("E0316", span, message).help(help));
        }
    }

    /// Whether the type has the trait by its declaration or by an `impl` of exactly this trait.
    fn has_directly(&self, ty: &Type, named: &Named, wanted: &Named) -> bool {
        let builtin = self.builtin();
        if wanted.item == builtin.show {
            return true;
        }
        if [builtin.hash, builtin.reflect].contains(&wanted.item) {
            return self.has_parts_with(ty, wanted, &mut Vec::new(), false);
        }
        let own = self.type_signature(named.item).map_or(Vec::new(), |signature| {
            let own = signature.traits.iter().map(|t| t.substitute(&named.args, Some(ty)));
            self.with_parents(own.collect(), TraitQuery::Trait(wanted.item))
        });
        let mut implementations =
            self.shared.candidates(named, TraitQuery::Trait(wanted.item)).iter();
        own.contains(wanted)
            || implementations.any(|item| {
                self.implemented_by(*item, named)
                    .is_some_and(|(found, missing)| missing.is_empty() && found == *wanted)
            })
    }

    /// The trait that this `impl` gives to the type, and the bounds that arguments of the type miss.
    fn implemented_by(&self, item: ItemId, ty: &Named) -> Option<(Named, Vec<(Type, Named)>)> {
        let Signature::Impl { generics, implemented, target: Type::Named(target), .. } =
            self.shared.signatures.get(item)
        else {
            return None;
        };
        let args = target.arguments_for(ty, generics.len())?;
        let bounds = args.iter().zip(generics).flat_map(|(arg, generic)| {
            generic.bounds.iter().map(|bound| (arg.clone(), bound.substitute(&args, None)))
        });
        let missing = bounds.filter(|(arg, bound)| !self.implements(arg, bound)).collect();
        Some((implemented.substitute(&args, None), missing))
    }

    /// The first bound that keeps an `impl` of the trait from this type.
    fn missing_bound(&self, ty: &Named, wanted: &Named) -> Option<(Type, Named)> {
        let mut implementations = self.shared.candidates(ty, TraitQuery::Trait(wanted.item)).iter();
        implementations.find_map(|item| {
            let (implemented, missing) = self.implemented_by(*item, ty)?;
            missing.into_iter().next().filter(|_| implemented == *wanted)
        })
    }

    /// The traits that a type declares. Automatic traits are not in the list.
    fn declared_traits(&self, ty: &Type) -> Vec<Named> {
        self.trait_candidates(ty, TraitQuery::All)
    }

    fn trait_candidates(&self, ty: &Type, wanted: TraitQuery<'_>) -> Vec<Named> {
        match ty {
            Type::Named(named) => {
                let Some(signature) = self.type_signature(named.item) else { return Vec::new() };
                let own = signature.traits.iter().map(|t| t.substitute(&named.args, Some(ty)));
                let implementations = self.shared.candidates(named, wanted).iter();
                let foreign = implementations.filter_map(|item| {
                    let (implemented, missing) = self.implemented_by(*item, named)?;
                    missing.is_empty().then_some(implemented)
                });
                self.with_parents(own.chain(foreign).collect(), wanted)
            }
            Type::Traits(traits) => self.with_parents(traits.to_vec(), wanted),
            Type::Param(index) => self
                .bounds
                .get(*index as usize)
                .map_or(Vec::new(), |generic| self.with_parents(generic.bounds.clone(), wanted)),
            Type::SelfType => self
                .self_trait
                .map_or(Vec::new(), |own| self.with_parents(vec![own.clone()], wanted)),
            _ => Vec::new(),
        }
    }

    fn implements(&self, ty: &Type, wanted: &Named) -> bool {
        let builtin = self.builtin();
        if *ty == Type::Unknown
            || self.is_never(ty)
            || self.trait_candidates(ty, TraitQuery::Trait(wanted.item)).contains(wanted)
        {
            return true;
        }
        let all = |types: &[Type]| types.iter().all(|ty| self.implements(ty, wanted));
        if wanted.item == builtin.show {
            return true;
        }
        if wanted.item == builtin.ord {
            return matches!(ty, Type::Tuple(items) if all(items));
        }
        let is_structural = [builtin.hash, builtin.reflect].contains(&wanted.item);
        is_structural && self.has_parts_with(ty, wanted, &mut Vec::new(), false)
    }

    /// Every part has the trait `Hash` or `Reflect`: the type arguments, and the fields as the
    /// declaration writes them. `checked` holds the declarations so far, so each one is read once,
    /// also when a type contains itself with other arguments. The first part without the trait ends
    /// the whole check.
    fn has_parts_with(
        &self,
        ty: &Type,
        wanted: &Named,
        checked: &mut Vec<ItemId>,
        in_declaration: bool,
    ) -> bool {
        let mut all = |types: &[Type]| {
            types.iter().all(|ty| self.has_parts_with(ty, wanted, checked, in_declaration))
        };
        let named = match ty {
            // A description cannot say which of the errors JSON or a table row is.
            Type::Union(_) if wanted.item == self.builtin().reflect => return false,
            Type::Tuple(items) | Type::Union(items) => return all(items),
            // It stands for a type argument, which has its own check.
            Type::Param(_) if in_declaration => return true,
            Type::Named(named) => named,
            _ => return self.declared_traits(ty).contains(wanted),
        };
        let builtin = self.builtin();
        let is_reflect = wanted.item == builtin.reflect;
        if named.item == builtin.float {
            return is_reflect;
        }
        if !all(&named.args) {
            return false;
        }
        let collections = [builtin.list, builtin.map, builtin.set];
        if collections.contains(&named.item) || checked.contains(&named.item) {
            return true;
        }
        let Some(signature) = self.type_signature(named.item) else { return true };
        let plain = [builtin.bool, builtin.int, builtin.num, builtin.str, builtin.bytes];
        let has_hidden_data = signature.has_hidden_data()
            && !plain.contains(&named.item)
            && named.item != builtin.option;
        if is_reflect && has_hidden_data {
            return false;
        }
        if self.trait_candidates(ty, TraitQuery::Trait(wanted.item)).contains(wanted) {
            return true;
        }
        checked.push(named.item);
        let parts = signature.body.types();
        parts.into_iter().all(|part| self.has_parts_with(part, wanted, checked, true))
    }

    fn missing_trait(&mut self, ty: &Type, wanted: &Named, span: Span) {
        let (ty_text, trait_text) = (self.show(ty), self.show_named(wanted));
        let message = format!("`{ty_text}` does not implement `{trait_text}`");
        let help = self.missing_trait_help(ty, wanted);
        self.report(Diagnostic::new("E0402", span, message).help(help));
    }

    fn missing_trait_help(&self, ty: &Type, wanted: &Named) -> String {
        let (ty_text, trait_text) = (self.show(ty), self.show_named(wanted));
        let builtin = self.builtin();
        let is_order = wanted.item == builtin.ord;
        match ty {
            Type::Param(_) => format!("add the bound: `{ty_text}: {trait_text}`"),
            _ if wanted.item == builtin.reflect => {
                "only plain data has a description: no functions, trait values, tasks, channels or \
                 unions of errors; an enum can hold each of several types"
                    .into()
            }
            _ if wanted.item == builtin.hash
                && let Some(parameter) = self.parameter_without(ty, wanted) =>
            {
                format!("add the bound: `{}: {trait_text}`", self.show(parameter))
            }
            _ if wanted.item == builtin.hash => {
                "a map key cannot contain a `float` or a function".into()
            }
            Type::Tuple(items) if is_order => {
                let missing = items.iter().find(|item| !self.implements(item, wanted));
                let item = missing.expect("a tuple of items with an order has one");
                format!(
                    "`{}` has no order: {}",
                    self.show(item),
                    self.missing_trait_help(item, wanted)
                )
            }
            Type::Named(named)
                if is_standard(&self.shared.program.module(named.item.module).source.name) =>
            {
                let is_own =
                    !is_standard(&self.shared.program.module(wanted.item.module).source.name);
                if is_order {
                    "numbers, `str`, `bytes`, `bool` and tuples of them have an order; compare such a key"
                        .into()
                } else if let Some((arg, bound)) = self.missing_bound(named, wanted) {
                    format!("`{}` must implement `{}`", self.show(&arg), self.show_named(&bound))
                } else if is_own {
                    format!(
                        "write `impl {trait_text} for {ty_text} {{ ... }}` in the module of the trait"
                    )
                } else {
                    "a type of `std` has only the traits that its declaration names".into()
                }
            }
            Type::Named(named) if let Some(header) = self.type_header(named) => {
                format!("name the trait in the header of the type: `{header}: {trait_text}`")
            }
            _ => "write a struct that holds the value, and name the trait in its header".into(),
        }
    }

    /// A type parameter in the arguments of a type that has no bound with the trait.
    fn parameter_without<'t>(&self, ty: &'t Type, wanted: &Named) -> Option<&'t Type> {
        match ty {
            Type::Param(_) => (!self.implements(ty, wanted)).then_some(ty),
            Type::Named(Named { args: parts, .. }) | Type::Tuple(parts) => {
                parts.iter().find_map(|part| self.parameter_without(part, wanted))
            }
            _ => None,
        }
    }

    /// The start of the declaration of a struct or an enum.
    fn type_header(&self, named: &Named) -> Option<String> {
        let signature = self.type_signature(named.item)?;
        let keyword = match signature.body {
            TypeBody::Struct(_) => "struct",
            TypeBody::Enum(_) => "enum",
            _ => return None,
        };
        let generics = if named.args.is_empty() { "" } else { "<...>" };
        Some(format!("{keyword} {}{generics}", signature.name))
    }

    /// A type has at most one implementation of a trait, so that gives the unknown arguments of the
    /// trait. Returns false while the type is not known.
    fn solve_trait(&mut self, ty: &Type, wanted: &Named) -> bool {
        let ty = self.inference.resolve(ty);
        if let Type::Variable(_) = ty {
            return false;
        }
        let declared = self
            .trait_candidates(&ty, TraitQuery::Trait(wanted.item))
            .into_iter()
            .find(|own| own.item == wanted.item);
        if let Some(own) = declared {
            let [own, wanted] = [own, wanted.clone()].map(|named| Type::Traits([named].into()));
            self.inference.unify(&own, &wanted);
        }
        true
    }

    fn solve_bounds(&mut self) {
        for (ty, wanted) in std::mem::take(&mut self.open_bounds) {
            if !self.solve_trait(&ty, &wanted) {
                self.open_bounds.push((ty, wanted));
            }
        }
    }

    fn require(&mut self, ty: &Type, implemented: Named, span: Span) {
        if !implemented.args.is_empty() {
            self.open_bounds.push((ty.clone(), implemented.clone()));
        }
        self.obligations.push(Obligation { ty: ty.clone(), implemented, span });
    }

    // Names

    fn declare(&mut self, name: &'a str, ty: Type, mutable: bool, span: Span) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(Local { name: name.into(), ty, mutable, changed: false, span });
        self.depths.push(self.depth);
        self.scopes.last_mut().expect("a scope is open").bind(name, id);
        id
    }

    fn local(&self, name: &str) -> Option<LocalId> {
        self.scopes.iter().rev().find_map(|scope| scope.lookup(name))
    }

    fn scoped<T>(&mut self, work: impl FnOnce(&mut Self) -> T) -> T {
        self.scopes.push(LocalScope::default());
        let outer = self.in_place.len();
        let result = work(self);
        self.scopes.pop();
        self.in_place.truncate(outer);
        result
    }

    /// A trait is never a value, so a value cannot be meant to have its name.
    fn is_value_name(&self, name: &str) -> bool {
        let item = match self.meaning(name) {
            None => return false,
            Some(Meaning::Module(_)) => return true,
            Some(Meaning::Item(item)) => item,
        };
        let tree = &self.shared.program.module(item.module).tree;
        !matches!(tree.items[item.index as usize].kind, ItemKind::Trait(_))
    }

    /// The help for a name that no open scope has, but an earlier block of this function.
    fn ended_variable(&self, name: &str) -> Option<String> {
        let variable = self.locals.iter().rfind(|local| &*local.name == name)?;
        let line = self.shared.program.line_number(self.module, variable.span.start);
        Some(format!(
            "the `{name}` of line {line} ended with its block: declare it before that block, or \
             give the value of the block to a variable"
        ))
    }

    fn unknown_name(&mut self, name: &Name) {
        let Shared { program, resolved, .. } = self.shared;
        let locals =
            self.scopes.iter().flat_map(|scope| scope.bindings.iter().map(|&(name, _)| name));
        let prelude = program.find(PRELUDE).expect("the prelude is part of every program");
        let scopes = [self.module, prelude].map(|id| &resolved.scopes[id.0 as usize]);
        let names =
            scopes.into_iter().flat_map(|s| s.names()).filter(|name| self.is_value_name(name));
        let of_other_case = VARIANTS.into_iter().find(|v| v.eq_ignore_ascii_case(&name.text));
        let near = of_other_case.or_else(|| closest(&name.text, locals.chain(names)));
        let error =
            Diagnostic::new("E0400", name.span, format!("there is no `{}` here", name.text));
        let known = habits::replacement(&name.text).map(String::from);
        let known = known.or_else(|| self.ended_variable(&name.text));
        let exact = || possible_imports(program, self.module, &name.text, false);
        let error = match (known.or_else(exact), near) {
            (Some(help), _) => error.help(help),
            (None, Some(near)) => error.fix(name.span, near),
            (None, None) => error.help(import_help(program, self.module, &name.text, false)),
        };
        self.report(error);
    }

    // Conversions

    fn invalid(&self, span: Span) -> hir::Expr {
        hir::Expr { kind: ExprKind::Invalid, ty: Type::Unknown, span }
    }

    fn convert(&self, conversion: Conversion, value: hir::Expr, ty: Type) -> hir::Expr {
        let span = value.span;
        hir::Expr { kind: ExprKind::Convert { conversion, value: Box::new(value) }, ty, span }
    }

    /// Converts a value to the type that its place needs, or reports the difference.
    fn coerce(&mut self, value: hir::Expr, wanted: &Type) -> hir::Expr {
        let (found, target) = (self.inference.shallow(&value.ty), self.inference.shallow(wanted));
        if matches!(found, Type::Named(named) if named.args.is_empty()) && found == target {
            return value;
        }
        let (found, target) = (found.clone(), target.clone());
        if found == Type::Unknown || target == Type::Unknown {
            self.inference.unify(&found, &target);
            return value;
        }
        if self.is_never(&found) {
            return value;
        }
        match (&found, &target) {
            (_, Type::Named(_)) if self.widens_int(&found, &target) => {
                return self.convert(Conversion::IntToNum, value, target);
            }
            // The value of `?` has no error any more, so it is the value of a fallible result.
            (Type::Variable(_), target)
                if !(matches!(value.kind, ExprKind::Try(_))
                    && matches!(target, Type::Fallible { .. })) => {}
            (Type::Fallible { value: from, errors }, Type::Fallible { value: to, errors: all }) => {
                let from = self.inference.resolve(from);
                if self.inference.unify(&from, to) && self.widens(errors, all) {
                    let same = errors.len() == all.len();
                    return if same {
                        value
                    } else {
                        self.convert(Conversion::Widen, value, target)
                    };
                }
            }
            (_, Type::Fallible { value: inner, .. }) => {
                let inner = inner.clone();
                let value = self.coerce(value, &inner);
                return self.convert(Conversion::ToOk, value, target);
            }
            (Type::Union(from), Type::Union(to)) if self.widens(from, to) => {
                let same = from.len() == to.len();
                return if same { value } else { self.convert(Conversion::Widen, value, target) };
            }
            (_, Type::Union(to)) if self.widens(std::slice::from_ref(&found), to) => {
                return self.convert(Conversion::Widen, value, target);
            }
            (_, Type::Traits(wanted_traits)) if found != target => {
                for wanted in wanted_traits.iter().filter(|wanted| !wanted.args.is_empty()) {
                    self.solve_trait(&found, wanted);
                }
                let found = self.inference.resolve(&found);
                let target = self.inference.resolve(&target);
                let Type::Traits(wanted_traits) = &target else { unreachable!("it is a trait") };
                if found == target {
                    return value;
                }
                let missing: Vec<_> =
                    wanted_traits.iter().filter(|t| !self.implements(&found, t)).cloned().collect();
                for wanted in &missing {
                    self.missing_trait(&found, wanted, value.span);
                }
                return self.convert(Conversion::ToTrait, value, target);
            }
            _ => {}
        }
        if self.inference.unify(&found, &target) {
            return value;
        }
        self.mismatch(&found, &target, value.span);
        self.invalid(value.span)
    }

    /// `Failure` in `int ! Failure`, when it is an alias.
    fn alias_of_errors(&self, result: &ast::Type) -> Option<&'a str> {
        let ast::TypeKind::Fallible { errors, .. } = &result.kind else { return None };
        errors.iter().find_map(|error| {
            let ast::TypeKind::Named(paths) = &error.kind else { return None };
            let [name] = &paths.first()?.path.segments[..] else { return None };
            let Meaning::Item(item) = self.meaning(&name.text)? else { return None };
            match &self.shared.program.module(item.module).tree.items[item.index as usize].kind {
                ItemKind::Alias(alias) => Some(&*alias.name.text),
                _ => None,
            }
        })
    }

    /// How the result of the function gets the errors `found`; `all` is the result with them.
    fn declare_errors(&mut self, found: &[Type], declared: &[Type], all: &Type) -> String {
        let Some(alias) = self.failure else {
            return match self.annotation(all) {
                Some(text) => format!("declare the result as `{text}`"),
                None => "include the missing error in the result type".into(),
            };
        };
        let mut missing = self.inference.members(found);
        missing.retain(|error| !self.has_error(declared, error));
        match self.annotation(&Type::Union(missing.into())) {
            Some(text) => format!("add `{text}` to the type `{alias}`"),
            None => format!("add the missing error to the type `{alias}`"),
        }
    }

    fn widens(&mut self, from: &[Type], to: &[Type]) -> bool {
        self.inference.members(from).iter().all(|error| self.has_error(to, error))
    }

    fn has_error(&mut self, errors: &[Type], error: &Type) -> bool {
        let members = self.inference.members(errors);
        let is_open = |ty: &&Type| matches!(ty, Type::Variable(_));
        if members.iter().filter(|ty| !is_open(ty)).any(|ty| self.inference.unify(error, ty)) {
            return true;
        }
        let open = errors.iter().find_map(|ty| self.inference.variable(ty, &self.open_errors));
        match open {
            Some(index) if *error == Type::Variable(index) => true,
            Some(index) if self.open_errors.contains(&index) => {
                self.inference.add_error(index, error);
                true
            }
            Some(index) => self.inference.unify(error, &Type::Variable(index)),
            None => false,
        }
    }

    /// Whether the function around this point has `ty` as an error.
    fn is_own_error(&self, ty: &Type) -> bool {
        match self.inference.resolve(&self.result) {
            Type::Fallible { errors, .. } => self.inference.members(&errors).contains(ty),
            _ => false,
        }
    }

    /// For a text such as `"a"` in the place of a number: the number of a byte is `b'a'`.
    fn byte_help(&self, span: Span) -> Option<String> {
        let text = self.text(span);
        let (quoted, interpolates) = match text.strip_prefix('b') {
            Some(quoted) => (quoted, false),
            None => (text, true),
        };
        let inner = quoted.strip_prefix('"')?.strip_suffix('"')?;
        let [byte @ 0..=127] = literal::decode(inner, interpolates).ok()?[..] else { return None };
        Some(format!("if the number is a byte, write `b'{}'`", byte.escape_ascii()))
    }

    /// What makes the item of a list or an option of numbers the wanted number.
    fn item_conversion(&self, found: &Type, wanted: &Type) -> Option<&'static str> {
        let (Type::Named(found), Type::Named(wanted)) = (found, wanted) else { return None };
        let builtin = self.builtin();
        if found.item != wanted.item || ![builtin.list, builtin.option].contains(&found.item) {
            return None;
        }
        let (item, wanted) = (&found.args[0], &wanted.args[0]);
        let is_int = self.is(item, builtin.int);
        if is_int && self.is(wanted, builtin.num) {
            return Some("x");
        }
        let is_exact = is_int || self.is(item, builtin.num);
        (is_exact && self.is(wanted, builtin.float)).then_some("x.to_float()")
    }

    /// The statement `name = a / b` that gave the variable at `span` its value and its type.
    fn division_behind(&self, span: Span) -> Option<&'a str> {
        let name = self.text(span);
        let local = self.locals.iter().rev().find(|local| &*local.name == name)?;
        let (statement, _) = self.source[local.span.start as usize..].split_once(';')?;
        let value = statement.strip_prefix(name)?.strip_prefix(" = ")?;
        (value.contains(" / ") && !value.contains('\n')).then_some(statement)
    }

    /// Whether two functions differ only in this: `found` has fewer errors.
    fn has_fewer_errors(&self, found: &Type, wanted: &Type) -> bool {
        let (found, wanted) = (self.inference.resolve(found), self.inference.resolve(wanted));
        let Type::Function { params: found_params, result: found } = found else { return false };
        let Type::Function { params, result } = wanted else { return false };
        let Type::Fallible { value: wanted, errors: allowed } = &*result else { return false };
        let is_result_equal = match &*found {
            Type::Fallible { value, errors } => {
                value == wanted && errors.iter().all(|error| allowed.contains(error))
            }
            value => value == &**wanted,
        };
        is_result_equal && found_params == params
    }

    fn result_help(&self, found: &Type) -> String {
        match self.annotation(found) {
            Some(text) => format!("if this is the result of the function, declare it: `-> {text}`"),
            None => {
                "if this is the result of the function, declare its full type after `->`".into()
            }
        }
    }

    fn mismatch(&mut self, found: &Type, wanted: &Type, span: Span) {
        let message = format!("expected `{}`, found `{}`", self.show(wanted), self.show(found));
        let builtin = self.builtin();
        let error = Diagnostic::new("E0401", span, message);
        let is_exact = |ty| self.is(ty, builtin.int) || self.is(ty, builtin.num);
        let error = match (found, wanted) {
            _ if wanted.any(&|ty| self.is(ty, builtin.fallible))
                && found.any(&|ty| matches!(ty, Type::Fallible { .. })) =>
            {
                error.help(FALLIBLE_HELP)
            }
            _ if self.is_own_error(found) => {
                error.help("the function can fail with this error: write `return Err(value);`")
            }
            (
                Type::Fallible { value, errors },
                Type::Fallible { value: wanted, errors: declared },
            ) if value == wanted || matches!(**value, Type::Variable(_)) => {
                let all = Type::fallible((**wanted).clone(), [&declared[..], errors].concat());
                match self.annotation(&all) {
                    Some(text) => error.help(format!(
                        "declare the type `{text}` for the variable or the function result, or handle the error with `match`"
                    )),
                    None => error.help("handle the error with `match`"),
                }
            }
            (_, Type::Function { params, .. }) if !matches!(found, Type::Function { .. }) => {
                let head = closure_head(params.len());
                error.help(format!("write a closure, which runs later: `{head} => value`"))
            }
            (Type::Function { params: found, .. }, Type::Function { params, .. })
                if found.len() != params.len() =>
            {
                let head = closure_head(params.len());
                let function = self.text(span);
                error.help(if found.len() < params.len() {
                    format!("write a closure: `{head} => {function}(...)`")
                } else {
                    let args = head.trim_matches(['(', ')']);
                    format!("write a closure: `{head} => {function}({args})`")
                })
            }
            (_, Type::Function { params, .. }) if self.has_fewer_errors(found, wanted) => {
                let head = closure_head(params.len());
                let args = head.trim_matches(['(', ')']);
                let function = self.text(span);
                error.help(format!(
                    "write a closure, which can have more errors: `{head} => {function}({args})`"
                ))
            }
            (Type::Fallible { .. }, _) => {
                error.help("handle the error with `match` or `unwrap_or`, or pass it on with `?`")
            }
            _ if self.is(found, builtin.option) && self.is(wanted, builtin.bool) => {
                error.help("write `if let Some(x) = value`, or `value.is_some()`")
            }
            _ if let Some(change) = self.item_conversion(found, wanted) => {
                error.help(format!("convert each item: `value.map(x => {change})`"))
            }
            _ if self.is(found, builtin.option) && !self.is(wanted, builtin.option) => {
                error.help("handle `None` with `match`, `let ... else` or `unwrap_or`")
            }
            _ if self.is(found, builtin.num)
                && self.is(wanted, builtin.int)
                && let Some(division) = self.division_behind(span) =>
            {
                error.help(format!(
                    "`/` gives an exact `num`: write `a.div(b)` for a whole number in `{division}`"
                ))
            }
            _ if self.is(found, builtin.num) && self.is(wanted, builtin.int) => {
                error.help("use `floor()`, `ceil()`, `round()`, or `a.div(b)` for int division; if the int starts a sum, write its type: `let sum: num = ...`")
            }
            _ if is_exact(found) && self.is(wanted, builtin.float) => {
                self.with_float(error, span)
            }
            _ if is_exact(found) && self.is(wanted, builtin.bool) => {
                error.help("compare the number, such as `x != 0`")
            }
            _ if self.is(wanted, builtin.bool)
                && [builtin.str, builtin.bytes, builtin.list, builtin.map, builtin.set]
                    .iter()
                    .any(|item| self.is(found, *item)) =>
            {
                error.help("write `!value.is_empty()`")
            }
            // A digit is more likely a number.
            _ if self.is(wanted, builtin.int)
                && !self.text(span).contains(|c: char| c.is_ascii_digit())
                && let Some(help) = self.byte_help(span) =>
            {
                error.help(help)
            }
            _ if self.is(found, builtin.str) && is_exact(wanted) => error.help(format!(
                "`{}::parse(text)` reads the number of a text; it gives an `Option`",
                self.show(wanted)
            )),
            _ if self.is(found, builtin.list) && self.is(wanted, builtin.set) => {
                error.help("write `Set::from(list)`")
            }
            _ if *found == Type::unit() && self.is(wanted, builtin.map) => {
                error.help("the empty map is `[:]`")
            }
            (_, Type::Named(option))
                if option.item == builtin.option && option.args[0] == *found =>
            {
                error.help("write `Some(value)`")
            }
            _ if *wanted == Type::unit() && self.is_test && self.is(found, builtin.bool) => {
                error.help("a test needs `assert(...)` around its condition")
            }
            _ if *wanted == Type::unit() => error.help(self.result_help(found)),
            _ if self.is(found, builtin.bytes)
                && self.source[..span.start as usize].ends_with(".join(") =>
            {
                error.help("`join` makes a text; for `bytes`, write `bytes::join(parts, separator)`")
            }
            _ if self.is(found, builtin.bytes) && self.is(wanted, builtin.str) => error.help(
                "convert with `to_str()`, an `Option`, or with `to_str_lossy()`",
            ),
            _ if self.is(found, builtin.str)
                && self.is(wanted, builtin.bytes)
                && self.text(span).contains(".join(") =>
            {
                error.help("a list of texts needs `join(...).to_bytes()`, and a list of `bytes` needs `bytes::join(parts, separator)`")
            }
            _ if self.is(found, builtin.str) && self.is(wanted, builtin.bytes) => {
                error.help("convert with `to_bytes()`, or write a literal as `b\"...\"`")
            }
            _ if self.is(found, builtin.list) && self.is(wanted, builtin.bytes) => {
                error.help(habits::LIST_TO_BYTES)
            }
            _ if self.is(wanted, builtin.str) => {
                error.help("put the value in a string: `\"{value}\"`")
            }
            _ if *found == Type::unit() && self.source[span.start as usize..].starts_with(ENDLESS) => {
                let start = span.start as usize;
                error
                    .help("write `loop`, which ends only with `break` or `return`")
                    .fix(Span::new(start, start + ENDLESS.len()), "loop")
            }
            _ if *found == Type::unit() => {
                error.help("the last line of the block has a `;`, or the block has no value")
            }
            _ => error,
        };
        self.report(error);
    }
}

/// The parameters of a closure, as a help text shows them.
fn closure_head(count: usize) -> &'static str {
    match count {
        0 => "()",
        1 => "x",
        2 => "(a, b)",
        _ => "(a, b, ...)",
    }
}

impl Body {
    fn plain(value: hir::Expr) -> Self {
        Self {
            locals: Vec::new(),
            params: Vec::new(),
            shapes: Vec::new(),
            defaults: Vec::new(),
            requires: Vec::new(),
            result: None,
            ensures: Vec::new(),
            value,
        }
    }
}
