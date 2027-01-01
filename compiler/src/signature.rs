//! The declared types of all items. Bodies are checked against these signatures only.

use crate::ast::{self, ItemKind, Method, Name, PathType, TypeKind};
use crate::diagnostic::Diagnostic;
use crate::habits;
use crate::imports::{full_path_error, import_help, possible_imports};
use crate::program::{ModuleId, Program};
use crate::resolve::{ItemId, Meaning, Resolved, closest, not_in_module};
use crate::span::Span;
use crate::standard::{PRELUDE, is_standard};
use crate::types::{Named, Type};
use foldhash::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenericSignature {
    pub name: Box<str>,
    pub bounds: Vec<Named>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamSignature {
    pub name: Box<str>,
    pub ty: Type,
    pub mutable: bool,
    pub has_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionSignature {
    pub name: Box<str>,
    pub public: bool,
    pub pure: bool,
    /// `Some(true)` for `mut self`, `None` for a function without a receiver.
    pub receiver: Option<bool>,
    /// The number of generic parameters of the enclosing type, which come first.
    pub outer_generics: usize,
    pub generics: Vec<GenericSignature>,
    pub params: Vec<ParamSignature>,
    pub result: Type,
    /// Parameters that remain after a value union such as `T | T` becomes `T`.
    pub collapsed_errors: Vec<u32>,
    pub has_body: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldSignature {
    pub name: Box<str>,
    pub public: bool,
    pub ty: Type,
    pub has_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariantFields {
    Unit,
    Tuple(Vec<Type>),
    Record(Vec<FieldSignature>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeBody {
    Struct(Vec<FieldSignature>),
    Enum(Vec<(Box<str>, VariantFields)>),
    Trait,
}

impl TypeBody {
    /// The types of all fields.
    pub fn types(&self) -> Vec<&Type> {
        fn fields(fields: &[FieldSignature]) -> Vec<&Type> {
            fields.iter().map(|field| &field.ty).collect()
        }
        match self {
            TypeBody::Struct(declared) => fields(declared),
            TypeBody::Enum(variants) => variants
                .iter()
                .flat_map(|(_, variant)| match variant {
                    VariantFields::Unit => Vec::new(),
                    VariantFields::Tuple(types) => types.iter().collect(),
                    VariantFields::Record(declared) => fields(declared),
                })
                .collect(),
            TypeBody::Trait => Vec::new(),
        }
    }

    /// The named fields of the struct or of each variant.
    pub fn records(&self) -> Vec<&[FieldSignature]> {
        match self {
            TypeBody::Struct(fields) => vec![fields],
            TypeBody::Enum(variants) => variants
                .iter()
                .map(|(_, fields)| match fields {
                    VariantFields::Record(fields) => &fields[..],
                    _ => &[],
                })
                .collect(),
            TypeBody::Trait => Vec::new(),
        }
    }
}

/// A struct, an enum or a trait.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeSignature {
    pub name: Box<str>,
    pub generics: Vec<GenericSignature>,
    /// The traits in the header. For a trait, its parents.
    pub traits: Vec<Named>,
    pub body: TypeBody,
    /// Error parameters of field unions that became a single parameter.
    pub collapsed_errors: Vec<u32>,
    /// In the order of the source.
    pub methods: Vec<FunctionSignature>,
}

impl TypeSignature {
    pub fn method(&self, name: &str) -> Option<&FunctionSignature> {
        self.methods.iter().find(|method| &*method.name == name)
    }

    /// Whether the runtime keeps the data of a value: a method has no body here.
    pub fn has_hidden_data(&self) -> bool {
        self.methods.iter().any(|method| !method.has_body)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    Function(FunctionSignature),
    Type(TypeSignature),
    Const(Type),
    /// The target of an alias, with its number of generic parameters.
    Alias(Type, usize),
    Impl {
        generics: Vec<GenericSignature>,
        implemented: Named,
        target: Type,
        methods: Vec<FunctionSignature>,
    },
    Test,
    /// The item has an error that is already reported.
    Invalid,
}

#[derive(Debug)]
pub struct Signatures {
    /// Indexed by module id, then by item index.
    items: Vec<Vec<Signature>>,
    pub errors: Vec<(ModuleId, Diagnostic)>,
}

impl Signatures {
    pub fn get(&self, item: ItemId) -> &Signature {
        &self.items[item.module.0 as usize][item.index as usize]
    }

    pub fn iter(&self) -> impl Iterator<Item = (ItemId, &Signature)> {
        self.items.iter().enumerate().flat_map(|(module, items)| {
            let module = ModuleId(module as u32);
            items
                .iter()
                .enumerate()
                .map(move |(index, signature)| (ItemId { module, index: index as u32 }, signature))
        })
    }

    /// Trait declarations in expansion order. No type arguments are needed for item lookup.
    pub fn trait_ids_with_parents(&self, traits: &[Named]) -> Vec<ItemId> {
        let ids = traits.iter().map(|named| named.item).collect();
        self.expand_parents(ids, None, |id| *id, |_, parent| parent.item)
    }

    /// Keep declarations in order. A single-trait query needs only its first
    /// inherited match in breadth-first order, not its siblings' arguments.
    pub(crate) fn expand_parents<T>(
        &self,
        mut all: Vec<T>,
        wanted: Option<ItemId>,
        id: impl Fn(&T) -> ItemId,
        inherit: impl Fn(&T, &Named) -> T,
    ) -> Vec<T> {
        let mut seen: foldhash::HashSet<_> = all.iter().map(&id).collect();
        if wanted.is_some_and(|item| seen.contains(&item)) {
            return all;
        }
        let mut next = 0;
        while next < all.len() {
            let child = next;
            next += 1;
            let Some(signature) = self.of_type(id(&all[child])) else { continue };
            if let Some(item) = wanted
                && let Some(parent) = signature.traits.iter().find(|p| p.item == item)
            {
                all.push(inherit(&all[child], parent));
                break;
            }
            for parent in &signature.traits {
                if seen.insert(parent.item) {
                    all.push(inherit(&all[child], parent));
                }
            }
        }
        all
    }

    /// The signature of a struct, enum or trait.
    pub fn of_type(&self, item: ItemId) -> Option<&TypeSignature> {
        match self.get(item) {
            Signature::Type(signature) => Some(signature),
            _ => None,
        }
    }
}

pub fn collect(program: &Program, resolved: &Resolved) -> Signatures {
    let mut errors = Vec::new();
    let mut items = Vec::new();
    for module in program.ids() {
        let mut collector = Collector::new(program, resolved, module);
        let tree = &program.module(module).tree;
        items.push(tree.items.iter().map(|item| collector.item(item)).collect());
        errors.extend(collector.errors.into_iter().map(|error| (module, error)));
    }
    let mut signatures = Signatures { items, errors };
    let mut conformance = Vec::new();
    for module in program.ids() {
        conformance.extend(check_traits(program, &signatures, module));
        conformance.extend(check_unique_implementations(program, &signatures, module));
        conformance.extend(check_reflect_bounds(program, &signatures, module));
    }
    signatures.errors.extend(conformance);
    signatures
}

/// Finds what a name means in a module: its own scope first, then the prelude.
pub fn look_up(
    program: &Program,
    resolved: &Resolved,
    module: ModuleId,
    name: &str,
) -> Option<Meaning> {
    let scope = |id: ModuleId| &resolved.scopes[id.0 as usize];
    scope(module).get(name).or_else(|| {
        let prelude = program.find(PRELUDE)?;
        let Meaning::Item(item) = scope(prelude).get(name)? else { return None };
        let declared = &program.module(item.module).tree.items[item.index as usize];
        (item.module == prelude && declared.public).then_some(Meaning::Item(item))
    })
}

/// Resolves a type written in a body, with its collapsed error parameters and diagnostics.
pub fn written_type(
    program: &Program,
    resolved: &Resolved,
    module: ModuleId,
    ty: &ast::Type,
    generics: &[&ast::Generic],
    self_type: Option<&Type>,
) -> (Type, Vec<u32>, Vec<Diagnostic>) {
    let scope = generics.iter().copied().collect();
    resolve_written_type(program, resolved, module, ty, &scope, self_type)
}

pub(crate) fn resolve_written_type(
    program: &Program,
    resolved: &Resolved,
    module: ModuleId,
    ty: &ast::Type,
    generics: &GenericScope,
    self_type: Option<&Type>,
) -> (Type, Vec<u32>, Vec<Diagnostic>) {
    let mut collector = Collector::new(program, resolved, module);
    let ty = collector.ty(ty, Context { generics, self_type });
    (ty, collector.collapsed_errors, collector.errors)
}

/// Recover the written path of each trait when an alias expanded into several.
/// The signature pass has already resolved every path successfully.
pub(crate) fn expanded_trait_spans(
    program: &Program,
    resolved: &Resolved,
    module: ModuleId,
    paths: &[PathType],
    generics: &GenericScope,
    self_type: Option<&Type>,
) -> Vec<Span> {
    let mut collector = Collector::new(program, resolved, module);
    let context = Context { generics, self_type };
    let mut spans = Vec::new();
    for path in paths {
        let traits = collector.traits_named(path, context).expect("resolved trait path");
        spans.extend(std::iter::repeat_n(path.span, traits.len()));
    }
    spans
}

struct Collector<'a> {
    program: &'a Program,
    resolved: &'a Resolved,
    module: ModuleId,
    alias_args: &'a [Type],
    collapsed_errors: Vec<u32>,
    errors: Vec<Diagnostic>,
}

/// Parameter numbers follow declaration order, even after a duplicate name.
#[derive(Clone, Default)]
pub(crate) struct GenericScope<'a> {
    pub names: Vec<&'a str>,
    pub positions: HashMap<&'a str, usize>,
}

impl<'a> FromIterator<&'a ast::Generic> for GenericScope<'a> {
    fn from_iter<I: IntoIterator<Item = &'a ast::Generic>>(iter: I) -> Self {
        let mut scope = Self::default();
        scope.extend(iter);
        scope
    }
}

impl<'a> GenericScope<'a> {
    pub fn extend(&mut self, generics: impl IntoIterator<Item = &'a ast::Generic>) {
        for generic in generics {
            let name = generic.name.text.as_ref();
            self.positions.entry(name).or_insert(self.names.len());
            self.names.push(name);
        }
    }
}

/// The names that a type can use besides the module's scope.
#[derive(Clone, Copy)]
struct Context<'a> {
    generics: &'a GenericScope<'a>,
    self_type: Option<&'a Type>,
}

/// An alias inside an alias, and so on. A deeper chain is a cycle.
const MAX_ALIAS_DEPTH: usize = 32;

pub(crate) fn invalid_error_type(errors: &[Type]) -> Option<&Type> {
    errors
        .iter()
        .find(|ty| !matches!(ty, Type::Named(_) | Type::Union(_) | Type::Param(_) | Type::Unknown))
}

pub(crate) fn error_type_diagnostic(ty: &Type, span: Span) -> Diagnostic {
    let message = "an error must be a declared type, such as a struct or an enum";
    let help = if *ty == Type::unit() {
        "a failure without a value is `None`: write `Option<T>` in the place of `T ! ()`"
    } else {
        "wrap the value: `struct MyError { message: str }`"
    };
    Diagnostic::new("E0310", span, message).help(help)
}

impl<'a> Collector<'a> {
    fn new(program: &'a Program, resolved: &'a Resolved, module: ModuleId) -> Self {
        Self {
            program,
            resolved,
            module,
            alias_args: &[],
            collapsed_errors: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn report(&mut self, diagnostic: Diagnostic) {
        self.errors.push(diagnostic);
    }

    fn item(&mut self, item: &ast::Item) -> Signature {
        self.collapsed_errors.clear();
        let top = Context { generics: &GenericScope::default(), self_type: None };
        match &item.kind {
            ItemKind::Function(function) => {
                Signature::Function(self.function(function, item.public, top))
            }
            ItemKind::Struct(item) => {
                let generics = item.generics.iter().collect();
                let self_type = self.self_type(&item.name, item.generics.len());
                let context = Context { generics: &generics, self_type: Some(&self_type) };
                let fields = self.fields(&item.fields, context);
                Signature::Type(TypeSignature {
                    name: item.name.text.clone(),
                    generics: self.generics(&item.generics, context),
                    traits: self.traits(&item.traits, context),
                    body: TypeBody::Struct(fields),
                    collapsed_errors: std::mem::take(&mut self.collapsed_errors),
                    methods: self.methods(&item.methods, context, false),
                })
            }
            ItemKind::Enum(item) => {
                let generics = item.generics.iter().collect();
                let self_type = self.self_type(&item.name, item.generics.len());
                let context = Context { generics: &generics, self_type: Some(&self_type) };
                let variants = self.variants(&item.variants, context);
                Signature::Type(TypeSignature {
                    name: item.name.text.clone(),
                    generics: self.generics(&item.generics, context),
                    traits: self.traits(&item.traits, context),
                    body: TypeBody::Enum(variants),
                    collapsed_errors: std::mem::take(&mut self.collapsed_errors),
                    methods: self.methods(&item.methods, context, false),
                })
            }
            ItemKind::Trait(item) => {
                let generics = item.generics.iter().collect();
                let context = Context { generics: &generics, self_type: Some(&Type::SelfType) };
                Signature::Type(TypeSignature {
                    name: item.name.text.clone(),
                    generics: self.generics(&item.generics, context),
                    traits: self.traits(&item.parents, context),
                    body: TypeBody::Trait,
                    collapsed_errors: Vec::new(),
                    methods: self.methods(&item.methods, context, false),
                })
            }
            ItemKind::Impl(item) => self.implementation(item),
            ItemKind::Const(item) => Signature::Const(self.ty(&item.ty, top)),
            ItemKind::Alias(item) => self.alias(item),
            ItemKind::Test(_) => Signature::Test,
        }
    }

    fn alias(&mut self, item: &ast::Alias) -> Signature {
        let generics = item.generics.iter().collect();
        self.check_generics(&item.generics, &generics);
        for bound in item.generics.iter().filter_map(|param| param.bounds.first()) {
            let message = "an alias cannot add a trait bound";
            let help = "put the bound on the type or function that needs it";
            self.report(Diagnostic::new("E0318", bound.span, message).help(help));
        }
        let context = Context { generics: &generics, self_type: None };
        Signature::Alias(self.bound_or_type(&item.ty, context, 0), item.generics.len())
    }

    fn self_type(&self, name: &Name, generics: usize) -> Type {
        let scope = &self.resolved.scopes[self.module.0 as usize];
        match scope.get(&name.text) {
            Some(Meaning::Item(item)) => {
                Type::Named(Named { item, args: (0..generics as u32).map(Type::Param).collect() })
            }
            _ => Type::Unknown,
        }
    }

    fn implementation(&mut self, item: &ast::Impl) -> Signature {
        let generics = item.generics.iter().collect();
        let own = Context { generics: &generics, self_type: None };
        let target = self.bound_or_type(&item.target, own, 0);
        let context = Context { generics: &generics, self_type: Some(&target) };
        let Some(traits) = self.traits_named(&item.implemented, context) else {
            return Signature::Invalid;
        };
        let [implemented] = &traits[..] else {
            let message = "an `impl` is for one trait, and this alias has several";
            let error = Diagnostic::new("E0302", item.implemented.span, message);
            self.report(error.help("write one `impl` for each trait"));
            return Signature::Invalid;
        };
        let implemented = implemented.clone();
        if implemented.item.module != self.module {
            let message = "an `impl` belongs in the module that declares the trait";
            let help =
                "for your own type, name the trait in its header: `struct Type: Trait { ... }`";
            let span = item.implemented.span;
            self.report(Diagnostic::new("E0306", span, message).help(help));
        }
        if let Some(help) = self.wrong_target(&target) {
            let message = "an `impl` is only for a struct or enum of `std`";
            self.report(Diagnostic::new("E0307", item.target.span, message).help(help));
        }
        for (index, generic) in item.generics.iter().enumerate() {
            let param = Type::Param(index as u32);
            if matches!(&target, Type::Named(named) if !named.args.contains(&param)) {
                let name = &generic.name.text;
                let message = format!("the parameter `{name}` is not an argument of the type");
                let help = format!(
                    "write it there, as in `impl<{name}> Trait for List<{name}>`, or remove it"
                );
                self.report(Diagnostic::new("E0313", generic.name.span, message).help(help));
            }
        }
        let generics = self.generics(&item.generics, context);
        let methods = self.methods(&item.methods, context, true);
        Signature::Impl { generics, implemented, target, methods }
    }

    /// What to do instead of an `impl` for this type, when it cannot have one.
    fn wrong_target(&self, target: &Type) -> Option<&'static str> {
        let other = "write a struct that holds the value, and name the trait in its header";
        let named = match target {
            Type::Named(named) => named,
            // It is already reported.
            Type::Unknown => return None,
            _ => return Some(other),
        };
        let module = self.program.module(named.item.module);
        if !module.source.name.starts_with("std::") {
            return Some(
                "name the trait in the header of the type: `struct Type: Trait { ... }`, and move the methods there",
            );
        }
        let kind = &module.tree.items[named.item.index as usize].kind;
        matches!(kind, ItemKind::Trait(_)).then_some(other)
    }

    /// A contract is checked in the body of its function, so without one nothing checks it.
    fn reject_open_contract(&mut self, function: &ast::Function) {
        if let (None, Some(contract)) = (&function.body, function.contracts.first()) {
            let message = "a contract needs a function with a body";
            let help = "write it on each function that has the body, or give this one a body";
            self.report(Diagnostic::new("E0312", contract.condition.span, message).help(help));
        }
    }

    fn require_body(&mut self, function: &ast::Function) {
        let module = &self.program.module(self.module).source.name;
        if function.body.is_none() && !is_standard(module) {
            let message = format!("function `{}` has no body", function.name.text);
            self.report(Diagnostic::new("E0135", function.name.span, message));
        }
    }

    fn unique<'n>(&mut self, what: &str, names: impl Iterator<Item = &'n Name>) {
        let mut seen = foldhash::HashSet::default();
        for name in names {
            if !seen.insert(&name.text) {
                self.duplicate(what, name);
            }
        }
    }

    fn duplicate(&mut self, what: &str, name: &Name) {
        let message = format!("the {what} `{}` is already declared", name.text);
        self.report(Diagnostic::new("E0203", name.span, message).help("rename one of them"));
    }

    fn check_generics(&mut self, declared: &[ast::Generic], scope: &GenericScope) {
        let offset = scope.names.len() - declared.len();
        for (index, generic) in declared.iter().enumerate() {
            if scope.positions[generic.name.text.as_ref()] != offset + index {
                self.duplicate("type parameter", &generic.name);
            }
        }
    }

    fn generics(&mut self, generics: &[ast::Generic], context: Context) -> Vec<GenericSignature> {
        self.check_generics(generics, context.generics);
        let signature = |generic: &ast::Generic| GenericSignature {
            name: generic.name.text.clone(),
            bounds: self.traits(&generic.bounds, context),
        };
        generics.iter().map(signature).collect()
    }

    fn traits(&mut self, traits: &[PathType], context: Context) -> Vec<Named> {
        traits.iter().filter_map(|path| self.traits_named(path, context)).flatten().collect()
    }

    /// One trait, or all traits of an alias.
    fn traits_named(&mut self, path: &PathType, context: Context) -> Option<Vec<Named>> {
        match self.path_type(path, context, 0) {
            Type::Traits(traits) => Some(traits.to_vec()),
            Type::Unknown => None,
            _ => {
                let name = path.span.text(&self.program.module(self.module).source.text);
                let message = format!("`{name}` is not a trait");
                let help =
                    "there is no inheritance: put the other value in a field, or declare a `trait`";
                self.report(Diagnostic::new("E0302", path.span, message).help(help));
                None
            }
        }
    }

    fn fields(&mut self, fields: &[ast::Field], context: Context) -> Vec<FieldSignature> {
        self.unique("field", fields.iter().map(|field| &field.name));
        let signature = |field: &ast::Field| FieldSignature {
            name: field.name.text.clone(),
            public: field.public,
            ty: self.ty(&field.ty, context),
            has_default: field.default.is_some(),
        };
        fields.iter().map(signature).collect()
    }

    fn variants(
        &mut self,
        variants: &[ast::Variant],
        context: Context,
    ) -> Vec<(Box<str>, VariantFields)> {
        self.unique("variant", variants.iter().map(|variant| &variant.name));
        let mut signatures = Vec::new();
        for variant in variants {
            let fields = match &variant.data {
                ast::VariantData::Unit => VariantFields::Unit,
                ast::VariantData::Tuple(types) => {
                    VariantFields::Tuple(types.iter().map(|ty| self.ty(ty, context)).collect())
                }
                ast::VariantData::Record(fields) => {
                    VariantFields::Record(self.fields(fields, context))
                }
            };
            signatures.push((variant.name.text.clone(), fields));
        }
        signatures
    }

    fn methods(
        &mut self,
        methods: &[Method],
        context: Context,
        bodies_required: bool,
    ) -> Vec<FunctionSignature> {
        self.unique("method", methods.iter().map(|method| &method.function.name));
        let mut signatures = Vec::new();
        for method in methods {
            if bodies_required {
                self.require_body(&method.function);
            }
            signatures.push(self.function(&method.function, method.public, context));
        }
        signatures
    }

    fn function(
        &mut self,
        function: &ast::Function,
        public: bool,
        outer: Context,
    ) -> FunctionSignature {
        self.collapsed_errors.clear();
        let mut generics;
        let context = if function.generics.is_empty() {
            outer
        } else {
            generics = outer.generics.clone();
            generics.extend(&function.generics);
            Context { generics: &generics, ..outer }
        };
        self.reject_open_contract(function);
        self.unique("parameter", function.params.iter().map(|param| &param.name));
        let mut params = Vec::new();
        for param in &function.params {
            if param.mutable
                && let Some(default) = &param.default
            {
                let message = "a `mut` parameter cannot have a default value";
                let help = "remove the default and pass a variable with `mut` at the call site";
                self.report(Diagnostic::new("E0319", default.span, message).help(help));
            }
            params.push(ParamSignature {
                name: param.name.text.clone(),
                ty: self.ty(&param.ty, context),
                mutable: param.mutable,
                has_default: param.default.is_some(),
            });
        }
        FunctionSignature {
            name: function.name.text.clone(),
            public,
            pure: function.pure,
            receiver: function.receiver.as_ref().map(|receiver| receiver.mutable),
            outer_generics: outer.generics.names.len(),
            generics: self.generics(&function.generics, context),
            params,
            result: function.result.as_ref().map_or(Type::unit(), |ty| self.ty(ty, context)),
            collapsed_errors: std::mem::take(&mut self.collapsed_errors),
            has_body: function.body.is_some(),
        }
    }

    fn ty(&mut self, ty: &ast::Type, context: Context) -> Type {
        self.ty_at(ty, context, 0)
    }

    /// The type of a value.
    fn ty_at(&mut self, ty: &ast::Type, context: Context, depth: usize) -> Type {
        let found = self.bound_or_type(ty, context, depth);
        if let Type::Traits(traits) = &found {
            self.check_trait_value(traits, ty.span);
        }
        found
    }

    /// A value of a trait type hides its own type, so a trait that needs to know it is only a bound.
    fn check_trait_value(&mut self, traits: &[Named], span: Span) {
        let mut checked = Vec::new();
        let found = traits.iter().find_map(|named| {
            let reason = self.bound_only(named.item, &mut checked)?;
            Some((self.trait_tree(named.item)?.name.text.clone(), reason))
        });
        if let Some((name, reason)) = found {
            let message = format!("`{name}` cannot be the type of a value: {reason}");
            let help = format!("write a type parameter, as in `fn f<T: {name}>(value: T)`");
            self.report(Diagnostic::new("E0317", span, message).help(help));
        }
    }

    /// Why a trait can only be a bound, from its own methods or those of its parents.
    fn bound_only(&self, item: ItemId, checked: &mut Vec<ItemId>) -> Option<String> {
        if checked.contains(&item) {
            return None;
        }
        checked.push(item);
        let tree = self.trait_tree(item)?;
        if Some(item.module) == self.program.find(PRELUDE) && &*tree.name.text == "Reflect" {
            return Some("a description belongs to one type".into());
        }
        let takes_self = |method: &&ast::Method| {
            let function = &method.function;
            function.params.iter().any(|param| has_self(&param.ty))
                || function.result.as_ref().is_some_and(returns_function_with_self)
        };
        if let Some(method) = tree.methods.iter().find(takes_self) {
            let name = &method.function.name.text;
            return Some(format!("`{name}` needs two values of the same type"));
        }
        let mut inner = Collector::new(self.program, self.resolved, item.module);
        let generics = tree.generics.iter().collect();
        let context = Context { generics: &generics, self_type: Some(&Type::SelfType) };
        let parents = inner.traits(&tree.parents, context);
        parents.iter().find_map(|parent| self.bound_only(parent.item, checked))
    }

    fn trait_tree(&self, item: ItemId) -> Option<&ast::Trait> {
        match &self.program.module(item.module).tree.items[item.index as usize].kind {
            ItemKind::Trait(tree) => Some(tree),
            _ => None,
        }
    }

    fn bound_or_type(&mut self, ty: &ast::Type, context: Context, depth: usize) -> Type {
        let mut all = |types: &[ast::Type]| {
            types.iter().map(|ty| self.ty_at(ty, context, depth)).collect::<Vec<_>>()
        };
        match &ty.kind {
            TypeKind::Named(bounds) => match &bounds[..] {
                [path] => self.path_type(path, context, depth),
                _ => {
                    let traits: Vec<_> =
                        bounds.iter().filter_map(|path| self.traits_named(path, context)).collect();
                    let complete = traits.len() == bounds.len();
                    if complete { Type::traits(traits.concat()) } else { Type::Unknown }
                }
            },
            TypeKind::Tuple(items) => Type::Tuple(all(items).into()),
            TypeKind::Function { params, result } => {
                let params = all(params).into();
                let result =
                    result.as_ref().map_or(Type::unit(), |ty| self.ty_at(ty, context, depth));
                Type::Function { params, result: Arc::new(result) }
            }
            TypeKind::Fallible { value, errors } => {
                let errors = all(errors);
                let value_type = self.ty_at(value, context, depth);
                if let Type::Fallible { .. } = value_type {
                    let message = "a fallible value cannot be the success of another one";
                    let help = "put all errors in one union: `T ! A | B`";
                    self.report(Diagnostic::new("E0308", value.span, message).help(help));
                    return Type::Unknown;
                }
                self.check_error_types(&errors, ty.span);
                Type::fallible(value_type, errors)
            }
            TypeKind::Union(errors) => {
                let errors = all(errors);
                self.check_error_types(&errors, ty.span);
                let union = Type::union(errors);
                if let Type::Param(index) = union {
                    self.collapsed_errors.push(index);
                }
                union
            }
        }
    }

    /// `match` finds the member of a union from the type of the value, so it needs declared types.
    fn check_error_types(&mut self, errors: &[Type], span: Span) {
        if let Some(ty) = invalid_error_type(errors) {
            let unit = Type::unit();
            let example = if errors.contains(&unit) { &unit } else { ty };
            self.report(error_type_diagnostic(example, span));
        }
    }

    fn local_type(&mut self, name: &Name, context: Context) -> Option<Type> {
        if let Some(&index) = context.generics.positions.get(name.text.as_ref()) {
            return Some(self.alias_args.get(index).cloned().unwrap_or(Type::Param(index as u32)));
        }
        if &*name.text != "Self" {
            return None;
        }
        Some(context.self_type.cloned().unwrap_or_else(|| {
            let message = "`Self` has a meaning only inside a type or trait";
            self.report(Diagnostic::new("E0300", name.span, message));
            Type::Unknown
        }))
    }

    fn path_type(&mut self, path_type: &PathType, context: Context, depth: usize) -> Type {
        let args: Vec<_> =
            path_type.args.iter().map(|arg| self.ty_at(arg, context, depth)).collect();
        let segments = &path_type.path.segments;
        if let [name] = &segments[..]
            && let Some(ty) = self.local_type(name, context)
        {
            if ty != Type::Unknown {
                self.check_arguments(path_type, 0);
            }
            return ty;
        }
        let Some(item) = self.item_at(segments) else { return Type::Unknown };
        let declaration = &self.program.module(item.module).tree.items[item.index as usize];
        let expected = match &declaration.kind {
            ItemKind::Struct(item) => item.generics.len(),
            ItemKind::Enum(item) => item.generics.len(),
            ItemKind::Trait(item) => item.generics.len(),
            ItemKind::Alias(item) => item.generics.len(),
            _ => {
                let name = &segments[segments.len() - 1];
                let message = format!("`{}` is not a type", name.text);
                self.report(Diagnostic::new("E0302", name.span, message));
                return Type::Unknown;
            }
        };
        if !self.check_arguments(path_type, expected) {
            return Type::Unknown;
        }
        match &declaration.kind {
            ItemKind::Alias(alias) => self.expand(item.module, alias, &args, path_type.span, depth),
            ItemKind::Trait(_) => Type::Traits(Arc::new([Named { item, args: args.into() }])),
            _ => Type::Named(Named { item, args: args.into() }),
        }
    }

    /// An alias is read in its own module, whose errors are reported there.
    fn expand(
        &mut self,
        module: ModuleId,
        alias: &ast::Alias,
        args: &[Type],
        used_at: Span,
        depth: usize,
    ) -> Type {
        if depth == MAX_ALIAS_DEPTH {
            let message = format!("the alias `{}` contains itself", alias.name.text);
            let help = "use a struct or an enum for a recursive type";
            self.report(Diagnostic::new("E0305", used_at, message).help(help));
            return Type::Unknown;
        }
        // Resolve arguments before a union such as `T | T` becomes one type.
        let mut inner =
            Collector { alias_args: args, ..Collector::new(self.program, self.resolved, module) };
        let generics = alias.generics.iter().collect();
        let context = Context { generics: &generics, self_type: None };
        let target = inner.bound_or_type(&alias.ty, context, depth + 1);
        let relevant = |error: &Diagnostic| matches!(error.code, "E0305" | "E0308" | "E0310");
        let Some(error) = inner.errors.drain(..).find(relevant) else {
            self.collapsed_errors.extend(inner.collapsed_errors);
            return target;
        };
        if error.code != "E0305" && args.is_empty() {
            return Type::Unknown;
        }
        // Only the outer use needs to distinguish a bad argument from a bad declaration.
        if error.code != "E0305" && depth == 0 {
            inner.alias_args = &[];
            inner.bound_or_type(&alias.ty, context, depth + 1);
            if inner.errors.iter().any(relevant) {
                return Type::Unknown;
            }
        }
        self.report(Diagnostic { span: used_at, ..error });
        Type::Unknown
    }

    fn check_arguments(&mut self, path_type: &PathType, expected: usize) -> bool {
        let found = path_type.args.len();
        if found != expected {
            let name = &path_type.path.segments[path_type.path.segments.len() - 1].text;
            let plural = if expected == 1 { "" } else { "s" };
            let message = format!("`{name}` takes {expected} type argument{plural}, found {found}");
            self.report(Diagnostic::new("E0301", path_type.span, message));
        }
        found == expected
    }

    /// The item that a path names: `Item` or `module::Item`.
    fn item_at(&mut self, segments: &[Name]) -> Option<ItemId> {
        let first = &segments[0];
        let found = look_up(self.program, self.resolved, self.module, &first.text);
        let Some(meaning) = found else {
            match full_path_error(self.program, self.module, segments) {
                Some(error) => self.report(error),
                None => self.unknown_type(first),
            }
            return None;
        };
        match (meaning, &segments[1..]) {
            (Meaning::Item(item), []) => Some(item),
            (Meaning::Module(module), [name]) => {
                let item = self.resolved.scopes[module.0 as usize].get(&name.text);
                let parsed = self.program.module(module);
                match item {
                    Some(Meaning::Item(item))
                        if item.module == module
                            && (parsed.tree.items[item.index as usize].public
                                || self.program.sees_private(self.module, module)) =>
                    {
                        Some(item)
                    }
                    _ => {
                        self.report(not_in_module(self.program, self.module, module, name));
                        None
                    }
                }
            }
            _ => {
                let last = &segments[segments.len() - 1];
                let message = format!("`{}` is not a type", last.text);
                self.report(Diagnostic::new("E0302", last.span, message));
                None
            }
        }
    }

    fn unknown_type(&mut self, name: &Name) {
        let error =
            Diagnostic::new("E0300", name.span, format!("there is no type `{}`", name.text));
        // A type of the project can have a name that other languages use for something else.
        if let Some(help) = possible_imports(self.program, self.module, &name.text, false) {
            return self.report(error.help(help));
        }
        if let Some(replacement) = habits::type_name(&name.text) {
            return self.report(error.fix(name.span, replacement));
        }
        if let Some(help) = habits::type_replacement(&name.text) {
            return self.report(error.help(help));
        }
        let prelude = self.program.find(PRELUDE);
        let current = self.module;
        let modules = [Some(current), prelude].into_iter().flatten();
        let items = modules.flat_map(|module| {
            self.program
                .module(module)
                .tree
                .items
                .iter()
                .filter(move |item| module == current || item.public)
        });
        let names = items.filter_map(|item| match &item.kind {
            ItemKind::Struct(item) => Some(&*item.name.text),
            ItemKind::Enum(item) => Some(&*item.name.text),
            ItemKind::Trait(item) => Some(&*item.name.text),
            ItemKind::Alias(item) => Some(&*item.name.text),
            _ => None,
        });
        self.report(match closest(&name.text, names) {
            Some(near) => error.fix(name.span, near),
            None => error.help(import_help(self.program, self.module, &name.text, false)),
        });
    }
}

/// Checks that each type has the methods of the traits that it declares.
fn check_traits(
    program: &Program,
    signatures: &Signatures,
    module: ModuleId,
) -> Vec<(ModuleId, Diagnostic)> {
    let mut errors = Vec::new();
    for (index, item) in program.module(module).tree.items.iter().enumerate() {
        let id = ItemId { module, index: index as u32 };
        let (header, methods) = match &item.kind {
            ItemKind::Struct(item) => (&item.traits[..], &item.methods),
            ItemKind::Enum(item) => (&item.traits[..], &item.methods),
            ItemKind::Impl(item) => (std::slice::from_ref(&item.implemented), &item.methods),
            _ => continue,
        };
        let (traits, own, self_type) = match signatures.get(id) {
            Signature::Type(signature) => {
                let args = (0..signature.generics.len() as u32).map(Type::Param).collect();
                let self_type = Type::Named(Named { item: id, args });
                (&signature.traits[..], &signature.methods, self_type)
            }
            Signature::Impl { implemented, target, methods, .. } => {
                (std::slice::from_ref(implemented), methods, target.clone())
            }
            _ => continue,
        };
        let (Some(first), Some(last)) = (header.first(), header.last()) else { continue };
        // An alias can give several traits, and an unknown name none.
        let is_one_each = traits.len() == header.len();
        let place = |index: usize| {
            if is_one_each { header[index].span } else { first.span.to(last.span) }
        };
        let own_positions = method_positions(own);
        let check =
            Conformance { program, signatures, own, own_positions, methods, self_type: &self_type };
        let mut report = |error| errors.push((module, error));
        if let ItemKind::Impl(_) = &item.kind {
            // Each parent has its own `impl`, which the check of the bodies requires.
            check.implements(&traits[0], header[0].span, &mut report);
            check.only_methods_of(&traits[0], &mut report);
            continue;
        }
        let mut seen = HashMap::default();
        for (index, implemented) in traits.iter().enumerate() {
            check.implements_all(implemented, place(index), &mut seen, &mut report);
        }
    }
    errors
}

fn method_positions(methods: &[FunctionSignature]) -> HashMap<&str, usize> {
    let mut positions = HashMap::default();
    for (index, method) in methods.iter().enumerate() {
        positions.entry(method.name.as_ref()).or_insert(index);
    }
    positions
}

struct Conformance<'a> {
    program: &'a Program,
    signatures: &'a Signatures,
    own: &'a [FunctionSignature],
    own_positions: HashMap<&'a str, usize>,
    /// The same methods as `own`, for their positions.
    methods: &'a [Method],
    self_type: &'a Type,
}

impl Conformance<'_> {
    /// Checks a trait and its parents. `seen` has the traits of the type so far.
    fn implements_all(
        &self,
        implemented: &Named,
        at: Span,
        seen: &mut HashMap<ItemId, Named>,
        report: &mut impl FnMut(Diagnostic),
    ) {
        let Some(declaration) = self.signatures.of_type(implemented.item) else { return };
        if let Some(known) = seen.get(&implemented.item) {
            if known != implemented {
                let name = &declaration.name;
                let message = format!("the type gets the trait `{name}` with different arguments");
                let help = "keep one; a type has only one method with each name";
                report(Diagnostic::new("E0309", at, message).help(help));
            }
            return;
        }
        seen.insert(implemented.item, implemented.clone());
        self.implements(implemented, at, report);
        for parent in &declaration.traits {
            let parent = parent.substitute(&implemented.args, Some(self.self_type));
            self.implements_all(&parent, at, seen, report);
        }
    }

    /// An `impl` has only methods of its trait, because nothing could call another one.
    fn only_methods_of(&self, implemented: &Named, report: &mut impl FnMut(Diagnostic)) {
        let Some(declaration) = self.signatures.of_type(implemented.item) else { return };
        let declared = method_positions(&declaration.methods);
        for method in self.methods {
            let name = &method.function.name;
            if !declared.contains_key(name.text.as_ref()) {
                let message =
                    format!("the trait `{}` has no method `{}`", declaration.name, name.text);
                let help = "declare it in the trait, or write a function outside the `impl`";
                report(Diagnostic::new("E0315", name.span, message).help(help));
            }
        }
    }

    fn implements(&self, implemented: &Named, at: Span, report: &mut impl FnMut(Diagnostic)) {
        let Some(declaration) = self.signatures.of_type(implemented.item) else { return };
        let mut declared = None;
        let mut declaration_text = |name: &str| {
            let positions = declared.get_or_insert_with(|| method_positions(&declaration.methods));
            self.declaration(implemented.item, positions[name])
        };
        for required in &declaration.methods {
            let Some(&index) = self.own_positions.get(required.name.as_ref()) else {
                if !required.has_body && !is_automatic(&declaration.name) {
                    let name = &required.name;
                    let message =
                        format!("the method `{name}` of `{}` is missing", declaration.name);
                    let text = declaration_text(name);
                    let help = format!("add it to the body: `{text} {{ ... }}`");
                    report(Diagnostic::new("E0303", at, message).help(help));
                }
                continue;
            };
            let own = &self.own[index];
            if let Some(difference) = self.difference(own, required, implemented) {
                let message = format!(
                    "`{}` does not match its declaration in `{}`: {difference}",
                    own.name, declaration.name
                );
                let text = declaration_text(&required.name);
                let help = format!("the trait declares `{text}`");
                let span = self.methods[index].function.name.span;
                report(Diagnostic::new("E0304", span, message).help(help));
            }
        }
    }

    /// The method of a trait as its source declares it, without contracts and body.
    fn declaration(&self, item: ItemId, index: usize) -> &str {
        let module = self.program.module(item.module);
        let ItemKind::Trait(tree) = &module.tree.items[item.index as usize].kind else {
            unreachable!("the type is a trait");
        };
        let method = &tree.methods[index];
        let source = &module.source.text;
        let ast::Function { name, receiver, params, result, .. } = &method.function;
        let end = result.as_ref().map(|ty| ty.span.end as usize).unwrap_or_else(|| {
            let last = params.last().map(|param| param.ty.span.end);
            let last = last.or(receiver.as_ref().map(|receiver| receiver.span.end));
            let last = last.unwrap_or(name.span.end) as usize;
            source[last..].find(')').map_or(last, |close| last + close + 1)
        });
        &source[method.span.start as usize..end]
    }

    /// A caller sees only the bounds of the declaration, so the method cannot need more.
    fn has_only_bounds_of(
        &self,
        own: &FunctionSignature,
        required: &FunctionSignature,
        args: &[Type],
    ) -> bool {
        own.generics.iter().zip(&required.generics).all(|(own, required)| {
            let declared = required.bounds.iter();
            let mut known: Vec<Named> =
                declared.map(|bound| bound.substitute(args, Some(self.self_type))).collect();
            let mut next = 0;
            while let Some(named) = known.get(next).cloned() {
                next += 1;
                let Some(signature) = self.signatures.of_type(named.item) else { continue };
                let parents = signature.traits.iter().map(|t| t.substitute(&named.args, None));
                let new: Vec<_> = parents.filter(|parent| !known.contains(parent)).collect();
                known.extend(new);
            }
            own.bounds.iter().all(|bound| known.contains(bound))
        })
    }

    fn difference(
        &self,
        own: &FunctionSignature,
        required: &FunctionSignature,
        implemented: &Named,
    ) -> Option<&'static str> {
        // The trait's parameters become its arguments; those of the method keep their order.
        let mut args = implemented.args.to_vec();
        let method_generics = 0..required.generics.len();
        args.extend(method_generics.map(|index| Type::Param((own.outer_generics + index) as u32)));
        let expected = |ty: &Type| ty.substitute(&args, Some(self.self_type));
        let same_params = own.params.len() == required.params.len()
            && own.params.iter().zip(&required.params).all(|(own, required)| {
                own.ty == expected(&required.ty) && own.mutable == required.mutable
            });
        if own.receiver != required.receiver {
            Some("the `self` parameter differs")
        } else if own.generics.len() != required.generics.len() {
            Some("the type parameters differ")
        } else if !self.has_only_bounds_of(own, required, &args) {
            Some("a type parameter needs a trait that the declaration does not name")
        } else if !same_params {
            Some("the parameters differ")
        } else if own.result != expected(&required.result) {
            Some("the result type differs")
        } else if required.pure && !own.pure {
            Some("the trait requires a `pure fn`")
        } else {
            None
        }
    }
}

/// A trait has one implementation for a type. A value does not know its type arguments, and an int and
/// an integral num look the same at run time, so nothing could choose between two of them.
fn check_unique_implementations(
    program: &Program,
    signatures: &Signatures,
    module: ModuleId,
) -> Vec<(ModuleId, Diagnostic)> {
    let mut errors = Vec::new();
    let prelude = program.find(PRELUDE);
    let mut seen = foldhash::HashMap::default();
    for (index, item) in program.module(module).tree.items.iter().enumerate() {
        let ItemKind::Impl(tree) = &item.kind else { continue };
        let signature = signatures.get(ItemId { module, index: index as u32 });
        let Signature::Impl { implemented, target: Type::Named(target), .. } = signature else {
            continue;
        };
        let name = signatures.of_type(target.item).map_or("", |signature| &signature.name);
        let number = Some(target.item.module) == prelude && matches!(name, "int" | "num");
        let key = (implemented.item, (!number).then_some(target.item));
        if let Some(&other) = seen.get(&key) {
            let (message, help) = if other == name {
                let message = format!("the trait already has an implementation for `{name}`");
                (
                    message,
                    "keep one; a value does not know its type arguments, so they cannot choose",
                )
            } else {
                let message = "a trait cannot have implementations for both `int` and `num`";
                (message.to_string(), "keep the one for `num`; an int converts to it")
            };
            errors.push((module, Diagnostic::new("E0309", tree.target.span, message).help(help)));
        } else {
            seen.insert(key, name);
        }
    }
    errors
}

/// The caller of a function passes the description of a type. A value of a generic type does not
/// know its type arguments, so its methods could not pass it.
fn check_reflect_bounds(
    program: &Program,
    signatures: &Signatures,
    module: ModuleId,
) -> Vec<(ModuleId, Diagnostic)> {
    let mut errors = Vec::new();
    for (index, item) in program.module(module).tree.items.iter().enumerate() {
        let generics = match &item.kind {
            ItemKind::Struct(tree) => &tree.generics,
            ItemKind::Enum(tree) => &tree.generics,
            ItemKind::Trait(tree) => &tree.generics,
            ItemKind::Impl(tree) => &tree.generics,
            _ => continue,
        };
        let signature = match signatures.get(ItemId { module, index: index as u32 }) {
            Signature::Type(signature) => &signature.generics,
            Signature::Impl { generics, .. } => generics,
            _ => continue,
        };
        for (generic, tree) in signature.iter().zip(generics) {
            let is_reflect = |bound: &Named| {
                Some(bound.item.module) == program.find(PRELUDE)
                    && signatures.of_type(bound.item).is_some_and(|ty| &*ty.name == "Reflect")
            };
            if generic.bounds.iter().any(is_reflect) {
                let message = "a type cannot have a parameter with the bound `Reflect`";
                let help = "write the bound on the functions that need it";
                let error = Diagnostic::new("E0311", tree.name.span, message).help(help);
                errors.push((module, error));
            }
        }
    }
    errors
}

/// Whether `Self` is anywhere in a type.
fn has_self(ty: &ast::Type) -> bool {
    match &ty.kind {
        TypeKind::Named(paths) => paths.iter().any(|path| {
            let is_self = matches!(&path.path.segments[..], [name] if &*name.text == "Self");
            is_self || path.args.iter().any(has_self)
        }),
        TypeKind::Tuple(items) | TypeKind::Union(items) => items.iter().any(has_self),
        TypeKind::Function { params, result } => {
            params.iter().any(has_self) || result.as_deref().is_some_and(has_self)
        }
        TypeKind::Fallible { value, errors } => has_self(value) || errors.iter().any(has_self),
    }
}

/// Whether a result has a function that takes `Self`. A plain `Self` in a result is no problem: it is
/// again a value of the trait.
fn returns_function_with_self(ty: &ast::Type) -> bool {
    match &ty.kind {
        TypeKind::Named(paths) => {
            paths.iter().any(|path| path.args.iter().any(returns_function_with_self))
        }
        TypeKind::Tuple(items) | TypeKind::Union(items) => {
            items.iter().any(returns_function_with_self)
        }
        TypeKind::Function { params, result } => {
            params.iter().any(has_self) || result.as_deref().is_some_and(returns_function_with_self)
        }
        TypeKind::Fallible { value, errors } => {
            returns_function_with_self(value) || errors.iter().any(returns_function_with_self)
        }
    }
}

/// Traits with a structural implementation when the type does not write its own.
fn is_automatic(name: &str) -> bool {
    matches!(name, "Show" | "Hash" | "Reflect")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::Source;
    use crate::resolve::resolve;
    use crate::standard;

    fn diagnostics(modules: &[(&str, &str)]) -> Vec<Diagnostic> {
        let mut sources: Vec<_> = standard::sources().collect();
        sources.extend(modules.iter().map(|(name, text)| Source {
            name: name.to_string(),
            file: format!("{name}.osl").into(),
            text: text.to_string(),
        }));
        let program = Program::parse(sources);
        let resolved = resolve(&program);
        assert_eq!(resolved.errors, []);
        let signatures = collect(&program, &resolved);
        signatures.errors.into_iter().map(|(_, error)| error).collect()
    }

    fn check(modules: &[(&str, &str)]) -> Vec<String> {
        let errors = diagnostics(modules);
        errors.iter().map(|error| format!("{} {}", error.code, error.message)).collect()
    }

    fn errors(source: &str) -> Vec<String> {
        check(&[("app", source)])
    }

    #[test]
    fn std_and_the_examples_have_valid_signatures() {
        assert_eq!(errors(""), [""; 0]);
        let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples");
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            // `json` needs std::json, which milestone 4 adds.
            let is_ready = path.file_stem().is_some_and(|stem| stem != "json");
            if is_ready && path.extension().is_some_and(|extension| extension == "osl") {
                let source = std::fs::read_to_string(&path).unwrap();
                assert_eq!(errors(&source), [""; 0], "{}", path.display());
            }
        }
    }

    #[test]
    fn a_type_of_the_project_wins_over_a_habit() {
        let source = ("app", "fn f(a: Function) {}");
        let help = |modules: &[(&str, &str)]| diagnostics(modules)[0].help.clone().unwrap();
        let found = help(&[source, ("app::ast", "pub struct Function {}")]);
        assert_eq!(found, "add `use app::ast::Function;`, or run `osso fmt`");
        assert_eq!(help(&[source]), "write a function type: `fn(int) -> str`");
    }

    #[test]
    fn unknown_and_wrong_types_are_reported() {
        assert_eq!(
            errors("fn f(a: i32, b: Lisst<int>, c: List, d: print, e: Self) {}"),
            [
                "E0300 there is no type `i32`",
                "E0300 there is no type `Lisst`",
                "E0301 `List` takes 1 type argument, found 0",
                "E0302 `print` is not a type",
                "E0300 `Self` has a meaning only inside a type or trait",
            ]
        );
    }

    #[test]
    fn a_method_needs_only_the_bounds_of_its_declaration() {
        let start = "trait A {} trait B: A {} trait P<T> { fn p<K: B & Iterate<T>>(self, k: K); }";
        for bounds in ["", ": A", ": B & Iterate<int>"] {
            let own = format!("struct S: P<int> {{ fn p<K{bounds}>(self, k: K) {{}} }}");
            assert_eq!(errors(&format!("{start} {own}")), [""; 0], "{bounds}");
        }
        for bounds in ["Ord", "A & Iterate<str>"] {
            let own = format!("struct S: P<int> {{ fn p<K: {bounds}>(self, k: K) {{}} }}");
            let found = errors(&format!("{start} {own}"));
            let error = "E0304 `p` does not match its declaration in `P`: a type parameter needs a trait that the declaration does not name";
            assert_eq!(found, [error], "{bounds}");
        }
    }

    #[test]
    fn a_type_has_the_methods_of_its_traits() {
        let shape = "trait Shape { pure fn area(self) -> num; fn name(self) -> str { \"s\" } }\n";
        assert_eq!(
            errors(&format!("{shape}struct A: Shape {{ pure fn area(self) -> num {{ 1 }} }}")),
            [""; 0]
        );
        assert_eq!(
            errors(&format!("{shape}struct A: Shape {{}}")),
            ["E0303 the method `area` of `Shape` is missing"]
        );
        let body = "{ pure fn area(self) -> int { 1 } }";
        assert_eq!(
            errors(&format!("{shape}struct A: Shape {body}")),
            ["E0304 `area` does not match its declaration in `Shape`: the result type differs"]
        );
        assert_eq!(
            errors(&format!("{shape}struct A: Shape {{ fn area(self) -> num {{ 1 }} }}")),
            [
                "E0304 `area` does not match its declaration in `Shape`: the trait requires a `pure fn`"
            ]
        );
    }

    #[test]
    fn a_wrong_method_shows_the_declaration_of_the_trait() {
        let source = "trait T { fn requires_a(self, a: List<int>); fn b(self) -> int; fn c(self); }
            struct A: T { fn c(self) -> int { 1 } }";
        let errors = diagnostics(&[("app", source)]);
        let help: Vec<_> = errors.iter().map(|error| error.help.clone().unwrap()).collect();
        assert_eq!(
            help,
            [
                "add it to the body: `fn requires_a(self, a: List<int>) { ... }`",
                "add it to the body: `fn b(self) -> int { ... }`",
                "the trait declares `fn c(self)`",
            ]
        );
    }

    #[test]
    fn conformance_reports_first_matches_and_keeps_diagnostic_order() {
        let source = "trait T {
            fn missing(self);
            fn mismatch(self) -> int;
            fn mismatch(self) -> str;
        }
        impl T for str {
            fn z_extra(self) {}
            fn mismatch(self) -> str { \"\" }
            fn a_extra(self) {}
            fn mismatch(self) -> int { 1 }
        }";
        let errors = diagnostics(&[("app", source)]);
        let name_span = |start: &str, name: &str| {
            let start = source.find(start).unwrap();
            Span::new(start, start + name.len())
        };
        let found: Vec<_> = errors.iter().map(|error| (error.code, error.span)).collect();
        assert_eq!(
            found,
            [
                ("E0203", name_span("mismatch(self) -> str;", "mismatch")),
                ("E0203", name_span("mismatch(self) -> int {", "mismatch")),
                ("E0303", name_span("T for", "T")),
                ("E0304", name_span("mismatch(self) -> str {", "mismatch")),
                ("E0315", name_span("z_extra", "z_extra")),
                ("E0315", name_span("a_extra", "a_extra")),
            ]
        );
        assert_eq!(
            errors[3].help.as_deref(),
            Some("the trait declares `fn mismatch(self) -> int`")
        );
    }

    #[test]
    fn self_already_has_the_type_arguments_of_its_owner() {
        for source in [
            "struct S { fn next(self) -> Self<int> { self } }",
            "struct S<T> { x: T, fn next(self) -> Self<str> { self } }",
            "trait A { fn next(self) -> Option<Self<int>>; }",
        ] {
            assert_eq!(errors(source), ["E0301 `Self` takes 0 type arguments, found 1"]);
        }
        assert_eq!(
            errors("struct S<T> { x: T, fn next(self, other: S<int>) -> Self { self } }"),
            [""; 0]
        );
    }

    #[test]
    fn trait_types_use_their_arguments_and_self() {
        let source = "struct Count: Iterate<int> & Ord {
            pub fn next(mut self) -> Option<int> { None }
            pure fn compare(self, other: Count) -> int { 0 }
        }";
        assert_eq!(errors(source), [""; 0]);
        assert_eq!(
            errors(&source.replace("Iterate<int>", "Iterate<str>")),
            ["E0304 `next` does not match its declaration in `Iterate`: the result type differs"]
        );
    }

    #[test]
    fn mutable_parameters_need_a_place_from_the_caller() {
        for source in [
            "fn add(mut x: int = 5) -> int { x += 1; x } fn main() { print(add()); }",
            "struct S { fn add(self, mut x: int = 5) { x += 1; } }",
            "trait T { fn add(self, mut x: int = 5); }",
        ] {
            assert_eq!(errors(source), ["E0319 a `mut` parameter cannot have a default value"]);
        }
        assert_eq!(errors("fn add(mut x: int, n: int = 5) { x += n; }"), [""; 0]);
    }

    #[test]
    fn a_contract_needs_a_body() {
        let source = "trait T { pure fn f(self, n: int) -> int requires n > 0; }";
        assert_eq!(errors(source), ["E0312 a contract needs a function with a body"]);
        assert_eq!(errors(&source.replace(";", " { n }")), [""; 0]);
    }

    #[test]
    fn an_impl_stays_with_its_trait() {
        let own = "trait Size { fn size(self) -> int; }\nimpl Size for str { fn size(self) -> int { 1 } }";
        assert_eq!(errors(own), [""; 0]);
        assert_eq!(
            errors("struct A {}\nimpl Ord for A { pure fn compare(self, other: A) -> int { 0 } }"),
            [
                "E0306 an `impl` belongs in the module that declares the trait",
                "E0307 an `impl` is only for a struct or enum of `std`"
            ]
        );
        assert_eq!(
            errors("trait T {}\nstruct A {}\nimpl T for A {}"),
            ["E0307 an `impl` is only for a struct or enum of `std`"]
        );
        assert_eq!(
            errors("trait T {}\nimpl T for (int, int) {}"),
            ["E0307 an `impl` is only for a struct or enum of `std`"]
        );
        assert_eq!(
            errors("trait T {}\nimpl T for Ord {}"),
            ["E0307 an `impl` is only for a struct or enum of `std`"]
        );
    }

    #[test]
    fn a_type_has_the_methods_of_parent_traits() {
        let source = "trait P { fn p(self) -> int; }\ntrait C: P {}\nstruct A: C { BODY }";
        assert_eq!(errors(&source.replace("BODY", "")), ["E0303 the method `p` of `P` is missing"]);
        assert_eq!(
            errors(&source.replace("BODY", "fn p(self) -> str { \"\" }")),
            ["E0304 `p` does not match its declaration in `P`: the result type differs"]
        );
        assert_eq!(errors(&source.replace("BODY", "fn p(self) -> int { 1 }")), [""; 0]);
        let different = "E0309 the type gets the trait `P` with different arguments";
        assert_eq!(
            errors("trait P<T> {}\ntrait L: P<int> {}\ntrait R: P<str> {}\nstruct A: L & R {}"),
            [different]
        );
        assert_eq!(errors("trait P<T>: P<List<T>> {}\nstruct A: P<int> {}"), [different]);
        assert_eq!(
            errors("trait P {}\nimpl P for str { fn q(self) {} }"),
            ["E0315 the trait `P` has no method `q`"]
        );
    }

    #[test]
    fn methods_report_only_new_duplicate_type_parameters() {
        let source = "struct S<T, T> { x: T, fn first(self) -> T { self.x } fn second(self) -> T { self.x } }";
        let duplicate = "E0203 the type parameter `T` is already declared";
        assert_eq!(errors(source), [duplicate]);
        assert_eq!(
            errors(&source.replace("second(self)", "second<T>(self)")),
            [duplicate, duplicate]
        );
    }

    #[test]
    fn alias_parameters_are_distinct_names_without_extra_bounds() {
        assert_eq!(
            errors("type Pair<T, T> = (T, T);"),
            ["E0203 the type parameter `T` is already declared"]
        );
        for source in [
            "type A<T: Missing> = T;",
            "trait Named {} type A<T: Named> = List<T>; fn f(x: A<int>) {}",
        ] {
            assert_eq!(errors(source), ["E0318 an alias cannot add a trait bound"]);
        }
    }

    #[test]
    fn aliases_expand_and_cannot_contain_themselves() {
        let source = "type Pair<T> = (T, T);\ntrait P { fn p(self) -> Pair<int>; }
            struct A: P { fn p(self) -> (int, int) { (1, 2) } }";
        assert_eq!(errors(source), [""; 0]);
        let cycle = errors("type A = List<B>;\ntype B = List<A>;");
        assert!(
            cycle.iter().all(|error| error.starts_with("E0305")) && !cycle.is_empty(),
            "{cycle:?}"
        );
    }

    #[test]
    fn a_trait_that_needs_the_type_of_its_value_is_only_a_bound() {
        let two = |name: &str, method: &str| {
            format!(
                "E0317 `{name}` cannot be the type of a value: `{method}` needs two values of the same type"
            )
        };
        assert_eq!(errors("fn f(a: Ord) {}"), [two("Ord", "compare")]);
        assert_eq!(
            errors("type Key = Ord & Hash;\nfn f(a: List<Key>) {}"),
            [two("Ord", "compare")]
        );
        assert_eq!(
            errors("fn f(a: Reflect) {}"),
            ["E0317 `Reflect` cannot be the type of a value: a description belongs to one type"]
        );
        let same = "trait Same { fn same(self, other: List<Self>); }\ntrait Big: Same {}\n";
        assert_eq!(errors(&format!("{same}struct A {{ a: Big }}")), [two("Big", "same")]);
        assert_eq!(errors(&format!("{same}fn f<T: Big>(a: T) {{}}")), [""; 0]);
        let result = "trait T { fn t(self) -> fn(Self) -> int; }\nfn f(a: T) {}";
        assert_eq!(errors(result), [two("T", "t")]);
        let safe = "trait T { fn a(self) -> (Self, int); fn b(self) -> fn(int) -> Self; }
            fn f(a: T, b: Show, c: Hash, d: Iterate<int>) {}";
        assert_eq!(errors(safe), [""; 0]);
    }

    #[test]
    fn an_alias_of_traits_is_a_bound_with_all_of_them() {
        let both = "trait A { fn a(self); }\ntrait B { fn b(self); }\ntype Both = A & B;\n";
        assert_eq!(
            errors(&format!("{both}struct P: Both {{ fn a(self) {{}} }}")),
            ["E0303 the method `b` of `B` is missing"]
        );
        assert_eq!(
            errors(&format!("{both}impl Both for int {{ fn a(self) {{}} fn b(self) {{}} }}")),
            ["E0302 an `impl` is for one trait, and this alias has several"]
        );
    }

    #[test]
    fn only_functions_have_reflect_bounds() {
        let message = "E0311 a type cannot have a parameter with the bound `Reflect`";
        assert_eq!(errors("struct A<T: Reflect> { a: T }"), [message]);
        assert_eq!(errors("struct A<T> { a: T, fn f<U: Reflect>(self) {} }"), [""; 0]);
        assert_eq!(errors("trait T {} impl<A: Reflect> T for List<A> {}"), [message]);
    }

    #[test]
    fn errors_are_declared_types() {
        let message = "E0310 an error must be a declared type, such as a struct or an enum";
        assert_eq!(errors("struct A {} fn f() -> int ! A | (int, int) { 1 }"), [message]);
        assert_eq!(errors("trait T {} fn f() -> int ! T { 1 }"), [message]);
        assert_eq!(errors("fn f() -> int ! () { 1 }"), [message]);
        assert_eq!(
            errors("struct A {} fn f<E>(e: E) -> int ! E { 1 } fn g() -> int ! A { 1 }"),
            [""; 0]
        );
    }

    #[test]
    fn aliases_check_error_members_before_combining_them() {
        let start =
            "struct A {} type F<T> = A | T; type Pair<X> = X | X; type Result<T> = int ! T;";
        for ty in ["int ! F<(int, int)>", "Pair<()>", "F<F<fn(int)>>", "Result<()>"] {
            let source = format!("{start} fn f(y: {ty}) {{}}");
            assert_eq!(
                errors(&source),
                ["E0310 an error must be a declared type, such as a struct or an enum"]
            );
        }
        assert!(errors(&format!("{start} fn f(y: F<Pair<A>>) {{}}")).is_empty());
    }

    #[test]
    fn an_invalid_alias_reports_only_the_declaration() {
        for source in [
            "type Bad = int ! (); fn f(x: Bad, y: Bad) {}",
            "type Bad<T> = T ! (); fn f(x: Bad<int>, y: Bad<str>) {}",
            "type Bad = (int ! str) ! str; fn f(x: Bad) {}",
        ] {
            let found = diagnostics(&[("app", source)]);
            assert_eq!(found.len(), 1);
            assert!(found[0].span.start < source.find(';').unwrap() as u32);
        }
    }

    #[test]
    fn types_that_the_runtime_cannot_tell_apart_are_errors() {
        assert_eq!(
            errors("struct A {} struct B {} fn f() -> (int ! A) ! B { 1 }"),
            ["E0308 a fallible value cannot be the success of another one"]
        );
        let source = "trait T { fn t(self); } impl T for int { fn t(self) {} }";
        assert_eq!(errors(source), [""; 0]);
        assert_eq!(
            errors(&format!("{source} impl T for num {{ fn t(self) {{}} }}")),
            ["E0309 a trait cannot have implementations for both `int` and `num`"]
        );
        assert_eq!(
            errors("trait T {} impl T for num {} impl T for int {} impl T for num {}"),
            [
                "E0309 a trait cannot have implementations for both `int` and `num`",
                "E0309 the trait already has an implementation for `num`",
            ]
        );
        let source = "trait T { fn t(self); } impl T for List<int> { fn t(self) {} }";
        assert_eq!(errors(source), [""; 0]);
        assert_eq!(
            errors(&format!("{source} impl T for List<str> {{ fn t(self) {{}} }}")),
            ["E0309 the trait already has an implementation for `List`"]
        );
        assert_eq!(errors("trait T {} impl<A: T> T for List<A> {}"), [""; 0]);
        assert_eq!(
            errors("trait T {} impl<A> T for int {}"),
            ["E0313 the parameter `A` is not an argument of the type"]
        );
    }

    #[test]
    fn declarations_are_unique() {
        assert_eq!(
            errors("struct A { x: int, x: int }"),
            ["E0203 the field `x` is already declared"]
        );
        let hidden = "struct S<T> { a: T, fn f<T>(self, b: T) {} }";
        assert_eq!(errors(hidden), ["E0203 the type parameter `T` is already declared"]);
        assert_eq!(errors("fn f<T, T>(a: T) {}").len(), 1);
    }
}
