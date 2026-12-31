//! Finds values that no pattern of a `match` accepts.
//!
//! The algorithm is the usual one on a matrix of patterns: it takes the first column, tries each
//! constructor of its type, and continues with the fields of that constructor.

use crate::ir::Constant;
use foldhash::HashMap;
use osso_runtime::number;
use osso_runtime::value::Value;
use std::borrow::{Borrow, Cow};
use std::cmp::Ordering;
use std::fmt;

/// A pattern reduced to what decides whether it matches.
#[derive(Clone, PartialEq)]
pub enum Shape {
    Any,
    /// Inclusive bounds. A single exact number has equal bounds.
    Interval(Value, Value),
    Constructor(Constructor, Vec<Shape>),
    Or(Vec<Shape>),
}

/// One way to build a value.
#[derive(Clone, Debug, PartialEq)]
pub enum Constructor {
    /// A variant, `Ok`, `Err` or an error type of a union, by its position in `Space::Sum`.
    Variant(usize),
    /// The only constructor of a tuple or a struct.
    Product,
    /// A literal of a type with too many values to list. The text identifies the value.
    Literal(Constant),
}

/// The constructors of a type. `T` identifies a type for the caller.
#[derive(Clone, Debug)]
pub enum Space<T> {
    Sum(Vec<Case<T>>),
    Product {
        name: String,
        fields: Vec<T>,
    },
    /// Unlike `num`, there is no value between consecutive integers.
    Integer,
    /// Only `_` or a binding covers all values.
    Open,
}

#[derive(Clone, Debug)]
pub struct Case<T> {
    /// As a pattern shows it, such as `Tree::Node`.
    pub name: String,
    pub fields: Vec<T>,
}

/// A value that is not covered, in pattern syntax.
#[derive(Clone, Debug, PartialEq)]
pub enum Missing {
    Any,
    Built { name: String, fields: Vec<Missing> },
}

impl fmt::Display for Missing {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        let Missing::Built { name, fields } = self else { return out.write_str("_") };
        // A case named `e: Type` stands for its only field, so a known field replaces it.
        if name.starts_with("e: ") && fields[0] != Missing::Any {
            return fields[0].fmt(out);
        }
        out.write_str(name)?;
        if (!name.is_empty() && fields.is_empty()) || name.starts_with("e: ") {
            return Ok(());
        }
        if name.is_empty() && fields.len() == 1 {
            return write!(out, "({},)", fields[0]);
        }
        let fields: Vec<_> = fields.iter().map(Missing::to_string).collect();
        write!(out, "({})", fields.join(", "))
    }
}

/// Earlier unguarded patterns, shared by all later arms.
#[derive(Default)]
pub struct Matrix<'a> {
    rows: Vec<Row<'a>>,
    /// The root has no remaining columns. Store each variant's field rows already specialized.
    variants: HashMap<usize, Vec<Row<'a>>>,
}

impl<'a> Matrix<'a> {
    pub fn push(&mut self, pattern: &'a Shape) {
        match pattern {
            Shape::Or(choices) => choices.iter().for_each(|choice| self.push(choice)),
            Shape::Constructor(Constructor::Variant(index), fields) => {
                self.variants.entry(*index).or_default().push(fields.iter().collect());
            }
            _ => self.rows.push(vec![pattern]),
        }
    }

    pub fn missing<T: Clone>(&self, ty: &T, space: &impl Fn(&T) -> Space<T>) -> Option<Missing> {
        self.missing_with(ty, space, &|_, _, name, fields| Missing::Built {
            name: name.into(),
            fields,
        })
    }

    pub(crate) fn missing_with<T: Clone>(
        &self,
        ty: &T,
        space: &impl Fn(&T) -> Space<T>,
        build: &impl Fn(&T, &Constructor, &str, Vec<Missing>) -> Missing,
    ) -> Option<Missing> {
        if self.rows.iter().any(|row| matches_all(row[0])) {
            return None;
        }
        uncovered(Column::Root(self), std::slice::from_ref(ty), space, build)
            .map(|mut values| values.remove(0))
    }

    /// Whether `row` can match a value that no earlier row matches.
    pub fn is_useful<T: Clone>(
        &self,
        row: &Shape,
        ty: &T,
        space: &impl Fn(&T) -> Space<T>,
    ) -> bool {
        self.is_useful_in(row, ty, space)
    }

    pub(crate) fn is_useful_in<T: Clone, S: Borrow<Space<T>>>(
        &self,
        row: &Shape,
        ty: &T,
        space: &impl Fn(&T) -> S,
    ) -> bool {
        if !self.variants.is_empty() && self.rows.iter().any(|row| matches!(row[0], Shape::Any)) {
            return false;
        }
        useful(Column::Root(self), &[row], std::slice::from_ref(ty), space)
    }
}

/// Whether the pattern matches every value of its type, whatever that is.
fn matches_all(shape: &Shape) -> bool {
    match shape {
        Shape::Any => true,
        Shape::Interval(..) => false,
        Shape::Constructor(constructor, fields) => {
            *constructor == Constructor::Product && fields.iter().all(matches_all)
        }
        Shape::Or(choices) => choices.iter().any(matches_all),
    }
}

type Row<'a> = Vec<&'a Shape>;

#[derive(Clone, Copy)]
enum Column<'a> {
    Root(&'a Matrix<'a>),
    Fields(&'a [Row<'a>]),
}

impl<'a> Column<'a> {
    fn rows(self) -> &'a [Row<'a>] {
        match self {
            Self::Root(matrix) => &matrix.rows,
            Self::Fields(rows) => rows,
        }
    }

    fn expanded<'r>(self, rows: &'r [Row<'a>]) -> Column<'r> {
        match self {
            Self::Root(_) => self,
            Self::Fields(_) => Column::Fields(rows),
        }
    }

    fn only_wildcards(self, rows: &[Row]) -> bool {
        !matches!(self, Self::Root(matrix) if !matrix.variants.is_empty())
            && rows.iter().all(|row| *row[0] == Shape::Any)
    }

    fn specialize(
        self,
        rows: &[Row<'a>],
        constructor: &Constructor,
        arity: usize,
    ) -> Cow<'a, [Row<'a>]> {
        if let (Self::Root(matrix), Constructor::Variant(index)) = (self, constructor)
            && rows.is_empty()
        {
            return Cow::Borrowed(matrix.variants.get(index).map_or(&[], Vec::as_slice));
        }
        Cow::Owned(specialize(rows, constructor, arity))
    }
}

/// Replaces each `Or` in the first column by one row for each choice.
fn expand<'r, 'a>(rows: &'r [Row<'a>]) -> Cow<'r, [Row<'a>]> {
    if !rows.iter().any(|row| matches!(row[0], Shape::Or(_))) {
        return Cow::Borrowed(rows);
    }
    let mut expanded = Vec::new();
    for row in rows {
        append_choices(&mut expanded, row[0], &row[1..]);
    }
    Cow::Owned(expanded)
}

fn append_choices<'a>(rows: &mut Vec<Row<'a>>, first: &'a Shape, rest: &[&'a Shape]) {
    if let Shape::Or(choices) = first {
        for choice in choices {
            append_choices(rows, choice, rest);
        }
    } else {
        rows.push([&[first], rest].concat());
    }
}

/// The rows that accept `constructor`, with its fields in place of the first column.
fn specialize<'a>(rows: &[Row<'a>], constructor: &Constructor, arity: usize) -> Vec<Row<'a>> {
    let mut result = Vec::new();
    for row in rows {
        let mut fields: Row = match row[0] {
            Shape::Any => vec![&Shape::Any; arity],
            Shape::Constructor(found, fields) if found == constructor => fields.iter().collect(),
            _ => continue,
        };
        fields.extend(&row[1..]);
        result.push(fields);
    }
    result
}

/// The rows that accept a value that no constructor in the first column names.
fn defaults<'a>(rows: &[Row<'a>]) -> Vec<Row<'a>> {
    let open = rows.iter().filter(|row| *row[0] == Shape::Any);
    open.map(|row| row[1..].to_vec()).collect()
}

fn uncovered<T: Clone>(
    column: Column,
    types: &[T],
    space: &impl Fn(&T) -> Space<T>,
    build: &impl Fn(&T, &Constructor, &str, Vec<Missing>) -> Missing,
) -> Option<Vec<Missing>> {
    let Some((first, rest)) = types.split_first() else {
        return column.rows().is_empty().then(Vec::new);
    };
    let rows = expand(column.rows());
    let any_first = |rows: &[Row]| {
        let mut values = uncovered(Column::Fields(&defaults(rows)), rest, space, build)?;
        values.insert(0, Missing::Any);
        Some(values)
    };
    // Without a constructor in the column, the type does not matter. This also ends recursion.
    if column.only_wildcards(&rows) && !is_empty(first, space) {
        return any_first(&rows);
    }
    let built = |constructor: Constructor, name: &str, fields: &[T]| {
        let inner = column.specialize(&rows, &constructor, fields.len());
        let mut values = uncovered(Column::Fields(&inner), &[fields, rest].concat(), space, build)?;
        let rest = values.split_off(fields.len());
        let mut result = vec![build(first, &constructor, name, values)];
        result.extend(rest);
        Some(result)
    };
    match space(first) {
        Space::Integer | Space::Open => any_first(&rows),
        Space::Product { name, fields } => built(Constructor::Product, &name, &fields),
        Space::Sum(cases) => cases
            .iter()
            .enumerate()
            .find_map(|(index, case)| built(Constructor::Variant(index), &case.name, &case.fields)),
    }
}

/// A type without values, such as `Never`.
fn is_empty<T>(ty: &T, space: &impl Fn(&T) -> Space<T>) -> bool {
    matches!(space(ty), Space::Sum(cases) if cases.is_empty())
}

fn below(a: &Value, b: &Value) -> bool {
    number::compare(a, b) == Some(Ordering::Less)
}

/// Keep the rest of each row that covers the point, or the gap immediately to its right.
fn numeric_tails<'a>(rows: &[Row<'a>], point: &Value, after: bool) -> Vec<Row<'a>> {
    let covers = |row: &&Row| match row[0] {
        Shape::Any => true,
        Shape::Interval(lo, hi) if !below(point, lo) => {
            if after {
                below(point, hi)
            } else {
                !below(hi, point)
            }
        }
        _ => false,
    };
    rows.iter().filter(covers).map(|row| row[1..].to_vec()).collect()
}

/// A gap can start only at the first value or just after an earlier interval ends.
/// For `num`, test the open side of that boundary instead of guessing a fraction.
fn useful_interval(
    rows: &[Row],
    start: &Value,
    end: &Value,
    integer: bool,
    mut useful_tail: impl FnMut(&[Row]) -> bool,
) -> bool {
    if useful_tail(&numeric_tails(rows, start, false)) {
        return true;
    }
    if start == end {
        return false;
    }
    rows.iter().any(|row| {
        let Shape::Interval(_, hi) = row[0] else { return false };
        if below(hi, start) || !below(hi, end) {
            return false;
        }
        if integer {
            let next = number::add(hi, &Value::int(1));
            useful_tail(&numeric_tails(rows, &next, false))
        } else {
            useful_tail(&numeric_tails(rows, hi, true))
        }
    })
}

fn useful<T: Clone, S: Borrow<Space<T>>>(
    column: Column,
    row: &[&Shape],
    types: &[T],
    space: &impl Fn(&T) -> S,
) -> bool {
    let Some((first, rest)) = types.split_first() else { return column.rows().is_empty() };
    let rows = expand(column.rows());
    match row[0] {
        Shape::Or(choices) => {
            let expanded = column.expanded(&rows);
            choices
                .iter()
                .any(|choice| useful(expanded, &[&[choice], &row[1..]].concat(), types, space))
        }
        Shape::Interval(start, end) => useful_interval(
            &rows,
            start,
            end,
            matches!(space(first).borrow(), Space::Integer),
            |tails| useful(Column::Fields(tails), &row[1..], rest, space),
        ),
        Shape::Constructor(constructor, fields) => {
            let inner = column.specialize(&rows, constructor, fields.len());
            // No earlier arm can cover this constructor. Do not build its type's entire case list.
            if inner.is_empty() {
                return true;
            }
            if fields.is_empty() {
                return useful(Column::Fields(&inner), &row[1..], rest, space);
            }
            let types = [field_types(space(first).borrow(), constructor), rest].concat();
            let mut fields: Row = fields.iter().collect();
            fields.extend(&row[1..]);
            useful(Column::Fields(&inner), &fields, &types, space)
        }
        Shape::Any => useful_wildcard(column, &rows, &row[1..], types, space),
    }
}

fn field_types<'a, T>(space: &'a Space<T>, constructor: &Constructor) -> &'a [T] {
    match (space, constructor) {
        (Space::Sum(cases), Constructor::Variant(index)) => &cases[*index].fields,
        (Space::Product { fields, .. }, _) => fields,
        _ => &[],
    }
}

fn useful_wildcard<'a, T: Clone, S: Borrow<Space<T>>>(
    column: Column<'a>,
    rows: &[Row<'a>],
    tail: &[&Shape],
    types: &[T],
    space: &impl Fn(&T) -> S,
) -> bool {
    let rest = &types[1..];
    let whole = |constructor: Constructor, fields: &[T]| {
        let inner = column.specialize(rows, &constructor, fields.len());
        let row = [&vec![&Shape::Any; fields.len()][..], tail].concat();
        useful(Column::Fields(&inner), &row, &[fields, rest].concat(), space)
    };
    let open = || useful(Column::Fields(&defaults(rows)), tail, rest, space);
    if column.only_wildcards(rows) {
        return open();
    }
    match space(&types[0]).borrow() {
        Space::Integer | Space::Open => open(),
        Space::Product { fields, .. } => whole(Constructor::Product, fields),
        Space::Sum(cases) => cases
            .iter()
            .enumerate()
            .any(|(index, case)| whole(Constructor::Variant(index), &case.fields)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test types: `t` is a recursive tree, `b` a bool, `p` a pair of bools, `n` never, `i` an int.
    fn space(ty: &char) -> Space<char> {
        let case =
            |name: &str, fields: &str| Case { name: name.into(), fields: fields.chars().collect() };
        match ty {
            't' => Space::Sum(vec![case("Leaf", ""), case("Node", "tit")]),
            'b' => Space::Sum(vec![case("true", ""), case("false", "")]),
            'p' => Space::Product { name: String::new(), fields: vec!['b', 'b'] },
            'n' => Space::Sum(Vec::new()),
            _ => Space::Open,
        }
    }

    fn variant(index: usize, fields: Vec<Shape>) -> Shape {
        Shape::Constructor(Constructor::Variant(index), fields)
    }

    fn literal(text: &str) -> Shape {
        Shape::Constructor(Constructor::Literal(Constant::Str(text.into())), Vec::new())
    }

    fn matrix(rows: &[Shape]) -> Matrix<'_> {
        let mut matrix = Matrix::default();
        for row in rows {
            matrix.push(row);
        }
        matrix
    }

    fn missing_text(rows: &[Shape], ty: char) -> Option<String> {
        matrix(rows).missing(&ty, &space).map(|value| value.to_string())
    }

    #[test]
    fn every_variant_is_needed() {
        let leaf = variant(0, vec![]);
        let node = variant(1, vec![Shape::Any, Shape::Any, Shape::Any]);
        assert_eq!(missing_text(std::slice::from_ref(&leaf), 't').unwrap(), "Node(_, _, _)");
        assert_eq!(missing_text(&[leaf.clone(), node.clone()], 't'), None);
        assert_eq!(missing_text(&[Shape::Or(vec![leaf, node])], 't'), None);
        assert_eq!(missing_text(&[], 'n'), None);
    }

    #[test]
    fn nested_gaps_show_the_value() {
        let leaf = || variant(0, vec![]);
        let zero = variant(1, vec![leaf(), literal("0"), Shape::Any]);
        let rows = [
            leaf(),
            zero,
            variant(1, vec![variant(1, vec![Shape::Any; 3]), Shape::Any, Shape::Any]),
        ];
        assert_eq!(missing_text(&rows, 't').unwrap(), "Node(Leaf, _, _)");
        let pair = |a, b| {
            Shape::Constructor(Constructor::Product, vec![variant(a, vec![]), variant(b, vec![])])
        };
        assert_eq!(
            missing_text(&[pair(0, 0), pair(0, 1), pair(1, 1)], 'p').unwrap(),
            "(false, true)"
        );
    }

    #[test]
    fn choices_cover_only_their_own_variant_fields() {
        let leaf = variant(0, vec![]);
        let node = |left| variant(1, vec![left, Shape::Any, Shape::Any]);
        let shallow = node(leaf.clone());
        let deep = node(node(Shape::Any));
        let choices = Shape::Or(vec![leaf.clone(), shallow.clone()]);
        let mut tree = Matrix::default();
        tree.push(&choices);
        assert!(!tree.is_useful(&shallow, &'t', &space));
        assert!(tree.is_useful(&Shape::Or(vec![leaf, deep.clone()]), &'t', &space));
        assert_eq!(tree.missing(&'t', &space).unwrap().to_string(), "Node(Node(_, _, _), _, _)");
        tree.push(&deep);
        assert!(!tree.is_useful(&Shape::Any, &'t', &space));
        assert_eq!(tree.missing(&'t', &space), None);
    }

    #[test]
    fn literals_never_cover_an_open_type() {
        assert_eq!(missing_text(&[literal("1"), literal("2")], 'i').unwrap(), "_");
        assert_eq!(missing_text(&[literal("1"), Shape::Any], 'i'), None);
    }

    #[test]
    fn repeated_rows_are_not_useful() {
        let leaf = variant(0, vec![]);
        let node = variant(1, vec![Shape::Any; 3]);
        let mut tree = Matrix::default();
        tree.push(&leaf);
        assert!(tree.is_useful(&node, &'t', &space));
        assert!(!tree.is_useful(&leaf, &'t', &space));
        tree.push(&node);
        assert!(!tree.is_useful(&Shape::Any, &'t', &space));
        let one = literal("1");
        let numbers = matrix(std::slice::from_ref(&one));
        assert!(!numbers.is_useful(&one, &'i', &space));
        assert!(numbers.is_useful(&Shape::Any, &'i', &space));
    }
}
