use super::{Failed, IMPORTED_SELF, Parse, Parser, certain};
use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::lexer::Token;
use crate::span::Span;

impl Parser<'_> {
    /// `test` is a name anywhere else.
    pub(super) fn starts_test(&self) -> bool {
        self.ahead(1) == Token::Str && self.at_word("test")
    }

    fn starts_item(&self) -> bool {
        use Token::*;
        self.starts_test()
            || matches!(
                self.after_modifiers(),
                Pure | Fn | Struct | Enum | Trait | Impl | Const | Type | Use
            )
    }

    pub(super) fn module(&mut self) -> Module {
        let mut module = Module::default();
        while self.peek() != Token::End {
            if self.is_in_wrong_type && self.eat(Token::CloseBrace) {
                self.is_in_wrong_type = false;
                continue;
            }
            let before = self.position;
            let parsed = if self.peek() == Token::Use {
                self.import(module.items.is_empty()).map(|import| module.uses.push(import))
            } else {
                self.item().map(|item| module.items.push(item))
            };
            if let Err(Failed) = parsed {
                // Without progress, the same token would fail again.
                if self.position == before {
                    self.advance();
                }
                self.is_in_wrong_type = true;
                self.skip_until(Self::starts_item);
            }
        }
        module
    }

    fn import(&mut self, at_top: bool) -> Parse<Use> {
        let start = self.advance();
        if matches!(self.peek(), Token::Str | Token::Dot | Token::SelfValue) {
            let error =
                Diagnostic::new("E0100", self.span(), "an import needs the full name of a module");
            return self.fail(
                error.help("write `use project::module;`; `project` is the name in `osso.toml`"),
            );
        }
        let path = self.path()?;
        if self.peek() == Token::Dot {
            let error =
                Diagnostic::new("E0100", self.span(), "the parts of a path are joined with `::`");
            return self.fail(error.fix(self.span(), "::"));
        }
        if self.text() == "as" {
            let error = Diagnostic::new("E0100", self.span(), "an imported name cannot change");
            return self.fail(error.help("import the module and write `module::name`"));
        }
        let mut names = None;
        if self.eat(Token::PathSep) {
            if self.peek() == Token::Star {
                let span = self.span();
                return self.fail(
                    Diagnostic::new("E0130", span, "wildcard imports do not exist")
                        .help("name each import: `use a::b::{first, second};`"),
                );
            }
            self.expect(Token::OpenBrace)?;
            let imported = self.imported_names(&path)?;
            if path.span.text(self.source) == "std" {
                let modules: Vec<_> =
                    imported.iter().map(|name| format!("std::{}", name.text)).collect();
                let error = certain(IMPORTED_SELF, path.span, "a module has its own import line");
                self.report(error.fix(self.since(path.span), modules.join(";\nuse ")));
            }
            names = Some(imported);
        }
        self.expect_semicolon();
        let span = self.since(start);
        if !at_top {
            let message = "imports come before all other items";
            self.report(Diagnostic::new("E0131", span, message).help("move this line to the top"));
        }
        Ok(Use { path, names, span })
    }

    /// The names up to `}`. As in Rust, `self` can stand for the module, but this is an error with a fix.
    fn imported_names(&mut self, path: &Path) -> Parse<Vec<Name>> {
        let mut module_at = None;
        let names = self.list(Token::CloseBrace, |parser| {
            if parser.peek() == Token::SelfValue {
                module_at = Some(parser.advance());
                return Ok(None);
            }
            parser.name().map(Some)
        })?;
        let names: Vec<_> = names.into_iter().flatten().collect();
        if let Some(at) = module_at {
            let module = path.span.text(self.source);
            let others: Vec<_> = names.iter().map(|name| &*name.text).collect();
            let lines = match &others[..] {
                [] => module.to_string(),
                _ => format!("{module};\nuse {module}::{{{}}}", others.join(", ")),
            };
            let error = certain(IMPORTED_SELF, at, "a module has its own import line");
            self.report(error.fix(self.since(path.span), lines));
        }
        Ok(names)
    }

    fn item(&mut self) -> Parse<Item> {
        let start = self.span();
        let attributes = self.attributes()?;
        let public_at = self.span();
        let public = self.eat(Token::Pub);
        let has_scope = self.ahead(2) == Token::CloseParen || self.ahead(1) == Token::In;
        if public && self.peek() == Token::OpenParen && has_scope {
            self.scope_of_pub();
        }
        if self.peek() == Token::Const && self.ahead(1) == Token::Fn {
            let error = Diagnostic::new(
                "E0100",
                self.span(),
                "a function without side effects is a `pure fn`",
            );
            self.report(error.fix(self.span(), "pure"));
            self.advance();
        }
        let kind = match self.peek() {
            Token::Fn | Token::Pure => {
                let function = self.function()?;
                self.check_free_function(&function);
                ItemKind::Function(function)
            }
            Token::Struct => ItemKind::Struct(self.structure()?),
            Token::Enum => ItemKind::Enum(self.enumeration()?),
            Token::Trait => ItemKind::Trait(self.trait_item()?),
            Token::Impl => ItemKind::Impl(self.implementation()?),
            Token::Const => ItemKind::Const(self.constant()?),
            Token::Type => ItemKind::Alias(self.alias()?),
            Token::Ident if self.at_word("test") => ItemKind::Test(self.test()?),
            _ => return self.unknown_item(),
        };
        if public && matches!(kind, ItemKind::Impl(_) | ItemKind::Test(_)) {
            self.report(
                Diagnostic::new("E0132", public_at, "`pub` has no meaning here").fix(public_at, ""),
            );
        }
        Ok(Item { attributes, public, kind, span: self.since(start) })
    }

    /// Rust habits: `pub(crate)` and `pub(in a::b)`.
    fn scope_of_pub(&mut self) {
        let start = self.advance();
        self.skip_until(|parser| parser.peek() == Token::CloseParen);
        self.advance();
        let span = self.since(start);
        self.report(Diagnostic::new("E0100", span, "`pub` has no scope").fix(span, ""));
    }

    fn unknown_item<T>(&mut self) -> Parse<T> {
        let help = match self.text() {
            "mod" => "a file is a module and its path gives the name; remove this line",
            "async" => "there is no async; write a plain `fn` and use `spawn` for concurrency",
            "unsafe" => "there is no unsafe code; foreign code goes into a binding",
            "extern" => "foreign code goes into a binding",
            "macro_rules" => "there are no macros; use a function, or `T: Reflect` for all types",
            "static" => "there is no global mutable state; use `const`, or pass the value",
            "let" => {
                let message = "`let` is only for a function";
                let help = "write a constant with its type: `const NAME: int = 1;`";
                return self.fail(Diagnostic::new("E0133", self.span(), message).help(help));
            }
            "use" => {
                let error = Diagnostic::new("E0132", self.span(), "an import cannot be public");
                return self.fail(error.help(
                    "remove `pub`; each module imports a name from the module that declares it",
                ));
            }
            "requires" | "ensures" => {
                let error =
                    Diagnostic::new("E0100", self.span(), "a contract stands before the body");
                return self.fail(error.help("write `fn f(x: int) -> int requires x > 0 { ... }`"));
            }
            _ => return self.unexpected("an item such as `fn`, `struct` or `enum`"),
        };
        let message = format!("`{}` does not exist in this language", self.text());
        self.fail(Diagnostic::new("E0133", self.span(), message).help(help))
    }

    fn check_free_function(&mut self, function: &Function) {
        if let Some(receiver) = &function.receiver
            && !self.is_in_wrong_type
        {
            let message = "only a method has a `self` parameter";
            self.report(Diagnostic::new("E0134", receiver.span, message).help(
                "move this function into its `struct`, `enum` or `trait`; if it is already there, \
                     one `}` before it is too many",
            ));
            self.is_in_wrong_type = true;
        }
    }

    fn attributes(&mut self) -> Parse<Vec<Attribute>> {
        let mut attributes = Vec::new();
        // After a wrong comma, as in `#[A, B]`.
        let mut is_joined = false;
        while is_joined || self.peek() == Token::Hash {
            let start = self.span();
            if !is_joined {
                self.advance();
                self.expect(Token::OpenBracket)?;
            }
            let path = self.path()?;
            if path.segments[0].text.eq_ignore_ascii_case("derive")
                && self.peek() == Token::OpenParen
            {
                let end = self.skip_attribute();
                let span = start.to(end);
                self.report(
                    Diagnostic::new("E0136", span, "`derive` does not exist")
                        .help("equality, display, hashing and reflection are automatic")
                        .fix(span, ""),
                );
                continue;
            }
            if self.peek() == Token::OpenParen {
                let error = Diagnostic::new(
                    "E0100",
                    self.span(),
                    "the fields of an attribute stand in braces",
                );
                return self.fail(error.help("write `#[Name { field: value }]`"));
            }
            if &*path.segments[0].text == "test" {
                let error = Diagnostic::new("E0136", path.span, "a test has no attribute");
                return self.fail(error.help("write `test \"name\" { assert(condition); }`"));
            }
            let fields = if self.eat(Token::OpenBrace) {
                self.list(Token::CloseBrace, Self::field_init)?
            } else {
                Vec::new()
            };
            if self.peek() == Token::Comma {
                let span = self.span();
                let error = Diagnostic::new("E0100", span, "each attribute has its own `#[...]`");
                self.report(error.fix(span, "] #["));
            }
            is_joined = self.eat(Token::Comma);
            if !is_joined {
                self.expect(Token::CloseBracket)?;
            }
            attributes.push(Attribute { path, fields, span: self.since(start) });
        }
        Ok(attributes)
    }

    fn skip_attribute(&mut self) -> Span {
        self.skip_until(|parser| parser.peek() == Token::CloseBracket);
        self.advance()
    }

    pub(super) fn field_init(&mut self) -> Parse<FieldInit> {
        let name = self.name()?;
        let value = if self.eat(Token::Colon) { Some(self.expr()?) } else { None };
        Ok(FieldInit { name, value })
    }

    fn function(&mut self) -> Parse<Function> {
        self.function_start = self.span();
        let pure = self.eat(Token::Pure);
        self.expect(Token::Fn)?;
        let name = self.name()?;
        let generics = self.generics()?;
        self.expect(Token::OpenParen)?;
        let receiver = self.receiver()?;
        let params = self.list(Token::CloseParen, Self::param)?;
        if self.peek() == Token::Not {
            let start = self.span().start as usize;
            let at = Span::new(start, start);
            let message = "a function that can fail needs a result type before `!`";
            return self.fail(Diagnostic::new("E0165", self.span(), message).fix(at, "-> () "));
        }
        let result =
            if self.eat(Token::Arrow) || self.arrow_is_missing() { Some(self.ty()?) } else { None };
        let contracts = self.contracts()?;
        if matches!(self.peek(), Token::Eq | Token::FatArrow) {
            let error = Diagnostic::new("E0100", self.span(), "the body of a function has braces");
            return self.fail(error.help("write `fn name() -> int { value }`"));
        }
        let body = match self.peek() {
            Token::Semicolon => {
                self.advance();
                None
            }
            Token::CloseBrace | Token::Fn | Token::Pure | Token::Pub => {
                let end = self.previous().end as usize;
                let at = Span::new(end, end);
                let error = Diagnostic::new("E0100", at, "this function has no body");
                let help = "write `{ ... }`, or `;` for a method that a `trait` only declares";
                self.report(error.help(help));
                None
            }
            _ => Some(self.block()?),
        };
        Ok(Function { pure, name, generics, receiver, params, result, contracts, body })
    }

    /// Go habit: `fn f() int {`. Reports it at the type.
    fn arrow_is_missing(&mut self) -> bool {
        let is_missing = self.peek() == Token::Ident
            && self.contract_kind().is_none()
            && matches!(self.ahead(1), Token::OpenBrace | Token::Less | Token::Not);
        if is_missing {
            let start = self.span().start as usize;
            let error = Diagnostic::new("E0100", self.span(), "`->` stands before the result type");
            self.report(error.fix(Span::new(start, start), "-> "));
        }
        is_missing
    }

    fn receiver(&mut self) -> Parse<Option<Receiver>> {
        let start = self.span();
        if self.peek() == Token::And {
            self.rust_receiver();
        }
        let mutable = self.peek() == Token::Mut && self.ahead(1) == Token::SelfValue;
        if mutable {
            self.advance();
        }
        if !self.eat(Token::SelfValue) {
            return Ok(None);
        }
        let span = self.since(start);
        if self.peek() == Token::Colon {
            self.typed_receiver()?;
        }
        if self.peek() != Token::CloseParen {
            self.expect(Token::Comma)?;
        }
        Ok(Some(Receiver { mutable, span }))
    }

    /// Rust and Python habit: `self: Name`.
    fn typed_receiver(&mut self) -> Parse<()> {
        let start = self.advance();
        self.ty()?;
        let span = self.since(start);
        let message = "`self` has no type: a method stands in the body of its type";
        self.report(Diagnostic::new("E0100", span, message).fix(span, ""));
        Ok(())
    }

    /// Rust habit: `&self`, `&mut self`.
    fn rust_receiver(&mut self) {
        let span = self.advance();
        let wanted = if self.peek() == Token::Mut { "mut self" } else { "self" };
        let message = format!("there are no references; write `{wanted}`");
        self.report(Diagnostic::new("E0111", span, message).fix(span, ""));
    }

    fn param(&mut self) -> Parse<Param> {
        if self.peek() == Token::OpenParen {
            let error =
                Diagnostic::new("E0100", self.span(), "a parameter of a function is a name");
            return self.fail(error.help(
                "write `fn name(pair: (A, B)) { let (a, b) = pair; ... }`; only a closure takes a tuple apart",
            ));
        }
        let mutable = self.eat(Token::Mut);
        let name = self.name()?;
        self.expect(Token::Colon)?;
        let mutable = self.parameter_mutability(&name, mutable);
        let ty = self.ty()?;
        let default = if self.eat(Token::Eq) { Some(self.expr()?) } else { None };
        Ok(Param { mutable, name, ty, default })
    }

    /// Recover `name: mut T` and `name: &mut T` without losing comments or later parameters.
    fn parameter_mutability(&mut self, name: &Name, mutable: bool) -> bool {
        let start = self.span();
        let reference = self.peek() == Token::And && self.ahead(1) == Token::Mut;
        if reference {
            self.advance();
        }
        if !self.eat(Token::Mut) {
            return mutable;
        }
        let marker = self.previous();
        let (code, message) = if reference {
            ("E0111", "there are no reference types")
        } else {
            ("E0100", "`mut` belongs before the parameter name")
        };
        let before = Span { start: name.span.start, end: start.start }.text(self.source);
        let gap = if reference {
            Span { start: start.end, end: marker.start }.text(self.source)
        } else {
            ""
        };
        let prefix = if mutable { "" } else { "mut " };
        let replacement = format!("{prefix}{before}{gap}").trim_end_matches([' ', '\t']).to_owned();
        let diagnostic = Diagnostic::new(code, start.to(marker), message);
        self.report(diagnostic.fix(name.span.to(marker), replacement));
        true
    }

    fn generics(&mut self) -> Parse<Vec<Generic>> {
        if !self.eat(Token::Less) {
            return Ok(Vec::new());
        }
        self.list(Token::Greater, |parser| {
            let name = parser.name()?;
            Ok(Generic { name, bounds: parser.colon_traits()? })
        })
    }

    /// The traits before the body of a type or trait.
    fn header_traits(&mut self) -> Parse<Vec<PathType>> {
        let mut traits = self.colon_traits()?;
        while !traits.is_empty() && self.peek() == Token::Comma {
            self.wrong_trait_separator(" &");
            traits.extend(self.bounds()?);
        }
        Ok(traits)
    }

    /// `: A & B`, or nothing.
    fn colon_traits(&mut self) -> Parse<Vec<PathType>> {
        if self.eat(Token::Colon) { self.bounds() } else { Ok(Vec::new()) }
    }

    fn contract_kind(&self) -> Option<ContractKind> {
        match self.text() {
            "requires" => Some(ContractKind::Requires),
            "ensures" => Some(ContractKind::Ensures),
            _ => None,
        }
    }

    fn contracts(&mut self) -> Parse<Vec<Contract>> {
        let mut contracts = Vec::new();
        while let Some(kind) = self.contract_kind() {
            self.advance();
            contracts.push(Contract { kind, condition: self.head_expr()? });
            if matches!(self.peek(), Token::Comma | Token::Arrow) {
                let message =
                    "a contract stands after the result type, and each condition has its own word";
                let error = Diagnostic::new("E0100", self.span(), message);
                return self.fail(
                    error.help("write `fn f(x: int) -> int requires x > 0 requires x < 5 { ... }`"),
                );
            }
        }
        Ok(contracts)
    }

    fn structure(&mut self) -> Parse<Struct> {
        self.advance();
        let name = self.name()?;
        let generics = self.generics()?;
        let traits = self.header_traits()?;
        if self.peek() == Token::Semicolon {
            let message = "a struct needs `{` and `}`, also without fields";
            let error = Diagnostic::new("E0100", self.span(), message);
            return self.fail(error.fix(self.span(), " {}"));
        }
        if self.peek() == Token::OpenParen {
            let error = Diagnostic::new("E0100", self.span(), "the fields of a struct have names");
            return self.fail(error.help("write `struct Name { first: int, second: int }`"));
        }
        let open = self.expect(Token::OpenBrace)?;
        let fields = self.members(Self::field)?;
        let methods = self.methods(open, Some("field"))?;
        Ok(Struct { name, generics, traits, fields, methods })
    }

    fn enumeration(&mut self) -> Parse<Enum> {
        self.advance();
        let name = self.name()?;
        let generics = self.generics()?;
        let traits = self.header_traits()?;
        let open = self.expect(Token::OpenBrace)?;
        let variants = self.members(Self::variant)?;
        let methods = self.methods(open, Some("variant"))?;
        Ok(Enum { name, generics, traits, variants, methods })
    }

    fn trait_item(&mut self) -> Parse<Trait> {
        self.advance();
        let name = self.name()?;
        let generics = self.generics()?;
        let parents = self.header_traits()?;
        let open = self.expect(Token::OpenBrace)?;
        let methods = self.methods(open, None)?;
        Ok(Trait { name, generics, parents, methods })
    }

    fn implementation(&mut self) -> Parse<Impl> {
        let start = self.advance();
        let generics = self.generics()?;
        let implemented = self.path_type()?;
        if self.peek() == Token::OpenBrace {
            let message = "methods belong in the body of the type, not in an `impl` block";
            let help = format!(
                "move them into the declaration of `{}`",
                implemented.span.text(self.source)
            );
            return self.fail(Diagnostic::new("E0137", self.since(start), message).help(help));
        }
        if self.peek() == Token::Colon {
            let message = "a type names its traits in its declaration, not in an `impl` block";
            let name = implemented.span.text(self.source);
            let help = format!(
                "where `{name}` is declared, write the trait after the name, as in `{name}: Show`; `==` needs no trait"
            );
            return self.fail(Diagnostic::new("E0137", self.since(start), message).help(help));
        }
        self.expect(Token::For)?;
        let target = self.ty()?;
        let open = self.expect(Token::OpenBrace)?;
        let methods = self.methods(open, None)?;
        Ok(Impl { generics, implemented, target, methods })
    }

    /// Fields or variants, up to the first method or `}`.
    fn members<T>(&mut self, mut member: impl FnMut(&mut Self) -> Parse<T>) -> Parse<Vec<T>> {
        let mut members = Vec::new();
        while self.peek() != Token::CloseBrace && !self.at_method() {
            members.push(member(self)?);
            if !self.eat(Token::Comma) {
                if self.at_method() {
                    let end = self.previous().end as usize;
                    let at = crate::span::Span::new(end, end);
                    let message = "expected `,` before the first method";
                    self.report(Diagnostic::new("E0138", at, message).fix(at, ","));
                }
                if self.peek() != Token::Ident {
                    break;
                }
                let end = self.previous().end as usize;
                let at = crate::span::Span::new(end, end);
                let error = Diagnostic::new("E0100", at, "expected `,` between two members");
                return self.fail(error.fix(at, ","));
            }
        }
        Ok(members)
    }

    pub(super) fn at_method(&self) -> bool {
        matches!(self.after_modifiers(), Token::Fn | Token::Pure)
    }

    /// The first token after attributes and `pub`: a field can have both, as an item can.
    fn after_modifiers(&self) -> Token {
        let mut distance = 0;
        while self.ahead(distance) == Token::Hash {
            let mut depth = 0;
            loop {
                distance += 1;
                match self.ahead(distance) {
                    Token::OpenBracket => depth += 1,
                    Token::CloseBracket => depth -= 1,
                    Token::End => return Token::End,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
            }
            distance += 1;
        }
        if self.ahead(distance) == Token::Pub {
            distance += 1;
        }
        self.ahead(distance)
    }

    /// Methods up to and including `}`. `member` is what comes before them in this type.
    fn methods(&mut self, open: Span, member: Option<&str>) -> Parse<Vec<Method>> {
        let mut methods = Vec::new();
        while self.peek() != Token::CloseBrace {
            let start = self.span();
            if !self.at_method() {
                if self.peek() == Token::Semicolon {
                    let span = self.span();
                    let before = self.previous().text(self.source);
                    if !matches!(before, "{" | "}" | ";") {
                        let error =
                            Diagnostic::new("E0100", span, "a field ends with `,`, not `;`");
                        return self.fail(error.fix(span, ","));
                    }
                    let error = Diagnostic::new("E0100", span, "there is nothing before this `;`");
                    self.report(error.fix(span, ""));
                    self.advance();
                    continue;
                }
                let name = usize::from(self.peek() == Token::Pub);
                if let Some(member) = member
                    && !methods.is_empty()
                    && self.ahead(name) == Token::Ident
                {
                    let message = format!("a {member} comes before the methods");
                    let help = format!("move this {member} before the first method");
                    self.report(Diagnostic::new("E0164", self.span(), message).help(help));
                    // The rest of the item starts after its `pub`, which does not start another one.
                    self.eat(Token::Pub);
                    return Err(Failed);
                }
                if self.peek() == Token::End && open.start < self.brace_search_start {
                    let message = "expected a method or `}`, found the end of the file";
                    return self.fail(
                        Diagnostic::new("E0100", start, message).help(self.brace_line(open)),
                    );
                }
                return self.unexpected("a method or `}`");
            }
            let attributes = self.attributes()?;
            let public = self.eat(Token::Pub);
            let function = self.function()?;
            methods.push(Method { attributes, public, function, span: self.since(start) });
        }
        self.advance();
        Ok(methods)
    }

    fn field(&mut self) -> Parse<Field> {
        let start = self.span();
        let attributes = self.attributes()?;
        let public = self.eat(Token::Pub);
        if matches!(self.peek(), Token::Let | Token::Mut) {
            let message = format!("a field has no `{}`", self.text());
            self.report(Diagnostic::new("E0100", self.span(), message).fix(self.span(), ""));
            self.advance();
        }
        let name = self.name()?;
        self.expect(Token::Colon)?;
        let ty = self.ty()?;
        let default = if self.eat(Token::Eq) { Some(self.expr()?) } else { None };
        Ok(Field { attributes, public, name, ty, default, span: self.since(start) })
    }

    fn variant(&mut self) -> Parse<Variant> {
        let start = self.span();
        let attributes = self.attributes()?;
        if self.at_word("case") && self.ahead(1) == Token::Ident {
            let error = Diagnostic::new("E0100", self.span(), "a variant has no `case`");
            self.report(error.fix(self.span(), ""));
            self.advance();
        }
        let name = self.name()?;
        let data = if self.eat(Token::OpenParen) {
            VariantData::Tuple(self.list(Token::CloseParen, Self::ty)?)
        } else if self.eat(Token::OpenBrace) {
            VariantData::Record(self.list(Token::CloseBrace, Self::field)?)
        } else {
            VariantData::Unit
        };
        Ok(Variant { attributes, name, data, span: self.since(start) })
    }

    fn constant(&mut self) -> Parse<Const> {
        self.advance();
        let name = self.name()?;
        self.expect(Token::Colon)?;
        let ty = self.ty()?;
        self.expect(Token::Eq)?;
        let value = self.expr()?;
        self.expect_semicolon();
        Ok(Const { name, ty, value })
    }

    fn alias(&mut self) -> Parse<Alias> {
        self.advance();
        let name = self.name()?;
        let generics = self.generics()?;
        if matches!(self.peek(), Token::Struct | Token::Enum) {
            let help = format!("write `{} {} {{ ... }}`", self.text(), name.text);
            let message = "`type` only gives a type another name";
            self.report(Diagnostic::new("E0100", self.span(), message).help(help));
            self.advance();
            return Err(Failed);
        }
        self.expect(Token::Eq)?;
        let ty = self.alias_type()?;
        if self.peek() == Token::Not {
            let error = Diagnostic::new("E0100", self.span(), "unexpected `!` in a type alias");
            return self
                .fail(error.help("write `A | B` for the errors or `T ! A | B` for the result"));
        }
        self.expect_semicolon();
        Ok(Alias { name, generics, ty })
    }

    fn test(&mut self) -> Parse<Test> {
        self.function_start = self.advance();
        if self.peek() != Token::Str {
            let error = Diagnostic::new("E0100", self.span(), "the name of a test is a text");
            return self.fail(error.help("write `test \"name\" { assert(condition); }`"));
        }
        let name = self.advance();
        let mut uses = Vec::new();
        if self.at_word("uses") {
            self.advance();
            uses.push(self.name()?);
            while self.eat(Token::Comma) {
                uses.push(self.name()?);
            }
        }
        Ok(Test { name, uses, body: self.block()? })
    }
}
