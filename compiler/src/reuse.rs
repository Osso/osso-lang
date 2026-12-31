//! A key for each test, which changes with everything that the test can reach.
//!
//! The parts are hashed by their names in the source, not by their numbers, so a new function in
//! another module does not change the key. Positions are not a part of the key.

use crate::analysis::Analysis;
use crate::ast::ItemKind;
use crate::check::BodyId;
use crate::foreign::path_in_module;
use crate::ir::{Callee, FunctionId, Native};
use crate::link::{Implementation, Numbers};
use crate::machine::{Code, Target};
use crate::program::{Program, map_parallel};
use crate::resolve::{ItemId, declared_name};
use crate::signature::{FieldSignature, Signature, TypeBody, VariantFields};
use crate::standard::is_standard;
use crate::types::{Named, Type};
use foldhash::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

/// A part of a program that other parts use.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Part {
    Function(FunctionId),
    Type(ItemId),
    /// A method of a trait, with all its implementations.
    Method(ItemId, u32),
    /// Registering the method matters even if a direct call also reaches its body.
    Implementation(ItemId, u32, ItemId),
}

/// The hash of a part itself, and the parts that it uses.
struct Entry {
    hash: u64,
    uses: Vec<Part>,
}

pub fn keys(
    program: &Program,
    analysis: &Analysis,
    codes: &[Code],
    implementations: &[Implementation],
    tests: &[FunctionId],
) -> Vec<u64> {
    let names = Names { program, analysis };
    let entries = map_parallel(codes, |code| names.function(code));
    let mut known: HashMap<Part, Entry> =
        codes.iter().map(|code| Part::Function(code.id)).zip(entries).collect();
    for item in names.types() {
        known.insert(Part::Type(item), names.ty(item));
    }
    for (place, attribute) in &analysis.attributes {
        let ty = known.get_mut(&Part::Type(place.item)).expect("a reflected type");
        let name = names.item(attribute.item);
        ty.hash = hash_of(&(ty.hash, place.variant, place.field, name, &attribute.fields));
    }
    let always = names.register_methods(implementations, &mut known);
    // Tests with the same direct dependencies need just one walk of the shared code.
    let mut groups = Numbers::new();
    let mut roots = Vec::with_capacity(tests.len());
    for test in tests {
        let root = &known[&Part::Function(*test)];
        let mut open = root.uses.clone();
        // The generator follows the full input shape, not just the set of named types.
        let mut hash = root.hash;
        if let FunctionId::Body(id) = test
            && let Some(body) = analysis.body(*id)
        {
            for param in &body.params {
                let input = names.type_text(&body.locals[param.0 as usize].ty, &mut open);
                hash = hash_of(&(hash, input));
            }
        }
        // Only the walk ignores order and multiplicity. The root hash keeps both.
        open.sort_unstable();
        open.dedup();
        roots.push((hash, groups.number(open)));
    }
    let dependencies = map_parallel(&groups.into_list(), |group| {
        reachable_hash(&known, group.iter().chain(&always).copied())
    });
    roots.into_iter().map(|(root, group)| hash_of(&(root, dependencies[group as usize]))).collect()
}

fn reachable_hash(known: &HashMap<Part, Entry>, roots: impl Iterator<Item = Part>) -> u64 {
    let mut seen = HashSet::default();
    let mut open: Vec<_> = roots.filter(|part| seen.insert(*part)).collect();
    let mut hashes = Vec::new();
    while let Some(part) = open.pop() {
        let Some(entry) = known.get(&part) else { continue };
        hashes.push(entry.hash);
        open.extend(entry.uses.iter().copied().filter(|part| seen.insert(*part)));
    }
    hashes.sort_unstable();
    hash_of(&hashes)
}

fn hash_of(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

struct Names<'a> {
    program: &'a Program,
    analysis: &'a Analysis,
}

impl Names<'_> {
    /// Return registrations for standard types the runtime can create without a visible type use.
    fn register_methods(
        &self,
        implementations: &[Implementation],
        known: &mut HashMap<Part, Entry>,
    ) -> Vec<Part> {
        let is_std = |item: ItemId| is_standard(&self.program.module(item.module).source.name);
        let mut always = Vec::new();
        for (item, method, implementer, callee) in implementations {
            let Type::Named(implementer) = implementer else { continue };
            let entry = known.entry(Part::Method(*item, *method)).or_insert_with(|| Entry {
                hash: hash_of(&(self.item(*item), method)),
                uses: Vec::new(),
            });
            let Callee::Function(function) = *callee else { continue };
            let registration = Part::Implementation(*item, *method, implementer.item);
            entry.uses.push(registration);
            let hash =
                hash_of(&(entry.hash, self.item(implementer.item), self.function_name(function)));
            known.insert(registration, Entry { hash, uses: vec![Part::Function(function)] });
            // The runtime calls `show` and `compare` of a type itself.
            if let Some(ty) = known.get_mut(&Part::Type(implementer.item)) {
                ty.uses.push(registration);
            }
            if is_std(implementer.item)
                && matches!(function, FunctionId::Body(body) if !is_std(body.item))
            {
                always.push(registration);
            }
        }
        always
    }

    fn types(&self) -> impl Iterator<Item = ItemId> {
        let items = self.program.ids().flat_map(|module| {
            let count = self.program.module(module).tree.items.len() as u32;
            (0..count).map(move |index| ItemId { module, index })
        });
        items.filter(|item| self.analysis.signatures.of_type(*item).is_some())
    }

    fn item(&self, item: ItemId) -> String {
        let module = self.program.module(item.module);
        let kind = &module.tree.items[item.index as usize].kind;
        let name = match (kind, self.analysis.signatures.get(item)) {
            (ItemKind::Test(test), _) => test.name.text(&module.source.text).to_string(),
            (_, Signature::Impl { implemented, target, .. }) => {
                let mut uses = Vec::new();
                let implemented = self.named(implemented, &mut uses);
                format!("impl {implemented} for {}", self.type_text(target, &mut uses))
            }
            _ => declared_name(kind).map_or(String::new(), |name| name.text.to_string()),
        };
        format!("{}::{name}", module.source.name)
    }

    fn body(&self, body: BodyId) -> String {
        format!("{} {:?}", self.item(body.item), body.method)
    }

    fn native(&self, native: Native) -> String {
        let module = &self.program.module(native.item.module).source.name;
        let path = path_in_module(&self.analysis.signatures, native.item, native.method);
        format!("{module}::{path}")
    }

    fn function_name(&self, id: FunctionId) -> String {
        match id {
            FunctionId::Body(body)
            | FunctionId::Opened(body)
            | FunctionId::Version { body, .. } => self.body(body),
            FunctionId::Closure(body, index) => format!("{} closure {index}", self.body(body)),
            FunctionId::Default(body, index) => format!("{} default {index}", self.body(body)),
            FunctionId::Native(native) => self.native(native),
        }
    }

    fn named(&self, named: &Named, uses: &mut Vec<Part>) -> String {
        uses.push(Part::Type(named.item));
        let args: Vec<_> = named.args.iter().map(|arg| self.type_text(arg, uses)).collect();
        format!("{}<{}>", self.item(named.item), args.join(", "))
    }

    fn type_text(&self, ty: &Type, uses: &mut Vec<Part>) -> String {
        let mut list = |types: &[Type]| {
            let texts: Vec<_> = types.iter().map(|ty| self.type_text(ty, uses)).collect();
            texts.join(", ")
        };
        match ty {
            Type::Named(named) => self.named(named, uses),
            Type::Traits(traits) => {
                let names: Vec<_> = traits.iter().map(|named| self.named(named, uses)).collect();
                names.join(" & ")
            }
            Type::Tuple(items) => format!("({})", list(items)),
            Type::Union(items) => list(items),
            Type::Function { params, result } => {
                format!("fn({}) -> {}", list(params), self.type_text(result, uses))
            }
            Type::Fallible { value, errors } => {
                format!("{} ! {}", list(errors), self.type_text(value, uses))
            }
            Type::Param(index) => format!("{index}"),
            Type::SelfType | Type::Variable(_) | Type::Unknown => String::new(),
        }
    }

    fn function(&self, code: &Code) -> Entry {
        let mut hasher = DefaultHasher::new();
        let mut uses = Vec::new();
        code.bytes.hash(&mut hasher);
        self.function_name(code.id).hash(&mut hasher);
        for fixup in &code.fixups {
            fixup.at.hash(&mut hasher);
            match &fixup.target {
                Target::Function(id) | Target::Computed(id) => {
                    uses.push(Part::Function(*id));
                    self.function_name(*id).hash(&mut hasher);
                }
                Target::Type(item) => {
                    uses.push(Part::Type(*item));
                    self.item(*item).hash(&mut hasher);
                }
                Target::Tag(item, variant) => {
                    uses.push(Part::Type(*item));
                    (self.item(*item), variant).hash(&mut hasher);
                }
                Target::Constant(constant) => constant.hash(&mut hasher),
                Target::Shape(ty) => self.type_text(ty, &mut uses).hash(&mut hasher),
                Target::Method(item, method) => {
                    uses.push(Part::Method(*item, *method));
                    (self.item(*item), method).hash(&mut hasher);
                }
                Target::Native(native) | Target::Foreign(native) => {
                    self.native(*native).hash(&mut hasher);
                }
            }
        }
        Entry { hash: hasher.finish(), uses }
    }

    fn record(&self, fields: &[FieldSignature], uses: &mut Vec<Part>, hasher: &mut DefaultHasher) {
        fields.len().hash(hasher);
        for field in fields {
            (&field.name, self.type_text(&field.ty, uses)).hash(hasher);
        }
    }

    fn variant(&self, fields: &VariantFields, uses: &mut Vec<Part>, hasher: &mut DefaultHasher) {
        // Even an empty record prints differently from a unit variant.
        std::mem::discriminant(fields).hash(hasher);
        match fields {
            VariantFields::Unit => {}
            VariantFields::Tuple(types) => {
                types.len().hash(hasher);
                for ty in types {
                    self.type_text(ty, uses).hash(hasher);
                }
            }
            VariantFields::Record(fields) => self.record(fields, uses, hasher),
        }
    }

    /// The field layout and default values.
    fn ty(&self, item: ItemId) -> Entry {
        let mut hasher = DefaultHasher::new();
        let mut uses = Vec::new();
        self.item(item).hash(&mut hasher);
        let signature = self.analysis.signatures.of_type(item).expect("a declared type");
        std::mem::discriminant(&signature.body).hash(&mut hasher);
        match &signature.body {
            TypeBody::Struct(fields) => self.record(fields, &mut uses, &mut hasher),
            TypeBody::Enum(variants) => {
                variants.len().hash(&mut hasher);
                for (name, fields) in variants {
                    name.hash(&mut hasher);
                    self.variant(fields, &mut uses, &mut hasher);
                }
            }
            TypeBody::Trait => {}
        }
        // A decoder of the runtime can use the defaults.
        let body = BodyId { item, method: None };
        let fields = signature.body.records().into_iter().flatten().enumerate();
        let defaults = fields.filter(|(_, field)| field.has_default);
        uses.extend(
            defaults.map(|(index, _)| Part::Function(FunctionId::Default(body, index as u32))),
        );
        Entry { hash: hasher.finish(), uses }
    }
}
