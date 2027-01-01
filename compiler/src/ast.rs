//! The syntax tree. It keeps everything the formatter needs except comments, which the lexer
//! returns separately with their positions.

use crate::span::Span;

#[derive(Clone, Debug)]
pub struct Name {
    pub text: Box<str>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Path {
    pub segments: Vec<Name>,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct Module {
    pub uses: Vec<Use>,
    pub items: Vec<Item>,
}

#[derive(Debug)]
pub struct Use {
    pub path: Path,
    /// `None` imports the path itself.
    pub names: Option<Vec<Name>>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Item {
    pub attributes: Vec<Attribute>,
    pub public: bool,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum ItemKind {
    Function(Function),
    Struct(Struct),
    Enum(Enum),
    Trait(Trait),
    Impl(Impl),
    Const(Const),
    Alias(Alias),
    Test(Test),
}

#[derive(Debug)]
pub struct Attribute {
    pub path: Path,
    pub fields: Vec<FieldInit>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Function {
    pub pure: bool,
    pub name: Name,
    pub generics: Vec<Generic>,
    pub receiver: Option<Receiver>,
    pub params: Vec<Param>,
    pub result: Option<Type>,
    pub contracts: Vec<Contract>,
    /// `None` for a required trait method, and in `std` for a function of the runtime.
    pub body: Option<Block>,
}

#[derive(Debug)]
pub struct Receiver {
    pub mutable: bool,
    pub span: Span,
}

#[derive(Debug)]
pub struct Param {
    pub mutable: bool,
    pub name: Name,
    pub ty: Type,
    pub default: Option<Box<Expr>>,
}

#[derive(Debug)]
pub struct Generic {
    pub name: Name,
    pub bounds: Vec<PathType>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractKind {
    Requires,
    Ensures,
}

#[derive(Debug)]
pub struct Contract {
    pub kind: ContractKind,
    pub condition: Expr,
}

#[derive(Debug)]
pub struct Method {
    pub attributes: Vec<Attribute>,
    pub public: bool,
    pub function: Function,
    pub span: Span,
}

#[derive(Debug)]
pub struct Struct {
    pub name: Name,
    pub generics: Vec<Generic>,
    pub traits: Vec<PathType>,
    pub fields: Vec<Field>,
    pub methods: Vec<Method>,
}

#[derive(Debug)]
pub struct Field {
    pub attributes: Vec<Attribute>,
    pub public: bool,
    pub name: Name,
    pub ty: Type,
    pub default: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Enum {
    pub name: Name,
    pub generics: Vec<Generic>,
    pub traits: Vec<PathType>,
    pub variants: Vec<Variant>,
    pub methods: Vec<Method>,
}

#[derive(Debug)]
pub struct Variant {
    pub attributes: Vec<Attribute>,
    pub name: Name,
    pub data: VariantData,
    pub span: Span,
}

impl Variant {
    pub fn fields(&self) -> &[Field] {
        match &self.data {
            VariantData::Record(fields) => fields,
            _ => &[],
        }
    }
}

#[derive(Debug)]
pub enum VariantData {
    Unit,
    Tuple(Vec<Type>),
    Record(Vec<Field>),
}

#[derive(Debug)]
pub struct Trait {
    pub name: Name,
    pub generics: Vec<Generic>,
    pub parents: Vec<PathType>,
    pub methods: Vec<Method>,
}

#[derive(Debug)]
pub struct Impl {
    pub generics: Vec<Generic>,
    pub implemented: PathType,
    pub target: Type,
    pub methods: Vec<Method>,
}

#[derive(Debug)]
pub struct Const {
    pub name: Name,
    pub ty: Type,
    pub value: Expr,
}

#[derive(Debug)]
pub struct Alias {
    pub name: Name,
    pub generics: Vec<Generic>,
    pub ty: Type,
}

#[derive(Debug)]
pub struct Test {
    /// The string literal, with its quotes.
    pub name: Span,
    pub uses: Vec<Name>,
    pub body: Block,
}

#[derive(Debug)]
pub struct PathType {
    /// `Self` is a path with one segment.
    pub path: Path,
    pub args: Vec<Type>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum TypeKind {
    /// One path, or several traits joined with `&`.
    Named(Vec<PathType>),
    /// `()` is the empty tuple. `(T)` is parsed as `T`.
    Tuple(Vec<Type>),
    Function {
        params: Vec<Type>,
        result: Option<Box<Type>>,
    },
    Fallible {
        value: Box<Type>,
        errors: Vec<Type>,
    },
    /// Several errors joined with `|`, only as the target of an alias.
    Union(Vec<Type>),
}

#[derive(Debug)]
pub struct Block {
    pub statements: Vec<Statement>,
    pub value: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Statement {
    pub kind: StatementKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StatementKind {
    /// `let mut x;` shadows an existing local with a mutable copy.
    Rebind(Name),
    Let {
        mutable: bool,
        pattern: Pattern,
        ty: Option<Type>,
        value: Expr,
        otherwise: Option<Block>,
    },
    /// `operator` is `None` for `=`.
    Assign {
        place: Expr,
        operator: Option<BinaryOp>,
        value: Expr,
    },
    /// `semicolon` is false only for block-like expressions.
    Expr {
        value: Expr,
        semicolon: bool,
    },
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Literal {
    Int,
    Num,
    Float,
    RawStr,
    Bytes,
    Bool(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinaryOp {
    Or,
    And,
    Eq,
    NotEq,
    Less,
    LessEq,
    Greater,
    GreaterEq,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl BinaryOp {
    pub fn text(self) -> &'static str {
        match self {
            BinaryOp::Or => "||",
            BinaryOp::And => "&&",
            BinaryOp::Eq => "==",
            BinaryOp::NotEq => "!=",
            BinaryOp::Less => "<",
            BinaryOp::LessEq => "<=",
            BinaryOp::Greater => ">",
            BinaryOp::GreaterEq => ">=",
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Negate,
    Not,
}

#[derive(Debug)]
pub enum StringPart {
    /// Source text between interpolations; escapes are not decoded.
    Text(Span),
    Value(Expr),
}

#[derive(Debug)]
pub enum ExprKind {
    /// The text is in the expression's span.
    Literal(Literal),
    String(Vec<StringPart>),
    /// `_` in a pipe step.
    Hole,
    /// `self` and `Self` are ordinary segments. `type_args` come from `::<T>`.
    Path {
        path: Path,
        type_args: Vec<Type>,
    },
    Record {
        path: Path,
        spread: Option<Box<Expr>>,
        fields: Vec<FieldInit>,
    },
    Tuple(Vec<Expr>),
    Paren(Box<Expr>),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Unary {
        operator: UnaryOp,
        operand: Box<Expr>,
    },
    Binary {
        operator: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Range {
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        inclusive: bool,
    },
    Pipe {
        value: Box<Expr>,
        step: Box<Expr>,
    },
    Try(Box<Expr>),
    Field {
        value: Box<Expr>,
        name: Name,
    },
    TupleField {
        value: Box<Expr>,
        index: Span,
    },
    Index {
        value: Box<Expr>,
        index: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Argument>,
    },
    Method {
        value: Box<Expr>,
        name: Name,
        type_args: Vec<Type>,
        args: Vec<Argument>,
    },
    Closure {
        params: Vec<ClosureParam>,
        body: Box<Expr>,
        /// Whether the body has a `?` outside inner closures, so that a call can return an error.
        has_try: bool,
    },
    Block(Block),
    If {
        condition: Box<Condition>,
        then: Block,
        otherwise: Option<Box<Expr>>,
    },
    Match {
        value: Box<Expr>,
        /// `match mut value`: the names in the patterns are the parts of the value themselves.
        in_place: bool,
        arms: Vec<Arm>,
    },
    Loop(Block),
    While {
        condition: Box<Condition>,
        body: Block,
    },
    For {
        pattern: Pattern,
        values: Box<Expr>,
        body: Block,
    },
    Return(Option<Box<Expr>>),
    Break(Option<Box<Expr>>),
    Continue,
}

impl ExprKind {
    /// Ends with `}` and needs no semicolon as a statement.
    pub fn is_block_like(&self) -> bool {
        matches!(
            self,
            ExprKind::Block(_)
                | ExprKind::If { .. }
                | ExprKind::Match { .. }
                | ExprKind::Loop(_)
                | ExprKind::While { .. }
                | ExprKind::For { .. }
        )
    }
}

#[derive(Debug)]
pub enum Condition {
    Value(Expr),
    /// `in_place` as in `Match`.
    Let {
        pattern: Pattern,
        value: Expr,
        in_place: bool,
    },
    And(Box<Condition>, Box<Condition>),
}

#[derive(Debug)]
pub struct FieldInit {
    pub name: Name,
    /// `None` is the short form: `name` means `name: name`.
    pub value: Option<Expr>,
}

#[derive(Debug)]
pub struct Argument {
    pub name: Option<Name>,
    pub mutable: bool,
    pub value: Expr,
}

impl Argument {
    pub fn is_plain(&self) -> bool {
        self.name.is_none() && !self.mutable
    }
}

/// The pattern is a name, `_` or a tuple.
#[derive(Debug)]
pub struct ClosureParam {
    pub pattern: Pattern,
    pub ty: Option<Type>,
}

#[derive(Debug)]
pub struct Arm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

/// The first or last value of a range pattern.
#[derive(Debug)]
pub enum RangeEnd {
    /// An int, maybe with a `-`.
    Number(Span),
    /// The name of a constant.
    Const(Path),
}

impl RangeEnd {
    pub fn span(&self) -> Span {
        match self {
            Self::Number(span) => *span,
            Self::Const(path) => path.span,
        }
    }
}

#[derive(Debug)]
pub enum PatternKind {
    Wildcard,
    /// The text, with an optional `-`, is in the pattern's span.
    Literal(Literal),
    /// A string without interpolation.
    String,
    Range {
        start: RangeEnd,
        end: RangeEnd,
    },
    Binding {
        name: Name,
        ty: Option<Type>,
    },
    Path(Path),
    Tuple {
        path: Path,
        fields: Vec<Pattern>,
    },
    Record {
        path: Path,
        fields: Vec<FieldPattern>,
        rest: bool,
    },
    Group(Vec<Pattern>),
    Or(Vec<Pattern>),
}

#[derive(Debug)]
pub struct FieldPattern {
    pub name: Name,
    pub pattern: Option<Pattern>,
}
