use super::{Parse, Parser};
use crate::ast::{PathType, Type, TypeKind};
use crate::diagnostic::Diagnostic;
use crate::lexer::Token;

impl Parser<'_> {
    pub(super) fn ty(&mut self) -> Parse<Type> {
        let value = self.plain_type()?;
        if !self.eat(Token::Not) {
            return Ok(value);
        }
        let start = value.span;
        let mut errors = vec![self.plain_type()?];
        while self.eat(Token::Or) {
            errors.push(self.plain_type()?);
        }
        let kind = TypeKind::Fallible { value: Box::new(value), errors };
        Ok(Type { kind, span: self.since(start) })
    }

    fn plain_type(&mut self) -> Parse<Type> {
        let start = self.span();
        let kind = match self.peek() {
            Token::And => return self.reference_type(),
            Token::OpenParen => {
                self.advance();
                let mut items = self.list(Token::CloseParen, Self::ty)?;
                // `(int,)` is a tuple, and `(int)` is an int.
                let before_close = self.lexemes[self.position - 2].token;
                if items.len() == 1 && before_close != Token::Comma {
                    return Ok(items.remove(0));
                }
                TypeKind::Tuple(items)
            }
            Token::Fn => {
                self.advance();
                self.expect(Token::OpenParen)?;
                let params = self.list(Token::CloseParen, Self::ty)?;
                let result = if self.eat(Token::Arrow) { Some(Box::new(self.ty()?)) } else { None };
                TypeKind::Function { params, result }
            }
            Token::Ident if self.text() == "dyn" && self.ahead(1) == Token::Ident => {
                let span = self.span();
                self.report(
                    Diagnostic::new(
                        "E0110",
                        span,
                        "a trait is a type here, so `dyn` is not needed",
                    )
                    .fix(span, ""),
                );
                self.advance();
                return self.plain_type();
            }
            Token::Ident | Token::SelfType => TypeKind::Named(self.bounds()?),
            _ => return self.unexpected("a type"),
        };
        Ok(Type { kind, span: self.since(start) })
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
        let args =
            if self.eat(Token::Less) { self.list(Token::Greater, Self::ty)? } else { Vec::new() };
        Ok(PathType { path, args, span: self.since(start) })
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
