use super::doc::{Doc, concat, group, indent, indent_if_broken, on_one_line, print, text};
use super::{Formatter, join};
use crate::ast::*;
use crate::span::Span;

/// A result type up to this width stays on one line after parameters.
const LONG_RESULT: usize = 70;

enum Entry<'a> {
    Use(&'a Use),
    Item(&'a Item),
}

impl Entry<'_> {
    fn span(&self) -> Span {
        match self {
            Entry::Use(import) => import.span,
            Entry::Item(item) => item.span,
        }
    }

    /// One-line items can stand together; all others are separated by an empty line.
    fn is_compact(&self) -> Option<bool> {
        match self {
            Entry::Use(_) => Some(false),
            Entry::Item(item) => {
                matches!(item.kind, ItemKind::Const(_) | ItemKind::Alias(_)).then_some(true)
            }
        }
    }
}

impl Formatter<'_> {
    pub(super) fn module(&mut self, module: &Module) -> Doc {
        let uses = module.uses.iter().map(Entry::Use);
        let entries: Vec<_> = uses.chain(module.items.iter().map(Entry::Item)).collect();
        let separate = |before: &Entry, after: &Entry| {
            before.is_compact().is_none() || before.is_compact() != after.is_compact()
        };
        let mut lines =
            self.lines(&entries, Entry::span, separate, |formatter, entry| match entry {
                Entry::Use(import) => formatter.import(import),
                Entry::Item(item) => formatter.item(item),
            });
        self.comment_lines(u32::MAX, &mut lines, false);
        concat(lines)
    }

    fn import(&mut self, import: &Use) -> Doc {
        // Keep path comments inside the import, outside any list of names. Otherwise the
        // next pass can move the import or treat a path comment as a comment on one name.
        let has_comments = self.comments.first().is_some_and(|c| c.start < import.span.end);
        let mut comments = Vec::new();
        self.comment_lines(import.path.span.end, &mut comments, false);
        let mut docs = vec![self.path(&import.path)];
        if let Some(names) = &import.names {
            // Comments keep their positions only when the order does not change.
            let mut names: Vec<_> = names.iter().collect();
            if !has_comments {
                names.sort_by(|a, b| a.text.cmp(&b.text));
            }
            docs.push(text("::"));
            docs.push(self.list(("{", "}"), false, &names, |name| name.span, |f, n| f.name(n)));
        }
        docs.push(text(";"));
        self.comment_lines(import.span.end, &mut comments, false);
        if comments.is_empty() {
            return concat([text("use "), concat(docs)]);
        }
        comments.push(Doc::HardLine);
        comments.extend(docs);
        concat([text("use "), indent(concat(comments))])
    }

    fn item(&mut self, item: &Item) -> Doc {
        let mut docs = self.prefix(&item.attributes, item.public);
        docs.push(match &item.kind {
            ItemKind::Function(function) => self.function(function),
            ItemKind::Struct(item_struct) => self.structure(item_struct, item.span.end),
            ItemKind::Enum(item_enum) => self.enumeration(item_enum, item.span.end),
            ItemKind::Trait(item_trait) => self.trait_item(item_trait, item.span.end),
            ItemKind::Impl(item_impl) => self.implementation(item_impl, item.span.end),
            ItemKind::Const(constant) => concat([
                text(format!("const {}: ", constant.name.text)),
                self.ty(&constant.ty),
                text(" = "),
                self.expr(&constant.value),
                text(";"),
            ]),
            ItemKind::Alias(alias) => concat([
                text(format!("type {}", alias.name.text)),
                self.generics(&alias.generics),
                text(" = "),
                self.ty(&alias.ty),
                text(";"),
            ]),
            ItemKind::Test(test) => self.test(test),
        });
        concat(docs)
    }

    fn test(&mut self, test: &Test) -> Doc {
        let mut docs = vec![text("test "), self.source_text(test.name), text(" ")];
        if !test.uses.is_empty() {
            let names = test.uses.iter().map(|name| self.name(name)).collect();
            docs.extend([text("uses "), join(names, ", "), text(" ")]);
        }
        docs.push(self.block(&test.body));
        concat(docs)
    }

    /// Attributes, each on its own line, and `pub`.
    fn prefix(&mut self, attributes: &[Attribute], public: bool) -> Vec<Doc> {
        let mut docs = Vec::new();
        for attribute in attributes {
            docs.extend([text("#["), self.path(&attribute.path)]);
            if !attribute.fields.is_empty() {
                docs.push(text(" "));
                docs.push(self.field_inits(&attribute.fields));
            }
            docs.extend([text("]"), Doc::HardLine]);
        }
        if public {
            docs.push(text("pub "));
        }
        docs
    }

    fn function(&mut self, function: &Function) -> Doc {
        let pure = if function.pure { "pure " } else { "" };
        let mut docs = vec![
            text(format!("{pure}fn {}", function.name.text)),
            self.generics(&function.generics),
            self.parameters(function),
        ];
        if let Some(result) = &function.result {
            let result = self.ty(result);
            // Broken parameters are easier to read than a broken result, if it is not very long.
            let one_line = on_one_line(result.clone());
            let is_long = print(&one_line).len() > LONG_RESULT;
            let result = if function.params.is_empty() || is_long { result } else { one_line };
            docs.extend([text(" -> "), result]);
        }
        for contract in &function.contracts {
            let word = match contract.kind {
                ContractKind::Requires => "requires ",
                ContractKind::Ensures => "ensures ",
            };
            let condition = self.expr(&contract.condition);
            docs.push(indent(concat([Doc::HardLine, text(word), condition])));
        }
        match &function.body {
            None => docs.push(text(";")),
            Some(body) => {
                docs.push(if function.contracts.is_empty() { text(" ") } else { Doc::HardLine });
                docs.push(self.block(body));
            }
        }
        concat(docs)
    }

    fn parameters(&mut self, function: &Function) -> Doc {
        enum Parameter<'a> {
            Receiver(&'a Receiver),
            Param(&'a Param),
        }
        let receiver = function.receiver.iter().map(Parameter::Receiver);
        let params: Vec<_> = receiver.chain(function.params.iter().map(Parameter::Param)).collect();
        let span = |parameter: &Parameter| match parameter {
            Parameter::Receiver(receiver) => receiver.span,
            Parameter::Param(param) => {
                param.name.span.to(param.default.as_ref().map_or(param.ty.span, |value| value.span))
            }
        };
        self.list(("(", ")"), false, &params, span, |formatter, parameter| match parameter {
            Parameter::Receiver(receiver) => {
                text(if receiver.mutable { "mut self" } else { "self" })
            }
            Parameter::Param(param) => {
                let mutable = if param.mutable { "mut " } else { "" };
                let mut docs = vec![text(format!("{mutable}{}: ", param.name.text))];
                docs.push(formatter.ty(&param.ty));
                if let Some(default) = &param.default {
                    docs.extend([text(" = "), formatter.expr(default)]);
                }
                concat(docs)
            }
        })
    }

    fn generics(&mut self, generics: &[Generic]) -> Doc {
        if generics.is_empty() {
            return text("");
        }
        self.list(
            ("<", ">"),
            false,
            generics,
            |generic| {
                let last = generic.bounds.last();
                last.map_or(generic.name.span, |bound| generic.name.span.to(bound.span))
            },
            |formatter, generic| {
                concat([formatter.name(&generic.name), formatter.header_traits(&generic.bounds)])
            },
        )
    }

    fn header_traits(&mut self, traits: &[PathType]) -> Doc {
        if traits.is_empty() {
            return text("");
        }
        concat([text(": "), self.bounds(traits)])
    }

    fn header(
        &mut self,
        word: &str,
        name: &Name,
        generics: &[Generic],
        traits: &[PathType],
    ) -> Doc {
        concat([
            text(format!("{word} {}", name.text)),
            self.generics(generics),
            self.header_traits(traits),
            text(" "),
        ])
    }

    fn structure(&mut self, item: &Struct, end: u32) -> Doc {
        let header = self.header("struct", &item.name, &item.generics, &item.traits);
        let fields = self.lines(
            &item.fields,
            |field| field.span,
            |_, _| false,
            |formatter, field| concat([formatter.field(field, true), text(",")]),
        );
        concat([header, self.type_body(fields, &item.methods, end)])
    }

    fn enumeration(&mut self, item: &Enum, end: u32) -> Doc {
        let header = self.header("enum", &item.name, &item.generics, &item.traits);
        let variants =
            self.lines(&item.variants, |variant| variant.span, |_, _| false, Self::variant);
        concat([header, self.type_body(variants, &item.methods, end)])
    }

    fn trait_item(&mut self, item: &Trait, end: u32) -> Doc {
        let header = self.header("trait", &item.name, &item.generics, &item.parents);
        concat([header, self.type_body(Vec::new(), &item.methods, end)])
    }

    fn implementation(&mut self, item: &Impl, end: u32) -> Doc {
        concat([
            text("impl"),
            self.generics(&item.generics),
            text(" "),
            self.path_type(&item.implemented),
            text(" for "),
            self.ty(&item.target),
            text(" "),
            self.type_body(Vec::new(), &item.methods, end),
        ])
    }

    /// Fields or variants, an empty line, then methods.
    fn type_body(&mut self, mut members: Vec<Doc>, methods: &[Method], end: u32) -> Doc {
        // Declarations without a body can stand together.
        let separate = |before: &Method, after: &Method| {
            before.function.body.is_some() || after.function.body.is_some()
        };
        let methods = self.lines(
            methods,
            |m| m.span,
            separate,
            |formatter, method| {
                let mut docs = formatter.prefix(&method.attributes, method.public);
                docs.push(formatter.function(&method.function));
                concat(docs)
            },
        );
        if !members.is_empty() && !methods.is_empty() {
            members.extend([Doc::BlankLine, Doc::HardLine]);
        }
        members.extend(methods);
        self.braces(members, end)
    }

    /// `own_line` is false in a variant, where attributes stay on the line if all of them fit.
    fn field(&mut self, field: &Field, own_line: bool) -> Doc {
        let mut docs = self.prefix(&field.attributes, field.public);
        if !own_line {
            for doc in &mut docs {
                if matches!(doc, Doc::HardLine) {
                    *doc = Doc::Line;
                }
            }
        }
        docs.extend([self.name(&field.name), text(": "), self.ty(&field.ty)]);
        if let Some(default) = &field.default {
            docs.extend([text(" = "), self.expr(default)]);
        }
        group(concat(docs))
    }

    fn variant(&mut self, variant: &Variant) -> Doc {
        let mut docs = self.prefix(&variant.attributes, false);
        docs.push(self.name(&variant.name));
        match &variant.data {
            VariantData::Unit => {}
            VariantData::Tuple(types) => {
                docs.push(self.list(("(", ")"), false, types, |ty| ty.span, Self::ty));
            }
            VariantData::Record(fields) => {
                docs.push(text(" "));
                docs.push(self.list(
                    ("{", "}"),
                    true,
                    fields,
                    |field| field.span,
                    |f, field| f.field(field, false),
                ));
            }
        }
        docs.push(text(","));
        concat(docs)
    }

    pub(super) fn path(&self, path: &Path) -> Doc {
        join(path.segments.iter().map(|segment| self.name(segment)).collect(), "::")
    }

    fn path_type(&mut self, path_type: &PathType) -> Doc {
        let mut docs = vec![self.path(&path_type.path)];
        if !path_type.args.is_empty() {
            docs.push(self.type_args(&path_type.args));
        }
        concat(docs)
    }

    pub(super) fn type_args(&mut self, args: &[Type]) -> Doc {
        self.list(("<", ">"), false, args, |ty| ty.span, Self::ty)
    }

    fn bounds(&mut self, bounds: &[PathType]) -> Doc {
        let docs = bounds.iter().map(|bound| self.path_type(bound)).collect();
        join(docs, " & ")
    }

    pub(super) fn ty(&mut self, ty: &Type) -> Doc {
        match &ty.kind {
            TypeKind::Named(bounds) => self.bounds(bounds),
            TypeKind::Tuple(items) => self.tuple(items, |ty| ty.span, Self::ty),
            TypeKind::Function { params, result } => {
                let mut docs = vec![text("fn")];
                docs.push(self.list(("(", ")"), false, params, |ty| ty.span, Self::ty));
                if let Some(result) = result {
                    docs.extend([text(" -> "), self.ty(result)]);
                }
                concat(docs)
            }
            TypeKind::Fallible { value, errors } => {
                let errors = errors.iter().map(|error| self.plain_type(error)).collect();
                let mut docs = vec![self.plain_type(value), text(" ! ")];
                docs.push(indent_if_broken(union(errors)));
                group(concat(docs))
            }
            TypeKind::Union(errors) => {
                let errors = errors.iter().map(|error| self.plain_type(error)).collect();
                group(indent_if_broken(union(errors)))
            }
        }
    }

    /// Adds parentheses where `!` or `|` would otherwise bind differently.
    fn plain_type(&mut self, ty: &Type) -> Doc {
        let doc = self.ty(ty);
        match ty.kind {
            TypeKind::Function { .. } | TypeKind::Fallible { .. } | TypeKind::Union(_) => {
                concat([text("("), doc, text(")")])
            }
            _ => doc,
        }
    }

    /// `(a,)` keeps its comma, because `(a)` is only a grouping.
    pub(super) fn tuple<T>(
        &mut self,
        items: &[T],
        span: impl Fn(&T) -> Span,
        print: impl FnMut(&mut Self, &T) -> Doc,
    ) -> Doc {
        if items.len() == 1 {
            let mut print = print;
            return concat([text("("), print(self, &items[0]), text(",)")]);
        }
        self.list(("(", ")"), false, items, span, print)
    }
}

/// The errors of a union, each on its own line when they do not fit on one.
fn union(errors: Vec<Doc>) -> Doc {
    let separated = |(index, error)| match index {
        0 => error,
        _ => concat([Doc::Line, text("| "), error]),
    };
    concat(errors.into_iter().enumerate().map(separated))
}
