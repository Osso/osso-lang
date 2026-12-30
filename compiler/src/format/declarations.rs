use crate::ast::{Item, ItemKind, Method, TypeKind};
use crate::parser::parse;
use crate::resolve::declared_name;
use crate::span::Span;
use crate::standard;

/// The public interface of an embedded module, or one of its declarations.
pub fn standard_declarations(query: &str) -> Option<String> {
    let mut parts = query.split("::");
    let module = if query.starts_with("std::") {
        format!("std::{}", parts.nth(1)?)
    } else {
        standard::PRELUDE.to_owned()
    };
    let name = parts.next();
    let method = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let source = standard::sources().find(|source| source.name == module)?;
    render_declarations(&source, name, method)
}

fn render_declarations(
    module: &crate::program::Source,
    name: Option<&str>,
    method: Option<&str>,
) -> Option<String> {
    let source = module.text.as_str();
    let mut parsed = parse(source);
    assert!(parsed.errors.is_empty(), "invalid standard module {}", module.name);
    let tree = &mut parsed.module;
    if name.is_some() {
        tree.uses.clear();
    }
    let mut comments: Vec<_> = parsed
        .comments
        .iter()
        .copied()
        .filter(|span| name.is_none() && span.text(source).starts_with("//!"))
        .collect();
    let mut document = |span: Span| {
        comments.extend_from_slice(leading_docs(source, &parsed.comments, span.start));
    };
    tree.items.retain_mut(|item| {
        if !visible(item, name) {
            return false;
        }
        if method.is_none() {
            document(item.span);
        }
        expose(&mut item.kind, method, &mut document)
    });
    if tree.items.is_empty() {
        return None;
    }
    Some(super::render(source, tree, &comments))
}

/// A private member or a function body can have its own comments between public declarations.
fn leading_docs<'a>(source: &str, comments: &'a [Span], mut next: u32) -> &'a [Span] {
    let end = comments.partition_point(|c| c.end <= next);
    let mut start = end;
    for comment in comments[..end].iter().rev() {
        let gap = Span { start: comment.end, end: next };
        if !comment.text(source).starts_with("///") || !gap.text(source).trim().is_empty() {
            break;
        }
        start -= 1;
        next = comment.start;
    }
    &comments[start..end]
}

fn visible(item: &Item, query: Option<&str>) -> bool {
    if let ItemKind::Impl(implementation) = &item.kind {
        let TypeKind::Named(paths) = &implementation.target.kind else { return false };
        let target = &paths[0].path.segments[0].text;
        return query.is_none_or(|name| name == target.as_ref());
    }
    item.public
        && query
            .is_none_or(|name| declared_name(&item.kind).is_some_and(|n| n.text.as_ref() == name))
}

fn expose(kind: &mut ItemKind, selected: Option<&str>, document: &mut impl FnMut(Span)) -> bool {
    let methods = match kind {
        ItemKind::Function(f) => {
            f.body = None;
            return selected.is_none();
        }
        ItemKind::Struct(s) => {
            s.fields.retain(|field| selected.is_none() && field.public);
            for field in &s.fields {
                document(field.span);
            }
            public_methods(&mut s.methods)
        }
        ItemKind::Enum(e) => {
            if selected.is_some() {
                e.variants.clear();
            }
            for variant in &e.variants {
                document(variant.span);
                for field in variant.fields() {
                    document(field.span);
                }
            }
            public_methods(&mut e.methods)
        }
        ItemKind::Trait(t) => &mut t.methods,
        ItemKind::Impl(i) => &mut i.methods,
        _ => return selected.is_none(),
    };
    if let Some(name) = selected {
        methods.retain(|method| method.function.name.text.as_ref() == name);
        if methods.is_empty() {
            return false;
        }
    }
    for method in methods {
        document(method.span);
        method.function.body = None;
    }
    true
}

fn public_methods(methods: &mut Vec<Method>) -> &mut Vec<Method> {
    methods.retain(|method| method.public);
    methods
}
