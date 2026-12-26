//! Compares the functions without a body with the interfaces of the Rust libraries.

use crate::ast::{self, ItemKind};
use crate::diagnostic::Diagnostic;
use crate::program::{ModuleId, Program};
use crate::resolve::ItemId;
use crate::signature::{
    FieldSignature, FunctionSignature, Signature, Signatures, TypeBody, VariantFields,
};
use crate::standard::PRELUDE;
use crate::types::Type;
use osso_binding::Interface;
use osso_runtime::native;

/// A function without a body that the runtime does not have itself.
pub fn is_foreign(module: &str, name: &str) -> bool {
    native::find(module, name).is_none()
}

/// The path of a function or method in its module, such as `List::push`.
pub fn path_in_module(signatures: &Signatures, item: ItemId, method: Option<u32>) -> String {
    match (signatures.get(item), method) {
        (Signature::Function(signature), _) => signature.name.to_string(),
        (Signature::Type(signature), Some(method)) => {
            format!("{}::{}", signature.name, signature.methods[method as usize].name)
        }
        _ => unreachable!("only a function or a method of a type can have no body"),
    }
}

pub fn check(
    program: &Program,
    signatures: &Signatures,
    interfaces: &[Interface],
) -> Vec<(ModuleId, Diagnostic)> {
    let mut errors = Vec::new();
    for module in program.ids() {
        let name = &program.module(module).source.name;
        let checker = Checker {
            program,
            signatures,
            name,
            interface: interfaces.iter().find(|interface| interface.module == *name),
        };
        // A wrong type gives one error, not one for each function that has it.
        let mut compared = Vec::new();
        for (index, item) in program.module(module).tree.items.iter().enumerate() {
            let id = ItemId { module, index: index as u32 };
            for (tree, method) in functions_without_body(&item.kind) {
                let error = checker.function(id, method, tree, &mut compared).err();
                errors.extend(error.map(|error| (module, error)));
            }
        }
    }
    errors
}

fn functions_without_body(kind: &ItemKind) -> Vec<(&ast::Function, Option<u32>)> {
    let methods = match kind {
        ItemKind::Function(function) if function.body.is_none() => return vec![(function, None)],
        ItemKind::Struct(tree) => &tree.methods,
        ItemKind::Enum(tree) => &tree.methods,
        _ => return Vec::new(),
    };
    let numbered = methods.iter().enumerate();
    let without_body = numbered.filter(|(_, method)| method.function.body.is_none());
    without_body.map(|(index, method)| (&method.function, Some(index as u32))).collect()
}

struct Checker<'a> {
    program: &'a Program,
    signatures: &'a Signatures,
    /// The name of the module.
    name: &'a str,
    interface: Option<&'a Interface>,
}

impl Checker<'_> {
    fn function(
        &self,
        item: ItemId,
        method: Option<u32>,
        tree: &ast::Function,
        compared: &mut Vec<ItemId>,
    ) -> Result<(), Diagnostic> {
        let path = path_in_module(self.signatures, item, method);
        // The compiler itself reports a failed `assert`.
        let is_language = self.name == PRELUDE;
        if is_language || !is_foreign(self.name, &path) {
            return Ok(());
        }
        let span = tree.name.span;
        let fail = |code, message: String, help: String| {
            Err(Diagnostic::new(code, span, message).help(help))
        };
        let functions = self.interface.map_or(&[][..], |interface| &interface.functions);
        let Some(offered) = functions.iter().find(|text| text.split('(').next() == Some(&path))
        else {
            let message = format!("function `{path}` has no body");
            if self.interface.is_none() {
                let help = "write a body: `{ ... }`; a function of a Rust library needs the \
                     library in `bindings/`, see `docs/wiki/bindings.md`"
                    .to_string();
                return fail("E0135", message, help);
            }
            let help = format!(
                "write a body, or add `\"{path}\" => ...` to the library of module `{}` in \
                 `bindings/`",
                self.name
            );
            return fail("E0135", message, help);
        };
        let signature = match (self.signatures.get(item), method) {
            (Signature::Type(ty), Some(method)) => &ty.methods[method as usize],
            (Signature::Function(signature), _) => signature,
            _ => return Ok(()),
        };
        let is_simple = signature.generics.is_empty()
            && signature.outer_generics == 0
            && !signature.pure
            && signature.receiver != Some(true)
            && signature.params.iter().all(|param| !param.mutable);
        if !is_simple {
            let message = format!("the Rust function `{path}` cannot have this declaration");
            let help = "remove type parameters, `mut` and `pure`".into();
            return fail("E0450", message, help);
        }
        let Some(result) = self.foreign_result(signature) else {
            let message = format!("the Rust function `{path}` can fail");
            let help = "declare the result as `-> T ! ForeignError`".into();
            return fail("E0451", message, help);
        };
        let receiver =
            signature.receiver.map(|_| Type::Named(crate::types::Named { item, args: [].into() }));
        let params: Vec<Type> =
            receiver.into_iter().chain(signature.params.iter().map(|p| p.ty.clone())).collect();
        let shown: Vec<_> = params.iter().map(|ty| self.show(ty)).collect();
        let declared = format!("{path}({}) -> {}", shown.join(", "), self.show(result));
        if declared != *offered {
            let message = format!("the Rust function is `{offered}`, but this is `{declared}`");
            return fail("E0452", message, "change one of them".into());
        }
        let types = self.interface.map_or(&[][..], |interface| &interface.types);
        for ty in params.iter().chain([result]) {
            if let Some(message) = self.wrong_type(ty, types, compared) {
                return fail("E0453", message, "declare the same type in both languages".into());
            }
        }
        Ok(())
    }

    /// The type of the value when the only error is `ForeignError`.
    fn foreign_result<'t>(&self, signature: &'t FunctionSignature) -> Option<&'t Type> {
        let Type::Fallible { value, errors } = &signature.result else { return None };
        let [Type::Named(error)] = &errors[..] else { return None };
        let is_prelude = Some(error.item.module) == self.program.find(PRELUDE);
        (is_prelude && self.type_name(error.item) == "ForeignError").then_some(&**value)
    }

    fn type_name(&self, item: ItemId) -> &str {
        self.signatures.of_type(item).map_or("", |signature| &signature.name)
    }

    /// The type in the form of `osso_binding::Data::describe`.
    fn show(&self, ty: &Type) -> String {
        let list =
            |types: &[Type]| types.iter().map(|ty| self.show(ty)).collect::<Vec<_>>().join(", ");
        match ty {
            Type::Named(named) if named.args.is_empty() => self.type_name(named.item).into(),
            Type::Named(named) => {
                format!("{}<{}>", self.type_name(named.item), list(&named.args))
            }
            Type::Tuple(items) => format!("({})", list(items)),
            _ => "a type that Rust does not have".into(),
        }
    }

    /// Compares every declared type in `ty` with the declarations of the library.
    fn wrong_type(&self, ty: &Type, known: &[String], seen: &mut Vec<ItemId>) -> Option<String> {
        let named = match ty {
            Type::Named(named) => named,
            Type::Tuple(items) => {
                return items.iter().find_map(|item| self.wrong_type(item, known, seen));
            }
            _ => return None,
        };
        if let Some(message) = named.args.iter().find_map(|arg| self.wrong_type(arg, known, seen)) {
            return Some(message);
        }
        let is_prelude = Some(named.item.module) == self.program.find(PRELUDE);
        if is_prelude || seen.contains(&named.item) {
            return None;
        }
        seen.push(named.item);
        let signature = self.signatures.of_type(named.item)?;
        let name = &signature.name;
        let offered = known.iter().find(|text| {
            let rest = text.strip_prefix("struct ").or_else(|| text.strip_prefix("enum "));
            rest.is_some_and(|rest| rest.split(' ').next() == Some(name))
        });
        let (declared, parts) = self.declaration(&signature.name, &signature.body);
        match offered {
            Some(offered) if *offered != declared => {
                return Some(format!("the Rust type is `{offered}`, but `{name}` is `{declared}`"));
            }
            None if !parts.is_empty() || matches!(signature.body, TypeBody::Enum(_)) => {
                return Some(format!("the Rust type `{name}` is a handle, so it has no fields"));
            }
            _ => {}
        }
        parts.iter().find_map(|part| self.wrong_type(part, known, seen))
    }

    fn show_fields(&self, fields: &[FieldSignature]) -> String {
        let fields = fields.iter().map(|f| format!("{}: {}", f.name, self.show(&f.ty)));
        fields.collect::<Vec<_>>().join(", ")
    }

    /// The declaration in the form of `osso_binding::Declared`, and the types in it.
    fn declaration(&self, name: &str, body: &TypeBody) -> (String, Vec<Type>) {
        let mut parts = Vec::new();
        let text = match body {
            TypeBody::Struct(fields) => {
                parts.extend(fields.iter().map(|field| field.ty.clone()));
                format!("struct {name} {{ {} }}", self.show_fields(fields))
            }
            TypeBody::Enum(variants) => {
                let mut texts = Vec::new();
                for (name, fields) in variants {
                    texts.push(match fields {
                        VariantFields::Unit => name.to_string(),
                        VariantFields::Tuple(types) => {
                            parts.extend(types.iter().cloned());
                            let types: Vec<_> = types.iter().map(|ty| self.show(ty)).collect();
                            format!("{name}({})", types.join(", "))
                        }
                        VariantFields::Record(fields) => {
                            parts.extend(fields.iter().map(|field| field.ty.clone()));
                            format!("{name} {{ {} }}", self.show_fields(fields))
                        }
                    });
                }
                format!("enum {name} {{ {} }}", texts.join(", "))
            }
            TypeBody::Trait => format!("trait {name}"),
        };
        (text, parts)
    }
}

/// What a library offers to a program in another language.
#[derive(Debug, Default)]
pub struct Exports {
    /// Each function has the same position in both.
    pub interface: Interface,
    pub functions: Vec<ItemId>,
}

/// The public functions of a module, for `osso build --library`.
pub fn exports(
    program: &Program,
    signatures: &Signatures,
    module: ModuleId,
) -> Result<Exports, Vec<Diagnostic>> {
    let name = &program.module(module).source.name;
    let checker = Checker { program, signatures, name, interface: None };
    let mut exports = Exports::default();
    exports.interface.module = name.clone();
    let mut errors = Vec::new();
    for (index, item) in program.module(module).tree.items.iter().enumerate() {
        let ItemKind::Function(tree) = &item.kind else { continue };
        let item = ItemId { module, index: index as u32 };
        let Signature::Function(signature) = signatures.get(item) else { continue };
        if !signature.public {
            continue;
        }
        match checker.export(signature, &mut exports.interface.types) {
            Ok(text) => {
                exports.interface.functions.push(text);
                exports.functions.push(item);
            }
            Err(message) => errors.push(
                Diagnostic::new("E0454", tree.name.span, message)
                    .help("remove `pub`, or change the signature; `docs/wiki/libraries.md` has the possible types"),
            ),
        }
    }
    if errors.is_empty() { Ok(exports) } else { Err(errors) }
}

impl Checker<'_> {
    /// The signature as text. Adds the types that it needs to `types`.
    fn export(
        &self,
        signature: &FunctionSignature,
        types: &mut Vec<String>,
    ) -> Result<String, String> {
        let name = &signature.name;
        if !signature.generics.is_empty() || signature.params.iter().any(|param| param.mutable) {
            return Err(format!(
                "a library cannot offer `{name}`, because it has type parameters or a `mut` parameter"
            ));
        }
        let result = match &signature.result {
            Type::Fallible { value, .. } => value,
            result => result,
        };
        let params: Vec<_> = signature.params.iter().map(|param| &param.ty).collect();
        for ty in params.iter().copied().chain([result]) {
            self.export_type(ty, types)
                .map_err(|ty| format!("a library cannot offer `{name}`, because of {ty}"))?;
        }
        let params: Vec<_> = params.into_iter().map(|ty| self.show(ty)).collect();
        Ok(format!("{name}({}) -> {}", params.join(", "), self.show(result)))
    }

    /// Adds the declarations of the types in `ty`. An error names the type that has no form
    /// outside of the program.
    fn export_type(&self, ty: &Type, types: &mut Vec<String>) -> Result<(), String> {
        let named = match ty {
            Type::Named(named) => named,
            Type::Tuple(items) => {
                return items.iter().try_for_each(|item| self.export_type(item, types));
            }
            _ => return Err("a function, a type parameter or `Never`".into()),
        };
        named.args.iter().try_for_each(|arg| self.export_type(arg, types))?;
        let name = self.type_name(named.item);
        if Some(named.item.module) == self.program.find(PRELUDE) {
            let known =
                ["int", "float", "bool", "str", "bytes", "List", "Option", "Map"].contains(&name);
            return if known { Ok(()) } else { Err(format!("the type `{name}`")) };
        }
        let signature = self.signatures.of_type(named.item).expect("the type is declared");
        let (declaration, parts) = self.declaration(name, &signature.body);
        if !named.args.is_empty() || parts.is_empty() && declaration.starts_with("struct") {
            return Err(format!("`{name}`, which has type parameters or no fields"));
        }
        let prefix = declaration.split('{').next().unwrap_or_default();
        if types.contains(&declaration) {
            return Ok(());
        }
        if types.iter().any(|other| other.starts_with(prefix)) {
            return Err(format!("two types with the name `{name}`"));
        }
        types.push(declaration);
        parts.iter().try_for_each(|part| self.export_type(part, types))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::Source;
    use crate::resolve::resolve;
    use crate::signature::collect;
    use crate::standard;

    fn errors(source: &str, types: &[&str], functions: &[&str]) -> Vec<String> {
        let text = |texts: &[&str]| texts.iter().map(|text| text.to_string()).collect();
        let interface =
            Interface { module: "app".into(), types: text(types), functions: text(functions) };
        let mut interfaces = crate::bindings::Bindings::standard().interfaces();
        interfaces.push(interface);
        let app = Source { name: "app".into(), file: "app.osl".into(), text: source.into() };
        let program = Program::parse(standard::sources().chain([app]).collect());
        let resolved = resolve(&program);
        let signatures = collect(&program, &resolved);
        assert_eq!(signatures.errors, []);
        let errors = check(&program, &signatures, &interfaces);
        errors.iter().map(|(_, error)| format!("{} {}", error.code, error.message)).collect()
    }

    #[test]
    fn a_function_without_a_body_needs_a_rust_function() {
        let source = "fn f(); struct S { fn g(self); }";
        assert_eq!(
            errors(source, &[], &[]),
            ["E0135 function `f` has no body", "E0135 function `S::g` has no body"]
        );
    }

    #[test]
    fn both_languages_must_agree() {
        let one = |source: &str, types: &[&str], function: &str| {
            errors(source, types, &[function]).join("; ")
        };
        let good = "struct A { x: int } struct H {} fn f(h: H) -> A ! ForeignError;";
        assert_eq!(one(good, &["struct A { x: int }"], "f(H) -> A"), "");
        assert_eq!(
            one(good, &["struct A { x: float }"], "f(H) -> A"),
            "E0453 the Rust type is `struct A { x: float }`, but `A` is `struct A { x: int }`"
        );
        assert_eq!(
            one(good, &[], "f(H) -> A"),
            "E0453 the Rust type `A` is a handle, so it has no fields"
        );
        let twice = "struct A { x: int, fn g(self) -> int ! ForeignError; } fn f(a: A) -> A ! ForeignError;";
        assert_eq!(
            errors(twice, &[], &["A::g(A) -> int", "f(A) -> A"]),
            ["E0453 the Rust type `A` is a handle, so it has no fields"]
        );
        assert_eq!(
            one("fn f(x: int) -> str ! ForeignError;", &[], "f(float) -> str"),
            "E0452 the Rust function is `f(float) -> str`, but this is `f(int) -> str`"
        );
        assert_eq!(
            one("fn f() -> int;", &[], "f() -> int"),
            "E0451 the Rust function `f` can fail"
        );
        assert_eq!(
            one("pure fn f() -> int ! ForeignError;", &[], "f() -> int"),
            "E0450 the Rust function `f` cannot have this declaration"
        );
    }
}
