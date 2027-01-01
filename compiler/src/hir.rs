//! The typed tree of a function body. Every name is resolved and every conversion is explicit.

use crate::ast::BinaryOp;
use crate::ir::Constant;
use crate::resolve::ItemId;
use crate::span::Span;
use crate::types::{Named, Type};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LocalId(pub u32);

#[derive(Debug)]
pub struct Local {
    pub name: Box<str>,
    pub ty: Type,
    pub mutable: bool,
    /// Whether any code changes it.
    pub changed: bool,
    pub span: Span,
}

#[derive(Debug)]
pub struct Body {
    pub locals: Vec<Local>,
    /// The receiver, if any, comes first.
    pub params: Vec<LocalId>,
    /// The type parameters with `Reflect`, and the last parameters, which hold their types.
    pub shapes: Vec<(u32, LocalId)>,
    /// Defaults by parameter position, without the receiver. Trailing empty slots may be omitted.
    pub defaults: Vec<Option<Expr>>,
    pub requires: Vec<Expr>,
    /// The local that `result` names in `ensures`.
    pub result: Option<LocalId>,
    pub ensures: Vec<Expr>,
    pub value: Expr,
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Type,
    pub span: Span,
}

impl Expr {
    /// The variable or value that this place is a part of.
    pub fn root(&self) -> &Expr {
        let mut root = self;
        while let ExprKind::Field { value, .. } | ExprKind::Index { value, .. } = &root.kind {
            root = value;
        }
        root
    }
}

#[derive(Debug)]
pub enum Part {
    Text(Span),
    Value(Box<Expr>),
}

/// The function that a call or a function value names.
#[derive(Debug, Clone)]
pub struct Callee {
    /// A function, or the type, trait or `impl` that declares the method.
    pub item: ItemId,
    pub method: Option<u32>,
    /// For the declaring type first, then for the function.
    pub type_args: Vec<Type>,
    /// For a method of a trait: the type that implements it. Dispatch is dynamic when this is
    /// `Type::Traits`, and through the caller's method table when it is a parameter.
    pub implementer: Option<Type>,
}

#[derive(Debug)]
pub struct Arg {
    /// Position in the parameter list, without the receiver. Arguments keep the written order.
    pub param: u32,
    pub mutable: bool,
    pub value: Expr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conversion {
    IntToNum,
    /// To a value of a trait type.
    ToTrait,
    /// A plain value to a successful fallible value.
    ToOk,
    /// A fallible or union value to one with more error types.
    Widen,
}

#[derive(Debug)]
pub enum ExprKind {
    /// The text is in the span.
    Literal(Constant),
    String(Vec<Part>),
    Local(LocalId),
    Const(ItemId),
    /// The default value of a field, by its position among the fields of all variants.
    Default {
        item: ItemId,
        index: u32,
    },
    Function(Callee),
    Struct {
        item: ItemId,
        spread: Option<Box<Expr>>,
        fields: Vec<(u32, Expr)>,
    },
    Variant {
        item: ItemId,
        variant: u32,
        fields: Vec<(u32, Expr)>,
    },
    Tuple(Vec<Expr>),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Range {
        start: Box<Expr>,
        end: Box<Expr>,
        inclusive: bool,
    },
    /// The end that `items.slice(2..)` does not write: the length of the items.
    Length,
    Ok(Box<Expr>),
    /// The error has the type of one member of the union, or is a union itself.
    Err(Box<Expr>),
    Not(Box<Expr>),
    Negate(Box<Expr>),
    /// Both operands have the same type.
    Binary {
        operator: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Field {
        value: Box<Expr>,
        index: u32,
    },
    Index {
        value: Box<Expr>,
        index: Box<Expr>,
    },
    Call {
        callee: Callee,
        receiver: Option<Box<Expr>>,
        args: Vec<Arg>,
    },
    CallValue {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Convert {
        conversion: Conversion,
        value: Box<Expr>,
    },
    /// Returns the error from the function, or gives the value.
    Try(Box<Expr>),
    Closure {
        params: Vec<LocalId>,
        body: Box<Expr>,
    },
    Block {
        statements: Vec<Statement>,
        value: Option<Box<Expr>>,
    },
    If {
        condition: Box<Condition>,
        then: Box<Expr>,
        otherwise: Option<Box<Expr>>,
    },
    Match {
        value: Box<Expr>,
        /// The value is a place, and the variables of the patterns are its parts themselves.
        in_place: bool,
        arms: Vec<Arm>,
    },
    Loop(Box<Expr>),
    While {
        condition: Box<Condition>,
        body: Box<Expr>,
    },
    /// `iterate` is the implementation of `Iterate` for a type that is not built in.
    For {
        pattern: Pattern,
        values: Box<Expr>,
        iterate: Option<Named>,
        body: Box<Expr>,
    },
    Return(Option<Box<Expr>>),
    Break(Option<Box<Expr>>),
    Continue,
    /// An error that is already reported.
    Invalid,
}

#[derive(Debug)]
pub enum Condition {
    Value(Expr),
    /// `in_place` as in `Match`.
    Let {
        pattern: Pattern,
        value: Box<Expr>,
        in_place: bool,
    },
    And(Box<Condition>, Box<Condition>),
}

#[derive(Debug)]
pub enum Statement {
    Let { pattern: Pattern, value: Expr, otherwise: Option<Expr> },
    Assign { place: Expr, operator: Option<BinaryOp>, value: Expr },
    Expr(Expr),
}

#[derive(Debug)]
pub struct Arm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Debug)]
pub struct Pattern {
    pub kind: PatternKind,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug)]
pub enum PatternKind {
    Wildcard,
    Literal(Constant),
    /// Two ints; both ends belong to it.
    Range {
        start: Constant,
        end: Constant,
    },
    Binding(LocalId),
    Variant {
        variant: u32,
        fields: Vec<Pattern>,
    },
    /// All fields of a struct or tuple, in order.
    Product(Vec<Pattern>),
    Ok(Box<Pattern>),
    Err(Box<Pattern>),
    /// The member of a union at this position.
    Member {
        member: u32,
        pattern: Box<Pattern>,
    },
    Or(Vec<Pattern>),
}

pub struct TypeChanges<'a> {
    pub resolve: &'a mut dyn FnMut(&mut Type, Span),
    /// Explicit and implicit calls, function references and record literals after inference.
    pub use_site: &'a mut dyn FnMut(&Expr),
}

impl Body {
    pub fn change_types(&mut self, change: &mut TypeChanges) {
        for local in &mut self.locals {
            (change.resolve)(&mut local.ty, local.span);
        }
        let contracts = self.requires.iter_mut().chain(&mut self.ensures);
        for expr in contracts.chain(self.defaults.iter_mut().flatten()) {
            expr.change_types(change);
        }
        self.value.change_types(change);
    }
}

impl Pattern {
    fn change_types(&mut self, change: &mut TypeChanges) {
        (change.resolve)(&mut self.ty, self.span);
        match &mut self.kind {
            PatternKind::Variant { fields: inner, .. }
            | PatternKind::Product(inner)
            | PatternKind::Or(inner) => inner.iter_mut().for_each(|p| p.change_types(change)),
            PatternKind::Ok(inner)
            | PatternKind::Err(inner)
            | PatternKind::Member { pattern: inner, .. } => inner.change_types(change),
            PatternKind::Wildcard
            | PatternKind::Literal(_)
            | PatternKind::Range { .. }
            | PatternKind::Binding(_) => {}
        }
    }
}

impl Condition {
    fn change_types(&mut self, change: &mut TypeChanges) {
        match self {
            Condition::Value(value) => value.change_types(change),
            Condition::Let { pattern, value, .. } => {
                pattern.change_types(change);
                value.change_types(change);
            }
            Condition::And(left, right) => {
                left.change_types(change);
                right.change_types(change);
            }
        }
    }
}

impl Expr {
    fn change_types(&mut self, change: &mut TypeChanges) {
        (change.resolve)(&mut self.ty, self.span);
        let span = self.span;
        let callee = |callee: &mut Callee, change: &mut TypeChanges| {
            for ty in callee.type_args.iter_mut().chain(&mut callee.implementer) {
                (change.resolve)(ty, span);
            }
        };
        match &mut self.kind {
            ExprKind::Literal(_)
            | ExprKind::Local(_)
            | ExprKind::Const(_)
            | ExprKind::Default { .. }
            | ExprKind::Continue
            | ExprKind::Length
            | ExprKind::Invalid => {}
            ExprKind::Function(function) => {
                callee(function, change);
                (change.use_site)(self);
            }
            ExprKind::String(parts) => {
                for part in parts {
                    if let Part::Value(value) = part {
                        value.change_types(change);
                    }
                }
            }
            ExprKind::Struct { spread, fields, .. } => {
                spread.iter_mut().for_each(|value| value.change_types(change));
                fields.iter_mut().for_each(|(_, value)| value.change_types(change));
                (change.use_site)(self);
            }
            ExprKind::Variant { fields, .. } => {
                fields.iter_mut().for_each(|(_, value)| value.change_types(change));
                (change.use_site)(self);
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                items.iter_mut().for_each(|item| item.change_types(change));
            }
            ExprKind::Map(entries) => {
                for (key, value) in entries {
                    key.change_types(change);
                    value.change_types(change);
                }
            }
            ExprKind::Binary { operator, left, right } => {
                left.change_types(change);
                right.change_types(change);
                if matches!(
                    operator,
                    BinaryOp::Less | BinaryOp::LessEq | BinaryOp::Greater | BinaryOp::GreaterEq
                ) {
                    (change.use_site)(self);
                }
            }
            ExprKind::Range { start: left, end: right, .. }
            | ExprKind::Index { value: left, index: right } => {
                left.change_types(change);
                right.change_types(change);
            }
            ExprKind::Ok(value)
            | ExprKind::Err(value)
            | ExprKind::Not(value)
            | ExprKind::Negate(value)
            | ExprKind::Field { value, .. }
            | ExprKind::Convert { value, .. }
            | ExprKind::Try(value)
            | ExprKind::Closure { body: value, .. }
            | ExprKind::Loop(value) => value.change_types(change),
            ExprKind::Call { callee: function, receiver, args } => {
                callee(function, change);
                receiver.iter_mut().for_each(|value| value.change_types(change));
                args.iter_mut().for_each(|arg| arg.value.change_types(change));
                (change.use_site)(self);
            }
            ExprKind::CallValue { callee, args } => {
                callee.change_types(change);
                args.iter_mut().for_each(|arg| arg.change_types(change));
            }
            ExprKind::Block { statements, value } => {
                for statement in statements {
                    statement.change_types(change);
                }
                value.iter_mut().for_each(|value| value.change_types(change));
            }
            ExprKind::If { condition, then, otherwise } => {
                condition.change_types(change);
                then.change_types(change);
                otherwise.iter_mut().for_each(|value| value.change_types(change));
            }
            ExprKind::Match { value, arms, .. } => {
                value.change_types(change);
                for arm in arms {
                    arm.pattern.change_types(change);
                    arm.guard.iter_mut().for_each(|guard| guard.change_types(change));
                    arm.body.change_types(change);
                }
            }
            ExprKind::While { condition, body } => {
                condition.change_types(change);
                body.change_types(change);
            }
            ExprKind::For { pattern, values, iterate, body } => {
                pattern.change_types(change);
                values.change_types(change);
                body.change_types(change);
                if let Some(named) = iterate {
                    let mut args = named.args.to_vec();
                    args.iter_mut().for_each(|arg| (change.resolve)(arg, span));
                    named.args = args.into();
                    (change.use_site)(self);
                }
            }
            ExprKind::Return(value) | ExprKind::Break(value) => {
                value.iter_mut().for_each(|value| value.change_types(change));
            }
        }
    }
}

impl Statement {
    fn change_types(&mut self, change: &mut TypeChanges) {
        match self {
            Statement::Let { pattern, value, otherwise } => {
                pattern.change_types(change);
                value.change_types(change);
                otherwise.iter_mut().for_each(|value| value.change_types(change));
            }
            Statement::Assign { place, value, .. } => {
                place.change_types(change);
                value.change_types(change);
            }
            Statement::Expr(value) => value.change_types(change),
        }
    }
}
