use super::{Failed, IMPORTED_SELF, Parse, Parser};
use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::lexer::Token;
use crate::span::Span;

impl Parser<'_> {
    fn starts_item(&self) -> bool {
        use Token::*;
        // `test` is a name anywhere else.
        self.at_word("test") && self.ahead(1) == Str
            || matches!(
                self.peek(),
                Pub | Pure | Fn | Struct | Enum | Trait | Impl | Const | Type | Hash | Use
            )
    }

    pub(super) fn module(&mut self) -> Module {
        let mut module = Module::default();
        while self.peek() != Token::End {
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
            names = Some(self.imported_names(&path)?);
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
            let error = Diagnostic::new(IMPORTED_SELF, at, "a module has its own import line");
            self.report(error.fix(self.since(path.span), lines));
        }
        Ok(names)
    }

    fn item(&mut self) -> Parse<Item> {
        let start = self.span();
        let attributes = self.attributes()?;
        let public_at = self.span();
        let public = self.eat(Token::Pub);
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
        if let Some(receiver) = &function.receiver {
            let message = "only a method has a `self` parameter";
            self.report(
                Diagnostic::new("E0134", receiver.span, message)
                    .help("move this function into the body of its `struct`, `enum` or `trait`"),
            );
        }
    }

    fn attributes(&mut self) -> Parse<Vec<Attribute>> {
        let mut attributes = Vec::new();
        while self.peek() == Token::Hash {
            let start = self.advance();
            self.expect(Token::OpenBracket)?;
            let path = self.path()?;
            if &*path.segments[0].text == "derive" && self.peek() == Token::OpenParen {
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
                return self.fail(error.fix(span, "] #["));
            }
            self.expect(Token::CloseBracket)?;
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
        let result = if self.eat(Token::Arrow) { Some(self.ty()?) } else { None };
        let contracts = self.contracts()?;
        let body = if self.eat(Token::Semicolon) { None } else { Some(self.block()?) };
        Ok(Function { pure, name, generics, receiver, params, result, contracts, body })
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
        if self.peek() != Token::CloseParen {
            self.expect(Token::Comma)?;
        }
        Ok(Some(Receiver { mutable, span }))
    }

    /// Rust habit: `&self`, `&mut self`.
    fn rust_receiver(&mut self) {
        let span = self.advance();
        let wanted = if self.peek() == Token::Mut { "mut self" } else { "self" };
        let message = format!("there are no references; write `{wanted}`");
        self.report(Diagnostic::new("E0111", span, message).fix(span, ""));
    }

    fn param(&mut self) -> Parse<Param> {
        let mutable = self.eat(Token::Mut);
        let name = self.name()?;
        self.expect(Token::Colon)?;
        let ty = self.ty()?;
        let default = if self.eat(Token::Eq) { Some(self.expr()?) } else { None };
        Ok(Param { mutable, name, ty, default })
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

    fn contracts(&mut self) -> Parse<Vec<Contract>> {
        let mut contracts = Vec::new();
        loop {
            let kind = match self.at_word("requires") {
                true => ContractKind::Requires,
                false if self.at_word("ensures") => ContractKind::Ensures,
                false => return Ok(contracts),
            };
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
        self.expect(Token::OpenBrace)?;
        let fields = self.members(Self::field)?;
        let methods = self.methods(Some("field"))?;
        Ok(Struct { name, generics, traits, fields, methods })
    }

    fn enumeration(&mut self) -> Parse<Enum> {
        self.advance();
        let name = self.name()?;
        let generics = self.generics()?;
        let traits = self.header_traits()?;
        self.expect(Token::OpenBrace)?;
        let variants = self.members(Self::variant)?;
        let methods = self.methods(Some("variant"))?;
        Ok(Enum { name, generics, traits, variants, methods })
    }

    fn trait_item(&mut self) -> Parse<Trait> {
        self.advance();
        let name = self.name()?;
        let generics = self.generics()?;
        let parents = self.header_traits()?;
        self.expect(Token::OpenBrace)?;
        let methods = self.methods(None)?;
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
        self.expect(Token::For)?;
        let target = self.ty()?;
        self.expect(Token::OpenBrace)?;
        let methods = self.methods(None)?;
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

    /// Looks past attributes and `pub`.
    fn at_method(&self) -> bool {
        let mut distance = 0;
        while self.ahead(distance) == Token::Hash {
            let mut depth = 0;
            loop {
                distance += 1;
                match self.ahead(distance) {
                    Token::OpenBracket => depth += 1,
                    Token::CloseBracket => depth -= 1,
                    Token::End => return false,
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
        matches!(self.ahead(distance), Token::Fn | Token::Pure)
    }

    /// Methods up to and including `}`. `member` is what comes before them in this type.
    fn methods(&mut self, member: Option<&str>) -> Parse<Vec<Method>> {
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
        let name = self.name()?;
        self.expect(Token::Colon)?;
        let ty = self.ty()?;
        let default = if self.eat(Token::Eq) { Some(self.expr()?) } else { None };
        Ok(Field { attributes, public, name, ty, default, span: self.since(start) })
    }

    fn variant(&mut self) -> Parse<Variant> {
        let start = self.span();
        let attributes = self.attributes()?;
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
        self.expect(Token::Eq)?;
        let ty = self.ty()?;
        self.expect_semicolon();
        if self.peek() == Token::Or {
            self.skip_until(|parser| parser.peek() == Token::Semicolon);
            self.advance();
        }
        Ok(Alias { name, generics, ty })
    }

    fn test(&mut self) -> Parse<Test> {
        self.advance();
        let name = self.expect(Token::Str)?;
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
