//! The connection to Z3, and the values that it finds.

use osso_runtime::number;
use osso_runtime::operations::type_info;
use osso_runtime::reflect::Shape;
use osso_runtime::value::{Data, TypeId, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

#[derive(Clone, Copy)]
pub enum Query {
    Fresh,
    /// Like `Fresh`, for a question whose answer only saves work.
    Brief,
    /// Like `Brief`, for one fact of a loop.
    OneFact,
    /// Only for a proof: its other answers say nothing new.
    OlderArithmetic,
    Incremental,
}

pub enum Answer {
    /// Nothing meets the assertions.
    Impossible,
    Possible,
    Unknown,
}

pub struct Solver {
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

/// For one question, in milliseconds. Z3 counts elapsed time, so a busy computer needs a margin.
const TIMEOUT: u32 = 30_000;
/// A dead path shows itself in well under 100 ms. A live path can take seconds to find a model.
const BRIEF_TIMEOUT: u32 = 500;
/// A true fact of a loop needs about 20 ms.
const FACT_TIMEOUT: u32 = 200;
/// Nearly all proofs need less than 200 ms. After this time, another strategy is worth a try.
const FIRST_TIMEOUT: u32 = 1_000;
/// Z3 prints this after each answer.
const END: &str = "end of answer";
const NEXT: &str = "next answer";

impl Solver {
    pub fn start() -> Result<Self, String> {
        let mut process = Command::new("z3")
            .arg("-in")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("`osso prove` needs the solver `z3`: {error}"))?;
        let input = process.stdin.take().expect("it is a pipe");
        let output = BufReader::new(process.stdout.take().expect("it is a pipe"));
        let mut solver = Self { process, input, output };
        solver.tell(&format!("(set-option :timeout {TIMEOUT})"))?;
        // Constructing a sequence of a specified length can exhaust memory before the timeout.
        solver.tell("(set-option :memory_high_watermark_mb 256)")?;
        // Without `let` in the values of a model.
        solver.tell("(set-option :pp.min_alias_size 1000000)(set-option :pp.max_depth 1000000)")?;
        solver.tell("(declare-fun numerator (Real) Int)")?;
        solver.tell("(declare-fun denominator (Real) Int)")?;
        solver.tell("(declare-fun byte_len (String) Int)")?;
        solver.declare_order()?;
        solver.tell("(declare-fun text_count (String String) Int)")?;
        solver.tell("(declare-fun last_match (String String) Int)")?;
        solver.tell("(declare-fun replace_all (String String String) String)")?;
        solver.tell("(declare-fun utf16_len (String) Int)")?;
        solver.tell("(declare-fun utf16_offset (String Int) Int)")?;
        solver.tell("(declare-fun utf16_index (String Int) Int)")?;
        solver.tell("(declare-fun char_index (String Int) Int)")?;
        solver.tell("(declare-fun byte_offset (String Int) Int)")?;
        solver.tell("(declare-datatypes ((Box 1)) ((par (T) ((box (unbox T))))))")?;
        solver.tell(&format!("(declare-fun text_bytes (String) {})", super::BYTE_SEQUENCE))?;
        let bytes = super::BYTE_SEQUENCE;
        solver.tell(&format!("(declare-fun byte_count ({bytes} {bytes}) Int)"))?;
        solver.tell(&format!("(declare-fun last_byte_match ({bytes} {bytes}) Int)"))?;
        solver.tell(&format!("(declare-fun byte_lcp ({bytes} {bytes}) Int)"))?;
        solver.tell(&format!("(declare-fun byte_rank ({bytes}) Real)"))?;
        solver.tell("(declare-fun text_chars (String) (Seq (Box String)))")?;
        solver.tell("(declare-fun join_text ((Seq (Box String)) String) String)")?;
        let fields = format!("(Seq (Box {bytes}))");
        solver.tell(&format!("(declare-fun join_bytes ({fields} {bytes}) {bytes})"))?;
        solver.tell(&format!("(declare-fun split_bytes ({bytes} {bytes} Bool) {fields})"))?;
        Ok(solver)
    }

    // A symbolic scalar can rank above Z3's last character. Only fix keys for literals.
    fn declare_order(&mut self) -> Result<(), String> {
        self.tell(
            "(define-fun bool_before ((a Bool) (b Bool)) Bool (and (not a) b))
             (declare-fun text_key (String) String)
             (define-fun text_before ((a String) (b String)) Bool
                (ite (= (text_key a) (text_key b)) (str.< a b) (str.< (text_key a) (text_key b))))",
        )
    }

    pub fn tell(&mut self, command: &str) -> Result<(), String> {
        writeln!(self.input, "{command}").map_err(|error| format!("z3 stopped: {error}"))
    }

    fn ask(&mut self, command: &str) -> Result<String, String> {
        self.tell(&format!("{command}(echo \"{END}\")"))?;
        let mut answer = String::new();
        loop {
            let mut line = String::new();
            let count = self.output.read_line(&mut line).map_err(|error| error.to_string())?;
            if count == 0 {
                // Depending on the active tactic, Z3 can exit with an SMT error instead of
                // returning `unknown` when it reaches the memory high watermark.
                if answer.starts_with("(error \"line ")
                    && answer.trim_end().ends_with(": out of memory\")")
                {
                    return Err("Z3 stopped because it ran out of memory".into());
                }
                return Err(format!("z3 stopped: {answer}"));
            }
            if line.trim_end() == END {
                break;
            }
            answer += &line;
        }
        // A command error is a response of its own. A quoted model value may contain `(error `.
        if answer.lines().any(|line| line.starts_with("(error ")) {
            return Err(format!("z3: {}", answer.trim()));
        }
        Ok(answer)
    }

    /// Whether something meets all assertions.
    pub fn check(&mut self, query: Query) -> Result<Answer, String> {
        match query {
            Query::Incremental => self.check_in_turns(),
            _ => self.check_with(query),
        }
    }

    /// The default arithmetic of Z3 can need minutes for a remainder of a sequence length, which
    /// the older one decides at once. The older one in turn cannot decide many products.
    fn check_in_turns(&mut self) -> Result<Answer, String> {
        self.tell(&format!("(set-option :timeout {FIRST_TIMEOUT})"))?;
        let first = self.check_with(Query::Incremental);
        self.tell(&format!("(set-option :timeout {TIMEOUT})"))?;
        if !matches!(first, Ok(Answer::Unknown)) {
            return first;
        }
        match self.check_with(Query::OlderArithmetic)? {
            Answer::Impossible => Ok(Answer::Impossible),
            _ => self.check_with(Query::Incremental),
        }
    }

    fn check_with(&mut self, query: Query) -> Result<Answer, String> {
        let command = match query {
            // Prior panic checks can leave the incremental solver searching until it runs
            // out of memory on a live loop path. Solve that path from its assertions alone.
            Query::Fresh => "(check-sat-using (then simplify solve-eqs smt))",
            Query::Brief => &brief_check(BRIEF_TIMEOUT),
            Query::OneFact => &brief_check(FACT_TIMEOUT),
            Query::OlderArithmetic => &format!(
                "(check-sat-using (try-for (using-params smt :arith.solver 2) {FIRST_TIMEOUT}))"
            ),
            Query::Incremental => "(check-sat)",
        };
        match self.ask(command)?.trim() {
            "sat" => Ok(Answer::Possible),
            "unsat" => Ok(Answer::Impossible),
            _ => Ok(Answer::Unknown),
        }
    }

    /// The value of a constant after `Answer::Possible`, as Z3 writes it.
    pub fn value(&mut self, constant: &str) -> Result<String, String> {
        let answer = self.ask(&format!("(get-value ({constant}))"))?;
        let inner = answer.trim().strip_prefix("((").and_then(|text| text.strip_suffix("))"));
        let value = inner.and_then(|text| text.strip_prefix(constant));
        value.map(|text| text.trim().to_string()).ok_or(format!("z3: {answer}"))
    }

    /// Which conditions are false in the example after `Answer::Possible`.
    pub fn refuted(&mut self, conditions: &[String]) -> Result<Vec<bool>, String> {
        // A condition without a definite value can take several lines.
        let questions: String =
            conditions.iter().map(|text| format!("(eval {text})(echo \"{NEXT}\")")).collect();
        let answer = self.ask(&questions)?;
        let values = answer.split_terminator(NEXT).map(|value| value.trim() == "false");
        Ok(values.take(conditions.len()).collect())
    }
}

fn brief_check(limit: u32) -> String {
    format!("(check-sat-using (try-for (then simplify solve-eqs smt) {limit}))")
}

impl Drop for Solver {
    fn drop(&mut self) {
        // It can still work on a question. An error means that it ended already.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// An expression of SMT-LIB.
enum Term {
    Word(String),
    Text(String),
    List(Vec<Term>),
}

fn parse(text: &str) -> Option<Term> {
    let mut open = vec![Vec::new()];
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        match first {
            '(' => {
                open.push(Vec::new());
                rest = &rest[1..];
            }
            ')' => {
                let list = Term::List(open.pop()?);
                open.last_mut()?.push(list);
                rest = &rest[1..];
            }
            '"' => {
                let (text, after) = parse_text(&rest[1..])?;
                open.last_mut()?.push(Term::Text(text));
                rest = after;
            }
            _ => {
                let end = rest.find(|c: char| c.is_whitespace() || "()".contains(c));
                let (word, after) = rest.split_at(end.unwrap_or(rest.len()));
                open.last_mut()?.push(Term::Word(word.to_string()));
                rest = after;
            }
        }
        rest = rest.trim_start();
    }
    let mut all = open.pop()?;
    (open.is_empty() && all.len() == 1).then(|| all.remove(0))
}

/// The text after a first `"`, and what follows it. `""` stands for `"`.
fn parse_text(mut rest: &str) -> Option<(String, &str)> {
    let mut text = String::new();
    loop {
        if let Some(after) = rest.strip_prefix("\"\"") {
            text.push('"');
            rest = after;
        } else if let Some(after) = rest.strip_prefix('"') {
            return Some((text, after));
        } else if let Some(after) = rest.strip_prefix("\\u{") {
            let (code, after) = after.split_once('}')?;
            text.push(char::from_u32(u32::from_str_radix(code, 16).ok()?)?);
            rest = after;
        } else {
            let next = rest.chars().next()?;
            text.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
}

/// Reads a value of this type. `None` when Z3 describes it in a form that has no exact value here,
/// such as an irrational number. The types of the program must be set.
pub fn read_value(shape: &Shape, text: &str) -> Option<Value> {
    build(shape, &parse(text)?)
}

fn build(shape: &Shape, term: &Term) -> Option<Value> {
    match (shape, term) {
        (Shape::Bool, Term::Word(word)) => Some(Value::bool(word == "true")),
        (Shape::Int | Shape::Num, _) => build_number(term, &|_| None),
        (Shape::Float, _) => build_float(term).map(Value::float),
        (Shape::Str, Term::Text(text)) => Some(Value::str(text.clone())),
        (Shape::Bytes, _) => {
            build_sequence(term, build_byte).map(|bytes| Value::object(Data::Bytes(bytes)))
        }
        (Shape::List(item), _) => build_sequence(term, |value| build(item, value)).map(Value::list),
        (Shape::Set(item), _) => {
            let items = build_sequence(term, |value| build(item, value))?;
            Some(Value::set(items.into_iter().map(|item| (item, ())).collect()))
        }
        (Shape::Map(entry), _) => build_map(entry, term),
        (Shape::Option(item), _) => {
            build_data(term, |_| Some((TypeId::OPTION, vec![(**item).clone()])))
        }
        (Shape::Tuple(items), _) => build_data(term, |_| Some((TypeId::TUPLE, items.clone()))),
        (Shape::Declared(ty, args), _) => build_data(term, |variant| {
            let shapes = &type_info(*ty).variants.get(variant)?.shapes;
            Some((*ty, shapes.iter().map(|shape| shape.substitute(args)).collect()))
        }),
        _ => None,
    }
}

/// `constructor` or `(constructor field ...)`. The name of a constructor ends with `_` and the
/// variant. `shapes` gives the type and the fields of a variant.
fn build_data(
    term: &Term,
    shapes: impl Fn(usize) -> Option<(TypeId, Vec<Shape>)>,
) -> Option<Value> {
    let (name, fields) = match term {
        Term::Word(name) => (name, &[][..]),
        Term::List(terms) => match &terms[..] {
            [Term::Word(name), fields @ ..] => (name, fields),
            _ => return None,
        },
        Term::Text(_) => return None,
    };
    let variant = name.rsplit_once('_')?.1.parse().ok()?;
    let (ty, shapes) = shapes(variant)?;
    let fields: Option<Vec<_>> =
        shapes.iter().zip(fields).map(|(shape, field)| build(shape, field)).collect();
    Some(Value::record(ty, variant as u32, fields?))
}

fn build_sequence<T>(term: &Term, build_item: impl Fn(&Term) -> Option<T>) -> Option<Vec<T>> {
    let mut items = Vec::new();
    build_items(term, &build_item, &mut items)?;
    Some(items)
}

/// `(as seq.empty ...)`, `(seq.unit (box x))` or `(seq.++ a b ...)`.
fn build_items<T>(
    term: &Term,
    build_item: &impl Fn(&Term) -> Option<T>,
    items: &mut Vec<T>,
) -> Option<()> {
    let Term::List(terms) = term else { return None };
    match &terms[..] {
        [Term::Word(word), Term::Word(empty), _] if word == "as" && empty == "seq.empty" => {}
        [Term::Word(word), Term::List(inner)] if word == "seq.unit" => match &inner[..] {
            [Term::Word(name), value] if name == "box" => items.push(build_item(value)?),
            _ => return None,
        },
        [Term::Word(word), parts @ ..] if word == "seq.++" => {
            for part in parts {
                build_items(part, build_item, items)?;
            }
        }
        _ => return None,
    }
    Some(())
}

fn build_byte(term: &Term) -> Option<u8> {
    let Term::Word(word) = term else { return None };
    let (prefix, digits) = word.split_at_checked(2)?;
    let (radix, width) = match prefix {
        "#x" => (16, 2),
        "#b" => (2, 8),
        _ => return None,
    };
    if digits.len() != width || digits.starts_with('+') {
        return None;
    }
    u8::from_str_radix(digits, radix).ok()
}

fn build_map(entry: &(Shape, Shape), term: &Term) -> Option<Value> {
    let pair = Shape::Tuple(vec![entry.0.clone(), entry.1.clone()]);
    let pairs = build_sequence(term, |value| build(&pair, value))?;
    let entries = pairs.iter().map(|pair| {
        let [key, value] = pair.fields() else { return None };
        Some((key.clone(), value.clone()))
    });
    let map = Value::map(entries.collect::<Option<_>>()?);
    // Collecting preserves insertion order but replaces values for duplicate keys.
    match map.data() {
        Some(Data::Map(entries)) if entries.len() == pairs.len() => Some(map),
        _ => None,
    }
}

pub(super) fn read_number(text: &str, resolve: impl Fn(&str) -> Option<Value>) -> Option<Value> {
    build_number(&parse(text)?, &resolve)
}

fn build_number(term: &Term, resolve: &impl Fn(&str) -> Option<Value>) -> Option<Value> {
    let number = |part| build_number(part, resolve);
    match term {
        Term::Word(word) => resolve(word).or_else(|| number::parse_num(word)),
        Term::Text(_) => None,
        Term::List(terms) => match &terms[..] {
            [Term::Word(word), value] if word == "to_real" => number(value),
            [Term::Word(word), value] if word == "-" => Some(number::negate(&number(value)?)),
            [Term::Word(op), a, b] if matches!(op.as_str(), "+" | "-" | "*" | "/") => {
                exact_binary(op, &number(a)?, &number(b)?)
            }
            _ => None,
        },
    }
}

fn exact_binary(op: &str, a: &Value, b: &Value) -> Option<Value> {
    match op {
        "+" => Some(number::add(a, b)),
        "-" => Some(number::subtract(a, b)),
        "/" => number::divide(a, b),
        "*" if small_factor(a) && small_factor(b) => Some(number::multiply(a, b)),
        _ => None,
    }
}

// Repeated squaring of named values can double their size at each definition.
fn small_factor(value: &Value) -> bool {
    let fits = |part: Value| number::to_big(&part).bits() <= 4096;
    fits(number::numerator(value)) && fits(number::denominator(value))
}

/// `(fp sign exponent digits)` or a special value such as `(_ NaN 11 53)`.
fn build_float(term: &Term) -> Option<f64> {
    let Term::List(terms) = term else { return None };
    let words: Option<Vec<&str>> = terms
        .iter()
        .map(|term| match term {
            Term::Word(word) => Some(&**word),
            _ => None,
        })
        .collect();
    match words?[..] {
        ["_", "NaN", ..] => Some(f64::NAN),
        ["_", "+oo", ..] => Some(f64::INFINITY),
        ["_", "-oo", ..] => Some(f64::NEG_INFINITY),
        ["_", "+zero", ..] => Some(0.0),
        ["_", "-zero", ..] => Some(-0.0),
        ["fp", sign, exponent, digits] => {
            let bits = |text: &str| match text.split_at_checked(2)? {
                ("#b", digits) => u64::from_str_radix(digits, 2).ok(),
                ("#x", digits) => u64::from_str_radix(digits, 16).ok(),
                _ => None,
            };
            Some(f64::from_bits(bits(sign)? << 63 | bits(exponent)? << 52 | bits(digits)?))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osso_runtime::operations::show_quoted_value;

    #[test]
    fn a_condition_without_a_definite_value_does_not_shift_the_others() {
        let mut solver = Solver::start().unwrap();
        solver.tell("(declare-fun f (Int) Int)(declare-const n Int)(assert (= n 3))").unwrap();
        assert!(matches!(solver.check(Query::Brief).unwrap(), Answer::Possible));
        let open = "(forall ((i Int)) (=> (and (<= 0 i) (< i 1000000)) (< (f (+ i n)) (* i i i))))";
        let conditions = [open, "(= n 3)", "(= n 4)"].map(String::from);
        let answer = solver.ask(&format!("(eval {open})")).unwrap();
        assert!(answer.lines().count() > 1, "{answer}");
        assert_eq!(solver.refuted(&conditions).unwrap(), [false, false, true]);
    }

    #[test]
    fn a_solver_error_before_a_satisfiable_answer_is_not_a_model() {
        let mut solver = Solver::start().unwrap();
        solver.tell("(assert 3)").unwrap();
        let Err(message) = solver.check(Query::Incremental) else {
            panic!("the solver accepted a non-boolean assertion");
        };
        assert!(message.starts_with("z3: (error "), "{message}");
    }

    #[test]
    fn repeated_squaring_stops_for_large_numerators_and_denominators() {
        for start in ["2", "(/ 1 2)"] {
            let mut x = read_number(start, |_| None).unwrap();
            let square = |x: &Value| read_number("(* x x)", |_| Some(x.clone()));
            for _ in 0..12 {
                x = square(&x).unwrap();
            }
            assert!(square(&x).is_none());
        }
    }

    #[test]
    fn values_of_a_model() {
        let read = |shape: &Shape, text: &str| {
            read_value(shape, text).map(|value| show_quoted_value(&value))
        };
        let list = |item| Shape::List(Box::new(item));
        assert_eq!(read(&Shape::Int, "(- 5)").unwrap(), "-5");
        assert_eq!(read(&Shape::Num, "(- (/ 1.0 3.0))").unwrap(), "-1/3");
        assert_eq!(read(&Shape::Num, "2.0").unwrap(), "2");
        assert_eq!(read(&Shape::Num, "(root-obj (+ (^ x 2) (- 2)) 2)"), None);
        assert_eq!(read(&Shape::Str, r#""a""\u{e9}(""#).unwrap(), r#""a\"é(""#);
        assert_eq!(read(&list(Shape::Int), "(as seq.empty (Seq (Box Int)))").unwrap(), "[]");
        let items = "(seq.++ (seq.unit (box 1)) (seq.unit (box (- 2))) (seq.unit (box 3)))";
        assert_eq!(read(&list(Shape::Int), items).unwrap(), "[1, -2, 3]");
        let one = "(fp #b0 #b01111111111 #x0000000000000)";
        assert_eq!(read(&Shape::Float, one).unwrap(), show_quoted_value(&Value::float(1.0)));
        let pair = Shape::Tuple(vec![Shape::Bool, Shape::Option(Box::new(Shape::Int))]);
        assert_eq!(read(&pair, "(D0_0 true (D1_1 7))").unwrap(), "(true, Some(7))");
        assert_eq!(read(&pair, "(D0_0 false D1_0)").unwrap(), "(false, None)");
    }

    #[test]
    fn reads_byte_witnesses() {
        let empty = "(as seq.empty (Seq (Box (_ BitVec 8))))";
        let bytes =
            "(seq.++ (seq.unit (box #xff)) (seq.unit (box #x00)) (seq.unit (box #b10000000)))";
        assert!(read_value(&Shape::Bytes, empty).unwrap().as_bytes().is_empty());
        assert_eq!(read_value(&Shape::Bytes, bytes).unwrap().as_bytes(), &[0xff, 0x00, 0x80]);

        for invalid in [
            "(seq.unit #xff)",
            "(seq.unit (box #x100))",
            "(seq.unit (box #x0))",
            "(seq.unit (box #x+f))",
            "(seq.unit (box #b00000002))",
            "(seq.++ (seq.unit (box #xff)) (seq.unit (box 0)))",
        ] {
            assert!(read_value(&Shape::Bytes, invalid).is_none(), "accepted {invalid}");
        }

        let shape = Shape::List(Box::new(Shape::Bytes));
        let nested = format!("(seq.++ (seq.unit (box {bytes})) (seq.unit (box {empty})))");
        let value = read_value(&shape, &nested).unwrap();
        let [first, second] = value.as_list() else { panic!("expected two byte values") };
        assert_eq!(first.as_bytes(), &[0xff, 0x00, 0x80]);
        assert!(second.as_bytes().is_empty());
    }

    #[test]
    fn reads_set_witnesses_and_collapses_duplicate_items() {
        let shape = Shape::Set(Box::new(Shape::Int));
        let empty = read_value(&shape, "(as seq.empty (Seq (Box Int)))").unwrap();
        assert!(matches!(empty.data(), Some(Data::Set(items)) if items.is_empty()));

        let sequence = "(seq.++ (seq.unit (box 1)) (seq.unit (box (- 2))) (seq.unit (box 1)))";
        let value = read_value(&shape, sequence).unwrap();
        let Some(Data::Set(items)) = value.data() else { panic!("expected a set") };
        assert_eq!(items.len(), 2);
        assert!(items.contains_key(&Value::int(1)));
        assert!(items.contains_key(&Value::int(-2)));
        assert!(read_value(&shape, r#"(seq.unit (box "text"))"#).is_none());
    }

    #[test]
    fn reads_map_witnesses_and_rejects_duplicate_keys() {
        let shape = Shape::Map(Box::new((Shape::Str, Shape::Int)));
        let read = |text: &str| read_value(&shape, text).map(|value| show_quoted_value(&value));
        assert_eq!(read("(as seq.empty (Seq (Box D0)))").unwrap(), "[:]");
        let first = r#"(seq.unit (box (D0_0 "z" 7)))"#;
        let second = r#"(seq.unit (box (D0_0 "a" (- 2))))"#;
        let duplicate = r#"(seq.unit (box (D0_0 "z" 3)))"#;
        assert_eq!(read(first).unwrap(), r#"["z": 7]"#);
        assert_eq!(read(&format!("(seq.++ {first} {second})")).unwrap(), r#"["z": 7, "a": -2]"#);
        assert_eq!(read(&format!("(seq.++ {first} {second} {duplicate})")), None);
    }
}
