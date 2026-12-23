//! Joins the code of all functions to one image.

use crate::analysis::Analysis;
use crate::ast::ItemKind;
use crate::check::BodyId;
use crate::image::{Header, Image};
use crate::ir::{Callee, FunctionId, Native};
use crate::lower::{Context, lower};
use crate::machine::{Code, Target, emit, native_wrapper};
use crate::program::{Program, map_parallel};
use crate::resolve::{ItemId, Meaning};
use crate::signature::{Signature, TypeBody, VariantFields};
use crate::standard::PRELUDE;
use crate::trace::Trace;
use crate::types::Type;
use osso_runtime::code::Constant;
use osso_runtime::operations::{Hook, TypeInfo, VariantInfo};
use osso_runtime::value::{TypeId, Value};
use std::collections::HashMap;

/// Compiles a program that starts with `main` of the module `name`.
pub fn build(program: &Program, analysis: &Analysis, name: &str) -> Result<Image, String> {
    let main = find_main(program, analysis, name)?;
    let context = Context::new(program, analysis);
    let codes: Vec<Vec<Code>> = map_parallel(&analysis.bodies, |(id, body)| {
        lower(&context, *id, body).iter().map(emit).collect()
    });
    let codes = codes.into_iter().flatten().collect();
    let implementations = context.implementations();
    Ok(Linker::new(program, analysis).link(codes, &implementations, main))
}

fn find_main(program: &Program, analysis: &Analysis, name: &str) -> Result<BodyId, String> {
    let module = program.find(name).ok_or_else(|| format!("there is no module `{name}`"))?;
    let item = match analysis.resolved.scopes[module.0 as usize].get("main") {
        Some(Meaning::Item(item)) if item.module == module => item,
        _ => return Err(format!("the module `{name}` has no function `main`")),
    };
    let Signature::Function(signature) = analysis.signatures.get(item) else {
        return Err("`main` is not a function".into());
    };
    let value = match &signature.result {
        Type::Fallible { value, .. } => value,
        value => value,
    };
    if !signature.params.is_empty() || !signature.generics.is_empty() || *value != Type::unit() {
        return Err("`main` takes no parameters and returns nothing, or `() ! Error`".into());
    }
    Ok(BodyId { item, method: None })
}

/// The code of a trait method for a type.
type Implementation = (ItemId, u32, Type, Callee);

struct Linker<'a> {
    program: &'a Program,
    analysis: &'a Analysis,
    types: HashMap<ItemId, TypeId>,
    /// The numbers of trait methods, constants and runtime functions, in the order of first use.
    methods: Numbers<(ItemId, u32)>,
    constants: Numbers<Constant>,
    natives: Numbers<Native>,
    /// Where the code of each function starts in the image.
    offsets: HashMap<FunctionId, usize>,
}

struct Numbers<T> {
    known: HashMap<T, u32>,
}

impl<T: std::hash::Hash + Eq> Numbers<T> {
    fn new() -> Self {
        Self { known: HashMap::new() }
    }

    fn number(&mut self, value: T) -> u32 {
        let next = self.known.len() as u32;
        *self.known.entry(value).or_insert(next)
    }

    fn into_list(self) -> Vec<T> {
        let mut values: Vec<_> = self.known.into_iter().collect();
        values.sort_unstable_by_key(|(_, number)| *number);
        values.into_iter().map(|(value, _)| value).collect()
    }
}

impl<'a> Linker<'a> {
    fn new(program: &'a Program, analysis: &'a Analysis) -> Self {
        Self {
            program,
            analysis,
            types: HashMap::new(),
            methods: Numbers::new(),
            constants: Numbers::new(),
            natives: Numbers::new(),
            offsets: HashMap::new(),
        }
    }

    /// Gives each struct and enum a number and returns what the runtime needs to show them.
    fn number_types(&mut self) -> Vec<TypeInfo> {
        let mut infos = Vec::new();
        for module in self.program.ids() {
            let is_prelude = self.program.module(module).source.name == PRELUDE;
            for index in 0..self.program.module(module).tree.items.len() as u32 {
                let item = ItemId { module, index };
                let Some(signature) = self.analysis.signatures.of_type(item) else { continue };
                let builtin = if is_prelude { builtin_type(&signature.name) } else { None };
                if let Some(ty) = builtin {
                    self.types.insert(item, ty);
                    continue;
                }
                let names = |fields: &[crate::signature::FieldSignature]| {
                    Some(fields.iter().map(|field| field.name.to_string()).collect())
                };
                let name = signature.name.to_string();
                let (is_enum, variants) = match &signature.body {
                    TypeBody::Trait => continue,
                    TypeBody::Struct(fields) => {
                        (false, vec![VariantInfo { name: name.clone(), fields: names(fields) }])
                    }
                    TypeBody::Enum(variants) => {
                        let variant = |(name, fields): &(Box<str>, VariantFields)| VariantInfo {
                            name: name.to_string(),
                            fields: match fields {
                                VariantFields::Record(fields) => names(fields),
                                _ => None,
                            },
                        };
                        (true, variants.iter().map(variant).collect())
                    }
                };
                let number = TypeId::FIRST_DECLARED.0 + infos.len() as u32;
                self.types.insert(item, TypeId(number));
                let module = self.program.module(module).source.name.clone();
                infos.push(TypeInfo { module, name, is_enum, variants });
            }
        }
        infos
    }

    /// The image starts with one word for each runtime function, and then has the code.
    fn link(
        mut self,
        mut codes: Vec<Code>,
        implementations: &[Implementation],
        main: BodyId,
    ) -> Image {
        let types = self.number_types();
        codes.extend(self.native_wrappers(implementations));
        for fixup in codes.iter().flat_map(|code| &code.fixups) {
            if let Target::Native(native) = fixup.target {
                self.natives.number(native);
            }
        }
        let mut trace = Trace::new(self.program);
        let mut end = 8 * self.natives.known.len();
        for code in &mut codes {
            let start = end.next_multiple_of(16);
            self.offsets.insert(code.id, start);
            trace.add(code, start, &self.analysis.signatures);
            end = start + code.bytes.len();
        }
        let mut bytes = vec![0; end];
        for code in codes {
            let start = self.offsets[&code.id];
            bytes[start..start + code.bytes.len()].copy_from_slice(&code.bytes);
            for fixup in code.fixups {
                self.fill(&mut bytes, start + fixup.at, fixup.target);
            }
        }
        let (methods, hooks) = self.method_tables(implementations);
        let natives = self.natives.into_list().into_iter();
        let header = Header {
            main: self.offsets[&FunctionId::Body(main)],
            natives: natives.map(|n| native_name(self.program, self.analysis, n)).collect(),
            types,
            constants: self.constants.into_list(),
            methods,
            hooks,
        };
        Image { header, code: bytes, trace }
    }

    /// Trait methods that the runtime implements need code with the compiled convention.
    fn native_wrappers(&self, implementations: &[Implementation]) -> Vec<Code> {
        let mut natives = Vec::new();
        for (_, _, _, callee) in implementations {
            if let Callee::Native(native) = callee
                && !natives.contains(native)
            {
                natives.push(*native);
            }
        }
        let wrap = |native| emit(&native_wrapper(native, self.native_params(native)));
        natives.into_iter().map(wrap).collect()
    }

    fn fill(&mut self, bytes: &mut [u8], at: usize, target: Target) {
        let number = match target {
            Target::Tag(item, variant) => {
                let word = Value::tag(self.types[&item], variant).into_word();
                bytes[at..at + 8].copy_from_slice(&word.to_le_bytes());
                return;
            }
            Target::Function(id) => distance(at, self.offsets[&id]),
            Target::Native(native) => distance(at, 8 * self.natives.number(native) as usize),
            Target::Type(item) => self.types[&item].0,
            Target::Constant(constant) => self.constants.number(constant),
            Target::Method(item, method) => self.methods.number((item, method)),
        };
        bytes[at..at + 4].copy_from_slice(&number.to_le_bytes());
    }

    fn native_params(&self, native: Native) -> u32 {
        let signature = match (self.analysis.signatures.get(native.item), native.method) {
            (Signature::Function(signature), _) => signature,
            (Signature::Type(signature), Some(method)) => &signature.methods[method as usize],
            _ => unreachable!("a runtime function is a function or a method"),
        };
        u32::from(signature.receiver.is_some()) + signature.params.len() as u32
    }

    /// The code of the trait methods for each type, and of the methods that the runtime calls.
    fn method_tables(&mut self, implementations: &[Implementation]) -> (Methods, Hooks) {
        let mut methods = Methods::new();
        let mut hooks = Hooks::new();
        for (item, method, implementer, callee) in implementations {
            let Type::Named(named) = implementer else { continue };
            let ty = self.types[&named.item];
            let number = self.methods.number((*item, *method));
            let code = self.offsets[&match callee {
                Callee::Function(id) => *id,
                Callee::Native(native) => FunctionId::Native(*native),
                _ => unreachable!("an implementation is a known function"),
            }];
            methods.insert((ty, number), code);
            // An integral num looks like an int.
            if ty == TypeId::RATIO {
                methods.entry((TypeId::INT, number)).or_insert(code);
            }
            if let Callee::Function(_) = callee
                && let Some(hook) = self.hook(*item)
            {
                hooks.insert((ty, hook), code);
            }
        }
        (methods, hooks)
    }

    fn hook(&self, item: ItemId) -> Option<Hook> {
        let module = self.program.module(item.module);
        match &module.tree.items[item.index as usize].kind {
            ItemKind::Trait(tree) if module.source.name == PRELUDE => match &*tree.name.text {
                "Show" => Some(Hook::Show),
                "Ord" => Some(Hook::Compare),
                _ => None,
            },
            _ => None,
        }
    }
}

type Methods = HashMap<(TypeId, u32), usize>;
type Hooks = HashMap<(TypeId, Hook), usize>;

/// The operand of an instruction that ends 4 bytes after `at`.
fn distance(at: usize, to: usize) -> u32 {
    let distance = i32::try_from(to as i64 - (at as i64 + 4));
    distance.expect("the code of a program is smaller than 2 GiB").cast_unsigned()
}

/// The module and the path in it, such as `List::push`.
fn native_name(program: &Program, analysis: &Analysis, native: Native) -> (String, String) {
    let module = program.module(native.item.module).source.name.clone();
    let name = match (analysis.signatures.get(native.item), native.method) {
        (Signature::Function(signature), _) => signature.name.to_string(),
        (Signature::Type(signature), Some(method)) => {
            format!("{}::{}", signature.name, signature.methods[method as usize].name)
        }
        _ => unreachable!("a runtime function is a function or a method"),
    };
    (module, name)
}

/// The types of the prelude that have their own form at run time.
fn builtin_type(name: &str) -> Option<TypeId> {
    Some(match name {
        "bool" => TypeId::BOOL,
        "int" => TypeId::INT,
        "num" => TypeId::RATIO,
        "float" => TypeId::FLOAT,
        "str" => TypeId::STR,
        "bytes" => TypeId::BYTES,
        "Option" => TypeId::OPTION,
        "Range" => TypeId::RANGE,
        "List" => TypeId::LIST,
        "Map" => TypeId::MAP,
        "Set" => TypeId::SET,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::standard;
    use osso_runtime::native;

    #[test]
    fn the_runtime_has_every_function_of_std() {
        let program = Program::parse(standard::sources().collect());
        let analysis = analyze(&program).unwrap_or_else(|_| panic!("std has no errors"));
        let mut missing = Vec::new();
        for module in program.ids() {
            for index in 0..program.module(module).tree.items.len() as u32 {
                let item = ItemId { module, index };
                let mut check = |method: Option<u32>| {
                    let (module, name) = native_name(&program, &analysis, Native { item, method });
                    if native::find(&module, &name).is_none() {
                        missing.push(name);
                    }
                };
                match analysis.signatures.get(item) {
                    Signature::Function(signature) if !signature.has_body => check(None),
                    Signature::Type(signature) if signature.body != TypeBody::Trait => {
                        for (index, method) in signature.methods.iter().enumerate() {
                            if !method.has_body {
                                check(Some(index as u32));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // The lowering replaces `assert` with its own report.
        assert_eq!(missing, ["assert"]);
    }
}
