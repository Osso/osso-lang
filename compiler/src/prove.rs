//! Proves contracts: runs a function on symbols instead of values and asks Z3 whether a panic is
//! possible.
//!
//! Every value is a term of SMT-LIB. An `int` is an exact integer and a `num` an exact real, as in
//! the language. A panic is possible when Z3 finds values that lead to it. A call of a function
//! with a contract uses only the contract, so the other function needs its own proof. Other
//! functions become a part of their caller. What this file does not know gives `Unknown`.

mod closures;
mod loops;
mod opaque;
mod solver;

use crate::analysis::Analysis;
use crate::ast::BinaryOp;
use crate::check::{BodyId, literal_key};
use crate::effect;
use crate::foreign::path_in_module;
use crate::hir::{
    self, Arg, Body, Condition, Conversion, Expr, ExprKind, LocalId, Pattern, PatternKind,
    Statement,
};
use crate::ir::{Callee, FunctionId, Native};
use crate::literal;
use crate::lower::Context;
use crate::program::Program;
use crate::signature::{Signature, TypeBody, VariantFields};
use crate::span::Span;
use crate::standard::PRELUDE;
use crate::trace::function_name;
use crate::types::{Named, Type};
use foldhash::HashMap;
use osso_runtime::code::Constant;
use osso_runtime::number;
use osso_runtime::operations::show;
use osso_runtime::value::{NONE, SOME, Value};
pub use solver::read_value;
use solver::{Answer, Query, Solver};
use std::collections::BTreeSet;

pub enum Verdict {
    /// Holds if the contracts of the functions in `Proof::uses` hold.
    Holds,
    /// Z3 found these arguments, in its own notation. They can be wrong when a contract that the
    /// function uses says too little.
    Example(Vec<String>),
    Unknown(String),
}

/// Each concrete use of a generic contract needs its own proof.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Instance {
    pub body: BodyId,
    pub types: Vec<Type>,
}

impl Instance {
    pub fn plain(body: BodyId) -> Self {
        Self { body, types: Vec::new() }
    }
}

pub struct Proof {
    pub verdict: Verdict,
    /// Functions whose contracts the proof uses. The function itself is here if it is recursive.
    pub uses: Vec<Instance>,
    /// Runtime functions whose documented behavior the proof uses.
    pub trusts: Vec<String>,
    /// The proof knows a loop only by facts that each round keeps.
    pub generalizes: bool,
    /// The proof says nothing about a `while` or `loop` that does not end.
    pub assumes_end: bool,
}

pub fn prove(
    program: &Program,
    analysis: &Analysis,
    context: &Context<'_>,
    instance: &Instance,
) -> Result<Proof, String> {
    let mut prover = Prover {
        program,
        analysis,
        context,
        solver: Solver::start()?,
        sorts: Vec::new(),
        open: 0,
        pending: Vec::new(),
        names: 0,
        record_fields: HashMap::default(),
        literal_lengths: HashMap::default(),
        literal_set_values: HashMap::default(),
        pair_literals: HashMap::default(),
        list_steps: 0,
        long_loops: Vec::new(),
        seen_numbers: BTreeSet::new(),
        opaque_functions: BTreeSet::new(),
        undecided_facts: 0,
        undecided: 0,
        generalizes: false,
        assumes_end: false,
        updates: HashMap::default(),
        slices: HashMap::default(),
        read_sources: HashMap::default(),
        resize_sources: HashMap::default(),
        position_sorts: Vec::new(),
        map_writes: HashMap::default(),
        set_writes: HashMap::default(),
        set_counts: HashMap::default(),
        map_inputs: HashMap::default(),
        query_assertions: String::new(),
        set_inputs: foldhash::HashSet::default(),
        set_views: HashMap::default(),
        read_choices: HashMap::default(),
        selected_keys: HashMap::default(),
        map_views: HashMap::default(),
        pair_views: HashMap::default(),
        reversed: HashMap::default(),
        repeated: HashMap::default(),
        reversed_literals: HashMap::default(),
        char_views: foldhash::HashSet::default(),
        callbacks: HashMap::default(),
        filters: HashMap::default(),
        projections: HashMap::default(),
        replacements: HashMap::default(),
        replacement_checks: foldhash::HashSet::default(),
        indexed_texts: foldhash::HashMap::default(),
        byte_literals: foldhash::HashMap::default(),
        named_numbers: HashMap::default(),
        float_num_payloads: HashMap::default(),
        measured_texts: foldhash::HashSet::default(),
        utf16_texts: foldhash::HashSet::default(),
        nonnegative: foldhash::HashSet::default(),
        pending_utf16: Some(Vec::new()),
        pending_prefixes: Vec::new(),
        concatenations: HashMap::default(),
        byte_views: HashMap::default(),
        split_joins: HashMap::default(),
        pending_bytes: Some(Vec::new()),
        params: Vec::new(),
        stack: vec![instance.body],
        assumes: false,
        in_closure: false,
        search_checks: None,
        in_contract: false,
        required: Vec::new(),
        functions: Vec::new(),
        uses: Vec::new(),
        trusts: Vec::new(),
    };
    let verdict = match prover.function(instance) {
        Ok(()) => Verdict::Holds,
        Err(verdict) => verdict,
    };
    Ok(Proof {
        verdict,
        uses: prover.uses,
        trusts: prover.trusts,
        generalizes: prover.generalizes,
        assumes_end: prover.assumes_end,
    })
}

type Term = String;

fn project(sort: &str, variant: usize, index: usize, value: &str) -> Term {
    format!("(f{sort}_{variant}_{index} {value})")
}

#[derive(Clone)]
struct MapView {
    map: Term,
    key_pair: Option<Type>,
    entries: bool,
}

#[derive(Clone, PartialEq)]
enum DistinctBy {
    Item,
    EntryKey(Type),
}

type PairLiteral = Vec<(Option<Value>, Term)>;

#[derive(Clone)]
struct MapWrite {
    before: Term,
    key: Term,
    /// For `remove`, the key's position before the call. A branch can skip the call.
    removed_at: Option<Term>,
}

struct SetWrite {
    before: Term,
    key: Term,
    after: Term,
    removed: bool,
}

enum Replacement {
    Item(Term),
    Range(Term),
    /// A fill has one value throughout. A loop can write a different byte at each index.
    Window {
        end: Term,
        value: Option<Term>,
    },
}
const BYTE_SEQUENCE: &str = "(Seq (Box (_ BitVec 8)))";
const INDEXED_LITERAL_BYTES: usize = 256;

#[derive(Clone)]
enum PairSource {
    List(Term),
    Bytes(Term),
    Zip(Term, Term),
    Without { pairs: Term, at: Term },
}

/// The error ends the proof.
type Step<T> = Result<T, Verdict>;

fn unknown<T>(reason: impl Into<String>) -> Step<T> {
    Err(Verdict::Unknown(reason.into()))
}

/// What is known at a point of the program.
#[derive(Clone, Default)]
struct State {
    /// All these hold here.
    path: Vec<Term>,
    locals: HashMap<LocalId, Term>,
    /// Offsets observed on this path for each (data, part) pair.
    byte_checks: HashMap<(Term, Term), ByteChecks>,
    /// Stored closures read the values at binding time, not at the call.
    captures: HashMap<LocalId, std::rc::Rc<HashMap<LocalId, Term>>>,
}

#[derive(Clone, Default)]
struct ByteChecks {
    searches: Vec<Term>,
    prefixes: Vec<Term>,
}

impl State {
    /// Z3 can lose the unchanged suffix after checking the prefix of a replacement.
    fn preserve_tail(&mut self, data: &str, changed: &str, end: &str) {
        self.path.push(format!("(= {} {})", sequence_tail(changed, end), sequence_tail(data, end)));
    }

    /// A search cannot skip a matching prefix at or after its start.
    fn check_byte_order(&mut self, data: &str, part: &str, at: &str, search: bool) {
        let checks = self.byte_checks.entry((data.into(), part.into())).or_default();
        let (seen, others) = if search {
            (&mut checks.searches, &checks.prefixes)
        } else {
            (&mut checks.prefixes, &checks.searches)
        };
        if seen.iter().any(|offset| offset == at) {
            return;
        }
        seen.push(at.into());
        for other in others {
            let (start, candidate) =
                if search { (at, other.as_str()) } else { (other.as_str(), at) };
            let matches = bytes_match_at(data, part, candidate);
            self.path.push(format!(
                "(=> (and (<= {start} {candidate}) {matches}) (<= {start} (seq.indexof {data} {part} {start}) {candidate}))"
            ));
        }
    }
}

enum Exit<T> {
    Value(T),
    /// The function returns.
    Return(Term),
    Break(Term),
    Continue,
}

impl Exit<Term> {
    fn function_value(self) -> Term {
        match self {
            Self::Value(value) | Self::Return(value) => value,
            Self::Break(_) | Self::Continue => unreachable!("loop control cannot leave its body"),
        }
    }
}

/// The ways through a part of the program. Exactly one is taken, or none after a panic.
type Flows<T> = Vec<(State, Exit<T>)>;

/// Evaluate in source order before placing arguments in parameter order. Omitted defaults stay None.
fn parameter_order<T: Default + Clone>(
    args: &[Arg],
    values: impl Iterator<Item = T>,
    count: usize,
) -> Vec<T> {
    let mut ordered = vec![T::default(); count];
    for (arg, value) in args.iter().zip(values) {
        ordered[arg.param as usize] = value;
    }
    ordered
}

struct MutableArgument<'a> {
    slot: usize,
    place: &'a Expr,
    indices: std::ops::Range<usize>,
}

/// Values and place indices run in written order. Only then can we read the places.
#[derive(Default)]
struct CallInputs<'a> {
    expressions: Vec<&'a Expr>,
    values: Vec<(usize, usize)>,
    places: Vec<MutableArgument<'a>>,
    roots: foldhash::HashSet<LocalId>,
}

impl<'a> CallInputs<'a> {
    fn push(&mut self, slot: usize, mutable: bool, value: &'a Expr) -> Step<()> {
        let start = self.expressions.len();
        if !mutable {
            self.values.push((slot, start));
            self.expressions.push(value);
            return Ok(());
        }
        let root = indexes(value, &mut self.expressions);
        if !self.roots.insert(root) {
            return unknown("two mutable arguments have the same base variable");
        }
        self.places.push(MutableArgument {
            slot,
            place: value,
            indices: start..self.expressions.len(),
        });
        Ok(())
    }
}

/// Evaluates what follows a condition that holds or does not hold.
type Side<'s, S> = &'s mut dyn FnMut(&mut S, State, bool) -> Step<Flows<Term>>;

const IN_PLACE: &str = "it changes a part of a value with `match mut` or `= mut`";
const MAX_FLOWS: usize = 200;
/// Each takes half a second.
const MAX_UNDECIDED: usize = 100;
const TOO_MANY_PATHS: &str = "the function has too many paths";

#[derive(Clone, Copy)]
struct Frame<'a> {
    id: BodyId,
    body: &'a Body,
    source: &'a str,
    /// The types for the type parameters.
    types: &'a [Type],
    /// A closure shares its enclosing body but has its own return type for `?`.
    closure_result: Option<&'a Type>,
}

/// A place in the source, for a message.
#[derive(Clone, Copy)]
struct Site<'a> {
    frame: Frame<'a>,
    span: Span,
}

/// How SMT-LIB sees a type.
enum Kind {
    Bool,
    Int,
    Num,
    Float,
    Str,
    Bytes,
    List(Type),
    /// A sequence of members, possibly repeated. Only membership and emptiness observe it.
    Set(Type),
    /// A sequence of entry tuples. Map equality ignores their order, so it is not sequence equality.
    Map(Type),
    /// The types of the fields of each variant.
    Data(Vec<Vec<Type>>),
}

struct Prover<'a> {
    program: &'a Program,
    analysis: &'a Analysis,
    context: &'a Context<'a>,
    solver: Solver,
    /// The names of the sorts for types with data.
    sorts: Vec<(Type, String)>,
    /// The nesting of the sorts that are being declared.
    open: usize,
    /// Declarations that can refer to each other.
    pending: Vec<(String, String)>,
    names: usize,
    /// Fields of constructed tuples and structs, including snapshots after writes.
    record_fields: HashMap<Term, Vec<Term>>,
    /// Exact lengths of list literals and their aliases, for ordered folds.
    literal_lengths: HashMap<Term, usize>,
    /// First-insertion order for lists whose keys are all known at compile time.
    literal_set_values: HashMap<Term, Term>,
    /// The evaluated pairs of a list literal, before any later writes to its local.
    pair_literals: HashMap<Term, PairLiteral>,
    list_steps: usize,
    /// Loops with too many rounds to follow each one.
    long_loops: Vec<(BodyId, Span)>,
    /// Whole numbers written in the code that the current loop runs.
    seen_numbers: BTreeSet<i64>,
    /// The functions of `opaque.rs` that the solver has.
    opaque_functions: BTreeSet<&'static str>,
    /// Questions about loop facts without an answer.
    undecided_facts: usize,
    /// All brief questions without an answer.
    undecided: usize,
    generalizes: bool,
    assumes_end: bool,
    /// Length-preserving writes: the old sequence, the start and the replacement.
    updates: HashMap<Term, (Term, Term, Replacement)>,
    /// A checked slice and its starting position in the source sequence.
    slices: HashMap<Term, (Term, Term)>,
    /// An observation after a list mutation also observes the original list at that index.
    read_sources: HashMap<Term, Term>,
    /// Last indexed or range write before a run of pushes and pops.
    resize_sources: HashMap<Term, Term>,
    /// Entry sorts with a declared key position function.
    position_sorts: Vec<String>,
    /// The only key that may have changed since the previous map.
    map_writes: HashMap<Term, MapWrite>,
    /// Only direct set parameters start as ordered, duplicate-free input rows.
    set_inputs: foldhash::HashSet<Term>,
    /// Values list to the set type and receiver term at the time of the call.
    set_views: HashMap<Term, (Type, Term)>,
    /// Condition and original list terms for reads through a choice of edited views.
    read_choices: HashMap<Term, (Term, Term, Term)>,
    /// A uniqueness guarantee shared by both alternatives, not just a possible source.
    selected_keys: HashMap<Term, DistinctBy>,
    /// Writes grouped by set type, including writes through possibly equal indices.
    set_writes: HashMap<Type, Vec<SetWrite>>,
    /// A function from each set representation to its number of distinct members.
    set_counts: HashMap<Type, String>,
    /// Pair list snapshots for lookups after Map::from.
    map_inputs: HashMap<Term, Term>,
    /// Permanent facts after a map write, asserted inside each query scope.
    query_assertions: String,
    /// A view's map snapshot and, for observable keys, the entry type.
    map_views: HashMap<Term, MapView>,
    /// Source sequences at the time of `enumerate` or `zip`, and the resulting pair type.
    pair_views: HashMap<Term, (PairSource, Type)>,
    /// Reversed list to its source at the time of the call.
    reversed: HashMap<Term, Term>,
    /// The result for a list or bytes, its length when a path knows it, and a count that is not a
    /// small number. Another path can know another length, so it needs its own result.
    repeated: HashMap<(Term, Option<usize>, Term), Term>,
    /// Exact reverse of a literal, separate from the source links used by length lookup.
    reversed_literals: HashMap<Term, Term>,
    /// Lists of Unicode scalars whose empty join is their source text.
    char_views: foldhash::HashSet<Term>,
    /// Immutable bindings have one initializer per body, independent of the path.
    /// Keep it unspecialized until the callback runs in its current frame.
    callbacks: HashMap<(BodyId, LocalId), &'a Expr>,
    /// A filtered list has a value if its source has it and the predicate accepts it.
    filters: HashMap<Term, (Term, closures::ItemValue)>,
    /// Projected lists that may later serve as membership keys.
    projections: HashMap<Term, closures::Projection>,
    /// Replacement result to source, pattern and replacement text.
    replacements: HashMap<Term, (Term, Term, Term)>,
    replacement_checks: foldhash::HashSet<Term>,
    indexed_texts: foldhash::HashMap<Term, std::rc::Rc<str>>,
    byte_literals: foldhash::HashMap<Term, std::rc::Rc<[u8]>>,
    named_numbers: HashMap<Term, Value>,
    /// Binary64 results for exact payloads of `float::to_num` and their conditional selections.
    float_num_payloads: HashMap<Term, Term>,
    /// Byte bounds, ASCII equivalence and UTF-16 endpoints are unconditional.
    measured_texts: foldhash::HashSet<Term>,
    /// Texts with observed UTF-16 conversions. Order only the offsets a proof compares.
    utf16_texts: foldhash::HashSet<Term>,
    /// Unconditional integer bounds retained through aliases and addition.
    nonnegative: foldhash::HashSet<Term>,
    /// Unrelated length facts can stall quantified list proofs in Z3.
    pending_utf16: Option<Vec<Term>>,
    /// Only list order needs these. Direct comparisons check the two operands themselves.
    pending_prefixes: Vec<Term>,
    concatenations: HashMap<Term, (Term, Term)>,
    /// A conversion and its aliases have the same text source. A write makes a new term.
    byte_views: HashMap<Term, Term>,
    /// A callback keeps its return term but not its local split facts.
    split_joins: HashMap<Term, Term>,
    /// Delay literal byte sequences until an operation needs them. Then emit new ones immediately.
    pending_bytes: Option<Vec<(Term, Box<str>)>>,
    params: Vec<Term>,
    /// The functions that are being executed.
    stack: Vec<BodyId>,
    /// In a contract that another proof establishes, so its conditions are facts.
    assumes: bool,
    /// In a closure, whose terms contain the name of its item. A new name for a part of such a term
    /// would mean one item, not each of them.
    in_closure: bool,
    /// Panic paths in a search predicate, until we know which items it visits.
    search_checks: Option<Vec<(Vec<Term>, Site<'a>)>>,
    /// In a contract. A call there gives no facts, because the contract could then prove itself.
    in_contract: bool,
    /// The functions whose `requires` is being checked.
    required: Vec<BodyId>,
    /// The names of pure functions with a contract, for each list of types.
    functions: Vec<(BodyId, Vec<Type>, String)>,
    uses: Vec<Instance>,
    trusts: Vec<String>,
}

fn all(terms: &[Term]) -> Term {
    match terms {
        [] => "true".into(),
        [one] => one.clone(),
        _ => format!("(and {})", terms.join(" ")),
    }
}

fn bool_before(a: &str, b: &str) -> Term {
    format!("(bool_before {a} {b})")
}

fn text_before(a: &str, b: &str) -> Term {
    format!("(text_before {a} {b})")
}

fn ordered_comparison(
    operator: BinaryOp,
    (less, greater): (Term, Term),
    site: Site<'_>,
) -> Step<Term> {
    Ok(match operator {
        BinaryOp::Less => less,
        BinaryOp::Greater => greater,
        BinaryOp::LessEq => format!("(not {greater})"),
        BinaryOp::GreaterEq => format!("(not {less})"),
        _ => return unknown_operator(site),
    })
}

fn numeric_operator(operator: BinaryOp, kind: &Kind, site: Site<'_>) -> Step<&'static str> {
    let (exact, float) = match operator {
        BinaryOp::Add => ("+", "fp.add RNE"),
        BinaryOp::Sub => ("-", "fp.sub RNE"),
        BinaryOp::Mul => ("*", "fp.mul RNE"),
        BinaryOp::Div if matches!(kind, Kind::Float) => return Ok("fp.div RNE"),
        BinaryOp::Less => ("<", "fp.lt"),
        BinaryOp::LessEq => ("<=", "fp.leq"),
        BinaryOp::Greater => (">", "fp.gt"),
        BinaryOp::GreaterEq => (">=", "fp.geq"),
        _ => return unknown_operator(site),
    };
    Ok(if matches!(kind, Kind::Float) { float } else { exact })
}

fn unknown_operator<T>(site: Site<'_>) -> Step<T> {
    unknown(format!("`prove` does not know `{}`", site.span.text(site.frame.source)))
}

fn division_term(operator: BinaryOp, is_int: bool, a: &str, b: &str) -> Term {
    match (operator, is_int) {
        (BinaryOp::Rem, true) => floor_remainder(a, b),
        (BinaryOp::Rem, false) => format!("(- {a} (* {b} (to_real (to_int (/ {a} {b})))))"),
        (_, true) => format!("(/ (to_real {a}) (to_real {b}))"),
        (_, false) => format!("(/ {a} {b})"),
    }
}

fn utf16_order(text: &str, a: &str, b: &str) -> Term {
    format!(
        "(=> (and (>= (char_index {text} {a}) 0) (>= (char_index {text} {b}) 0))
            (= (< {a} {b}) (< (utf16_index {text} {a}) (utf16_index {text} {b}))))"
    )
}

fn number_term(text: &str, is_num: bool) -> Term {
    numeric_term(&number::parse_num(text).expect("the lexer checked the number"), is_num)
}

fn numeric_term(value: &Value, is_num: bool) -> Term {
    let value = show(value);
    let (sign, digits) = value.strip_prefix('-').map_or(("", &*value), |digits| ("-", digits));
    let term = match digits.split_once('/') {
        Some((top, bottom)) => format!("(/ {top}.0 {bottom}.0)"),
        // The language can show an exact decimal.
        None if is_num && !digits.contains('.') => format!("{digits}.0"),
        None => digits.to_string(),
    };
    if sign.is_empty() { term } else { format!("(- {term})") }
}

/// A run of set bits selects the difference of two low-bit remainders.
/// Positive moduli give the same bits for negative and nonnegative inputs.
fn masked_bits(mut mask: u64) -> Term {
    let mut runs = Vec::new();
    while mask != 0 {
        let start = mask.trailing_zeros();
        let end = start + (mask >> start).trailing_ones();
        let high = 1u128 << end;
        let low = 1u128 << start;
        runs.push(format!("(- (mod x {high}) (mod x {low}))"));
        mask -= (high - low) as u64;
    }
    match runs.len() {
        0 => "0".into(),
        1 => runs.pop().unwrap(),
        _ => format!("(+ {})", runs.join(" ")),
    }
}

fn bit_operation(path: &str, a: &str, b: &str, state: &State) -> Step<Term> {
    let select = |(value, mask)| {
        let n = closures::known_integer(mask, state)?.as_wide()?;
        let bits = u64::try_from(if n < 0 { !n } else { n }).ok()?;
        Some((value, mask, bits, n < 0))
    };
    let Some((value, mask, bits, inverted)) = [(a, b), (b, a)].into_iter().find_map(select) else {
        return unknown(format!(
            "`prove` needs a known 64-bit mask or its complement for `{path}`"
        ));
    };
    let selected = masked_bits(bits);
    let shared = if inverted { format!("(- x {selected})") } else { selected };
    let result = match path {
        "int::bit_and" => shared,
        "int::bit_or" => format!("(- (+ x {mask}) {shared})"),
        "int::bit_xor" => format!("(- (+ x {mask}) (* 2 {shared}))"),
        _ => unreachable!("a bit operation"),
    };
    Ok(format!("(let ((x {value})) {result})"))
}

const POWER_LIMIT: usize = 64;
// A fixed binary scale needs one numeral, not a product or a case per exponent.
const BINARY_POWER_LIMIT: usize = 4096;

fn known_power(count: &str, state: &State) -> Option<usize> {
    usize::try_from(closures::known_integer(count, state)?.as_small()?).ok()
}

/// Choose between the floor and its successor. The tie condition can use `x` and `low`.
fn nearest_integer(value: &str, round_up_at_half: &str) -> Term {
    format!(
        "(let ((x {value})) (let ((low (to_int x))) \
         (let ((part (- x (to_real low)))) \
         (ite (or (> part 0.5) (and (= part 0.5) {round_up_at_half})) (+ low 1) low))))"
    )
}

fn text_term(text: &str) -> Step<Term> {
    let mut term = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => term.push_str("\"\""),
            ' '..='~' if c != '\\' => term.push(c),
            // Z3 has no larger characters.
            _ if c as u32 > 0x2ffff => return unknown(format!("the solver has no character {c}")),
            _ => term += &format!("\\u{{{:x}}}", c as u32),
        }
    }
    Ok(term + "\"")
}

const POSITIVE_FLOAT_ZERO: &str = "(_ +zero 11 53)";
const NEGATIVE_FLOAT_ZERO: &str = "(_ -zero 11 53)";

fn float_is_finite(value: &str) -> Term {
    format!("(not (or (fp.isNaN {value}) (fp.isInfinite {value})))")
}

fn float_term(bits: u64) -> Term {
    let sign = bits >> 63;
    let (exponent, digits) = (bits >> 52 & 0x7ff, bits & ((1 << 52) - 1));
    if exponent == 0 && digits == 0 {
        return if sign == 0 { POSITIVE_FLOAT_ZERO } else { NEGATIVE_FLOAT_ZERO }.into();
    }
    format!("(fp #b{sign} #b{exponent:011b} #b{digits:052b})")
}

fn negate_float(value: &str) -> Term {
    match value {
        POSITIVE_FLOAT_ZERO => NEGATIVE_FLOAT_ZERO.into(),
        NEGATIVE_FLOAT_ZERO => POSITIVE_FLOAT_ZERO.into(),
        _ => format!("(fp.neg {value})"),
    }
}

fn float_equality(a: &str, b: &str) -> Term {
    match (a, b) {
        (POSITIVE_FLOAT_ZERO | NEGATIVE_FLOAT_ZERO, value)
        | (value, POSITIVE_FLOAT_ZERO | NEGATIVE_FLOAT_ZERO) => format!("(fp.isZero {value})"),
        _ => format!("(fp.eq {a} {b})"),
    }
}

impl<'a> Prover<'a> {
    fn bind_parameters(&mut self, frame: Frame<'a>) -> Step<State> {
        let mut state = State::default();
        for param in &frame.body.params {
            let ty = self.ty(frame, &frame.body.locals[param.0 as usize].ty);
            let value = self.symbol(&ty)?;
            self.bound_key_input(&ty, &value, &mut state)?;
            self.params.push(value.clone());
            state.locals.insert(*param, value);
        }
        Ok(state)
    }

    fn function(&mut self, instance: &'a Instance) -> Step<()> {
        let frame = self.frame(instance.body, &instance.types)?;
        let inputs = self.bind_parameters(frame)?;
        let state = self.assume_contracts(frame, &frame.body.requires, inputs)?;
        if !self.has_length_witness(frame) && !self.may_reach(&state)? {
            return unknown("no input meets `requires`");
        }
        for (mut state, exit) in self.eval(frame, &frame.body.value, state)? {
            let value = exit.function_value();
            if let Some(result) = frame.body.result {
                state.locals.insert(result, value);
            }
            for condition in &frame.body.ensures {
                let (next, holds) = self.contract(frame, condition, state)?;
                state = next;
                self.require(&mut state, holds, Site { frame, span: condition.span })?;
            }
        }
        Ok(())
    }

    /// Maps and sets can contain each key only once. Count combinations of finite fields per variant.
    fn finite_size(&self, ty: &Type, sizes: &mut HashMap<Type, Option<u64>>) -> Option<u64> {
        if let Some(size) = sizes.get(ty) {
            return *size;
        }
        let variants = match self.kind(ty).ok()? {
            Kind::Bool => return Some(2),
            Kind::Data(variants) => variants,
            _ => return None,
        };
        // The sort is already declared. A recursive reference has no known finite bound.
        sizes.insert(ty.clone(), None);
        let mut total = 0u64;
        for fields in variants {
            let mut combinations = 1u64;
            for field in fields {
                combinations = combinations.checked_mul(self.finite_size(&field, sizes)?)?;
            }
            total = total.checked_add(combinations)?;
        }
        sizes.insert(ty.clone(), Some(total));
        Some(total)
    }

    /// ASCII text, zero bytes or zero integers witness the length. The body
    /// still sees an arbitrary input, not that particular witness.
    fn has_length_witness(&self, frame: Frame) -> bool {
        let ([param], [condition]) = (&frame.body.params[..], &frame.body.requires[..]) else {
            return false;
        };
        let ExprKind::Binary { operator: BinaryOp::Eq, left, right } = &condition.kind else {
            return false;
        };
        let (call, length) = match (&left.kind, &right.kind) {
            (call, ExprKind::Literal(Constant::Number(n)))
            | (ExprKind::Literal(Constant::Number(n)), call) => (call, n),
            _ => return false,
        };
        let ExprKind::Call { callee, receiver: Some(receiver), .. } = call else {
            return false;
        };
        let Callee::Native(native) = self.context.callee(&self.specialize(frame, callee)) else {
            return false;
        };
        if !matches!(receiver.kind, ExprKind::Local(local) if local == *param) {
            return false;
        }
        let Ok(count) = length.parse::<usize>() else { return false };
        let path = path_in_module(&self.analysis.signatures, native.item, native.method);
        match path.as_str() {
            "str::byte_len" | "bytes::len" => count <= isize::MAX as usize,
            "List::len" => {
                let ty = self.ty(frame, &receiver.ty);
                matches!(self.kind(&ty), Ok(Kind::List(item)) if matches!(self.kind(&item), Ok(Kind::Int)))
                    && count <= isize::MAX as usize / size_of::<Value>()
            }
            _ => false,
        }
    }

    fn frame(&self, id: BodyId, types: &'a [Type]) -> Step<Frame<'a>> {
        let Some(body) = self.analysis.body(id) else {
            return unknown("a function has no body");
        };
        let source = &self.program.module(id.item.module).source.text;
        Ok(Frame { id, body, source, types, closure_result: None })
    }

    fn name_of(&self, id: BodyId) -> String {
        function_name(FunctionId::Body(id), id, &self.analysis.signatures)
    }

    // Z3

    fn tell(&mut self, command: &str) -> Step<()> {
        // Z3 5.3.3 can stall in `push`, outside the query timeout, when it processes
        // assertions about updated map sequences. Keep declarations in the outer scope.
        if !self.map_writes.is_empty() && command.starts_with("(assert ") {
            self.query_assertions.push_str(command);
            self.query_assertions.push('\n');
            return Ok(());
        }
        self.solver.tell(command).map_err(Verdict::Unknown)
    }

    fn may_reach(&mut self, state: &State) -> Step<bool> {
        self.possible(&state.path)
    }

    fn possible(&mut self, facts: &[Term]) -> Step<bool> {
        Ok(!matches!(self.probe(facts, Query::Fresh)?, Answer::Impossible))
    }

    /// Keeping a path without an answer is sound.
    fn refuted_soon(&mut self, state: &State) -> Step<bool> {
        Ok(matches!(self.probe(&state.path, Query::Brief)?, Answer::Impossible))
    }

    fn probe(&mut self, facts: &[Term], query: Query) -> Step<Answer> {
        let answer = self.ask(facts, query)?;
        if let Answer::Possible = answer {
            self.tell("(pop)")?;
        }
        Ok(answer)
    }

    /// A model supplies a candidate, not a bound. Rule out every other size before unrolling.
    fn unique_count(&mut self, term: &str, state: &State) -> Step<Option<usize>> {
        let size = self.unused_name();
        self.tell(&format!("(define-fun {size} () Int {term})"))?;
        if !matches!(self.ask(&state.path, Query::Fresh)?, Answer::Possible) {
            return Ok(None);
        }
        let value = self.solver.value(&size).map_err(Verdict::Unknown)?;
        self.tell("(pop)")?;
        let Ok(count) = value.parse::<usize>() else { return Ok(None) };
        let mut facts = state.path.clone();
        facts.push(format!("(distinct {size} {count})"));
        Ok((!self.possible(&facts)?).then_some(count))
    }

    fn ask(&mut self, facts: &[Term], query: Query) -> Step<Answer> {
        self.tell("(push)")?;
        if !self.query_assertions.is_empty() {
            self.solver.tell(&self.query_assertions).map_err(Verdict::Unknown)?;
        }
        for fact in facts {
            self.solver.tell(&format!("(assert {fact})")).map_err(Verdict::Unknown)?;
        }
        let answer = self.solver.check(query).map_err(Verdict::Unknown)?;
        if let Answer::Possible = answer {
            // The caller can still read the values, and ends the question itself.
            return Ok(answer);
        }
        self.tell("(pop)")?;
        if matches!((&answer, query), (Answer::Unknown, Query::Brief)) {
            self.undecided += 1;
            if self.generalizes && self.undecided > MAX_UNDECIDED {
                return unknown("the solver cannot decide too many questions about its loops");
            }
        }
        Ok(answer)
    }

    /// A panic follows when `goal` is false. After this, `goal` is a fact.
    fn require(&mut self, state: &mut State, goal: Term, site: Site<'a>) -> Step<()> {
        if goal == "true" {
            return Ok(());
        }
        if !self.assumes {
            let mut facts = state.path.clone();
            facts.push(format!("(not {goal})"));
            self.check_panic(facts, site)?;
        }
        state.path.push(goal);
        Ok(())
    }

    fn check_panic(&mut self, facts: Vec<Term>, site: Site<'a>) -> Step<()> {
        if let Some(checks) = &mut self.search_checks {
            checks.push((facts, site));
            return Ok(());
        }
        // Incremental search can time out on the sequence extracts of even a few map writes.
        let query = if self.map_writes.is_empty() { Query::Incremental } else { Query::Fresh };
        match self.ask(&facts, query)? {
            Answer::Impossible => Ok(()),
            Answer::Possible => {
                let params = self.params.clone();
                let values = params.iter().map(|param| self.solver.value(param));
                let values = values.collect::<Result<_, _>>().map_err(Verdict::Unknown)?;
                Err(Verdict::Example(values))
            }
            Answer::Unknown => {
                unknown(format!("the solver cannot decide {}", self.place_text(site)))
            }
        }
    }

    fn place_text(&self, Site { frame, span }: Site) -> String {
        let source = &self.program.module(frame.id.item.module).source;
        let line = self.program.line_number(frame.id.item.module, span.start);
        format!("`{}` at {}:{line}", span.text(frame.source), source.file.display())
    }

    fn unused_name(&mut self) -> String {
        self.names += 1;
        format!("v{}", self.names)
    }

    fn trust(&mut self, path: &str) {
        if !self.trusts.iter().any(|known| known == path) {
            self.trusts.push(path.into());
        }
    }

    /// A new constant for a value that a call gives.
    fn symbol(&mut self, ty: &Type) -> Step<Term> {
        self.symbol_allowed()?;
        self.declare(ty)
    }

    fn symbol_allowed(&self) -> Step<()> {
        if self.in_closure {
            return unknown("`prove` knows only part of a result needed to evaluate the callback");
        }
        Ok(())
    }

    /// A new constant that can have any value.
    fn declare(&mut self, ty: &Type) -> Step<Term> {
        let sort = self.sort(ty)?;
        let name = self.unused_name();
        self.tell(&format!("(declare-const {name} {sort})"))?;
        Ok(name)
    }

    /// Gives a long term a name, because the program can use the value many times.
    fn short(&mut self, term: Term, ty: &Type) -> Step<Term> {
        if term.len() < 40 { Ok(term) } else { self.define(term, ty) }
    }

    fn define(&mut self, term: Term, ty: &Type) -> Step<Term> {
        if self.in_closure {
            return Ok(term);
        }
        let sort = self.sort(ty)?;
        let name = self.unused_name();
        self.tell(&format!("(define-fun {name} () {sort} {term})"))?;
        if matches!(sort.as_str(), "Real" | "Int")
            && let Some(value) = self.exact_number(&term)
        {
            self.named_numbers.insert(name.clone(), value);
        }
        if let Some(rounded) = self.float_num_payloads.get(&term).cloned() {
            // A shared rational selection must also share its rounded expression.
            let float = self.unused_name();
            self.tell(&format!("(define-fun {float} () Float64 {rounded})"))?;
            self.float_num_payloads.insert(name.clone(), float);
        }
        if let Some(choice) = self.read_choices.get(&term).cloned() {
            self.read_choices.insert(name.clone(), choice);
        }
        if let Some(keys) = self.selected_keys.get(&term).cloned() {
            self.selected_keys.insert(name.clone(), keys);
        }
        if let Some(parts) = self.concatenations.get(&term).cloned() {
            self.concatenations.insert(name.clone(), parts);
        }
        if let Some(source) = self.slices.get(&term).cloned() {
            self.slices.insert(name.clone(), source);
        }
        if let Some(text) = self.indexed_texts.get(&term).cloned() {
            self.indexed_texts.insert(name.clone(), text);
        }
        if let Some(data) = self.byte_literals.get(&term).cloned() {
            self.byte_literals.insert(name.clone(), data);
        }
        if let Some(&length) = self.literal_lengths.get(&term) {
            self.literal_lengths.insert(name.clone(), length);
        }
        if let Some(reverse) = self.reversed_literals.get(&term).cloned() {
            self.reversed_literals.insert(name.clone(), reverse);
        }
        if let Some(values) = self.literal_set_values.get(&term).cloned() {
            self.literal_set_values.insert(name.clone(), values);
        }
        if let Some(text) = self.byte_views.get(&term).cloned() {
            self.byte_views.insert(name.clone(), text);
        }
        if self.nonnegative.contains(&term) {
            self.nonnegative.insert(name.clone());
        }
        if self.char_views.contains(&term) {
            self.char_views.insert(name.clone());
        }
        Ok(name)
    }

    // Lists

    fn pair_view(&mut self, source: PairSource, ty: &Type, state: &mut State) -> Step<Term> {
        let Kind::List(pair) = self.kind(ty)? else { unreachable!("a list of pairs") };
        let view = self.symbol(ty)?;
        let count = |items: &str| self.fold_length(items, state);
        let length = match &source {
            PairSource::List(items) | PairSource::Bytes(items) => {
                count(items).map_or_else(|| self.length(items), |n| n.to_string())
            }
            PairSource::Without { .. } => unreachable!("a filter creates this view"),
            PairSource::Zip(left, right) => {
                let (a, b) = (self.length(left), self.length(right));
                match (count(left), count(right)) {
                    (Some(x), Some(y)) => x.min(y).to_string(),
                    _ => format!("(ite (<= {a} {b}) {a} {b})"),
                }
            }
        };
        state.path.push(format!("(= (seq.len {view}) {length})"));
        self.pair_views.insert(view.clone(), (source, pair));
        Ok(view)
    }

    /// Z3 often cannot decide what a changed list has at an index, so this looks at the change.
    fn item(&self, list: &str, index: &str) -> Term {
        self.read_update(list, index, &mut 64)
    }

    /// A copy can refer to the same history on both sides. Bound the expansion per read.
    fn read_update(&self, list: &str, index: &str, remaining: &mut usize) -> Term {
        if *remaining == 0 {
            return item_at(list, index);
        }
        *remaining -= 1;
        if let Some((source, start)) = self.slices.get(list) {
            return self.read_update(source, &format!("(+ {start} {index})"), remaining);
        }
        let Some((old, at, replacement)) = self.updates.get(list) else {
            return item_at(list, index);
        };
        let (inside, value) = match replacement {
            Replacement::Item(item) if at == index => return item.clone(),
            Replacement::Item(item) => (format!("(= {index} {at})"), item.clone()),
            Replacement::Window { end, value } => {
                let inside = format!("(and (<= {at} {index}) (< {index} {end}))");
                (inside, value.clone().unwrap_or_else(|| item_at(list, index)))
            }
            Replacement::Range(part) => {
                let offset = format!("(- {index} {at})");
                (self.has_index(part, &offset), self.read_update(part, &offset, remaining))
            }
        };
        format!("(ite {inside} {value} {})", self.read_update(old, index, remaining))
    }

    fn record_literal_reversal(&mut self, list: &str, sort: &str, values: &[Term]) {
        let reverse = sequence(sort, values.iter().rev().map(|value| one_item(value)));
        self.literal_lengths.insert(reverse.clone(), values.len());
        self.reversed_literals.insert(reverse.clone(), list.into());
        self.reversed_literals.insert(list.into(), reverse);
    }

    fn known_reverse(&self, list: &str, state: &State) -> Option<Term> {
        let lookup = |term: &str| {
            self.reversed.get(term).or_else(|| self.reversed_literals.get(term)).cloned()
        };
        lookup(list).or_else(|| closures::equated_value(list, state, lookup))
    }

    /// Avoid a quantified mirror relation for every unread index.
    fn compared_reverse(&self, view: &str, other: &str, state: &mut State) {
        if !self.reversed.is_empty()
            && let Some(items) = self.reversed_literals.get(other)
            && let Some(source) = self.known_reverse(view, state)
        {
            state.path.push(format!("(=> (= {view} {other}) (= {source} {items}))"));
        }
    }

    fn reverse_list(&mut self, list: &str, ty: &Type, state: &mut State) -> Step<Term> {
        if let Some(source) = self.known_reverse(list, state) {
            return Ok(source);
        }
        self.symbol_allowed()?;
        // Reversing the same list again gives the same rows.
        let known = self.reversed.iter().find(|(_, source)| *source == list);
        let view = match known.map(|(view, _)| view.clone()) {
            Some(view) => view,
            None => self.symbol(ty)?,
        };
        state.path.push(format!("(= (seq.len {view}) {})", self.length(list)));
        self.reversed.insert(view.clone(), list.into());
        Ok(view)
    }

    fn repeat_items(
        &mut self,
        list: &str,
        count: &str,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let length = self.fold_length(list, state);
        if let Ok(times) = count.parse::<usize>()
            && let Some(copies) = self.small_repeat(list, times, length, ty)?
        {
            return Ok(copies);
        }
        self.symbol_allowed()?;
        let key = (list.to_owned(), length, count.to_owned());
        let copies = match self.repeated.get(&key) {
            Some(copies) => copies.clone(),
            None => self.symbol(ty)?,
        };
        let times = format!("(ite (< {count} 0) 0 {count})");
        let size = match length {
            Some(1) => times,
            Some(length) => format!("(* {length} {times})"),
            None => format!("(* {} {times})", self.length(list)),
        };
        state.path.push(format!("(= (seq.len {copies}) {size})"));
        if length == Some(1) {
            let (_, item) = self.list_read(list, "0", state)?;
            self.record_copies(&copies, &size, item, ty, state)?;
        }
        self.repeated.insert(key, copies.clone());
        Ok(copies)
    }

    /// A literal, which all rules for literals know.
    fn small_repeat(
        &mut self,
        list: &str,
        times: usize,
        length: Option<usize>,
        ty: &Type,
    ) -> Step<Option<Term>> {
        let size = length.unwrap_or(1).saturating_mul(times);
        if let Some(data) = self.known_bytes(list)
            && size <= INDEXED_LITERAL_BYTES
        {
            return self.constant(&Constant::Bytes(data.repeat(times).into()), ty).map(Some);
        }
        if size.max(times) > closures::STEP_LIMIT {
            return Ok(None);
        }
        let copies = sequence(&self.sort(ty)?, std::iter::repeat_n(list.to_owned(), times));
        if let Some(length) = length {
            self.literal_lengths.insert(copies.clone(), length * times);
        }
        self.define(copies, ty).map(Some)
    }

    /// Reads follow the same history as after a `fill` of all items.
    fn record_copies(
        &mut self,
        copies: &str,
        size: &str,
        item: Term,
        ty: &Type,
        state: &mut State,
    ) -> Step<()> {
        let before = match self.updates.get(copies) {
            Some((before, ..)) => before.clone(),
            None => self.symbol(ty)?,
        };
        state.path.push(format!("(= (seq.len {before}) {size})"));
        let window = Replacement::Window { end: size.into(), value: Some(item) };
        self.updates.insert(copies.into(), (before, "0".into(), window));
        Ok(())
    }

    fn length_source<'b>(&'b self, mut list: &'b str) -> &'b str {
        while let Some(source) =
            self.updates.get(list).map(|(old, ..)| old).or_else(|| self.reversed.get(list))
        {
            list = source;
        }
        list
    }

    fn length(&self, list: &str) -> Term {
        let source = self.length_source(list);
        match self.byte_views.get(source) {
            Some(text) => format!("(byte_len {text})"),
            None => format!("(seq.len {source})"),
        }
    }

    fn has_index(&self, list: &str, index: &str) -> Term {
        format!("(and (<= 0 {index}) (< {index} {}))", self.length(list))
    }

    // Types

    fn kind(&self, ty: &Type) -> Step<Kind> {
        match ty {
            Type::Tuple(items) => Ok(Kind::Data(vec![items.to_vec()])),
            Type::Fallible { value, errors } => {
                let errors = errors.iter().map(|error| vec![error.clone()]);
                Ok(Kind::Data(std::iter::once(vec![(**value).clone()]).chain(errors).collect()))
            }
            Type::Union(members) => {
                Ok(Kind::Data(members.iter().map(|member| vec![member.clone()]).collect()))
            }
            Type::Named(named) => self.named_kind(named),
            Type::Param(_) => unknown("the function has type parameters"),
            Type::Function { .. } => unknown("it uses a function as a value"),
            _ => unknown("it uses a value of a trait type"),
        }
    }

    fn named_kind(&self, named: &Named) -> Step<Kind> {
        let signature = self.analysis.signatures.of_type(named.item).expect("it is a type");
        if self.program.module(named.item.module).source.name == PRELUDE {
            match &*signature.name {
                "bool" => return Ok(Kind::Bool),
                "int" => return Ok(Kind::Int),
                "num" => return Ok(Kind::Num),
                "float" => return Ok(Kind::Float),
                "str" => return Ok(Kind::Str),
                "bytes" => return Ok(Kind::Bytes),
                "List" => return Ok(Kind::List(named.args[0].clone())),
                "Set" => return Ok(Kind::Set(named.args[0].clone())),
                "Map" => return Ok(Kind::Map(Type::Tuple(named.args.clone()))),
                "Option" => {}
                name => return unknown(format!("it uses `{name}`, which `prove` does not know")),
            }
        } else if signature.has_hidden_data() {
            return unknown(format!("`{}` has hidden runtime data", signature.name));
        }
        Self::data_kind(&signature.body, &named.args)
    }

    fn data_kind(body: &TypeBody, args: &[Type]) -> Step<Kind> {
        let field = |ty: &Type| ty.substitute(args, None);
        Ok(Kind::Data(match body {
            TypeBody::Struct(fields) => vec![fields.iter().map(|f| field(&f.ty)).collect()],
            TypeBody::Enum(variants) => variants
                .iter()
                .map(|(_, fields)| match fields {
                    VariantFields::Unit => Vec::new(),
                    VariantFields::Tuple(types) => types.iter().map(field).collect(),
                    VariantFields::Record(fields) => fields.iter().map(|f| field(&f.ty)).collect(),
                })
                .collect(),
            TypeBody::Trait => return unknown("it uses a value of a trait type"),
        }))
    }

    fn sort(&mut self, ty: &Type) -> Step<String> {
        let variants = match self.kind(ty)? {
            Kind::Bool => return Ok("Bool".into()),
            Kind::Int => return Ok("Int".into()),
            Kind::Num => return Ok("Real".into()),
            Kind::Float => return Ok("Float64".into()),
            Kind::Str => return Ok("String".into()),
            Kind::Bytes => return Ok(BYTE_SEQUENCE.into()),
            Kind::List(item) | Kind::Set(item) | Kind::Map(item) => {
                return Ok(format!("(Seq (Box {}))", self.sort(&item)?));
            }
            Kind::Data(variants) => variants,
        };
        if let Some((_, name)) = self.sorts.iter().find(|(known, _)| known == ty) {
            return Ok(name.clone());
        }
        // A generic type can contain itself with larger arguments, without an end.
        if self.sorts.len() == MAX_FLOWS {
            return unknown("it uses too many types");
        }
        let name = format!("D{}", self.sorts.len());
        self.sorts.push((ty.clone(), name.clone()));
        self.open += 1;
        let mut constructors = String::new();
        for (variant, fields) in variants.iter().enumerate() {
            constructors += &format!("({name}_{variant}");
            for (index, field) in fields.iter().enumerate() {
                constructors += &format!(" (f{name}_{variant}_{index} {})", self.sort(field)?);
            }
            constructors.push(')');
        }
        self.pending.push((name.clone(), constructors));
        self.open -= 1;
        if self.open == 0 {
            let pending = std::mem::take(&mut self.pending);
            let names: String = pending.iter().map(|(name, _)| format!("({name} 0)")).collect();
            let bodies: String = pending.iter().map(|(_, body)| format!("({body})")).collect();
            self.tell(&format!("(declare-datatypes ({names}) ({bodies}))"))?;
        }
        Ok(name)
    }

    /// Builds a value of a type with data.
    fn data(&mut self, ty: &Type, variant: usize, fields: &[Term]) -> Step<Term> {
        let name = self.sort(ty)?;
        Ok(if fields.is_empty() {
            format!("{name}_{variant}")
        } else {
            format!("({name}_{variant} {})", fields.join(" "))
        })
    }

    fn record(&mut self, ty: &Type, fields: Vec<Term>) -> Step<Term> {
        let value = self.data(ty, 0, &fields)?;
        let value = self.short(value, ty)?;
        self.record_fields.insert(value.clone(), fields);
        Ok(value)
    }

    fn is_variant(&mut self, ty: &Type, variant: usize, value: &str) -> Step<Term> {
        let name = self.sort(ty)?;
        Ok(format!("((_ is {name}_{variant}) {value})"))
    }

    fn field(&mut self, ty: &Type, variant: usize, index: usize, value: &str) -> Step<Term> {
        let name = self.sort(ty)?;
        if let Some(fields) = self.record_fields.get(value) {
            return Ok(fields[index].clone());
        }
        Ok(project(&name, variant, index, value))
    }

    /// Changes a fallible or union value to a type with more errors. The variants of both types
    /// hold one value each.
    fn widen(&mut self, value: &str, from: &Type, to: &Type) -> Step<Term> {
        if from == to {
            return Ok(value.to_string());
        }
        if let (Type::Named(_), Type::Union(members)) = (from, to)
            && let Some(member) = members.iter().position(|member| member == from)
        {
            return self.data(to, member, &[value.to_string()]);
        }
        let (Kind::Data(old), Kind::Data(new)) = (self.kind(from)?, self.kind(to)?) else {
            return unknown("it converts a value in a way that `prove` does not know");
        };
        let first_error = usize::from(matches!(from, Type::Fallible { .. }));
        let mut result: Option<Term> = None;
        for (variant, fields) in old.iter().enumerate().rev() {
            let target = if variant < first_error {
                Some(0)
            } else {
                new.iter().skip(first_error).position(|new| new == fields).map(|i| i + first_error)
            };
            let Some(target) = target.filter(|target| new[*target] == *fields) else {
                return unknown("it converts a value in a way that `prove` does not know");
            };
            let inner = self.field(from, variant, 0, value)?;
            let changed = self.data(to, target, &[inner])?;
            result = Some(match result {
                None => changed,
                Some(rest) => {
                    format!("(ite {} {changed} {rest})", self.is_variant(from, variant, value)?)
                }
            });
        }
        result.map_or_else(|| unknown("an error type has no members"), Ok)
    }

    /// The error in a failure: the single error, or a union.
    fn error_of(&mut self, value: &str, fallible: &Type) -> Step<Term> {
        let Type::Fallible { errors, .. } = fallible else { unreachable!("it is fallible") };
        if errors.len() == 1 {
            return self.field(fallible, 1, 0, value);
        }
        let union = Type::Union(errors.clone());
        let mut result: Option<Term> = None;
        for member in (0..errors.len()).rev() {
            let inner = self.field(fallible, member + 1, 0, value)?;
            let changed = self.data(&union, member, &[inner])?;
            result = Some(match result {
                None => changed,
                Some(rest) => {
                    format!(
                        "(ite {} {changed} {rest})",
                        self.is_variant(fallible, member + 1, value)?
                    )
                }
            });
        }
        Ok(result.expect("a union has members"))
    }

    fn failure(&mut self, error: &str, from: &Type, to: &Type) -> Step<Term> {
        let Type::Fallible { errors, .. } = to else { unreachable!("it is fallible") };
        if let Some(position) = errors.iter().position(|member| member == from) {
            return self.data(to, position + 1, &[error.to_string()]);
        }
        let Type::Union(members) = from else { return unknown("an error has an unknown type") };
        let mut result = None;
        for (member, ty) in members.iter().enumerate() {
            let inner = self.field(from, member, 0, error)?;
            let changed = self.failure(&inner, ty, to)?;
            result = Some(match result {
                None => changed,
                Some(rest) => {
                    format!("(ite {} {changed} {rest})", self.is_variant(from, member, error)?)
                }
            });
        }
        Ok(result.expect("a union has members"))
    }

    // Flows

    /// Continues each way that has a value.
    fn then<T, U>(
        &mut self,
        flows: Flows<T>,
        mut next: impl FnMut(&mut Self, State, T) -> Step<Flows<U>>,
    ) -> Step<Flows<U>> {
        let mut result = Vec::new();
        for (state, exit) in flows {
            match exit {
                Exit::Value(value) => result.extend(next(self, state, value)?),
                Exit::Return(value) => result.push((state, Exit::Return(value))),
                Exit::Break(value) => result.push((state, Exit::Break(value))),
                Exit::Continue => result.push((state, Exit::Continue)),
            }
        }
        if result.len() > MAX_FLOWS {
            return unknown(TOO_MANY_PATHS);
        }
        Ok(result)
    }

    fn eval_all(
        &mut self,
        frame: Frame<'a>,
        exprs: &[&'a Expr],
        state: State,
    ) -> Step<Flows<Vec<Term>>> {
        let mut flows = vec![(state, Exit::Value(Vec::new()))];
        for expr in exprs {
            flows = self.then(flows, |this, state, mut prefix: Vec<Term>| {
                let next = this.eval(frame, expr, state)?;
                let branches = next.len() > 1;
                this.then(next, |_, state, value| {
                    let mut values =
                        if branches { prefix.clone() } else { std::mem::take(&mut prefix) };
                    values.push(value);
                    Ok(vec![(state, Exit::Value(values))])
                })
            })?;
        }
        Ok(flows)
    }

    /// A condition of a contract. It has one way through it.
    fn condition(&mut self, frame: Frame<'a>, expr: &'a Expr, state: State) -> Step<(State, Term)> {
        let start = state.clone();
        let flows = self.eval(frame, expr, state)?;
        match self.join(&start, flows, &self.ty(frame, &expr.ty))?.pop() {
            Some((state, Exit::Value(value))) => Ok((state, value)),
            _ => unknown("a contract always panics"),
        }
    }

    /// Makes one way of all ways, for a part that changed no variable of `start`. A `return` in it
    /// counts as its value.
    fn join(&mut self, start: &State, flows: Flows<Term>, ty: &Type) -> Step<Flows<Term>> {
        let known = start.path.len();
        let mut joined = start.clone();
        let single = flows.len() == 1;
        let mut ways = Vec::new();
        let mut result: Option<Term> = None;
        for (state, exit) in flows.into_iter().rev() {
            let value = exit.function_value();
            let way = all(&state.path[known..]);
            if single {
                joined.byte_checks = state.byte_checks;
            }
            result = Some(match result {
                None => value,
                Some(rest) => self.select(&way, &value, &rest),
            });
            ways.push(way);
        }
        let Some(result) = result else { return Ok(Vec::new()) };
        joined.path.push(if single { ways.remove(0) } else { format!("(or {})", ways.join(" ")) });
        Ok(vec![(joined, Exit::Value(self.short(result, ty)?))])
    }

    fn distinct_by(&self, list: &str) -> Option<DistinctBy> {
        if let Some(MapView { key_pair: Some(pair), entries, .. }) = self.map_views.get(list) {
            return Some(if *entries {
                DistinctBy::EntryKey(pair.clone())
            } else {
                DistinctBy::Item
            });
        }
        if self.set_views.contains_key(list) {
            return Some(DistinctBy::Item);
        }
        self.selected_keys.get(list).cloned()
    }

    fn select(&mut self, condition: &str, a: &str, b: &str) -> Term {
        let value = format!("(ite {condition} {a} {b})");
        if let Some(left) = self.distinct_by(a)
            && let Some(right) = self.distinct_by(b)
        {
            // Distinct entry keys imply distinct pairs, but not the converse.
            let shared = if left == right { left } else { DistinctBy::Item };
            self.selected_keys.insert(value.clone(), shared);
        } else {
            let [left, right] =
                [a, b].map(|side| self.read_sources.get(side).map_or(side, String::as_str));
            if [left, right].into_iter().any(|side| {
                self.distinct_by(side).is_some()
                    || self.read_choices.contains_key(side)
                    || self.reversed.contains_key(side)
                    || (!self.reversed.is_empty() && self.concatenations.contains_key(side))
            }) {
                self.read_choices
                    .insert(value.clone(), (condition.into(), left.into(), right.into()));
            }
        }
        if (self.float_num_payloads.contains_key(a) || self.float_num_payloads.contains_key(b))
            && let Some(left) = self.rounded_float(a)
            && let Some(right) = self.rounded_float(b)
        {
            let selected = format!("(ite {condition} {left} {right})");
            self.float_num_payloads.insert(value.clone(), selected);
        }
        if self.char_views.contains(a) && self.char_views.contains(b) {
            self.char_views.insert(value.clone());
        }
        value
    }

    /// Makes one way of the two sides of a decision if each side has at most one, with its value.
    fn merge(
        &mut self,
        start: &State,
        condition: &str,
        mut yes: Flows<Term>,
        mut no: Flows<Term>,
        frame: Frame,
    ) -> Step<Flows<Term>> {
        let one = |flows: &Flows<Term>| matches!(flows[..], [(_, Exit::Value(_))]);
        if !one(&yes) || !one(&no) {
            yes.append(&mut no);
            return Ok(yes);
        }
        let (Some((left, Exit::Value(a))), Some((right, Exit::Value(b)))) = (yes.pop(), no.pop())
        else {
            unreachable!("both have a value")
        };
        let known = start.path.len();
        let mut state = start.clone();
        // The first new fact of each side is the condition itself.
        for (side, way) in [(condition.to_string(), &left), (format!("(not {condition})"), &right)]
        {
            if way.path.len() > known + 1 {
                state.path.push(format!("(=> {side} {})", all(&way.path[known + 1..])));
            }
        }
        for (local, value) in &mut state.locals {
            let (a, b) = (&left.locals[local], &right.locals[local]);
            if a == b {
                value.clone_from(a);
            } else {
                let ty = self.ty(frame, &frame.body.locals[local.0 as usize].ty);
                *value = self.merge_local(&ty, condition, a, b)?;
                self.shared_view_length(value, [(a, &left), (b, &right)], &mut state.path);
            }
        }
        let value = if a == b {
            a
        } else {
            let selected = self.select(condition, &a, &b);
            self.shared_view_length(&selected, [(&a, &left), (&b, &right)], &mut state.path);
            selected
        };
        Ok(vec![(state, Exit::Value(value))])
    }

    /// Move a conditional down to the one changed field, so a nested map keeps
    /// the same write history it would have as a local variable.
    fn merge_local(&mut self, ty: &Type, condition: &str, a: &str, b: &str) -> Step<Term> {
        if let Kind::Map(pair) = self.kind(ty)?
            && self.literal_lengths.get(a) == Some(&1)
            && self.literal_lengths.get(b) == Some(&1)
            && let Some(entry) =
                self.merge_record(&pair, condition, &item_at(a, "0"), &item_at(b, "0"))?
        {
            return self.map_from(ty, &[entry], None);
        }
        if let Some(record) = self.merge_record(ty, condition, a, b)? {
            return Ok(record);
        }
        let selected = self.select(condition, a, b);
        let value = self.short(selected, ty)?;
        self.record_conditional_write(&value, a, b);
        Ok(value)
    }

    fn merge_record(&mut self, ty: &Type, condition: &str, a: &str, b: &str) -> Step<Option<Term>> {
        let (Some(left), Some(right)) = (self.record_fields.get(a), self.record_fields.get(b))
        else {
            return Ok(None);
        };
        let mut changes = left.iter().zip(right).enumerate().filter(|(_, (x, y))| x != y);
        let Some((index, (_, other))) = changes.next() else { return Ok(Some(a.into())) };
        if changes.next().is_some() {
            return Ok(None);
        }
        let Kind::Data(variants) = self.kind(ty)? else { unreachable!("a record has fields") };
        let mut fields = left.clone();
        fields[index] =
            self.merge_local(&variants[0][index], condition, &fields[index], &other.clone())?;
        self.record(ty, fields).map(Some)
    }

    /// If one branch kept the map and the other wrote one key, both preserve other keys.
    fn record_conditional_write(&mut self, selected: &str, a: &str, b: &str) {
        for (changed, original) in [(a, b), (b, a)] {
            if let Some(write) = self.map_writes.get(changed)
                && write.before == original
            {
                self.map_writes.insert(selected.to_owned(), write.clone());
                return;
            }
        }
    }

    // Expressions

    fn ty(&self, frame: Frame, ty: &Type) -> Type {
        ty.substitute(frame.types, None)
    }

    fn eval(&mut self, frame: Frame<'a>, expr: &'a Expr, state: State) -> Step<Flows<Term>> {
        let ty = self.ty(frame, &expr.ty);
        let one = |state, value| Ok(vec![(state, Exit::Value(value))]);
        match &expr.kind {
            ExprKind::Literal(value) => {
                let value = self.constant(value, &ty)?;
                one(state, value)
            }
            ExprKind::String(parts) => self.string(frame, parts, &ty, state),
            ExprKind::Local(local) => {
                if matches!(ty, Type::Function { .. }) {
                    return unknown("it uses a function as a value");
                }
                let value = state.locals[local].clone();
                one(state, value)
            }
            ExprKind::Const(item) => {
                let id = BodyId { item: *item, method: None };
                let inner = self.frame(id, &[])?;
                self.inline(inner, HashMap::default(), state, &ty)
            }
            ExprKind::Default { item, index } => {
                let signature = self.analysis.signatures.of_type(*item).expect("it is a type");
                if !signature.generics.is_empty() {
                    return unknown("a default value of a generic type has no proof");
                }
                let owner = self.frame(BodyId { item: *item, method: None }, &[])?;
                let value = owner.body.defaults[*index as usize].as_ref();
                let start = State { path: state.path.clone(), ..State::default() };
                let (next, value) =
                    self.condition(owner, value.expect("it has a default"), start)?;
                one(State { path: next.path, ..state }, value)
            }
            ExprKind::Struct { spread, fields, .. } => {
                let Kind::Data(variants) = self.kind(&ty)? else { unreachable!("it is a struct") };
                let count = variants[0].len();
                let given: Vec<_> =
                    fields.iter().map(|(_, value)| value).chain(spread.as_deref()).collect();
                let flows = self.eval_all(frame, &given, state)?;
                self.then(flows, |this, state, values| {
                    let mut all = Vec::new();
                    for index in 0..count {
                        let position = fields.iter().position(|(i, _)| *i as usize == index);
                        all.push(match position {
                            Some(position) => values[position].clone(),
                            None => this.field(&ty, 0, index, values.last().expect("a spread"))?,
                        });
                    }
                    one(state, this.record(&ty, all)?)
                })
            }
            ExprKind::Variant { variant, fields, .. } => {
                let mut fields: Vec<_> = fields.iter().collect();
                fields.sort_by_key(|(index, _)| *index);
                let fields: Vec<_> = fields.into_iter().map(|(_, value)| value).collect();
                self.build(frame, &ty, *variant as usize, &fields, state)
            }
            ExprKind::Tuple(items) => {
                self.build(frame, &ty, 0, &items.iter().collect::<Vec<_>>(), state)
            }
            ExprKind::Ok(value) => self.build(frame, &ty, 0, &[value], state),
            ExprKind::Err(error) => {
                let from = self.ty(frame, &error.ty);
                let flows = self.eval(frame, error, state)?;
                self.then(flows, |this, state, error| one(state, this.failure(&error, &from, &ty)?))
            }
            ExprKind::List(items) => {
                let flows = self.eval_all(frame, &items.iter().collect::<Vec<_>>(), state)?;
                let sort = self.sort(&ty)?;
                let pairs =
                    matches!(self.kind(&ty)?, Kind::List(Type::Tuple(fields)) if fields.len() == 2);
                self.then(flows, |this, state, values| {
                    let list = this.list_literal(&sort, &values);
                    this.record_literal_reversal(&list, &sort, &values);
                    if !pairs {
                        let keys = items.iter().map(|item| literal_key(item, frame.source));
                        if let Some(order) = literal_entry_indices(keys) {
                            let distinct =
                                order.into_iter().map(|i| values[i].clone()).collect::<Vec<_>>();
                            let snapshot = this.list_literal(&sort, &distinct);
                            this.literal_set_values.insert(list.clone(), snapshot);
                        }
                        return one(state, list);
                    }
                    let keys = items.iter().map(|entry| {
                        let ExprKind::Tuple(fields) = &entry.kind else { return None };
                        literal_key(&fields[0], frame.source)
                    });
                    let name = this.define(list, &ty)?;
                    this.pair_literals.insert(name.clone(), keys.zip(values).collect());
                    one(state, name)
                })
            }
            ExprKind::Not(value) => {
                let flows = self.eval(frame, value, state)?;
                self.then(flows, |_, state, value| one(state, format!("(not {value})")))
            }
            ExprKind::Negate(value) => {
                let is_float = matches!(self.kind(&ty)?, Kind::Float);
                let flows = self.eval(frame, value, state)?;
                self.then(flows, |_, state, value| {
                    let negated =
                        if is_float { negate_float(&value) } else { format!("(- {value})") };
                    one(state, negated)
                })
            }
            ExprKind::Binary { operator: BinaryOp::And, left, right } => {
                self.decide(frame, left, state, |this, state, holds| {
                    if holds { this.eval(frame, right, state) } else { one(state, "false".into()) }
                })
            }
            ExprKind::Binary { operator: BinaryOp::Or, left, right } => {
                self.decide(frame, left, state, |this, state, holds| {
                    if holds { one(state, "true".into()) } else { this.eval(frame, right, state) }
                })
            }
            ExprKind::Binary { operator, left, right } => {
                let operands = self.ty(frame, &left.ty);
                let flows = self.eval_all(frame, &[left, right], state)?;
                self.then(flows, |this, mut state, values| {
                    let (a, b) = (&values[0], &values[1]);
                    let value = this.binary(
                        *operator,
                        a,
                        b,
                        &operands,
                        &mut state,
                        Site { frame, span: expr.span },
                    )?;
                    one(state, this.short(value, &ty)?)
                })
            }
            ExprKind::Field { value, index } => {
                let of = self.ty(frame, &value.ty);
                let flows = self.eval(frame, value, state)?;
                self.then(flows, |this, state, value| {
                    one(state, this.field(&of, 0, *index as usize, &value)?)
                })
            }
            ExprKind::Index { value, index } => {
                let of = self.ty(frame, &value.ty);
                let flows = self.eval_all(frame, &[value, index], state)?;
                self.then(flows, |this, mut state, values| {
                    let (list, index) = (&values[0], &values[1]);
                    let site = Site { frame, span: expr.span };
                    let value = this.read_index(&of, list, index, &mut state, site)?;
                    if !this.in_closure && matches!(this.kind(&ty)?, Kind::Set(_)) {
                        return Ok(this.set_read_paths(list, index, state, value));
                    }
                    one(state, value)
                })
            }
            ExprKind::Convert { conversion, value } => {
                let from = self.ty(frame, &value.ty);
                let flows = self.eval(frame, value, state)?;
                self.then(flows, |this, state, value| {
                    let value = match conversion {
                        Conversion::IntToNum => format!("(to_real {value})"),
                        Conversion::ToOk => this.data(&ty, 0, &[value])?,
                        Conversion::Widen => this.widen(&value, &from, &ty)?,
                        Conversion::ToTrait => return unknown("it uses a value of a trait type"),
                    };
                    one(state, value)
                })
            }
            ExprKind::Try(value) => {
                let from = self.ty(frame, &value.ty);
                let result = self.result_type(frame);
                let flows = self.eval(frame, value, state)?;
                self.then(flows, |this, state, value| {
                    let value = this.short(value, &from)?;
                    let is_ok = this.is_variant(&from, 0, &value)?;
                    let (mut good, mut bad) = (state.clone(), state);
                    good.path.push(is_ok.clone());
                    bad.path.push(format!("(not {is_ok})"));
                    let Type::Fallible { errors, .. } = &from else {
                        unreachable!("it is fallible")
                    };
                    let error_type = match &errors[..] {
                        [error] => error.clone(),
                        _ => Type::Union(errors.clone()),
                    };
                    let error = this.error_of(&value, &from)?;
                    let failure = this.failure(&error, &error_type, &result)?;
                    let inner = this.field(&from, 0, 0, &value)?;
                    Ok(vec![(good, Exit::Value(inner)), (bad, Exit::Return(failure))])
                })
            }
            ExprKind::Return(value) => {
                let flows = match value {
                    Some(value) => self.eval(frame, value, state)?,
                    None => vec![(state, Exit::Value(self.data(&Type::unit(), 0, &[])?))],
                };
                self.then(flows, |_, state, value| Ok(vec![(state, Exit::Return(value))]))
            }
            ExprKind::Block { statements, value } => {
                let mut flows = vec![(state, Exit::Value(()))];
                for statement in statements {
                    flows = self
                        .then(flows, |this, state, ()| this.statement(frame, statement, state))?;
                }
                let unit =
                    if value.is_none() { self.data(&Type::unit(), 0, &[])? } else { Term::new() };
                self.then(flows, |this, state, ()| match value {
                    Some(value) => this.eval(frame, value, state),
                    None => one(state, unit.clone()),
                })
            }
            ExprKind::If { condition, then, otherwise } => {
                let unit = self.data(&Type::unit(), 0, &[])?;
                let otherwise = |this: &mut Self, state| match otherwise {
                    Some(otherwise) => this.eval(frame, otherwise, state),
                    None => one(state, unit.clone()),
                };
                self.hold(frame, condition, state, &mut |this, state, holds| {
                    if holds { this.eval(frame, then, state) } else { otherwise(this, state) }
                })
            }
            ExprKind::Match { in_place: true, .. } => unknown(IN_PLACE),
            ExprKind::Match { value, arms, .. } => {
                let of = self.ty(frame, &value.ty);
                let flows = self.eval(frame, value, state)?;
                self.then(flows, |this, state, value| {
                    let value = this.short(value, &of)?;
                    this.arms(frame, arms, &value, state)
                })
            }
            ExprKind::Call { callee, receiver, args } => {
                self.call(frame, callee, receiver.as_deref(), args, expr, state)
            }
            ExprKind::For { pattern, values, iterate: None, body } => {
                self.for_sequence(frame, pattern, values, body, state)
            }
            ExprKind::While { condition, body } => self.repeat(frame, Some(condition), body, state),
            ExprKind::Loop(body) => self.repeat(frame, None, body, state),
            ExprKind::For { .. } => unknown("it uses a custom iterator"),
            ExprKind::Break(None) => {
                let unit = self.data(&Type::unit(), 0, &[])?;
                Ok(vec![(state, Exit::Break(unit))])
            }
            ExprKind::Break(Some(value)) => {
                let paths = self.eval(frame, value, state)?;
                self.then(paths, |_, state, value| Ok(vec![(state, Exit::Break(value))]))
            }
            ExprKind::Continue => Ok(vec![(state, Exit::Continue)]),
            ExprKind::CallValue { callee, args } => self.call_value(frame, callee, args, state),
            ExprKind::Function(_) | ExprKind::Closure { .. } => {
                unknown("it uses a function as a value")
            }
            ExprKind::Map(entries) => {
                let parts: Vec<_> = entries.iter().flat_map(|(key, value)| [key, value]).collect();
                let flows = self.eval_all(frame, &parts, state)?;
                let Kind::Map(pair) = self.kind(&ty)? else { unreachable!("map literal") };
                let keys = entries.iter().map(|(key, _)| literal_key(key, frame.source));
                let order = literal_entry_indices(keys);
                self.then(flows, |this, state, parts| {
                    let (pairs, _) = parts.as_chunks::<2>();
                    let entries = pairs.iter().map(|fields| this.record(&pair, fields.to_vec()));
                    let entries = entries.collect::<Step<Vec<_>>>()?;
                    one(state, this.map_from(&ty, &entries, order.as_deref())?)
                })
            }
            ExprKind::Range { .. } | ExprKind::Length => unknown("it uses a range"),
            ExprKind::Invalid => unreachable!("the program has no errors"),
        }
    }

    fn list_literal(&mut self, sort: &str, values: &[Term]) -> Term {
        let list = sequence(sort, values.iter().map(|value| one_item(value)));
        self.literal_lengths.insert(list.clone(), values.len());
        list
    }

    fn map_from(&mut self, ty: &Type, entries: &[Term], order: Option<&[usize]>) -> Step<Term> {
        let Kind::Map(pair) = self.kind(ty)? else { unreachable!("map construction") };
        let sort = self.sort(ty)?;
        if entries.len() <= 1 {
            let map = self.list_literal(&sort, entries);
            let map = self.short(map, ty)?;
            if let [entry] = entries
                && let Some(fields) = self.record_fields.get(entry).cloned()
            {
                self.record_fields.insert(item_at(&map, "0"), fields);
            }
            return Ok(map);
        }
        if let Some(order) = order {
            self.symbol_allowed()?;
            let sequence = sequence(&sort, order.iter().map(|&i| one_item(&entries[i])));
            let map = self.define(sequence, ty)?;
            for (index, &i) in order.iter().enumerate() {
                let key = self.field(&pair, 0, 0, &entries[i])?;
                let position = self.position_term(&pair, &map, &key)?;
                self.tell(&format!("(assert (= {position} {index}))"))?;
            }
            self.literal_lengths.insert(map.clone(), order.len());
            return Ok(map);
        }
        let mut map = sequence(&sort, std::iter::once(one_item(&entries[0])));
        for entry in &entries[1..] {
            let key = self.field(&pair, 0, 0, entry)?;
            let at = self.map_position(&pair, &map, &key)?;
            map = self.put_entry(ty, &map, &key, entry, at)?;
        }
        Ok(map)
    }

    fn put_entry(
        &mut self,
        ty: &Type,
        map: &str,
        key: &str,
        entry: &str,
        (present, position): (Term, Term),
    ) -> Step<Term> {
        let Kind::Map(pair) = self.kind(ty)? else { unreachable!("map update") };
        // Inserting into an empty map or replacing its only key needs no splice.
        if matches!(self.literal_lengths.get(map), Some(0))
            || (self.literal_lengths.get(map) == Some(&1) && present == "true")
        {
            return self.map_from(ty, &[entry.to_owned()], None);
        }
        let index = self.unused_name();
        self.tell(&format!(
            "(define-fun {index} () Int (ite {present} {position} (seq.len {map})))"
        ))?;
        let result = self.define(splice_item(map, &index, Some(entry)), ty)?;
        // Z3 struggles to recover these facts from the two sequence extracts.
        self.tell(&format!(
            "(assert (= (seq.len {result}) (+ (seq.len {map}) (ite {present} 0 1))))"
        ))?;
        self.tell(&format!("(assert (= {} {entry}))", item_at(&result, &index)))?;
        let updated = self.position_term(&pair, &result, key)?;
        self.tell(&format!("(assert (= {updated} {index}))"))?;
        // A read of this key must retain the nested value's own write history.
        if let Some(fields) = self.record_fields.get(entry).cloned() {
            self.record_fields.insert(item_at(&result, &updated), fields);
        }
        let write = MapWrite { before: map.to_owned(), key: key.to_owned(), removed_at: None };
        self.map_writes.insert(result.clone(), write);
        Ok(result)
    }

    fn entry_list(&self, list: &str) -> bool {
        self.map_views.get(list).is_some_and(|view| view.entries)
    }

    /// Visit each shared sublist once in each direction. The first occurrence
    /// determines insertion order and the last determines the retained values.
    fn known_pairs(&self, pairs: &str) -> Option<PairLiteral> {
        if let Some(literal) = self.pair_literals.get(pairs) {
            return Some(literal.clone());
        }
        let (mut parts, repeated) = self.pair_parts(pairs, false)?;
        if repeated {
            let (last, _) = self.pair_parts(pairs, true)?;
            parts.extend(last.into_iter().rev());
        }
        Some(parts.into_iter().flatten().cloned().collect())
    }

    fn pair_parts(&self, pairs: &str, reverse: bool) -> Option<(Vec<&PairLiteral>, bool)> {
        let mut parts = Vec::new();
        let mut repeated = false;
        let mut pending = vec![pairs];
        let mut seen = foldhash::HashSet::default();
        while let Some(term) = pending.pop() {
            if !seen.insert(term) {
                repeated = true;
            } else if let Some((a, b)) = self.concatenations.get(term) {
                pending.extend(if reverse {
                    [a.as_str(), b.as_str()]
                } else {
                    [b.as_str(), a.as_str()]
                });
            } else {
                parts.push(self.pair_literals.get(term)?);
            }
        }
        Some((parts, repeated))
    }

    fn map_from_list(&mut self, ty: &Type, pairs: &str, state: &State) -> Step<Term> {
        if self.entry_list(pairs) {
            return Ok(pairs.into());
        }
        if let Some(input) = self
            .known_pairs(pairs)
            .or_else(|| closures::equated_value(pairs, state, |term| self.known_pairs(term)))
        {
            let (keys, entries): (Vec<_>, Vec<_>) = input.into_iter().unzip();
            let order = literal_entry_indices(keys.into_iter());
            return self.map_from(ty, &entries, order.as_deref());
        }
        // If no key repeats, the entries keep their original order.
        let map = self.symbol(ty)?;
        let before = self.length(pairs);
        let after = self.length(&map);
        self.tell(&format!("(assert (or (= {map} {pairs}) (< 0 {after} {before})))"))?;
        let Kind::Map(pair) = self.kind(ty)? else { unreachable!("map construction") };
        let Type::Tuple(fields) = &pair else { unreachable!("entry pair") };
        if self.check_equality(&fields[0], &mut Vec::new()).is_ok() {
            self.map_endpoints(&pair, pairs, &map)?;
            self.map_inputs.insert(map.clone(), pairs.into());
        }
        Ok(map)
    }

    /// The first key never moves. No later pair can overwrite the last input value.
    fn map_endpoints(&mut self, pair: &Type, pairs: &str, map: &str) -> Step<()> {
        let count = self.length(pairs);
        let first = self.field(pair, 0, 0, &self.item(pairs, "0"))?;
        let head = self.field(pair, 0, 0, &item_at(map, "0"))?;
        let last = self.item(pairs, &format!("(- {count} 1)"));
        let key = self.field(pair, 0, 0, &last)?;
        let index = self.position_term(pair, map, &key)?;
        let inside = self.has_index(map, &index);
        let entry = item_at(map, &index);
        self.tell(&format!(
            "(assert (=> (> {count} 0) (and (= {head} {first}) {inside} (= {entry} {last}))))"
        ))
    }

    fn string(
        &mut self,
        frame: Frame<'a>,
        parts: &'a [hir::Part],
        ty: &Type,
        state: State,
    ) -> Step<Flows<Term>> {
        for part in parts {
            if let hir::Part::Value(value) = part
                && self.ty(frame, &value.ty) != *ty
            {
                return unknown("it puts values into a text");
            }
        }
        let Some((first, rest)) = parts.split_first() else {
            return Ok(vec![(state, Exit::Value(self.literal("")?))]);
        };
        let mut flows = self.string_part(frame, first, state)?;
        for part in rest {
            flows = self.then(flows, |this, state, prefix| {
                let next = this.string_part(frame, part, state)?;
                this.then(next, |this, state, suffix| {
                    let text = this.concat_text(&prefix, &suffix)?;
                    Ok(vec![(state, Exit::Value(text))])
                })
            })?;
        }
        Ok(flows)
    }

    fn string_part(
        &mut self,
        frame: Frame<'a>,
        part: &'a hir::Part,
        state: State,
    ) -> Step<Flows<Term>> {
        match part {
            hir::Part::Text(span) => {
                let Constant::Str(text) = literal::string(span.text(frame.source)) else {
                    unreachable!("a text part is a string")
                };
                Ok(vec![(state, Exit::Value(self.literal(&text)?))])
            }
            hir::Part::Value(value) => self.eval(frame, value, state),
        }
    }

    fn constant(&mut self, constant: &Constant, ty: &Type) -> Step<Term> {
        match constant {
            Constant::Bool(value) => Ok(value.to_string()),
            Constant::Number(text) => {
                self.seen_numbers.extend(text.parse::<i64>());
                Ok(number_term(text, matches!(self.kind(ty)?, Kind::Num)))
            }
            Constant::Float(bits) => Ok(float_term(*bits)),
            Constant::Str(text) => self.literal(text),
            Constant::Bytes(data) => {
                let term = byte_sequence(data);
                self.byte_literals.entry(term.clone()).or_insert_with(|| data[..].into());
                Ok(term)
            }
            _ => unknown("it uses an unsupported constant"),
        }
    }

    fn build(
        &mut self,
        frame: Frame<'a>,
        ty: &Type,
        variant: usize,
        fields: &[&'a Expr],
        state: State,
    ) -> Step<Flows<Term>> {
        let flows = self.eval_all(frame, fields, state)?;
        self.then(flows, |this, state, values| {
            let value = if matches!(ty, Type::Tuple(_)) && !values.is_empty() {
                this.record(ty, values)?
            } else {
                this.data(ty, variant, &values)?
            };
            Ok(vec![(state, Exit::Value(value))])
        })
    }

    /// The type of the values that the function returns.
    fn result_type(&self, frame: Frame) -> Type {
        if let Some(result) = frame.closure_result {
            return self.ty(frame, result);
        }
        let method = frame.id.method.unwrap_or(0) as usize;
        let result = match self.analysis.signatures.get(frame.id.item) {
            Signature::Function(signature) => &signature.result,
            Signature::Type(signature) => &signature.methods[method].result,
            Signature::Impl { methods, .. } => &methods[method].result,
            _ => &frame.body.value.ty,
        };
        self.ty(frame, result)
    }

    /// Evaluates an `if` or `while` condition and each side with its variables.
    fn hold(
        &mut self,
        frame: Frame<'a>,
        condition: &'a Condition,
        state: State,
        side: Side<'_, Self>,
    ) -> Step<Flows<Term>> {
        match condition {
            Condition::Value(condition) => self.decide(frame, condition, state, side),
            Condition::Let { in_place: true, .. } => unknown(IN_PLACE),
            Condition::Let { pattern, value, .. } => {
                let of = self.ty(frame, &value.ty);
                let flows = self.eval(frame, value, state)?;
                self.then(flows, |this, state, value| {
                    let value = this.short(value, &of)?;
                    let matches = this.matches(frame, pattern, &value)?;
                    this.split(frame, &matches, state, |this, mut state, holds| {
                        if holds {
                            this.bind(frame, pattern, &value, &mut state)?;
                        }
                        side(this, state, holds)
                    })
                })
            }
            Condition::And(left, right) => {
                self.hold(frame, left, state, &mut |this, state, holds| {
                    if holds {
                        this.hold(frame, right, state, side)
                    } else {
                        side(this, state, false)
                    }
                })
            }
        }
    }

    /// Evaluates a condition and then the side for each result.
    fn decide(
        &mut self,
        frame: Frame<'a>,
        condition: &'a Expr,
        state: State,
        mut side: impl FnMut(&mut Self, State, bool) -> Step<Flows<Term>>,
    ) -> Step<Flows<Term>> {
        let flows = self.eval(frame, condition, state)?;
        self.then(flows, |this, state, holds| {
            let holds = this.short(holds, &condition.ty)?;
            this.split(frame, &holds, state, &mut side)
        })
    }

    fn split(
        &mut self,
        frame: Frame<'a>,
        condition: &str,
        state: State,
        mut side: impl FnMut(&mut Self, State, bool) -> Step<Flows<Term>>,
    ) -> Step<Flows<Term>> {
        if condition == "true" || condition == "false" {
            return side(self, state, condition == "true");
        }
        let (mut yes, mut no) = (state.clone(), state.clone());
        yes.path.push(condition.to_string());
        no.path.push(format!("(not {condition})"));
        let yes = side(self, yes, true)?;
        let no = side(self, no, false)?;
        self.merge(&state, condition, yes, no, frame)
    }

    /// The first arm that matches gives the value.
    fn arms(
        &mut self,
        frame: Frame<'a>,
        arms: &'a [hir::Arm],
        value: &str,
        state: State,
    ) -> Step<Flows<Term>> {
        // The checker found that the arms cover all values.
        let Some((arm, rest)) = arms.split_first() else { return Ok(Vec::new()) };
        let matches = self.matches(frame, &arm.pattern, value)?;
        self.split(frame, &matches, state, |this, mut state, holds| {
            if !holds {
                return this.arms(frame, rest, value, state);
            }
            this.bind(frame, &arm.pattern, value, &mut state)?;
            match &arm.guard {
                None => this.eval(frame, &arm.body, state),
                Some(guard) => this.decide(frame, guard, state, |this, state, holds| {
                    if holds {
                        this.eval(frame, &arm.body, state)
                    } else {
                        this.arms(frame, rest, value, state)
                    }
                }),
            }
        })
    }

    fn equality(
        &mut self,
        a: &str,
        b: &str,
        ty: &Type,
        kind: &Kind,
        state: &mut State,
    ) -> Step<Term> {
        if let Kind::Float = kind {
            return Ok(float_equality(a, b));
        }
        if let Kind::Map(pair) = kind {
            self.check_equality(pair, &mut Vec::new())?;
            return Ok(self.maps_equal(a, b));
        }
        if let Kind::Set(item) = kind {
            self.check_equality(item, &mut Vec::new())?;
            let sort = self.sort(item)?;
            let equal = self.sets_equal(a, b, &sort);
            if !matches!(self.kind(item)?, Kind::Bool) {
                let count = self.set_count_function(ty)?;
                state.path.push(format!("(=> {equal} (= ({count} {a}) ({count} {b})))"));
            }
            return Ok(equal);
        }
        self.check_equality(ty, &mut Vec::new())?;
        match kind {
            Kind::List(_) | Kind::Bytes => self.sequence_equality(a, b, ty, kind, state),
            _ => Ok(format!("(= {a} {b})")),
        }
    }

    fn sequence_equality(
        &mut self,
        a: &str,
        b: &str,
        ty: &Type,
        kind: &Kind,
        state: &mut State,
    ) -> Step<Term> {
        if matches!(kind, Kind::List(_)) && !self.in_closure {
            for (view, other) in [(a, b), (b, a)] {
                self.compared_keys(view, other, state)?;
                self.compared_reverse(view, other, state);
            }
        }
        // Reversing both lists preserves equality and inequality.
        let (a, b) = match (self.reversed.get(a), self.reversed.get(b)) {
            (Some(left), Some(right)) => (left.as_str(), right.as_str()),
            _ => (a, b),
        };
        if self.in_closure {
            return Ok(format!("(= {a} {b})"));
        }
        // Keep the equality visible even when only the combined term would be shortened.
        let same_items = matches!(kind, Kind::List(_)).then(|| self.lists_equal(a, b));
        let (left, right) = (a.to_owned(), b.to_owned());
        let mut operand = |term: Term| {
            if term.starts_with('(') { self.define(term, ty) } else { Ok(term) }
        };
        let equal = format!("(= {} {})", operand(left)?, operand(right)?);
        if let Some(same_items) = same_items {
            state.path.push(format!("(=> {same_items} {equal})"));
        }
        Ok(equal)
    }

    fn binary(
        &mut self,
        operator: BinaryOp,
        a: &str,
        b: &str,
        ty: &Type,
        state: &mut State,
        site: Site<'a>,
    ) -> Step<Term> {
        let kind = self.kind(ty)?;
        let name = match (operator, &kind) {
            (BinaryOp::Eq | BinaryOp::NotEq, _) => {
                let equal = self.equality(a, b, ty, &kind, state)?;
                return Ok(if operator == BinaryOp::Eq { equal } else { format!("(not {equal})") });
            }
            (BinaryOp::Add, Kind::Str) => return self.concat_text(a, b),
            (BinaryOp::Add, Kind::List(_) | Kind::Bytes) => {
                return self.concat_sequence(a, b, ty, state);
            }
            _ if matches!(kind, Kind::Bool | Kind::Str | Kind::Bytes)
                || matches!(ty, Type::Tuple(_)) =>
            {
                return ordered_comparison(operator, self.order_terms(ty, a, b, state)?, site);
            }
            (BinaryOp::Div | BinaryOp::Rem, Kind::Int | Kind::Num) => {
                let is_int = matches!(kind, Kind::Int);
                let zero = if is_int { "0" } else { "0.0" };
                self.require(state, format!("(not (= {b} {zero}))"), site)?;
                return Ok(division_term(operator, is_int, a, b));
            }
            (_, Kind::Int | Kind::Num | Kind::Float) => numeric_operator(operator, &kind, site)?,
            _ => return unknown_operator(site),
        };
        let term = format!("({name} {a} {b})");
        if matches!(kind, Kind::Int) {
            return Ok(self.integer_facts(operator, a, b, term, state));
        }
        Ok(term)
    }

    fn simplify_sum(op: BinaryOp, a: &str, b: &str) -> Option<Term> {
        match (op, a, b) {
            (BinaryOp::Add | BinaryOp::Sub, _, "0") => return Some(a.into()),
            (BinaryOp::Add, "0", _) => return Some(b.into()),
            (BinaryOp::Add | BinaryOp::Sub, _, _) => {}
            _ => return None,
        }
        let left = number::parse_int(a)?;
        let right = number::parse_int(b)?;
        let value = if op == BinaryOp::Add {
            number::add(&left, &right)
        } else {
            number::subtract(&left, &right)
        };
        Some(numeric_term(&value, false))
    }

    fn integer_facts(
        &mut self,
        op: BinaryOp,
        a: &str,
        b: &str,
        term: Term,
        state: &mut State,
    ) -> Term {
        if let Some(sum) = Self::simplify_sum(op, a, b) {
            return sum;
        }
        let nonnegative = |x: &str| x == "0" || self.nonnegative.contains(x);
        match op {
            BinaryOp::Add if nonnegative(a) && nonnegative(b) => {
                self.nonnegative.insert(term.clone());
            }
            BinaryOp::GreaterEq if b == "0" && nonnegative(a) => return "true".into(),
            BinaryOp::LessEq if a == "0" && nonnegative(b) => return "true".into(),
            BinaryOp::Less | BinaryOp::LessEq | BinaryOp::Greater | BinaryOp::GreaterEq => {
                state.path.extend(self.utf16_texts.iter().map(|text| utf16_order(text, a, b)));
            }
            _ => {}
        }
        term
    }

    fn check_equality(&self, ty: &Type, seen: &mut Vec<Type>) -> Step<()> {
        if seen.contains(ty) {
            return Ok(());
        }
        if seen.len() == MAX_FLOWS {
            return unknown("it uses too many types");
        }
        seen.push(ty.clone());
        match self.kind(ty)? {
            Kind::Float => unknown("it compares values that contain a float"),
            Kind::Map(_) => unknown("it compares maps, whose equality ignores entry order"),
            Kind::Set(_) => {
                unknown("it compares sets, whose equality ignores order and duplicates")
            }
            Kind::List(item) => self.check_equality(&item, seen),
            Kind::Data(variants) => {
                variants.iter().flatten().try_for_each(|field| self.check_equality(field, seen))
            }
            _ => Ok(()),
        }
    }

    // Patterns

    /// Whether a value matches a pattern.
    fn matches(&mut self, frame: Frame<'a>, pattern: &'a Pattern, value: &str) -> Step<Term> {
        let ty = self.ty(frame, &pattern.ty);
        let conditions = match &pattern.kind {
            PatternKind::Wildcard | PatternKind::Binding(_) => Vec::new(),
            PatternKind::Literal(wanted) => {
                let wanted = self.constant(wanted, &ty)?;
                let equal = if let Kind::Float = self.kind(&ty)? {
                    float_equality(value, &wanted)
                } else {
                    format!("(= {value} {wanted})")
                };
                vec![equal]
            }
            PatternKind::Range { start, end } => {
                let start = self.constant(start, &ty)?;
                let end = self.constant(end, &ty)?;
                vec![format!("(<= {start} {value} {end})")]
            }
            PatternKind::Variant { variant, fields } => {
                let variant = *variant as usize;
                let mut all = vec![self.is_variant(&ty, variant, value)?];
                all.extend(self.match_fields(frame, &ty, variant, fields, value)?);
                all
            }
            PatternKind::Product(fields) => self.match_fields(frame, &ty, 0, fields, value)?,
            PatternKind::Ok(inner) => {
                let field = self.field(&ty, 0, 0, value)?;
                vec![self.is_variant(&ty, 0, value)?, self.matches(frame, inner, &field)?]
            }
            PatternKind::Err(inner) => {
                let error = self.error_of(value, &ty)?;
                let is_ok = self.is_variant(&ty, 0, value)?;
                vec![format!("(not {is_ok})"), self.matches(frame, inner, &error)?]
            }
            PatternKind::Member { member, pattern } => {
                let member = *member as usize;
                let field = self.field(&ty, member, 0, value)?;
                vec![self.is_variant(&ty, member, value)?, self.matches(frame, pattern, &field)?]
            }
            PatternKind::Or(choices) => {
                let choices: Step<Vec<_>> =
                    choices.iter().map(|choice| self.matches(frame, choice, value)).collect();
                let choices = choices?;
                if choices.iter().any(|choice| choice == "true") {
                    Vec::new()
                } else {
                    vec![format!("(or {})", choices.join(" "))]
                }
            }
        };
        Ok(all(&conditions.into_iter().filter(|c| c != "true").collect::<Vec<_>>()))
    }

    fn match_fields(
        &mut self,
        frame: Frame<'a>,
        ty: &Type,
        variant: usize,
        fields: &'a [Pattern],
        value: &str,
    ) -> Step<Vec<Term>> {
        let mut conditions = Vec::new();
        for (index, pattern) in fields.iter().enumerate() {
            let field = self.field(ty, variant, index, value)?;
            conditions.push(self.matches(frame, pattern, &field)?);
        }
        Ok(conditions)
    }

    /// Declares the variables of a pattern that matches.
    fn bind(
        &mut self,
        frame: Frame<'a>,
        pattern: &'a Pattern,
        value: &str,
        state: &mut State,
    ) -> Step<()> {
        let ty = self.ty(frame, &pattern.ty);
        let (variant, fields) = match &pattern.kind {
            PatternKind::Wildcard | PatternKind::Literal(_) | PatternKind::Range { .. } => {
                return Ok(());
            }
            PatternKind::Binding(local) => {
                let value = self.short(value.to_string(), &ty)?;
                state.locals.insert(*local, value);
                return Ok(());
            }
            PatternKind::Err(inner) => {
                let error = self.error_of(value, &ty)?;
                return self.bind(frame, inner, &error, state);
            }
            PatternKind::Or(choices) => return self.bind_choice(frame, choices, value, state),
            PatternKind::Variant { variant, fields } => (*variant as usize, &fields[..]),
            PatternKind::Product(fields) => (0, &fields[..]),
            PatternKind::Ok(inner) => (0, std::slice::from_ref(&**inner)),
            PatternKind::Member { member, pattern } => {
                (*member as usize, std::slice::from_ref(&**pattern))
            }
        };
        for (index, pattern) in fields.iter().enumerate() {
            let field = self.field(&ty, variant, index, value)?;
            self.bind(frame, pattern, &field, state)?;
        }
        Ok(())
    }

    /// Every choice has the same variables. The first one that matches gives their values.
    fn bind_choice(
        &mut self,
        frame: Frame<'a>,
        choices: &'a [Pattern],
        value: &str,
        state: &mut State,
    ) -> Step<()> {
        let Some((choice, rest)) = choices.split_first() else { return Ok(()) };
        let mut first = state.clone();
        self.bind(frame, choice, value, &mut first)?;
        if rest.is_empty() {
            *state = first;
            return Ok(());
        }
        self.bind_choice(frame, rest, value, state)?;
        let matches = self.matches(frame, choice, value)?;
        for (local, other) in &mut state.locals {
            let own = &first.locals[local];
            if own != other {
                *other = format!("(ite {matches} {own} {other})");
            }
        }
        Ok(())
    }

    // Statements

    fn statement(
        &mut self,
        frame: Frame<'a>,
        statement: &'a Statement,
        state: State,
    ) -> Step<Flows<()>> {
        match statement {
            Statement::Expr(value) => {
                let flows = self.eval(frame, value, state)?;
                self.then(flows, |_, state, _| Ok(vec![(state, Exit::Value(()))]))
            }
            Statement::Let { pattern, value, otherwise } => {
                self.let_binding(frame, pattern, value, otherwise.as_ref(), state)
            }
            Statement::Assign { place, operator, value } => {
                let mut parts = Vec::new();
                indexes(place, &mut parts);
                parts.push(value);
                let ty = self.ty(frame, &place.ty);
                let flows = self.eval_all(frame, &parts, state)?;
                self.then(flows, |this, mut state, mut values| {
                    let mut value = values.pop().expect("the value is the last part");
                    if let Some(operator) = operator {
                        let old = this.read(frame, place, &values, &mut state)?;
                        let site = Site { frame, span: place.span };
                        value = this.binary(*operator, &old, &value, &ty, &mut state, site)?;
                    }
                    this.write(frame, place, &values, value, &mut state)?;
                    Ok(vec![(state, Exit::Value(()))])
                })
            }
        }
    }

    fn let_binding(
        &mut self,
        frame: Frame<'a>,
        pattern: &'a Pattern,
        value: &'a Expr,
        otherwise: Option<&'a Expr>,
        mut state: State,
    ) -> Step<Flows<()>> {
        if let PatternKind::Binding(local) = pattern.kind
            && matches!(value.kind, ExprKind::Function(_) | ExprKind::Closure { .. })
            && otherwise.is_none()
            && !frame.body.locals[local.0 as usize].mutable
        {
            if matches!(value.kind, ExprKind::Closure { .. }) {
                state.captures.insert(local, std::rc::Rc::new(state.locals.clone()));
            }
            self.callbacks.insert((frame.id, local), value);
            return Ok(vec![(state, Exit::Value(()))]);
        }
        let ty = self.ty(frame, &value.ty);
        let flows = self.eval(frame, value, state)?;
        self.then(flows, |this, mut state, value| {
            let value = this.short(value, &ty)?;
            let mut flows = Vec::new();
            if let Some(otherwise) = otherwise {
                let matches = this.matches(frame, pattern, &value)?;
                let mut other = state.clone();
                other.path.push(format!("(not {matches})"));
                let exits = this.eval(frame, otherwise, other)?;
                flows = this.then(exits, |_, _, _| unknown("the `else` of `let` did not exit"))?;
                state.path.push(matches);
            }
            this.bind(frame, pattern, &value, &mut state)?;
            flows.push((state, Exit::Value(())));
            Ok(flows)
        })
    }

    fn require_index(
        &mut self,
        data: &str,
        index: &str,
        inside: Term,
        state: &mut State,
        site: Site<'a>,
    ) -> Step<()> {
        if let Ok(at) = index.parse::<usize>()
            && self.fold_length(data, state).is_some_and(|length| at < length)
        {
            return Ok(());
        }
        self.require(state, inside, site)
    }

    fn read_index(
        &mut self,
        ty: &Type,
        data: &str,
        index: &str,
        state: &mut State,
        site: Site<'a>,
    ) -> Step<Term> {
        let (inside, value) = match self.kind(ty)? {
            Kind::List(_) => self.list_read(data, index, state)?,
            Kind::Bytes => self.read_byte(data, index)?,
            Kind::Map(_) => {
                let (present, value) = self.map_lookup(ty, data, index)?;
                self.require(state, present, site)?;
                return Ok(value);
            }
            _ => return unknown("it indexes an unsupported type"),
        };
        self.require_index(data, index, inside, state, site)?;
        Ok(value)
    }

    /// The value of a place. `indexes` has the values of the indexes in it, the outer one last.
    fn read(
        &mut self,
        frame: Frame<'a>,
        place: &'a Expr,
        indexes: &[Term],
        state: &mut State,
    ) -> Step<Term> {
        match &place.kind {
            ExprKind::Local(local) => Ok(state.locals[local].clone()),
            ExprKind::Field { value, index } => {
                let of = self.ty(frame, &value.ty);
                let value = self.read(frame, value, indexes, state)?;
                self.field(&of, 0, *index as usize, &value)
            }
            ExprKind::Index { value, .. } => {
                let of = self.ty(frame, &value.ty);
                let (index, rest) = indexes.split_last().expect("each index has a value");
                let data = self.read(frame, value, rest, state)?;
                self.read_index(&of, &data, index, state, Site { frame, span: place.span })
            }
            _ => unreachable!("the checker allows only variables and their parts"),
        }
    }

    fn write(
        &mut self,
        frame: Frame<'a>,
        place: &'a Expr,
        indexes: &[Term],
        new: Term,
        state: &mut State,
    ) -> Step<()> {
        let ty = self.ty(frame, &place.ty);
        let new = self.short(new, &ty)?;
        match &place.kind {
            ExprKind::Local(local) => {
                state.locals.insert(*local, new);
                Ok(())
            }
            ExprKind::Field { value, index } => {
                let of = self.ty(frame, &value.ty);
                let old = self.read(frame, value, indexes, state)?;
                let Kind::Data(variants) = self.kind(&of)? else { unreachable!("it has fields") };
                let mut fields = Vec::new();
                for position in 0..variants[0].len() {
                    fields.push(if position == *index as usize {
                        new.clone()
                    } else {
                        self.field(&of, 0, position, &old)?
                    });
                }
                let whole = self.record(&of, fields)?;
                self.write(frame, value, indexes, whole, state)
            }
            ExprKind::Index { value, .. } => {
                let of = self.ty(frame, &value.ty);
                let (index, rest) = indexes.split_last().expect("each index has a value");
                let data = self.read(frame, value, rest, state)?;
                let site = Site { frame, span: place.span };
                let whole = self.write_index(&of, data, index, new, state, site)?;
                self.write(frame, value, rest, whole, state)
            }
            _ => unreachable!("the checker allows only variables and their parts"),
        }
    }

    fn write_index(
        &mut self,
        ty: &Type,
        data: Term,
        index: &Term,
        new: Term,
        state: &mut State,
        site: Site<'a>,
    ) -> Step<Term> {
        match self.kind(ty)? {
            Kind::Map(pair) => {
                let entry = self.record(&pair, vec![index.clone(), new])?;
                let at = self.map_position(&pair, &data, index)?;
                self.put_entry(ty, &data, index, &entry, at)
            }
            kind @ (Kind::Bytes | Kind::List(_)) => {
                self.require_index(&data, index, self.has_index(&data, index), state, site)?;
                let is_bytes = matches!(kind, Kind::Bytes);
                let new = if is_bytes { self.checked_byte(&new, state, site)? } else { new };
                let list = self.define(splice_item(&data, index, Some(&new)), ty)?;
                if is_bytes {
                    state.preserve_tail(&data, &list, &format!("(+ {index} 1)"));
                }
                self.record_read_source(&list, &data);
                // A second write at the same position hides the first one.
                // Keep the original record intact for aliases of the intermediate value.
                let source = match self.updates.get(&data) {
                    Some((old, at, Replacement::Item(_))) if at == index => old.clone(),
                    _ => data,
                };
                self.updates.insert(list.clone(), (source, index.clone(), Replacement::Item(new)));
                Ok(list)
            }
            _ => unknown("it indexes an unsupported type"),
        }
    }

    // Calls

    fn specialize(&self, frame: Frame, callee: &hir::Callee) -> hir::Callee {
        let change = |ty: &Type| self.ty(frame, ty);
        hir::Callee {
            item: callee.item,
            method: callee.method,
            type_args: callee.type_args.iter().map(change).collect(),
            implementer: callee.implementer.as_ref().map(change),
        }
    }

    fn closure_path(&self, code: &Callee) -> Option<String> {
        let (item, method) = match code {
            Callee::Native(native) => (native.item, native.method),
            Callee::Function(FunctionId::Body(id)) if id.item == self.context.option => {
                (id.item, id.method)
            }
            _ => return None,
        };
        Some(path_in_module(&self.analysis.signatures, item, method))
    }

    fn call(
        &mut self,
        frame: Frame<'a>,
        callee: &'a hir::Callee,
        receiver: Option<&'a Expr>,
        args: &'a [Arg],
        expr: &'a Expr,
        state: State,
    ) -> Step<Flows<Term>> {
        let site = Site { frame, span: expr.span };
        if callee.item == self.context.assert {
            let unit = self.data(&Type::unit(), 0, &[])?;
            let flows = self.eval(frame, &args[0].value, state)?;
            return self.then(flows, |this, mut state, holds| {
                this.require(&mut state, holds, site)?;
                Ok(vec![(state, Exit::Value(unit.clone()))])
            });
        }
        let callee = self.specialize(frame, callee);
        let signature = self.context.signature(&callee);
        let ty = self.ty(frame, &expr.ty);
        let code = self.context.callee(&callee);
        if let (Callee::Native(native), Some(true)) = (&code, signature.receiver) {
            let path = path_in_module(&self.analysis.signatures, native.item, native.method);
            let place = receiver.expect("a method has a receiver");
            return self.change_collection(site, &path, place, args, &ty, state);
        }
        let mutable = signature.receiver == Some(true) || args.iter().any(|arg| arg.mutable);
        if mutable && (!signature.pure || !matches!(code, Callee::Function(FunctionId::Body(_)))) {
            return unknown(format!("it calls `{}`, which changes its argument", signature.name));
        }
        if let (Callee::Native(native), Some(items), [arg]) = (&code, receiver, args)
            && let ExprKind::Range { start, end, inclusive } = &arg.value.kind
        {
            let path = path_in_module(&self.analysis.signatures, native.item, native.method);
            if matches!(&*path, "bytes::slice" | "List::slice" | "str::slice") {
                self.trust(&path);
                return self.slice(site, items, start, end, *inclusive, state);
            }
        }
        if let (Some(receiver), [start, combine]) = (receiver, args)
            && start.param == 0
            && let Some(closure) = self.callback(frame, &combine.value)
            && self.closure_path(&code).as_deref() == Some("List::fold")
        {
            return self.fold_list(receiver, &start.value, closure, state);
        }
        if let (Some(receiver), [arg]) = (receiver, args)
            && let Some(closure) = self.callback(frame, &arg.value)
            && let Some(path) = self.closure_path(&code)
        {
            return self.call_with_closure(&path, receiver, closure, &ty, state);
        }
        if let (Callee::Native(native), Some(receiver), [other]) = (&code, receiver, args)
            && effect::has_no_effect(self.context, &other.value)
        {
            let path = path_in_module(&self.analysis.signatures, native.item, native.method);
            if let "Option::unwrap_or" | "Fallible::unwrap_or" | "Option::or" | "Option::or_error" =
                &*path
            {
                self.trust(&path);
                let result = (path == "Option::or_error").then_some(&ty);
                let is_whole = path == "Option::or";
                return self.value_or(frame, receiver, &other.value, result, is_whole, state);
            }
        }
        let offset = usize::from(receiver.is_some());
        let mut inputs = CallInputs::default();
        if let Some(value) = receiver {
            inputs.push(0, signature.receiver == Some(true), value)?;
        }
        for arg in args {
            inputs.push(offset + arg.param as usize, arg.mutable, &arg.value)?;
        }
        let flows = self.eval_all(frame, &inputs.expressions, state)?;
        self.then(flows, |this, mut state, mut values| {
            let mut all = vec![None; offset + signature.params.len()];
            for &(slot, index) in &inputs.values {
                all[slot] = Some(std::mem::take(&mut values[index]));
            }
            if let Callee::Native(native) = &code {
                let values: Vec<_> = all.into_iter().flatten().collect();
                let receiver = receiver.map(|receiver| this.ty(frame, &receiver.ty));
                return this.call_native(*native, &values, receiver.as_ref(), &ty, state, site);
            }
            let Callee::Function(FunctionId::Body(id)) = code else {
                return unknown(format!(
                    "it calls `{}` through a trait or a library",
                    signature.name
                ));
            };
            if !mutable
                && receiver.is_some()
                && let Some(value) = &all[0]
                && let Some(result) = this.prelude_model(id, value, &ty, &mut state)?
            {
                return Ok(vec![(state, Exit::Value(result))]);
            }
            let types = this.method_types(&callee, id);
            // A proof is short, so the few lists stay until the end of the process.
            let inner = this.frame(id, Vec::leak(types))?;
            let mut locals = this.bind_arguments(&callee, inner, all, &mut state)?;
            for arg in &inputs.places {
                let value =
                    this.read(frame, arg.place, &values[arg.indices.clone()], &mut state)?;
                locals.insert(inner.body.params[arg.slot], value);
            }
            for (local, value) in &mut locals {
                let ty = this.ty(inner, &inner.body.locals[local.0 as usize].ty);
                *value = this.short(std::mem::take(value), &ty)?;
            }
            if mutable {
                let places = &inputs.places;
                if inner.body.requires.is_empty() && inner.body.ensures.is_empty() {
                    return this.inline_mutation(inner, locals, state, frame, places, &values);
                }
                let (end, result) =
                    this.use_mutation_contract(inner, locals, &mut state, &ty, places, site)?;
                let state = this.write_places(frame, inner, places, &values, end, &state)?;
                return Ok(vec![(state, Exit::Value(result))]);
            }
            this.run_body(inner, locals, state, &ty, signature.pure, site)
        })
    }

    fn bind_arguments(
        &mut self,
        callee: &hir::Callee,
        inner: Frame<'a>,
        arguments: Vec<Option<Term>>,
        state: &mut State,
    ) -> Step<HashMap<LocalId, Term>> {
        let offset = usize::from(self.context.signature(callee).receiver.is_some());
        let mut locals = HashMap::default();
        for (index, argument) in arguments.into_iter().enumerate() {
            let value = if let Some(value) = argument {
                value
            } else if index < offset
                || self.context.signature(callee).params[index - offset].mutable
            {
                // Mutable places are read after defaults, just as in lowering.
                continue;
            } else {
                let id = BodyId { item: callee.item, method: callee.method };
                let owner = self.frame(id, inner.types)?;
                let default =
                    owner.body.defaults[index - offset].as_ref().expect("it has a default");
                let start = State { path: std::mem::take(&mut state.path), ..State::default() };
                let (next, value) = self.condition(owner, default, start)?;
                state.path = next.path;
                value
            };
            locals.insert(inner.body.params[index], value);
        }
        Ok(locals)
    }

    /// Prelude methods with a trusted model instead of an inlined body.
    fn prelude_model(
        &mut self,
        id: BodyId,
        value: &str,
        ty: &Type,
        state: &mut State,
    ) -> Step<Option<Term>> {
        if self.program.module(id.item.module).source.name != PRELUDE
            || !matches!(self.analysis.signatures.get(id.item), Signature::Type(_))
        {
            return Ok(None);
        }
        let path = path_in_module(&self.analysis.signatures, id.item, id.method);
        let result = match path.as_str() {
            "bytes::enumerate" => self.pair_view(PairSource::Bytes(value.into()), ty, state)?,
            _ => return Ok(None),
        };
        self.trust(&path);
        self.short(result, ty).map(Some)
    }

    fn call_native(
        &mut self,
        native: Native,
        values: &[Term],
        receiver: Option<&Type>,
        ty: &Type,
        mut state: State,
        site: Site<'a>,
    ) -> Step<Flows<Term>> {
        let path = path_in_module(&self.analysis.signatures, native.item, native.method);
        if path == "panic" {
            self.require(&mut state, "false".into(), site)?;
            return Ok(Vec::new());
        }
        let module = &self.program.module(native.item.module).source.name;
        let value = if module == PRELUDE && matches!(path.as_str(), "min_ordered" | "max_ordered") {
            let minimum = path == "min_ordered";
            self.trust(if minimum { "List::min" } else { "List::max" });
            self.list_extreme(&values[0], minimum, ty, &mut state)?
        } else if module == PRELUDE && path == "sort_ordered" {
            self.trust("List::sorted");
            self.sorted_list(&values[0], ty, &mut state)?
        } else if path == "read" && module == "std::binary" {
            self.trust("std::binary::read");
            let Signature::Function(sig) = self.analysis.signatures.get(native.item) else {
                unreachable!()
            };
            self.binary_read(values, &sig.params[2].ty, &sig.params[3].ty, ty)?
        } else if module == "std::binary" && matches!(path.as_str(), "pack" | "unpack") {
            self.trust(&format!("{module}::{path}"));
            let Signature::Function(sig) = self.analysis.signatures.get(native.item) else {
                unreachable!()
            };
            let args = [&*values[0], &*values[1], &*values[2]];
            let [first, format, order] = [0, 1, 2].map(|index| &sig.params[index].ty);
            if path == "pack" {
                self.pack(args, [first, format, order], ty)?
            } else {
                self.unpack(args, [format, order], ty)?
            }
        } else if module == "std::hash" && matches!(path.as_str(), "sha256" | "sha512") {
            self.trust(&format!("{module}::{path}"));
            let name = if path == "sha256" { "sha256" } else { "sha512" };
            self.hash(name, &values[0], ty)?
        } else {
            let value = self.native(&path, values, receiver, ty, &mut state, site)?;
            self.trust(&path);
            value
        };
        let value = self.short(value, ty)?;
        if path == "float::to_num" {
            let payload = self.field(ty, SOME as usize, 0, &value)?;
            let source = &values[0];
            let rounded = format!("(ite (fp.isZero {source}) {POSITIVE_FLOAT_ZERO} {source})");
            self.float_num_payloads.insert(payload, rounded);
        }
        Ok(vec![(state, Exit::Value(value))])
    }

    fn run_body(
        &mut self,
        inner: Frame<'a>,
        locals: HashMap<LocalId, Term>,
        state: State,
        ty: &Type,
        pure: bool,
        site: Site<'a>,
    ) -> Step<Flows<Term>> {
        if inner.body.requires.is_empty() && inner.body.ensures.is_empty() {
            self.inline(inner, locals, state, ty)
        } else {
            self.use_contract(inner, locals, state, ty, pure, site)
        }
    }

    /// `optional.unwrap_or(other)`, where only a missing value needs `other`. With a fallible
    /// `result`, it is `optional.or_error(other)`, and with `is_whole`, it is `optional.or(other)`.
    fn value_or(
        &mut self,
        frame: Frame<'a>,
        optional: &'a Expr,
        other: &'a Expr,
        result: Option<&Type>,
        is_whole: bool,
        state: State,
    ) -> Step<Flows<Term>> {
        let of = self.ty(frame, &optional.ty);
        let good = if matches!(of, Type::Fallible { .. }) { 0 } else { SOME as usize };
        let flows = self.eval(frame, optional, state)?;
        self.then(flows, |this, state, value| {
            let value = this.short(value, &of)?;
            let is_good = if !matches!(of, Type::Fallible { .. })
                && value == this.data(&of, NONE as usize, &[])?
            {
                "false".into()
            } else {
                this.is_variant(&of, good, &value)?
            };
            this.split(frame, &is_good, state, |this, state, is_good| {
                if is_good && is_whole {
                    return Ok(vec![(state, Exit::Value(value.clone()))]);
                }
                if is_good {
                    let inner = this.field(&of, good, 0, &value)?;
                    let kept = result.map(|ty| this.data(ty, 0, std::slice::from_ref(&inner)));
                    return Ok(vec![(state, Exit::Value(kept.unwrap_or(Ok(inner))?))]);
                }
                let flows = this.eval(frame, other, state)?;
                let Some(result) = result else { return Ok(flows) };
                let from = this.ty(frame, &other.ty);
                this.then(flows, |this, state, error| {
                    let failure = this.failure(&error, &from, result)?;
                    Ok(vec![(state, Exit::Value(failure))])
                })
            })
        })
    }

    /// The types for the parameters of the body that a call runs. A method of a type gets the
    /// arguments of the type itself.
    fn method_types(&self, callee: &hir::Callee, id: BodyId) -> Vec<Type> {
        match &callee.implementer {
            Some(Type::Named(Named { args, .. })) if id.item != callee.item => args.to_vec(),
            _ => callee.type_args.clone(),
        }
    }

    fn inline(
        &mut self,
        frame: Frame<'a>,
        locals: HashMap<LocalId, Term>,
        state: State,
        ty: &Type,
    ) -> Step<Flows<Term>> {
        self.enter_inline(frame)?;
        let start = State { locals, ..State::default() };
        let flows = self.eval_body(frame, &frame.body.value, ty, start, state);
        self.stack.pop();
        flows
    }

    fn enter_inline(&mut self, frame: Frame<'a>) -> Step<()> {
        if self.stack.contains(&frame.id) {
            let name = self.name_of(frame.id);
            return unknown(format!("`{name}` is recursive; give it an `ensures`"));
        }
        self.stack.push(frame.id);
        Ok(())
    }

    /// Distinct roots cannot alias. Each exit, including an early return, commits its own writes.
    fn inline_mutation(
        &mut self,
        inner: Frame<'a>,
        locals: HashMap<LocalId, Term>,
        mut caller: State,
        frame: Frame<'a>,
        places: &[MutableArgument<'a>],
        values: &[Term],
    ) -> Step<Flows<Term>> {
        self.enter_inline(inner)?;
        let start = State { locals, path: std::mem::take(&mut caller.path), ..State::default() };
        let flows = self.eval(inner, &inner.body.value, start);
        self.stack.pop();
        let mut results = Vec::new();
        for (end, exit) in flows? {
            let state = self.write_places(frame, inner, places, values, end, &caller)?;
            results.push((state, Exit::Value(exit.function_value())));
        }
        Ok(results)
    }

    /// The caller after a call that ended in the state `end`, with the last value of each place.
    fn write_places(
        &mut self,
        frame: Frame<'a>,
        inner: Frame<'a>,
        places: &[MutableArgument<'a>],
        values: &[Term],
        mut end: State,
        caller: &State,
    ) -> Step<State> {
        let mut state = State { path: end.path, ..caller.clone() };
        for arg in places {
            let value = end.locals.remove(&inner.body.params[arg.slot]).expect("mutable parameter");
            self.write(frame, arg.place, &values[arg.indices.clone()], value, &mut state)?;
        }
        Ok(state)
    }

    /// As `use_contract`, for a function that changes places. `requires` reads their values before
    /// the call. About their values after it, only what `ensures` says is known.
    fn use_mutation_contract(
        &mut self,
        inner: Frame<'a>,
        locals: HashMap<LocalId, Term>,
        caller: &mut State,
        ty: &Type,
        places: &[MutableArgument<'a>],
        site: Site<'a>,
    ) -> Step<(State, Term)> {
        let mut callee =
            self.meet_requires(inner, locals, std::mem::take(&mut caller.path), site)?;
        for arg in places {
            let param = inner.body.params[arg.slot];
            let ty = self.ty(inner, &inner.body.locals[param.0 as usize].ty);
            callee.locals.insert(param, self.symbol(&ty)?);
        }
        let result = self.symbol(ty)?;
        Ok((self.assume_ensures(inner, callee, &result)?, result))
    }

    /// A return leaves this body, not its caller. Only path facts cross the call boundary.
    fn eval_body(
        &mut self,
        frame: Frame<'a>,
        body: &'a Expr,
        ty: &Type,
        mut start: State,
        mut caller: State,
    ) -> Step<Flows<Term>> {
        start.path = std::mem::take(&mut caller.path);
        let flows = self.eval(frame, body, start.clone())?;
        let Some((end, value)) = self.join(&start, flows, ty)?.pop() else {
            return Ok(Vec::new());
        };
        caller.path = end.path;
        Ok(vec![(caller, value)])
    }

    /// On a path that assumes a conjunction, each operand is a fact. Keep them
    /// separate so later bounds can read an equality without solving a conditional.
    fn assume_contracts(
        &mut self,
        frame: Frame<'a>,
        conditions: &'a [Expr],
        mut state: State,
    ) -> Step<State> {
        let initial = state.path.len();
        let mut pending: Vec<_> = conditions.iter().rev().collect();
        while let Some(condition) = pending.pop() {
            if let ExprKind::Binary { operator: BinaryOp::And, left, right } = &condition.kind {
                pending.extend([right.as_ref(), left.as_ref()]);
                continue;
            }
            if state.path.len() > initial
                && !self.simple_bound(condition)
                && !self.may_reach(&state)?
            {
                break;
            }
            let (next, holds) = self.contract(frame, condition, state)?;
            state = next;
            state.path.push(holds);
        }
        Ok(state)
    }

    /// Comparing integer locals and literals cannot fail. Submit consecutive
    /// comparisons together instead of asking about each longer prefix.
    fn simple_bound(&self, condition: &Expr) -> bool {
        let ExprKind::Binary { left, right, .. } = &condition.kind else { return false };
        let atom = |expr: &Expr| matches!(expr.kind, ExprKind::Local(_) | ExprKind::Literal(_));
        atom(left) && atom(right) && matches!(self.kind(&left.ty), Ok(Kind::Int))
    }

    fn contract(&mut self, frame: Frame<'a>, expr: &'a Expr, state: State) -> Step<(State, Term)> {
        let outer = std::mem::replace(&mut self.in_contract, true);
        let result = self.condition(frame, expr, state);
        self.in_contract = outer;
        result
    }

    /// The result of a pure function: equal arguments give equal results, and nothing else is known.
    fn application(
        &mut self,
        frame: Frame<'a>,
        locals: &HashMap<LocalId, Term>,
        ty: &Type,
    ) -> Step<Term> {
        let same =
            |(id, types, _): &&(BodyId, Vec<Type>, String)| *id == frame.id && types == frame.types;
        let name = match self.functions.iter().find(same) {
            Some((_, _, name)) => name.clone(),
            None => {
                let params = &frame.body.params;
                let types =
                    params.iter().map(|p| self.ty(frame, &frame.body.locals[p.0 as usize].ty));
                let types: Vec<_> = types.collect();
                let sorts = types.iter().map(|ty| self.sort(ty)).collect::<Result<Vec<_>, _>>()?;
                let result = self.sort(ty)?;
                let name = self.unused_name();
                self.tell(&format!("(declare-fun {name} ({}) {result})", sorts.join(" ")))?;
                self.functions.push((frame.id, frame.types.to_vec(), name.clone()));
                name
            }
        };
        let args: Vec<_> = frame.body.params.iter().map(|param| locals[param].as_str()).collect();
        let term = if args.is_empty() { name } else { format!("({name} {})", args.join(" ")) };
        self.short(term, ty)
    }

    fn record_dependency(&mut self, inner: Frame) -> Step<()> {
        // Bound recursive expansion such as T -> List<T> by the instance itself,
        // not by which caller happened to request its proof first.
        const MAX_TYPE_PARTS: usize = 32;
        let mut parts = 0;
        let mut too_large = |_: &Type| {
            parts += 1;
            parts > MAX_TYPE_PARTS
        };
        if inner.types.iter().any(|ty| ty.visit_until(&mut too_large)) {
            return unknown(format!(
                "the type arguments of `{}` exceed {MAX_TYPE_PARTS} type parts",
                self.name_of(inner.id)
            ));
        }
        let dependency = Instance { body: inner.id, types: inner.types.to_vec() };
        if !self.uses.contains(&dependency) {
            self.uses.push(dependency);
        }
        Ok(())
    }

    /// Requires what the callee requires, and knows about the result only what it ensures.
    fn use_contract(
        &mut self,
        inner: Frame<'a>,
        locals: HashMap<LocalId, Term>,
        state: State,
        ty: &Type,
        is_pure: bool,
        site: Site<'a>,
    ) -> Step<Flows<Term>> {
        let callee = self.meet_requires(inner, locals, state.path, site)?;
        if self.in_contract {
            let result = self.application(inner, &callee.locals, ty)?;
            return Ok(vec![(State { path: callee.path, ..state }, Exit::Value(result))]);
        }
        let result = if is_pure {
            let result = self.application(inner, &callee.locals, ty)?;
            // The facts below would name the item of a closure.
            self.symbol_allowed()?;
            result
        } else {
            self.symbol(ty)?
        };
        let callee = self.assume_ensures(inner, callee, &result)?;
        Ok(vec![(State { path: callee.path, ..state }, Exit::Value(result))])
    }

    /// Requires what the callee requires of its arguments.
    fn meet_requires(
        &mut self,
        inner: Frame<'a>,
        locals: HashMap<LocalId, Term>,
        path: Vec<Term>,
        site: Site<'a>,
    ) -> Step<State> {
        self.record_dependency(inner)?;
        let mut callee = State { path, locals, ..State::default() };
        if !self.assumes {
            if self.required.contains(&inner.id) {
                let name = self.name_of(inner.id);
                return unknown(format!("the `requires` of `{name}` calls `{name}`"));
            }
            self.required.push(inner.id);
            for condition in &inner.body.requires {
                let (next, holds) = self.contract(inner, condition, callee)?;
                callee = next;
                self.require(&mut callee, holds, site)?;
            }
            self.required.pop();
        }
        Ok(callee)
    }

    /// Adds what the callee ensures about its result and the last values of its parameters.
    fn assume_ensures(
        &mut self,
        inner: Frame<'a>,
        mut callee: State,
        result: &Term,
    ) -> Step<State> {
        if let Some(local) = inner.body.result {
            callee.locals.insert(local, result.clone());
        }
        let outer = std::mem::replace(&mut self.assumes, true);
        let callee = self.assume_contracts(inner, &inner.body.ensures, callee);
        self.assumes = outer;
        callee
    }

    /// A predicate over a nested slice must use the same index as a read of its source.
    fn record_slice(&mut self, part: &str, list: &str, start: Term) {
        let source = match self.slices.get(list) {
            Some((original, offset)) => (original.clone(), format!("(+ {offset} {start})")),
            None => (list.to_owned(), start),
        };
        self.slices.insert(part.to_owned(), source);
    }

    fn slice(
        &mut self,
        site: Site<'a>,
        items: &'a Expr,
        start: &'a Expr,
        end: &'a Expr,
        inclusive: bool,
        state: State,
    ) -> Step<Flows<Term>> {
        let ty = self.ty(site.frame, &items.ty);
        let text = matches!(self.kind(&ty)?, Kind::Str);
        let mut parts = vec![items, start];
        if !matches!(end.kind, ExprKind::Length) {
            parts.push(end);
        }
        let flows = self.eval_all(site.frame, &parts, state)?;
        self.then(flows, |this, mut state, values| {
            let (items, start) = (&values[0], &values[1]);
            let length = if text { this.byte_len(items)? } else { this.length(items) };
            let end = match values.get(2) {
                Some(end) if inclusive => format!("(+ {end} 1)"),
                Some(end) => end.clone(),
                None => length.clone(),
            };
            let part = if text {
                this.text_slice(items, start, &end, &mut state, site)?
            } else if start == "0" && end == length {
                // A full slice preserves all snapshot facts, including reversal order.
                items.clone()
            } else {
                this.require(&mut state, format!("(<= 0 {start} {end} {length})"), site)?;
                let length = format!("(- {end} {start})");
                let part = format!("(seq.extract {items} {start} {length})");
                // A read at i uses the original position start + i. Otherwise Z3 must
                // recover that position from an extract with a symbolic start.
                this.record_slice(&part, items, start.clone());
                let part = this.list_part(items, part, &ty, &mut state, |text| {
                    format!("(str.substr {text} {start} {length})")
                })?;
                let count = this.slice_count(&values, inclusive, &state);
                this.counted_part(part, count, &ty, &mut state)?
            };
            Ok(vec![(state, Exit::Value(part))])
        })
    }

    fn slice_count(&self, values: &[Term], inclusive: bool, state: &State) -> Option<usize> {
        let start = &values[1];
        let width = match values.get(2) {
            Some(end) if end == start => 0,
            Some(end) => match end.strip_prefix(&format!("(+ {start} ")) {
                Some(offset) => offset.strip_suffix(')')?.parse::<usize>().ok()?,
                None => end.parse::<usize>().ok()?.checked_sub(start.parse().ok()?)?,
            },
            None => self.fold_length(&values[0], state)?.checked_sub(start.parse().ok()?)?,
        };
        width.checked_add(usize::from(inclusive))
    }

    fn counted_part(
        &mut self,
        part: Term,
        count: Option<usize>,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let Some(count) = count else { return Ok(part) };
        let part = self.short(part, ty)?;
        state.path.push(format!("(= (seq.len {part}) {count})"));
        Ok(part)
    }

    fn is_text_list(&self, ty: &Type) -> Step<bool> {
        let Kind::List(item) = self.kind(ty)? else { return Ok(false) };
        Ok(matches!(self.kind(&item)?, Kind::Str))
    }

    fn change_collection(
        &mut self,
        site: Site<'a>,
        path: &str,
        place: &'a Expr,
        args: &'a [Arg],
        ty: &Type,
        state: State,
    ) -> Step<Flows<Term>> {
        let frame = site.frame;
        if !matches!(
            path,
            "bytes::push"
                | "bytes::overwrite"
                | "List::overwrite"
                | "bytes::fill"
                | "List::fill"
                | "List::push"
                | "List::pop"
                | "Set::insert"
                | "Set::remove"
                | "Map::insert"
                | "Map::remove"
        ) {
            return unknown(format!("`prove` does not know `{path}`"));
        }
        self.trust(path);
        let mut parts = Vec::new();
        indexes(place, &mut parts);
        let count = parts.len();
        parts.extend(args.iter().map(|arg| &arg.value));
        let flows = self.eval_all(frame, &parts, state)?;
        self.then(flows, |this, mut state, mut values| {
            let arguments = parameter_order(args, values.drain(count..), args.len());
            let indexes = values.as_slice();
            let old = this.read(frame, place, indexes, &mut state)?;
            let of = this.ty(frame, &place.ty);
            let (new, result) = match path {
                "bytes::push" => {
                    let unit = one_item(&this.checked_byte(&arguments[0], &mut state, site)?);
                    let new = format!("(seq.++ {old} {unit})");
                    let bytes = this.resize_sequence(&of, &old, new, false, &mut state)?;
                    (bytes, this.data(ty, 0, &[])?)
                }
                "bytes::overwrite" | "List::overwrite" | "bytes::fill" | "List::fill" => {
                    let new = this.overwrite(&of, &old, &arguments, &mut state, site)?;
                    (new, this.data(ty, 0, &[])?)
                }
                "Set::insert" | "Set::remove" => {
                    this.change_set(&of, &old, &arguments[0], path == "Set::remove", &mut state)?
                }
                "List::push" => this.push_item(&of, &old, &arguments[0], ty, &mut state)?,
                "List::pop" => {
                    let (prefix, index) = split_prefix(&old);
                    let (present, last) = this.list_read(&old, &index, &mut state)?;
                    let list = this.resize_sequence(&of, &old, prefix, true, &mut state)?;
                    (list, this.option_value(ty, &present, last)?)
                }
                _ => this.change_map(&of, &old, &arguments, ty, &mut state)?,
            };
            this.write(frame, place, indexes, new, &mut state)?;
            Ok(vec![(state, Exit::Value(result))])
        })
    }

    fn overwrite(
        &mut self,
        ty: &Type,
        data: &str,
        args: &[Term],
        state: &mut State,
        site: Site<'a>,
    ) -> Step<Term> {
        let at = &args[0];
        let count = if args.len() == 2 { self.length(&args[1]) } else { args[1].clone() };
        let end = format!("(+ {at} {count})");
        self.require(state, format!("(<= 0 {at} {end} (seq.len {data}))"), site)?;
        let (part, replacement) = if let Some(value) = args.get(2) {
            let value = match self.kind(ty)? {
                Kind::Bytes => self.checked_byte(value, state, site)?,
                _ => value.clone(),
            };
            let part = self.filled_span(ty, &count, &value, state)?;
            (part, Replacement::Window { end: end.clone(), value: Some(value) })
        } else {
            (args[1].clone(), Replacement::Range(args[1].clone()))
        };
        let changed = self.define(splice(data, at, &end, &part), ty)?;
        state.preserve_tail(data, &changed, &end);
        self.record_read_source(&changed, data);
        self.updates.insert(changed.clone(), (data.into(), at.clone(), replacement));
        Ok(changed)
    }

    fn filled_span(
        &mut self,
        ty: &Type,
        count: &str,
        value: &str,
        state: &mut State,
    ) -> Step<Term> {
        if let Ok(n @ 0..=closures::STEP_LIMIT) = count.parse::<usize>() {
            let sort = self.sort(ty)?;
            return Ok(sequence(&sort, std::iter::repeat_n(one_item(value), n)));
        }
        // For larger or symbolic spans, direct reads still follow the write history.
        let part = self.symbol(ty)?;
        state.path.push(format!("(= (seq.len {part}) {count})"));
        Ok(part)
    }

    fn checked_byte(&mut self, value: &str, state: &mut State, site: Site<'a>) -> Step<Term> {
        self.require(state, format!("(<= 0 {value} 255)"), site)?;
        Ok(format!("((_ int2bv 8) {value})"))
    }

    fn resize_sequence(
        &mut self,
        of: &Type,
        old: &str,
        new: Term,
        pop: bool,
        state: &mut State,
    ) -> Step<Term> {
        let sequence = self.define(new, of)?;
        self.record_read_source(&sequence, old);
        if self.updates.contains_key(old) || self.resize_sources.contains_key(old) {
            let source = self.resize_sources.get(old).map_or(old, String::as_str);
            self.resize_sources.insert(sequence.clone(), source.into());
        }
        self.record_resize(old, &sequence, pop, state);
        Ok(sequence)
    }

    fn record_resize(&self, old: &str, new: &str, pop: bool, state: &mut State) {
        let Some(count) = self.fold_length(old, state) else { return };
        let length = if pop {
            count.saturating_sub(1)
        } else {
            let Some(next) = count.checked_add(1) else { return };
            next
        };
        state.path.push(format!("(= (seq.len {new}) {length})"));
    }

    fn needs_view_read(&self, list: &str) -> bool {
        self.read_sources.contains_key(list)
            || self.pair_views.contains_key(list)
            || self.reversed.contains_key(list)
            || self.char_views.contains(list)
            || self.selected_keys.contains_key(list)
            || self.set_views.contains_key(list)
            || self.read_choices.contains_key(list)
            || self.filters.contains_key(list)
            || self.concatenations.contains_key(list)
            || self.map_views.get(list).is_some_and(|view| view.key_pair.is_some())
    }

    fn record_read_source(&mut self, list: &str, old: &str) {
        if self.needs_view_read(old) {
            let source = self.read_sources.get(old).map_or(old, String::as_str);
            self.read_sources.insert(list.into(), source.into());
        }
    }

    /// A membership check on a conditional sequence can exhaust Z3's memory.
    /// Separate the two possible receivers of a read after an indexed set write.
    fn set_read_paths(
        &self,
        list: &str,
        index: &str,
        mut state: State,
        value: Term,
    ) -> Flows<Term> {
        if let Some((old, at, Replacement::Item(written))) = self.updates.get(list)
            && at != index
        {
            let equal = format!("(= {index} {at})");
            let different = format!("(not {equal})");
            if !state.path.contains(&equal) && !state.path.contains(&different) {
                let mut same = state.clone();
                same.path.push(equal);
                state.path.push(different);
                return vec![
                    (same, Exit::Value(written.clone())),
                    (state, Exit::Value(self.item(old, index))),
                ];
            }
        }
        vec![(state, Exit::Value(value))]
    }

    fn checked_membership(
        &self,
        of: &Type,
        list: &str,
        key: &str,
        state: &mut State,
    ) -> Step<Term> {
        let (Kind::List(item) | Kind::Set(item)) = self.kind(of)? else { unreachable!() };
        self.check_equality(&item, &mut Vec::new())?;
        self.set_write_facts(of, key, state);
        // A conditional can hide the source of a list. A fresh snapshot always has
        // the raw receiver's members, even if its creation branch was skipped.
        // Instantiate only this key: quantifying over strings can exhaust Z3.
        for (values, (ty, set)) in &self.set_views {
            if matches!(self.kind(ty)?, Kind::Set(element) if element == item) {
                let unit = one_item(key);
                state.path.push(format!(
                    "(= (seq.contains {values} {unit}) (seq.contains {set} {unit}))"
                ));
            }
        }
        Ok(self.membership(list, key, state))
    }

    fn set_write_facts(&self, of: &Type, key: &str, state: &mut State) {
        if let Some(writes) = self.set_writes.get(of) {
            let unit = one_item(key);
            for SetWrite { before, key: changed, after, removed } in writes {
                let was = format!("(seq.contains {before} {unit})");
                let now = if *removed {
                    format!("(and (distinct {changed} {key}) {was})")
                } else {
                    format!("(or (= {changed} {key}) {was})")
                };
                state.path.push(format!("(= (seq.contains {after} {unit}) {now})"));
            }
        }
    }

    fn change_set(
        &mut self,
        of: &Type,
        old: &str,
        key: &str,
        removed: bool,
        state: &mut State,
    ) -> Step<(Term, Term)> {
        let present = self.checked_membership(of, old, key, state)?;
        let (new, result) = if removed {
            // A key can occur many times in the sequence. Specify the surviving members
            // on demand rather than removing only the first occurrence.
            let rest = self.symbol(of)?;
            let count = self.set_count_function(of)?;
            state.path.push(survivors_in_order(old, key, &rest, &count));
            (rest, present)
        } else {
            let set = self.define(format!("(seq.++ {old} {})", one_item(key)), of)?;
            self.record_resize(old, &set, false, state);
            (set, format!("(not {present})"))
        };
        self.set_writes.entry(of.clone()).or_default().push(SetWrite {
            before: old.into(),
            key: key.into(),
            after: new.clone(),
            removed,
        });
        if removed {
            let count = self.set_count_function(of)?;
            self.record_set_counts(of, &count, state);
        }
        Ok((new, result))
    }

    fn push_item(
        &mut self,
        of: &Type,
        list: &str,
        value: &str,
        ty: &Type,
        state: &mut State,
    ) -> Step<(Term, Term)> {
        let item = one_item(value);
        let new = format!("(seq.++ {list} {item})");
        if self.is_text_list(of)? {
            state.path.push(format!(
                r#"(= (join_text {new} "") (str.++ (join_text {list} "") {value}))"#
            ));
        }
        let sequence = self.resize_sequence(of, list, new, false, state)?;
        // A later read can reach this list through a map entry rather than the concat.
        let last = item_at(&sequence, &format!("(- (seq.len {sequence}) 1)"));
        state.path.push(format!("(and (> (seq.len {sequence}) 0) (= {last} {value}))"));
        Ok((sequence, self.data(ty, 0, &[])?))
    }

    fn change_map(
        &mut self,
        of: &Type,
        map: &str,
        args: &[Term],
        ty: &Type,
        state: &mut State,
    ) -> Step<(Term, Term)> {
        let Kind::Map(pair) = self.kind(of)? else { unreachable!("map receiver") };
        let key = &args[0];
        let (present, position) = self.map_position(&pair, map, key)?;
        let value = self.field(&pair, 0, 1, &self.item(map, &position))?;
        let previous = self.option_value(ty, &present, value)?;
        let changed = match args {
            [_, _] => {
                let entry = self.record(&pair, args.to_vec())?;
                self.put_entry(of, map, key, &entry, (present, position))?
            }
            [_] => {
                let shorter = splice_item(map, &position, None);
                let result = self.define(format!("(ite {present} {shorter} {map})"), of)?;
                let after = self.position_term(&pair, &result, key)?;
                let write = MapWrite {
                    before: map.to_owned(),
                    key: key.clone(),
                    removed_at: Some(position),
                };
                self.map_writes.insert(result.clone(), write);
                state.path.push(format!("(< {after} 0)"));
                state.path.push(format!(
                    "(= (seq.len {result}) (- (seq.len {map}) (ite {present} 1 0)))"
                ));
                result
            }
            _ => unreachable!("insert or remove"),
        };
        Ok((changed, previous))
    }

    fn option_value(&mut self, ty: &Type, present: &str, value: Term) -> Step<Term> {
        let found = self.data(ty, SOME as usize, &[value])?;
        let none = self.data(ty, NONE as usize, &[])?;
        Ok(format!("(ite {present} {found} {none})"))
    }

    fn binary_read(&mut self, args: &[Term], format: &Type, order: &Type, ty: &Type) -> Step<Term> {
        let [data, at, kind, endian] = args else { unreachable!() };
        let big = self.is_variant(order, 1, endian)?;
        let mut result = self.data(ty, NONE as usize, &[])?;
        for (index, (size, signed)) in osso_runtime::binary::FORMATS.into_iter().enumerate() {
            let selected = self.data(format, index, &[])?;
            let fits = format!("(<= 0 {at} (- (seq.len {data}) {size}))");
            if kind == &selected {
                let word = self.word_at(data, at, (size, signed), &big)?;
                return self.option_value(ty, &fits, word);
            }
            let word = binary_word(data, at, size, signed, &big);
            let read = self.option_value(ty, &fits, word)?;
            result = format!("(ite (= {kind} {selected}) {read} {result})");
        }
        Ok(result)
    }

    fn scale_integer(
        &mut self,
        path: &str,
        base: &str,
        count: &str,
        state: &mut State,
    ) -> Step<Term> {
        if path == "int::pow" {
            return self.integer_power(base, count, state);
        }
        let scale = self.binary_power(count, state)?;
        Ok(match path {
            "int::shift_right" => format!("(div {base} {scale})"),
            _ if base == "1" => scale,
            _ => format!("(* {base} {scale})"),
        })
    }

    fn integer_power(&mut self, base: &str, count: &str, state: &mut State) -> Step<Term> {
        if base == "2" {
            return self.binary_power(count, state);
        }
        if base == "0" {
            return Ok(match known_power(count, state) {
                Some(0) => "1".into(),
                Some(_) => "0".into(),
                None => format!("(ite (= {count} 0) 1 0)"),
            });
        }
        let n = match self.fixed_exponent(count, state)? {
            Some(0) => return Ok("1".into()),
            Some(1) => return Ok(base.into()),
            Some(n @ 2..=POWER_LIMIT) => n,
            _ => {
                return unknown(format!(
                    "`prove` needs a known exponent in 0..={POWER_LIMIT} for `int::pow`"
                ));
            }
        };
        if let Some(value) = self.exact_number(base)
            && number::to_big(&value).bits() <= (BINARY_POWER_LIMIT / n) as u64
        {
            let power = number::power(&value, &Value::int(n as i64)).expect("bounded exponent");
            return Ok(numeric_term(&power, false));
        }
        Ok(format!("(let ((x {base})) (*{}))", " x".repeat(n)))
    }

    fn fixed_exponent(&mut self, count: &str, state: &State) -> Step<Option<usize>> {
        match known_power(count, state) {
            Some(n) => Ok(Some(n)),
            None => self.unique_count(count, state),
        }
    }

    fn binary_power(&mut self, count: &str, state: &mut State) -> Step<Term> {
        if let Some(n @ 0..=BINARY_POWER_LIMIT) = self.fixed_exponent(count, state)? {
            let power = number::shift_left(&Value::int(1), &Value::int(n as i64))
                .expect("the binary exponent fits u32");
            return Ok(show(&power));
        }
        // The runtime range check already established a nonnegative count.
        state.path.push(format!("(> {count} {POWER_LIMIT})"));
        let exceeds_limit = self.may_reach(state);
        state.path.pop();
        if exceeds_limit? {
            return unknown(format!(
                "`prove` needs a known binary exponent in 0..={BINARY_POWER_LIMIT} or a symbolic one in 0..={POWER_LIMIT}"
            ));
        }
        let cases: String =
            (0..POWER_LIMIT).map(|n| format!("(ite (= bits {n}) {} ", 1u128 << n)).collect();
        let last = 1u128 << POWER_LIMIT;
        let close = ")".repeat(POWER_LIMIT);
        Ok(format!("(let ((bits {count})) {cases}{last}{close})"))
    }

    fn exact_number(&self, term: &str) -> Option<Value> {
        solver::read_number(term, |name| self.named_numbers.get(name).cloned())
    }

    /// The reduced denominator identifies whole numbers and half-integers. Other
    /// fractions need not be in lowest terms in the solver's model.
    fn ratio_part(&self, value: &str, numerator: bool, state: &mut State) -> Term {
        let top = format!("(numerator {value})");
        let bottom = format!("(denominator {value})");
        if let Some(literal) = self.exact_number(value) {
            let n = numeric_term(&number::numerator(&literal), false);
            let d = numeric_term(&number::denominator(&literal), false);
            state.path.push(format!("(and (= {top} {n}) (= {bottom} {d}))"));
            return if numerator { n } else { d };
        }
        state.path.push(format!(
            "(and (> {bottom} 0) (= {value} (/ (to_real {top}) (to_real {bottom})))
                (= (= {bottom} 1) (is_int {value}))
                (= (= {bottom} 2) (= (- {value} (to_real (to_int {value}))) 0.5)))"
        ));
        if numerator { top } else { bottom }
    }

    /// Grouping never changes the first digit or the leading minus sign. A half rounds
    /// away from zero, so the sign disappears only above the negative half-unit.
    fn fixed_text(
        &mut self,
        value: &str,
        digits: &str,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let text = self.symbol(ty)?;
        let negative = format!("(str.prefixof \"-\" {text})");
        state.path.push(format!("(> (str.len {text}) {digits})"));
        if let Some(scale) = digits.parse().ok().and_then(|places| 10u128.checked_pow(places)) {
            state.path.push(format!("(= {negative} (<= (* 2.0 {scale}.0 {value}) (- 1.0)))"));
        } else {
            state.path.push(format!("(=> {negative} (< {value} 0.0))"));
            state.path.push(format!("(=> (<= {value} (- 0.5)) {negative})"));
        }
        Ok(text)
    }

    fn literal(&mut self, text: &str) -> Step<Term> {
        let term = text_term(text)?;
        if self.indexed_texts.contains_key(&term) {
            return Ok(term);
        }
        self.indexed_texts.insert(term.clone(), text.into());
        self.tell(&format!("(assert (= (text_key {term}) {term}))"))?;
        self.tell(&format!("(assert (= (byte_len {term}) {}))", text.len()))?;
        self.utf16_fact(format!("(= (utf16_len {term}) {})", text.encode_utf16().count()))?;
        if text.len() <= INDEXED_LITERAL_BYTES && !text.is_ascii() {
            self.index_literal(text, &term)?;
        }
        if let Some(pending) = &mut self.pending_bytes {
            pending.push((term.clone(), text.into()));
        } else {
            self.literal_bytes(&term, text)?;
        }
        Ok(term)
    }

    fn index_literal(&mut self, text: &str, term: &str) -> Step<()> {
        // Bind the string once instead of repeating it at every byte.
        let mut facts = format!("(assert (let ((s {term})) (and");
        let mut units = 0;
        for (index, (byte, c)) in text.char_indices().enumerate() {
            facts += &format!(
                " (= (char_index s {byte}) {index}) (= (byte_offset s {index}) {byte})
                (= (utf16_offset s {units}) {byte})"
            );
            if c.len_utf16() == 2 {
                facts += &format!(" (= (utf16_offset s {}) (- 1))", units + 1);
            }
            units += c.len_utf16();
            for inside in byte + 1..byte + c.len_utf8() {
                facts += &format!(" (= (char_index s {inside}) (- 1))");
            }
        }
        self.tell(&(facts + ")))"))
    }

    fn order_terms(
        &mut self,
        ty: &Type,
        a: &str,
        b: &str,
        state: &mut State,
    ) -> Step<(Term, Term)> {
        match self.kind(ty)? {
            Kind::Bytes => return self.byte_order(a, b, state),
            Kind::Str => {}
            _ => {
                let before = self.value_order(ty)?;
                return Ok((before(a, b), before(b, a)));
            }
        }
        let (a, b) = self.strip_common_prefix(a, b);
        // A proper prefix comes first even when neither text has a known order key.
        for (part, text) in [(a, b), (b, a)] {
            state.path.push(format!(
                "(=> (str.prefixof {part} {text}) (= (text_before {part} {text}) (distinct {part} {text})))"
            ));
        }
        Ok((text_before(a, b), text_before(b, a)))
    }

    /// Witness the first difference or the end of the shorter byte string.
    fn byte_order(&mut self, a: &str, b: &str, state: &mut State) -> Step<(Term, Term)> {
        self.symbol_allowed()?;
        // Rank the original operands so transitivity survives prefix cancellation.
        let left = format!("(byte_rank {a})");
        let right = format!("(byte_rank {b})");
        let (a, b) = self.strip_common_prefix(a, b);
        let at = format!("(byte_lcp {a} {b})");
        let (m, n) = (self.length(a), self.length(b));
        let (x, y) = (item_at(a, &at), item_at(b, &at));
        state.path.push(format!(
            "(and (= {at} (byte_lcp {b} {a})) (<= 0 {at} {m}) (<= {at} {n})
                  (= (seq.extract {a} 0 {at}) (seq.extract {b} 0 {at}))
                  (or (= {at} {m}) (= {at} {n}) (distinct {x} {y})))"
        ));
        let less = format!("(< {left} {right})");
        state.path.push(format!("(= {less} (and (< {at} {n}) (or (= {at} {m}) (bvult {x} {y}))))"));
        state.path.push(format!("(= (= {left} {right}) (= {a} {b}))"));
        Ok((less, format!("(< {right} {left})")))
    }

    /// Lexicographic order ignores matching leading terms, but not matching suffixes.
    fn strip_common_prefix<'t>(&'t self, mut a: &'t str, mut b: &'t str) -> (&'t str, &'t str) {
        while let (Some((left, x)), Some((right, y))) =
            (self.concatenations.get(a), self.concatenations.get(b))
            && left == right
        {
            (a, b) = (x, y);
        }
        (a, b)
    }

    fn concat_sequence(&mut self, a: &str, b: &str, ty: &Type, state: &mut State) -> Step<Term> {
        let term = format!("(seq.++ {a} {b})");
        self.concatenations.insert(term.clone(), (a.into(), b.into()));
        // A length assertion makes Z3 expand even unused shared concatenations.
        // Only literal counts can be reused outside the current path.
        if let Some(left) = self.literal_length(a)
            && let Some(right) = self.literal_length(b)
            && let Some(count) = left.checked_add(right)
        {
            self.literal_lengths.insert(term.clone(), count);
            return self.short(term, ty);
        }
        let count = self
            .fold_length(a, state)
            .and_then(|left| left.checked_add(self.fold_length(b, state)?));
        self.counted_part(term, count, ty, state)
    }

    fn concat_text(&mut self, left: &str, right: &str) -> Step<Term> {
        let text = format!("(str.++ {left} {right})");
        let (first, second) = (self.byte_len(left)?, self.byte_len(right)?);
        self.tell(&format!("(assert (= (byte_len {text}) (+ {first} {second})))"))?;
        if self.concatenations.insert(text.clone(), (left.into(), right.into())).is_none() {
            self.pending_prefixes.push(text.clone());
        }
        self.utf16_fact(format!(
            "(= (utf16_len {text}) (+ (utf16_len {left}) (utf16_len {right})))"
        ))?;
        Ok(text)
    }

    /// The solver counts characters, so it only knows facts about the bytes: each character has 1 to 4,
    /// and 1 only in ASCII, a literal has its length, and a sum of texts has the sum of the lengths.
    fn byte_len(&mut self, text: &str) -> Step<Term> {
        let bytes = format!("(byte_len {text})");
        if self.measured_texts.contains(text) {
            return Ok(bytes);
        }
        self.tell(&format!("(assert (<= (str.len {text}) {bytes} (* 4 (str.len {text}))))"))?;
        let ascii = r#"(str.in_re {} (re.* (re.range "\u{0}" "\u{7f}")))"#.replacen("{}", text, 1);
        self.tell(&format!("(assert (= {ascii} (= {bytes} (str.len {text}))))"))?;
        self.utf16_fact(format!("(= (utf16_index {text} 0) 0)"))?;
        self.utf16_fact(format!("(= (utf16_index {text} {bytes}) (utf16_len {text}))"))?;
        self.measured_texts.insert(text.to_owned());
        Ok(bytes)
    }

    fn utf16_fact(&mut self, fact: Term) -> Step<()> {
        if let Some(pending) = &mut self.pending_utf16 {
            pending.push(fact);
            return Ok(());
        }
        self.tell(&format!("(assert {fact})"))
    }

    fn utf16_len(&mut self, text: &str) -> Step<Term> {
        if let Some(pending) = self.pending_utf16.take() {
            for fact in pending {
                self.utf16_fact(fact)?;
            }
        }
        let units = format!("(utf16_len {text})");
        let chars = format!("(str.len {text})");
        // Each extra code unit identifies one four-byte scalar. The rest use 1–3 bytes.
        self.tell(&format!(
            "(assert (let ((pairs (- {units} {chars})))
                (and (<= 0 pairs {chars})
                     (<= (+ {chars} (* 3 pairs)) (byte_len {text}) (+ (* 3 {chars}) pairs)))))"
        ))?;
        Ok(units)
    }

    fn get_byte(&mut self, data: &str, index: &str, ty: &Type) -> Step<Term> {
        let (present, byte) = self.read_byte(data, index)?;
        self.option_value(ty, &present, byte)
    }

    fn byte_item(&self, data: &str, index: &str) -> Term {
        format!("(bv2int {})", self.item(data, index))
    }

    fn read_byte(&mut self, data: &str, index: &str) -> Step<(Term, Term)> {
        let present = self.has_index(data, index);
        let byte = self.byte_item(data, index);
        let Some(text) = self.byte_views.get(data).cloned() else {
            return Ok((present, byte));
        };
        let ascii = format!("(= (byte_len {text}) (str.len {text}))");
        let scalar = self.char_index(&text, index)?;
        let boundary = format!("(>= {scalar} 0)");
        let width =
            format!("(ite (< {byte} 128) 1 (ite (< {byte} 224) 2 (ite (< {byte} 240) 3 4)))");
        // Only continuation bytes (0x80..0xbf) are inside a scalar. A leading
        // byte cannot be 0xc0, 0xc1 or greater than 0xf4 in valid UTF-8.
        self.tell(&format!(
            "(assert (=> {present} (and (=> {ascii} (< {byte} 128))
                (= {boundary} (not (<= 128 {byte} 191)))
                (=> {boundary} (let ((end (+ {index} {width})))
                    (and (<= end (byte_len {text})) (= (char_index {text} end) (+ {scalar} 1)))))
                (or (< {byte} 192) (<= 194 {byte} 244)))))"
        ))?;
        Ok((present, byte))
    }

    fn literal_bytes(&mut self, term: &str, text: &str) -> Step<()> {
        let bytes = byte_sequence(text.as_bytes());
        self.tell(&format!("(assert (= (text_bytes {term}) {bytes}))"))
    }

    fn text_bytes(&mut self, text: &str) -> Step<Term> {
        // Equal texts have equal bytes, even if only a path condition connects them.
        if let Some(pending) = self.pending_bytes.take() {
            for (term, literal) in pending {
                self.literal_bytes(&term, &literal)?;
            }
        }
        let data = format!("(text_bytes {text})");
        if self.byte_views.contains_key(&data) {
            return Ok(data);
        }
        let length = self.byte_len(text)?;
        self.tell(&format!("(assert (= (seq.len {data}) {length}))"))?;
        self.byte_views.insert(data.clone(), text.to_owned());
        Ok(data)
    }

    /// A byte offset maps to a character index, or a negative number inside a
    /// character or outside the text. A valid index maps back to the same byte.
    fn char_index(&mut self, text: &str, at: &str) -> Step<Term> {
        let bytes = self.byte_len(text)?;
        let chars = format!("(str.len {text})");
        let index = format!("(char_index {text} {at})");
        // At a boundary both halves are UTF-8, with one to four bytes per scalar.
        let remaining = format!("(- {chars} {index})");
        self.tell(&format!(
            "(assert (=> (>= {index} 0) (and (<= {index} {at} (* 4 {index}))
                (<= {remaining} (- {bytes} {at}) (* 4 {remaining})))))"
        ))?;
        self.tell(&format!("(assert (=> (>= {index} 0) (= (byte_offset {text} {index}) {at})))"))?;
        self.tell(&format!("(assert (= (= {at} 0) (= {index} 0)))"))?;
        self.tell(&format!("(assert (= (= {at} {bytes}) (= {index} {chars})))"))?;
        self.tell(&format!(
            "(assert (=> (and (= {bytes} {chars}) (<= 0 {at} {bytes})) (= {index} {at})))"
        ))?;
        Ok(index)
    }

    fn character_view(
        &mut self,
        list: Term,
        text: &str,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let view = self.short(list, ty)?;
        self.char_views.insert(view.clone());
        let length = format!("(str.len {text})");
        let count = self
            .indexed_texts
            .get(text)
            .map(|s| s.chars().count())
            .or_else(|| Self::exact_count(&length, state));
        let length = count.map_or(length, |n| n.to_string());
        state.path.push(format!("(= (seq.len {view}) {length})"));
        state.path.push(format!(r#"(= (join_text {view} "") {text})"#));
        Ok(view)
    }

    /// Refer to the existing equality instead of copying a nested substring at each use.
    fn character_source(&self, list: &str) -> Option<Term> {
        self.char_views.contains(list).then(|| format!(r#"(join_text {list} "")"#))
    }

    fn clipped_part(
        &mut self,
        list: &str,
        n: &str,
        take: bool,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let count = self.fold_length(list, state).and_then(|length| {
            let count = closures::known_integer(n, state)?;
            let prefix = osso_runtime::native::count_of(&count).min(length);
            Some(if take { prefix } else { length - prefix })
        });
        let part = if take {
            let part = format!("(seq.extract {list} 0 {n})");
            self.list_part(list, part, ty, state, |text| {
                format!(r#"(ite (<= {n} 0) "" (ite (>= {n} (str.len {text})) {text} (str.substr {text} 0 {n})))"#)
            })?
        } else {
            let start = format!("(ite (< {n} 0) 0 {n})");
            let part = format!("(seq.extract {list} {start} (seq.len {list}))");
            self.record_slice(&part, list, start);
            self.list_part(list, part, ty, state, |s| {
                let tail = format!("(str.substr {s} {n} (- (str.len {s}) {n}))");
                format!(r#"(ite (<= {n} 0) {s} (ite (>= {n} (str.len {s})) "" {tail}))"#)
            })?
        };
        if take && let Some(text) = self.character_source(list) {
            // Avoid a second substring search when the source is a conditional list.
            state.path.push(format!(r#"(str.prefixof (join_text {part} "") {text})"#));
        }
        self.counted_part(part, count, ty, state)
    }

    /// A sequence of characters and its source text use the same scalar positions.
    fn list_part(
        &mut self,
        list: &str,
        part: Term,
        ty: &Type,
        state: &mut State,
        substring: impl FnOnce(&str) -> Term,
    ) -> Step<Term> {
        let Some(text) = self.character_source(list) else { return Ok(part) };
        self.character_view(part, &substring(&text), ty, state)
    }

    fn byte_offset_from_char(&mut self, text: &str, count: &str, ty: &Type) -> Step<Term> {
        let bytes = self.byte_len(text)?;
        let chars = format!("(str.len {text})");
        let present = format!("(<= 0 {count} {chars})");
        let offset = format!("(byte_offset {text} {count})");
        let index = self.char_index(text, &offset)?;
        self.tell(&format!("(assert (=> {present} (= {index} {count})))"))?;
        self.tell(&format!("(assert (= (byte_offset {text} 0) 0))"))?;
        self.tell(&format!("(assert (= (byte_offset {text} {chars}) {bytes}))"))?;
        self.option_value(ty, &present, offset)
    }

    fn byte_offset_from_utf16(&mut self, text: &str, units: &str, ty: &Type) -> Step<Term> {
        let length = self.utf16_len(text)?;
        let bytes = self.byte_len(text)?;
        let offset = format!("(utf16_offset {text} {units})");
        let present = format!("(>= {offset} 0)");
        let index = self.char_index(text, &offset)?;
        self.tell(&format!("(assert (=> (= {units} 0) (= {offset} 0)))"))?;
        self.tell(&format!("(assert (=> (= {units} {length}) (= {offset} {bytes})))"))?;
        // Without surrogate pairs, every in-range code unit position is a scalar boundary.
        self.tell(&format!(
            "(assert (=> (and (= {length} (str.len {text})) (<= 0 {units} {length}))
                (= {index} {units})))"
        ))?;
        self.tell(&format!(
            "(assert (=> {present} (and (<= 0 {units} {length}) (>= {index} 0)
                (<= {units} {offset} (* 3 {units}))
                (= (utf16_index {text} {offset}) {units}))))"
        ))?;
        self.utf16_texts.insert(text.into());
        let result = self.option_value(ty, &present, offset)?;
        let result = self.short(result, ty)?;
        // A missing position contributes zero in `unwrap_or(0)`. Record this
        // before addition so Z3 need not enumerate combinations of missing positions.
        let some = self.is_variant(ty, SOME as usize, &result)?;
        let value = self.field(ty, SOME as usize, 0, &result)?;
        let zero_default = self.select(&some, &value, "0");
        self.nonnegative.insert(zero_default);
        Ok(result)
    }

    fn adjacent_boundary(&mut self, text: &str, at: &str, forward: bool, ty: &Type) -> Step<Term> {
        let index = self.char_index(text, at)?;
        let (op, room) = if forward {
            ("+", format!("(< {at} (byte_len {text}))"))
        } else {
            ("-", format!("(> {at} 0)"))
        };
        let present = format!("(and (>= {index} 0) {room})");
        let neighbor = format!("({op} {index} 1)");
        let offset = format!("(byte_offset {text} {neighbor})");
        let position = self.char_index(text, &offset)?;
        let (first, last) = if forward { (at, offset.as_str()) } else { (offset.as_str(), at) };
        self.tell(&format!(
            "(assert (=> {present} (and (= {position} {neighbor}) (<= 1 (- {last} {first}) 4))))"
        ))?;
        // UTF-8 has at most three interior bytes. Describe them without a quantifier.
        for delta in 1..=3 {
            let inside = format!("(+ {first} {delta})");
            self.tell(&format!(
                "(assert (=> (and {present} (< {inside} {last})) (< (char_index {text} {inside}) 0)))"
            ))?;
        }
        self.option_value(ty, &present, offset)
    }

    fn text_slice(
        &mut self,
        text: &str,
        start: &str,
        end: &str,
        state: &mut State,
        site: Site<'a>,
    ) -> Step<Term> {
        let first = self.char_index(text, start)?;
        let last = self.char_index(text, end)?;
        self.require(state, format!("(and (>= {first} 0) (>= {last} 0))"), site)?;
        // Valid UTF-8 boundaries have the same order in bytes and in characters.
        state.path.push(format!("(= (<= {start} {end}) (<= {first} {last}))"));
        if self.utf16_texts.contains(text) {
            state.path.push(utf16_order(text, start, end));
        }
        self.require(state, format!("(<= {start} {end})"), site)?;
        let part = format!("(str.substr {text} {first} (- {last} {first}))");
        state.path.push(format!("(= (byte_len {part}) (- {end} {start}))"));
        let from = format!("(utf16_index {text} {start})");
        let to = format!("(utf16_index {text} {end})");
        state.path.push(format!("(= (utf16_len {part}) (- {to} {from}))"));
        state.path.push(format!("(= (utf16_offset {text} {to}) {end})"));
        Ok(part)
    }

    fn text_prefix_at(
        &mut self,
        text: &str,
        part: &str,
        start: &str,
        state: &mut State,
        site: Site<'a>,
    ) -> Step<Term> {
        if start == "0" {
            return self.text_edge(text, part, true);
        }
        let end = self.byte_len(text)?;
        let tail = self.text_slice(text, start, &end, state, site)?;
        let matched = self.text_edge(&tail, part, true)?;
        let after = format!("(+ {start} (byte_len {part}))");
        let index = format!("(+ (char_index {text} {start}) (str.len {part}))");
        state.path.push(format!("(=> {matched} (= (char_index {text} {after}) {index}))"));
        Ok(matched)
    }

    /// A matched prefix or suffix locates one UTF-8 boundary exactly, even if
    /// the rest of the text is not ASCII.
    fn text_edge(&mut self, text: &str, part: &str, prefix: bool) -> Step<Term> {
        let bytes = self.byte_len(text)?;
        let size = self.byte_len(part)?;
        let (predicate, offset, index) = if prefix {
            ("str.prefixof", size.clone(), format!("(str.len {part})"))
        } else {
            (
                "str.suffixof",
                format!("(- {bytes} {size})"),
                format!("(- (str.len {text}) (str.len {part}))"),
            )
        };
        let matched = format!("({predicate} {part} {text})");
        // Give the solver the matching substring directly. Deriving it from prefixof or
        // suffixof can otherwise require a search over possible string lengths.
        let start = if prefix { "0" } else { &index };
        self.tell(&format!(
            "(assert (=> {matched} (and (<= {size} {bytes})
                (= (char_index {text} {offset}) {index})
                (= (str.substr {text} {start} (str.len {part})) {part}))))"
        ))?;
        Ok(matched)
    }

    fn strip_text(&mut self, text: &str, part: &str, prefix: bool, ty: &Type) -> Step<Term> {
        if let (Some(source), Some(edge)) =
            (self.indexed_texts.get(text), self.indexed_texts.get(part))
        {
            let matches = if prefix {
                source.starts_with(edge.as_ref())
            } else {
                source.ends_with(edge.as_ref())
            };
            if !matches {
                return self.data(ty, NONE as usize, &[]);
            }
        }
        let matched = self.text_edge(text, part, prefix)?;
        let start = if prefix { format!("(str.len {part})") } else { "0".into() };
        let count = format!("(- (str.len {text}) (str.len {part}))");
        let rest = format!("(str.substr {text} {start} {count})");
        let joined =
            if prefix { self.concat_text(part, &rest)? } else { self.concat_text(&rest, part)? };
        self.tell(&format!("(assert (=> {matched} (= {text} {joined})))"))?;
        self.option_value(ty, &matched, rest)
    }

    /// One character cannot straddle the boundary between a replacement and the source.
    fn text_contains(&mut self, text: &str, part: &str) -> Step<Term> {
        let contains = format!("(str.contains {text} {part})");
        let Some((source, old, new)) = self.replacements.get(text) else { return Ok(contains) };
        // A call can use the same earlier result as both source and replacement.
        if !self.replacement_checks.insert(contains.clone()) {
            return Ok(contains);
        }
        let (source, old, new) = (source.clone(), old.clone(), new.clone());
        let kept = self.text_contains(&source, part)?;
        let added = self.text_contains(&new, part)?;
        self.tell(&format!(
            "(assert (=> (and (= (str.len {old}) 1) (= (str.len {part}) 1)) \
             (= {contains} (or (and (not (= {part} {old})) {kept}) \
             (and (str.contains {source} {old}) {added})))))"
        ))?;
        Ok(contains)
    }

    fn split_text_once(&mut self, source: &str, sep: &str, ty: &Type) -> Step<Term> {
        let Type::Named(option) = ty else { unreachable!("split_once returns Option") };
        let index = format!("(str.indexof {source} {sep} 0)");
        let (found, head, tail) = self.text_match(source, sep, &index)?;
        let pair = self.data(&option.args[0], 0, &[head, tail])?;
        self.option_value(ty, &found, pair)
    }

    fn text_match(&mut self, source: &str, sep: &str, index: &str) -> Step<(Term, Term, Term)> {
        let (head, tail) = text_around(source, sep, index);
        let found = self.text_contains(source, sep)?;
        let prefix = self.concat_text(&head, sep)?;
        let rebuilt = self.concat_text(&prefix, &tail)?;
        self.tell(&format!(
            "(assert (=> {found} (and (= {source} {rebuilt})
                (= (byte_offset {source} {index}) (byte_len {head})))))"
        ))?;
        Ok((found, head, tail))
    }

    fn rfind_text(&mut self, text: &str, part: &str, ty: &Type) -> Step<Term> {
        // Z3 4.16 rejects the correct overlapping seq.last_indexof after a push.
        // Search one scalar later, not one whole match later.
        let index = format!("(last_match {text} {part})");
        let (found, _, _) = self.text_match(text, part, &index)?;
        let after = format!("(+ (byte_offset {text} {index}) (byte_len {part}))");
        // A suffix starts at the last possible position, even when matches overlap.
        self.tell(&format!(
            "(assert (=> (str.suffixof {part} {text}) (and {found}
                 (= (+ {index} (str.len {part})) (str.len {text}))
                 (= {after} (byte_len {text})))))
             (assert (= {found} (>= {index} 0)))
             (assert (=> {found} (and (= (str.indexof {text} {part} (+ {index} 1)) (- 1))
                 (<= (+ {index} (str.len {part})) (str.len {text}))
                 (= (char_index {text} {after}) (+ {index} (str.len {part}))))))"
        ))?;
        self.byte_offset_from_char(text, &index, ty)
    }

    fn text_parts(&mut self, source: &str, sep: &str, ty: &Type, state: &mut State) -> Step<Term> {
        if let (Some(text), Some(part)) =
            (self.indexed_texts.get(source), self.indexed_texts.get(sep))
            && !part.is_empty()
            && text.len() <= INDEXED_LITERAL_BYTES
        {
            let (text, part) = (text.clone(), part.clone());
            let values =
                text.split(part.as_ref()).map(|s| self.literal(s)).collect::<Step<Vec<_>>>()?;
            let sort = self.sort(ty)?;
            return Ok(self.list_literal(&sort, &values));
        }
        let parts = self.symbol(ty)?;
        let (head, tail) = text_around(source, sep, &format!("(str.indexof {source} {sep} 0)"));
        let pair = format!("(seq.++ {} {})", one_item(&head), one_item(&tail));
        // Share the presence test with match_count so joins need not solve an index search.
        state.path.push(format!(
            "(=> (and (str.contains {source} {sep}) (not (str.contains {tail} {sep}))) (= {parts} {pair}))"
        ));
        Ok(parts)
    }

    fn known_bytes(&self, term: &str) -> Option<&[u8]> {
        if let Some(text) = self.byte_views.get(term) {
            return Some(self.indexed_texts.get(text)?.as_bytes());
        }
        self.byte_literals.get(term).map(|bytes| bytes.as_ref())
    }

    fn byte_parts(&mut self, source: &str, sep: &str, ty: &Type, inclusive: bool) -> Step<Term> {
        let split = format!("(split_bytes {source} {sep} {inclusive})");
        let literals = self.known_bytes(source).zip(self.known_bytes(sep));
        let Some((data, part)) =
            literals.filter(|(data, part)| !part.is_empty() && data.len() <= INDEXED_LITERAL_BYTES)
        else {
            return Ok(split);
        };
        let mut fields = Vec::new();
        let mut start = 0;
        for at in memchr::memmem::find_iter(data, part) {
            let next = at + part.len();
            let end = if inclusive { next } else { at };
            fields.push(byte_sequence(&data[start..end]));
            start = next;
        }
        if !inclusive || start < data.len() {
            fields.push(byte_sequence(&data[start..]));
        }
        let sort = self.sort(ty)?;
        let parts = self.list_literal(&sort, &fields);
        self.tell(&format!("(assert (= {split} {parts}))"))?;
        Ok(parts)
    }

    fn split_bytes(
        &mut self,
        data: &str,
        sep: &str,
        ty: &Type,
        inclusive: bool,
        state: &mut State,
    ) -> Step<Term> {
        let parts = self.byte_parts(data, sep, ty, inclusive)?;
        let matches = self.match_count(data, sep, false, state)?;
        if !self.literal_lengths.contains_key(&parts) {
            let fields = single_byte_split(data, sep, inclusive);
            state.path.push(format!("(=> (= {matches} 1) (= {parts} {fields}))"));
        }
        let count = self.length(&parts);
        let single = one_item(data);
        let joiner = if inclusive {
            // A suffix can overlap an earlier match, so it does not decide the tail.
            state.path.push(format!("(<= {matches} {count} (+ {matches} 1))"));
            state.path.push(format!("(= (= {count} 0) (= (seq.len {data}) 0))"));
            byte_sequence(&[])
        } else {
            state.path.push(format!("(= {count} (+ {matches} 1))"));
            sep.to_owned()
        };
        state.path.push(format!("(=> (and (= {matches} 0) (> {count} 0)) (= {parts} {single}))"));
        let joined = format!("(join_bytes {parts} {joiner})");
        if self.in_closure {
            self.split_joins.insert(joined.clone(), data.into());
        }
        state.path.push(format!("(= {joined} {data})"));
        Ok(parts)
    }

    fn literal_count(&self, source: &str, part: &str, text: bool) -> Option<usize> {
        if text {
            let pattern = self.indexed_texts.get(part)?;
            return Some(self.indexed_texts.get(source)?.matches(pattern.as_ref()).count());
        }
        let data = self.known_bytes(source)?;
        let pattern = self.known_bytes(part)?;
        Some(memchr::memmem::find_iter(data, pattern).count())
    }

    fn match_count(
        &mut self,
        source: &str,
        part: &str,
        text: bool,
        state: &mut State,
    ) -> Step<Term> {
        let name = if text { "text_count" } else { "byte_count" };
        let count = format!("({name} {source} {part})");
        if let Some(matches) = self.literal_count(source, part, text) {
            state.path.push(format!("(= {count} {matches})"));
            return Ok(count);
        }
        let (length, found) = if text {
            ("str.len", self.text_contains(source, part)?)
        } else {
            ("seq.len", bytes_contain(source, part))
        };
        state.path.push(format!(
            "(ite (= ({length} {part}) 0) (= {count} (+ ({length} {source}) 1)) \
             (ite {found} (<= 1 {count} ({length} {source})) (= {count} 0)))"
        ));
        Ok(count)
    }

    fn find_text(
        &mut self,
        text: &str,
        part: &str,
        start: &str,
        ty: &Type,
        state: &mut State,
        site: Site<'a>,
    ) -> Step<Term> {
        let first = self.char_index(text, start)?;
        self.require(state, format!("(>= {first} 0)"), site)?;
        let index = format!("(str.indexof {text} {part} {first})");
        let at = format!("(byte_offset {text} {index})");
        let tail = format!("(str.substr {text} {first} (- (str.len {text}) {first}))");
        let rest = format!("(str.substr {text} {index} (- (str.len {text}) {index}))");
        let found = format!("(>= {index} 0)");
        state.path.push(format!("(= {found} (str.contains {tail} {part}))"));
        state.path.push(format!("(= (= {index} {first}) (str.prefixof {part} {tail}))"));
        state
            .path
            .push(format!("(=> {found} (and (<= {start} {at}) (str.prefixof {part} {rest})))"));
        self.byte_offset_from_char(text, &index, ty)
    }

    fn find_bytes(
        &mut self,
        data: &str,
        part: &str,
        start: &str,
        ty: &Type,
        state: &mut State,
    ) -> Step<Term> {
        let index = format!("(seq.indexof {data} {part} {start})");
        // Link the search to the direct slice comparison without unfolding the search.
        let matches = bytes_match_at(data, part, start);
        state.path.push(format!("(= (= {index} {start}) {matches})"));
        let found = format!("(>= {index} 0)");
        let hit = byte_match_facts(data, part, &index);
        state.path.push(format!("(=> {found} (and (<= {start} {index}) {hit}))"));
        self.option_value(ty, &found, index)
    }

    fn rfind_bytes(&mut self, data: &str, part: &str, ty: &Type, state: &mut State) -> Step<Term> {
        let index = format!("(last_byte_match {data} {part})");
        let found = bytes_contain(data, part);
        let hit = byte_match_facts(data, part, &index);
        let later = format!("(seq.indexof {data} {part} (+ {index} 1))");
        state.path.push(format!("(=> {found} (and (>= {index} 0) {hit} (= {later} (- 1))))"));
        state.path.push(format!("(=> (= (seq.len {part}) 0) (= {index} (seq.len {data})))"));
        self.option_value(ty, &found, index)
    }

    fn round_to_integer(
        &mut self,
        path: &str,
        value: &str,
        state: &mut State,
        site: Site<'a>,
    ) -> Step<Term> {
        let (kind, method) = path.split_once("::").expect("a rounding method");
        let value = if kind == "float" {
            self.require(state, float_is_finite(value), site)?;
            format!("(fp.to_real {value})")
        } else {
            value.to_owned()
        };
        Ok(match method {
            "floor" => format!("(to_int {value})"),
            "ceil" => format!("(- (to_int (- {value})))"),
            "round" => nearest_integer(&value, "(>= x 0.0)"),
            "round_even" => nearest_integer(&value, "(= (mod low 2) 1)"),
            _ => unreachable!("a rounding method"),
        })
    }

    // Z3 4.16.0 can prove that converting every integer through 2^53 + 1 is exact.
    // Never pass a symbolic real-to-float conversion to the solver.
    fn rounded_float(&self, value: &str) -> Option<Term> {
        if let Some(rounded) = self.float_num_payloads.get(value) {
            return Some(rounded.clone());
        }
        let exact = self.exact_number(value)?;
        Some(float_term(number::to_float(&exact).to_bits()))
    }

    /// What a runtime function gives.
    fn native(
        &mut self,
        path: &str,
        values: &[Term],
        receiver: Option<&Type>,
        ty: &Type,
        state: &mut State,
        site: Site<'a>,
    ) -> Step<Term> {
        let a = values.first().map_or("", |value| value);
        let b = values.get(1).map_or("", |value| value);
        Ok(match path {
            "int::compare" | "num::compare" | "float::compare" | "str::compare"
            | "bool::compare" | "bytes::compare" | "Ord::compare" => {
                let (less, greater) = self.order_terms(receiver.expect("a method"), a, b, state)?;
                format!("(ite {less} (- 1) (ite {greater} 1 0))")
            }
            "int::div" | "int::div_rem" => {
                self.require(state, format!("(not (= {b} 0))"), site)?;
                let quotient = format!(
                    "(ite (and (< {b} 0) (not (= (mod {a} {b}) 0))) (- (div {a} {b}) 1) (div {a} {b}))"
                );
                if path == "int::div" {
                    quotient
                } else {
                    self.data(ty, 0, &[quotient, floor_remainder(a, b)])?
                }
            }
            "int::bit_and" | "int::bit_or" | "int::bit_xor" => bit_operation(path, a, b, state)?,
            "int::pow" | "int::shift_left" | "int::shift_right" => {
                self.require(state, format!("(<= 0 {b} {})", u32::MAX), site)?;
                self.scale_integer(path, a, b, state)?
            }
            "int::abs" | "num::abs" => format!("(ite (< {a} 0) (- {a}) {a})"),
            "int::to_float" | "num::to_float" => {
                let Some(rounded) = self.rounded_float(a) else {
                    return unknown(format!("`prove` needs a known rounded value for `{path}`"));
                };
                rounded
            }
            "float::abs" => format!("(fp.abs {a})"),
            "float::sqrt" => format!("(fp.sqrt RNE {a})"),
            "float::round_f32" => format!("((_ to_fp 11 53) RNE ((_ to_fp 8 24) RNE {a}))"),
            "float::fma" => {
                let addend = &values[2];
                format!("(fp.fma RNE {a} {b} {addend})")
            }
            "float::is_finite" => float_is_finite(a),
            "float::is_nan" => format!("(fp.isNaN {a})"),
            "float::to_num" => {
                let finite = float_is_finite(a);
                let real = format!("(fp.to_real {a})");
                state.path.push(format!(
                    "(=> {finite} (= (< {real} 0.0) (fp.lt {a} {POSITIVE_FLOAT_ZERO})))"
                ));
                self.option_value(ty, &finite, real)?
            }
            "int::min" | "num::min" => format!("(ite (< {b} {a}) {b} {a})"),
            "int::max" | "num::max" => format!("(ite (> {b} {a}) {b} {a})"),
            "num::fixed" => {
                self.require(state, format!("(<= 0 {b} {})", u32::MAX), site)?;
                self.fixed_text(a, b, ty, state)?
            }
            "num::floor" | "num::ceil" | "num::round" | "float::floor" | "float::ceil"
            | "float::round" | "float::round_even" => {
                self.round_to_integer(path, a, state, site)?
            }
            "num::numerator" | "num::denominator" => {
                self.ratio_part(a, path == "num::numerator", state)
            }
            "str::is_empty" => format!("(= {a} \"\")"),
            "str::char_count" => format!("(str.len {a})"),
            "str::chars" => self.character_view(format!("(text_chars {a})"), a, ty, state)?,
            "str::char_at" => {
                let present = format!("(and (<= 0 {b}) (< {b} (str.len {a})))");
                self.option_value(ty, &present, format!("(str.at {a} {b})"))?
            }
            "str::to_bytes" => self.text_bytes(a)?,
            "str::byte_at" => {
                let data = self.text_bytes(a)?;
                self.get_byte(&data, b, ty)?
            }
            "bytes::get" => self.get_byte(a, b, ty)?,
            "str::byte_len" => self.byte_len(a)?,
            "str::utf16_len" => self.utf16_len(a)?,
            "str::is_char_boundary" => format!("(>= {} 0)", self.char_index(a, b)?),
            "str::byte_offset_from_char" => self.byte_offset_from_char(a, b, ty)?,
            "str::byte_offset_from_utf16" => self.byte_offset_from_utf16(a, b, ty)?,
            "str::next_char_boundary" => self.adjacent_boundary(a, b, true, ty)?,
            "str::previous_char_boundary" => self.adjacent_boundary(a, b, false, ty)?,
            "str::contains" => self.text_contains(a, b)?,
            "str::rfind" => self.rfind_text(a, b, ty)?,
            "str::find" => {
                let start = values.get(2).map_or("0", String::as_str);
                self.find_text(a, b, start, ty, state, site)?
            }
            "str::count" | "bytes::count" => self.match_count(a, b, path == "str::count", state)?,
            "str::replace" => {
                self.symbol_allowed()?;
                let new = &values[2];
                let result = self.define(format!("(replace_all {a} {b} {new})"), ty)?;
                let found = self.text_contains(a, b)?;
                self.tell(&format!(
                    "(assert (=> (or (= {b} {new}) (not {found})) (= {result} {a})))"
                ))?;
                self.replacements.insert(result.clone(), (a.into(), b.into(), new.clone()));
                result
            }
            "str::split_once" => self.split_text_once(a, b, ty)?,
            "bytes::join" => self.join_bytes(a, values.get(1), state),
            "bytes::split" | "bytes::split_inclusive" => {
                self.require(state, format!("(> (seq.len {b}) 0)"), site)?;
                self.split_bytes(a, b, ty, path == "bytes::split_inclusive", state)?
            }
            "str::split" => {
                self.require(state, format!("(> (str.len {b}) 0)"), site)?;
                let parts = self.text_parts(a, b, ty, state)?;
                let count = self.length(&parts);
                let matches = self.match_count(a, b, true, state)?;
                state.path.push(format!("(= {count} (+ {matches} 1))"));
                let single = one_item(a);
                state.path.push(format!("(=> (= {matches} 0) (= {parts} {single}))"));
                let (prefix, index) = split_prefix(&parts);
                let last = item_at(&parts, &index);
                let start = with_separator(&prefix, b);
                state.path.push(format!("(= (join_text {parts} {b}) {a} (str.++ {start} {last}))"));
                parts
            }
            "List::join" if self.is_text_list(receiver.expect("a method"))? => {
                let joined = format!("(join_text {a} {b})");
                let first = item_at(a, "0");
                state.path.push(format!(r#"(=> (= (seq.len {a}) 0) (= {joined} ""))"#));
                state.path.push(format!("(=> (= (seq.len {a}) 1) (= {joined} {first}))"));
                joined
            }
            "str::starts_with" => {
                let start = values.get(2).map_or("0", String::as_str);
                self.text_prefix_at(a, b, start, state, site)?
            }
            "str::ends_with" => self.text_edge(a, b, false)?,
            "str::strip_prefix" => self.strip_text(a, b, true, ty)?,
            "str::strip_suffix" => self.strip_text(a, b, false, ty)?,
            "Set::from" => self.set_views.get(a).map_or(a, |(_, set)| set).to_owned(),
            "Set::values" => self.set_values(receiver.expect("a method"), a, ty, state)?,
            "Map::from" => self.map_from_list(ty, a, state)?,
            "Map::entries" | "Map::keys" | "Map::values" => {
                self.map_view(receiver.expect("a method"), a, path, ty, state)?
            }
            "Map::has" | "Map::get" => {
                let (present, value) = self.map_lookup(receiver.expect("a method"), a, b)?;
                if path == "Map::has" {
                    return Ok(present);
                }
                self.option_value(ty, &present, value)?
            }
            "bytes::len" | "List::len" => {
                self.fold_length(a, state).map_or_else(|| self.length(a), |n| n.to_string())
            }
            "Map::len" => self.length(a),
            "Set::len" => self.set_length(receiver.expect("a method"), a, state)?,
            "bytes::is_empty" | "List::is_empty" | "Map::is_empty" | "Set::is_empty" => {
                format!("(= (seq.len {a}) 0)")
            }
            "List::reversed" => self.reverse_list(a, ty, state)?,
            "bytes::to_hex" => self.bytes_to_hex(a, ty)?,
            "int::bit_length" => self.bit_length(a, ty)?,
            "bytes::repeat" | "List::repeat" => self.repeat_items(a, b, ty, state)?,
            "List::enumerate" => self.pair_view(PairSource::List(a.into()), ty, state)?,
            "List::zip" => self.pair_view(PairSource::Zip(a.into(), b.into()), ty, state)?,
            "List::contains" | "Set::has" => {
                self.checked_membership(receiver.expect("a method"), a, b, state)?
            }
            "bytes::starts_with" | "bytes::find" => {
                // Native calls pass only explicit arguments. The prelude defaults start to zero.
                let start = values.get(2).map_or("0", String::as_str);
                self.require(state, format!("(<= 0 {start} (seq.len {a}))"), site)?;
                state.check_byte_order(a, b, start, path == "bytes::find");
                if path == "bytes::starts_with" {
                    bytes_match_at(a, b, start)
                } else {
                    self.find_bytes(a, b, start, ty, state)?
                }
            }
            "bytes::rfind" => self.rfind_bytes(a, b, ty, state)?,
            "bytes::contains" => bytes_contain(a, b),
            "bytes::ends_with" => bytes_match_at(a, b, &format!("(- (seq.len {a}) (seq.len {b}))")),
            "List::get" | "List::first" | "List::last" => {
                let index = match path {
                    "List::get" => b.to_string(),
                    "List::first" => "0".into(),
                    _ => format!("(- (seq.len {a}) 1)"),
                };
                let (inside, item) = self.list_read(a, &index, state)?;
                self.option_value(ty, &inside, item)?
            }
            // Split the boundary cases explicitly: the solver otherwise has to infer the
            // clipping rules of two different sequence theories to rejoin the parts.
            "List::take" | "List::skip" => {
                self.clipped_part(a, b, path == "List::take", ty, state)?
            }
            "Option::is_some" | "Option::is_none" => {
                let variant = if path == "Option::is_some" { SOME } else { NONE };
                self.is_variant(receiver.expect("a method"), variant as usize, a)?
            }
            "Fallible::is_ok" => self.is_variant(receiver.expect("a method"), 0, a)?,
            "Fallible::is_err" => {
                format!("(not {})", self.is_variant(receiver.expect("a method"), 0, a)?)
            }
            "Option::unwrap_or" => {
                let of = receiver.expect("a method");
                let is_some = self.is_variant(of, SOME as usize, a)?;
                format!("(ite {is_some} {} {b})", self.field(of, SOME as usize, 0, a)?)
            }
            "Fallible::ok" | "Fallible::unwrap_or" => {
                let of = receiver.expect("a method");
                let is_ok = self.is_variant(of, 0, a)?;
                let value = self.field(of, 0, 0, a)?;
                if path == "Fallible::ok" {
                    self.option_value(ty, &is_ok, value)?
                } else {
                    format!("(ite {is_ok} {value} {b})")
                }
            }
            _ => return unknown(format!("`prove` does not know `{path}`")),
        })
    }
}

fn byte_sequence(data: &[u8]) -> Term {
    sequence(BYTE_SEQUENCE, data.iter().map(|byte| one_item(&format!("#x{byte:02x}"))))
}

fn sequence(sort: &str, units: impl Iterator<Item = Term>) -> Term {
    // Give Z3 the element sort before the first polymorphic `box`. Otherwise
    // a literal of a new type is ambiguous once two other Box sorts exist.
    let empty = format!("(as seq.empty {sort})");
    let parts = units.collect::<Vec<_>>();
    if parts.is_empty() { empty } else { format!("(seq.++ {empty} {})", parts.join(" ")) }
}

fn binary_word(data: &str, at: &str, size: usize, signed: bool, big: &str) -> Term {
    let mut bytes = (0..size).map(|i| item_at(data, &format!("(+ {at} {i})")));
    let first = bytes.next().expect("every binary format has at least one byte");
    let mut forward = first.clone();
    let mut reverse = first;
    for byte in bytes {
        forward = format!("(concat {forward} {byte})");
        reverse = format!("(concat {byte} {reverse})");
    }
    let word = format!("(bv2int (ite {big} {forward} {reverse}))");
    if !signed {
        return word;
    }
    let modulus = 1u128 << (8 * size);
    format!("(let ((w {word})) (ite (< w {}) w (- w {modulus})))", modulus / 2)
}

/// A list of one item. `Box` keeps the item apart, because Z3 has wrong answers for a sequence
/// directly in a sequence, such as `(Seq String)`: it says that a possible case is impossible, and
/// then a false contract is `proved` (https://github.com/Z3Prover/z3/issues/11545).
fn one_item(item: &str) -> Term {
    format!("(seq.unit (box {item}))")
}

fn single_byte_split(data: &str, sep: &str, inclusive: bool) -> Term {
    let index = format!("(seq.indexof {data} {sep} 0)");
    let before = format!("(seq.extract {data} 0 {index})");
    let after = sequence_tail(data, &format!("(+ {index} (seq.len {sep}))"));
    let tail = one_item(&after);
    if !inclusive {
        return format!("(seq.++ {} {tail})", one_item(&before));
    }
    let head = one_item(&format!("(seq.++ {before} {sep})"));
    format!("(ite (= (seq.len {after}) 0) {head} (seq.++ {head} {tail}))")
}

fn byte_match_facts(data: &str, part: &str, index: &str) -> Term {
    let at_hit = bytes_match_at(data, part, index);
    let end = format!("(+ {index} (seq.len {part}))");
    let after = sequence_tail(data, &end);
    let rebuilt = format!("(seq.++ (seq.extract {data} 0 {index}) {part} {after})");
    format!("(and (<= {end} (seq.len {data})) {at_hit} (= {rebuilt} {data}))")
}

fn bytes_contain(data: &str, part: &str) -> Term {
    format!("(>= (seq.indexof {data} {part} 0) 0)")
}

fn sequence_tail(data: &str, start: &str) -> Term {
    format!("(seq.extract {data} {start} (- (seq.len {data}) {start}))")
}

/// A short or out-of-range extract cannot equal a longer part.
fn bytes_match_at(data: &str, part: &str, start: &str) -> Term {
    format!("(= (seq.extract {data} {start} (seq.len {part})) {part})")
}

/// Fields around a match at a scalar index. The fields apply only on a hit.
fn text_around(source: &str, sep: &str, first: &str) -> (Term, Term) {
    let after = format!("(+ {first} (str.len {sep}))");
    let head = format!("(str.substr {source} 0 {first})");
    let tail = format!("(str.substr {source} {after} (- (str.len {source}) {after}))");
    (head, tail)
}

/// Concatenate the items with a separator after each, including the last.
fn with_separator(list: &str, sep: &str) -> Term {
    format!(r#"(ite (= (seq.len {list}) 0) "" (str.++ (join_text {list} {sep}) {sep}))"#)
}

/// A negative extract count gives an empty sequence. The last item is valid only on a nonempty list.
fn split_prefix(list: &str) -> (Term, Term) {
    let index = format!("(- (seq.len {list}) 1)");
    (format!("(seq.extract {list} 0 {index})"), index)
}

/// At the length, the prefix is the entire sequence and the suffix is empty: append.
fn splice_item(list: &str, index: &str, item: Option<&str>) -> Term {
    let middle = item.map(one_item).unwrap_or_default();
    splice(list, index, &format!("(+ {index} 1)"), &middle)
}

fn splice(list: &str, start: &str, end: &str, middle: &str) -> Term {
    format!(
        "(seq.++ (seq.extract {list} 0 {start}) {middle} \
         (seq.extract {list} {end} (seq.len {list})))"
    )
}

/// A removal keeps the order. Repeated rows of the removed key leave the result open.
fn survivors_in_order(old: &str, key: &str, rest: &str, count: &str) -> Term {
    let unit = one_item(key);
    let at = format!("(seq.indexof {old} {unit} 0)");
    let later = format!("(seq.extract {old} (+ {at} 1) (seq.len {old}))");
    let shorter = splice_item(old, &at, None);
    let once =
        format!("(or (= ({count} {old}) (seq.len {old})) (not (seq.contains {later} {unit})))");
    format!("(ite (seq.contains {old} {unit}) (=> {once} (= {rest} {shorter})) (= {rest} {old}))")
}

/// Select the last pair for each key in order of first insertion, after evaluating every pair.
fn literal_entry_indices(keys: impl Iterator<Item = Option<Value>>) -> Option<Vec<usize>> {
    let mut positions = HashMap::default();
    let mut order = Vec::new();
    for (index, key) in keys.enumerate() {
        let position = *positions.entry(key?).or_insert(order.len());
        if position == order.len() {
            order.push(index);
        } else {
            order[position] = index;
        }
    }
    Some(order)
}

fn item_at(list: &str, index: &str) -> Term {
    format!("(unbox (seq.nth {list} {index}))")
}

/// Collect the index expressions, outer one last, and return the root variable.
fn indexes<'a>(place: &'a Expr, found: &mut Vec<&'a Expr>) -> LocalId {
    match &place.kind {
        ExprKind::Field { value, .. } => indexes(value, found),
        ExprKind::Index { value, index } => {
            let root = indexes(value, found);
            found.push(index);
            root
        }
        ExprKind::Local(local) => *local,
        _ => unreachable!("the checker allows only variables and their parts"),
    }
}

/// `mod` of SMT-LIB is never negative, but `%` has the sign of the divisor.
fn floor_remainder(a: &str, b: &str) -> Term {
    format!("(ite (and (< {b} 0) (not (= (mod {a} {b}) 0))) (+ (mod {a} {b}) {b}) (mod {a} {b}))")
}
