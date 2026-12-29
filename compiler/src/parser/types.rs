use super::{Parse, Parser};
use crate::ast::{Name, Path, PathType, Type, TypeKind};
use crate::diagnostic::Diagnostic;
use crate::lexer::Token;
use crate::span::Span;

impl Parser<'_> {
    pub(super) fn ty(&mut self) -> Parse<Type> {
        let mut value = self.plain_type()?;
        while self.peek() == Token::Question {
            value = self.optional_type(value);
        }
        if !self.eat(Token::Not) {
            return Ok(value);
        }
        let start = value.span;
        let first = self.plain_type()?;
        let kind = TypeKind::Fallible { value: Box::new(value), errors: self.union(first)? };
        Ok(Type { kind, span: self.since(start) })
    }

    /// Habit of other languages: `T?`. Reports it and continues with `Option<T>`.
    fn optional_type(&mut self, value: Type) -> Type {
        self.advance();
        let span = self.since(value.span);
        let fix = format!("Option<{}>", value.span.text(self.source));
        let message = "a type has no `?`";
        self.report(Diagnostic::new("E0100", span, message).fix(span, fix));
        let name = Name { text: "Option".into(), span };
        let path = Path { segments: vec![name], span };
        let kind = TypeKind::Named(vec![PathType { path, args: vec![value], span }]);
        Type { kind, span }
    }

    /// The type of an alias, which can also name several errors: `A | B`.
    pub(super) fn alias_type(&mut self) -> Parse<Type> {
        let ty = self.ty()?;
        if self.peek() != Token::Or {
            return Ok(ty);
        }
        let start = ty.span;
        let kind = TypeKind::Union(self.union(ty)?);
        Ok(Type { kind, span: self.since(start) })
    }

    fn union(&mut self, first: Type) -> Parse<Vec<Type>> {
        let mut errors = vec![first];
        while self.eat(Token::Or) {
            errors.push(self.plain_type()?);
        }
        Ok(errors)
    }

    fn plain_type(&mut self) -> Parse<Type> {
        let start = self.span();
        let kind = match self.peek() {
            Token::And => return self.reference_type(),
            Token::OpenParen => {
                self.advance();
                let mut items = self.list(Token::CloseParen, Self::unnamed_type)?;
                // `(int,)` is a tuple, and `(int)` is an int.
                let before_close = self.lexemes[self.position - 2].token;
                if matches!(self.peek(), Token::Arrow | Token::FatArrow) {
                    let at = Span::new(start.start as usize, start.start as usize);
                    self.wrong_function_type(at, "fn");
                    let kind =
                        TypeKind::Function { params: items, result: self.function_result()? };
                    return Ok(Type { kind, span: self.since(start) });
                }
                if items.len() == 1 && before_close != Token::Comma {
                    return Ok(items.remove(0));
                }
                TypeKind::Tuple(items)
            }
            Token::Fn => {
                self.advance();
                self.function_type()?
            }
            Token::Pure if self.ahead(1) == Token::Fn => {
                let span = self.advance();
                self.wrong_function_type(span, "");
                return self.plain_type();
            }
            Token::Ident if self.at_function_habit() => {
                let span = self.advance();
                self.wrong_function_type(span, "fn");
                self.function_type()?
            }
            Token::Impl | Token::Ident
                if matches!(self.text(), "dyn" | "impl") && self.ahead(1) == Token::Ident =>
            {
                let span = self.span();
                let message = format!("a trait is a type here, so `{}` is not needed", self.text());
                self.report(Diagnostic::new("E0110", span, message).fix(span, ""));
                self.advance();
                return self.plain_type();
            }
            Token::Ident | Token::SelfType => TypeKind::Named(self.bounds()?),
            _ => return self.unexpected("a type"),
        };
        Ok(Type { kind, span: self.since(start) })
    }

    /// `(A, B) -> C`, after `fn`.
    fn function_type(&mut self) -> Parse<TypeKind> {
        self.expect(Token::OpenParen)?;
        let params = self.list(Token::CloseParen, Self::unnamed_type)?;
        Ok(TypeKind::Function { params, result: self.function_result()? })
    }

    /// A type in parentheses. Reports a name before it, as in `(a: A) => B`.
    fn unnamed_type(&mut self) -> Parse<Type> {
        if self.peek() == Token::Ident && self.ahead(1) == Token::Colon {
            let start = self.advance();
            self.advance();
            self.wrong_function_type(self.since(start), "");
        }
        self.ty()
    }

    fn function_result(&mut self) -> Parse<Option<Box<Type>>> {
        if matches!(self.peek(), Token::FatArrow | Token::Colon) {
            let span = self.advance();
            self.wrong_function_type(span, "->");
        } else if !self.eat(Token::Arrow) {
            return Ok(None);
        }
        Ok(Some(Box::new(self.ty()?)))
    }

    fn at_function_habit(&self) -> bool {
        self.ahead(1) == Token::OpenParen
            && matches!(self.text(), "Fn" | "FnMut" | "FnOnce" | "func" | "function")
    }

    /// Habit of other languages: `Fn(A) -> B`, `(a: A) => B`. Reports the wrong part.
    fn wrong_function_type(&mut self, span: Span, fix: &str) {
        let message = "a function type is written `fn(A, B) -> C`";
        self.report(Diagnostic::new("E0168", span, message).fix(span, fix));
    }

    /// Rust habit: `&T`, `&mut T`. Reports it and continues with `T`. The lexer rejects `'a`.
    fn reference_type(&mut self) -> Parse<Type> {
        let start = self.advance();
        let mutable = self.eat(Token::Mut);
        let span = self.since(start);
        let help = if mutable {
            "values have no references; a parameter that its function changes is `mut name: T`"
        } else {
            "values have no references; write `T` itself, which does not copy its contents"
        };
        self.report(
            Diagnostic::new("E0111", span, "there are no reference types").help(help).fix(span, ""),
        );
        self.plain_type()
    }

    /// `A & B`
    pub(super) fn bounds(&mut self) -> Parse<Vec<PathType>> {
        let mut bounds = vec![self.path_type()?];
        loop {
            match self.peek() {
                Token::And => {
                    self.advance();
                }
                Token::Plus => self.wrong_trait_separator("&"),
                _ => return Ok(bounds),
            }
            bounds.push(self.path_type()?);
        }
    }

    /// Habit of other languages: `A + B` and `A, B`. Reports it and continues after the separator.
    pub(super) fn wrong_trait_separator(&mut self, fix: &str) {
        let span = self.advance();
        let message = "several traits are joined with `&`";
        self.report(Diagnostic::new("E0100", span, message).fix(span, fix));
    }

    pub(super) fn path_type(&mut self) -> Parse<PathType> {
        let path = self.path()?;
        let start = path.span;
        let args = if self.eat(Token::Less) {
            self.list(Token::Greater, Self::ty)?
        } else if self.peek() == Token::OpenBracket && self.ahead(1) != Token::CloseBracket {
            self.bracket_arguments()?
        } else {
            Vec::new()
        };
        Ok(PathType { path, args, span: self.since(start) })
    }

    /// Python habit: `List[int]`. Reports it and continues with the types.
    fn bracket_arguments(&mut self) -> Parse<Vec<Type>> {
        let start = self.advance();
        let args = self.list(Token::CloseBracket, Self::ty)?;
        let span = self.since(start);
        let text = span.text(self.source);
        let fix = format!("<{}>", &text[1..text.len() - 1]);
        let message = "the types of a type stand in `<` and `>`";
        self.report(Diagnostic::new("E0100", span, message).fix(span, fix));
        Ok(args)
    }

    /// `::<A, B>`, or nothing.
    pub(super) fn turbofish(&mut self) -> Parse<Vec<Type>> {
        if self.peek() != Token::PathSep || self.ahead(1) != Token::Less {
            return Ok(Vec::new());
        }
        self.advance();
        self.advance();
        self.list(Token::Greater, Self::ty)
    }
}
