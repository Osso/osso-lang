//! Candidate values from `requires`. Random inputs rarely meet `key.len() == 32` or `sep == b","`.

use crate::analysis::Analysis;
use crate::ast::BinaryOp;
use crate::check::{BodyId, literal_value};
use crate::hir::{Body, Conversion, Expr, ExprKind, LocalId};
use crate::ir::Constant;
use crate::literal;
use crate::program::{ModuleId, Program};
use crate::resolve::{ItemId, Meaning};
use crate::signature::Signature;
use crate::standard::PRELUDE;
use foldhash::HashMap;
use osso_runtime::contract::{Equality, Hints};
use osso_runtime::value::Data;

pub fn input_hints(
    analysis: &Analysis,
    body: &Body,
    program: &Program,
    module: ModuleId,
) -> HashMap<LocalId, Hints> {
    let mut constants = Constants::new(analysis);
    let mut inputs = HashMap::default();
    let sized = sized_types(analysis, program);
    let mut pending: Vec<_> = body.requires.iter().map(|expr| (expr, false)).collect();
    while let Some((condition, conditional)) = pending.pop() {
        let ExprKind::Binary { operator, left, right } = &condition.kind else { continue };
        if matches!(operator, BinaryOp::And | BinaryOp::Or) {
            let conditional = conditional || matches!(operator, BinaryOp::Or);
            pending.extend([(right.as_ref(), conditional), (left.as_ref(), conditional)]);
        }
        if !matches!(operator, BinaryOp::Eq) {
            continue;
        }
        if let Some((local, earlier)) = equal_parameters(body, left, right) {
            let hints = inputs.entry(local).or_insert_with(Hints::default);
            hints.equalities.push(Equality { earlier, conditional });
        } else if let Some((local, length)) = constants
            .length_input(body, sized, left, right)
            .or_else(|| constants.length_input(body, sized, right, left))
        {
            inputs.entry(local).or_default().lengths.push(length);
        } else if let Some((local, value)) = constants
            .literal_input(&left.kind, right, program, module)
            .or_else(|| constants.literal_input(&right.kind, left, program, module))
        {
            inputs.entry(local).or_default().literals.push(value);
        }
    }
    inputs
}

/// Generate in declaration order even when the comparison is written in reverse.
fn equal_parameters(body: &Body, left: &Expr, right: &Expr) -> Option<(LocalId, usize)> {
    let (ExprKind::Local(a), ExprKind::Local(b)) = (&left.kind, &right.kind) else { return None };
    if a == b || left.ty != right.ty {
        return None;
    }
    let i = body.params.iter().position(|id| id == a)?;
    let j = body.params.iter().position(|id| id == b)?;
    Some((body.params[i.max(j)], i.min(j)))
}

/// The `bytes` and `List` of the prelude.
fn sized_types(analysis: &Analysis, program: &Program) -> [ItemId; 2] {
    let prelude = program.find(PRELUDE).expect("the prelude is part of every program");
    let scope = &analysis.resolved.scopes[prelude.0 as usize];
    ["bytes", "List"].map(|name| match scope.get(name) {
        Some(Meaning::Item(item)) => item,
        _ => panic!("the prelude declares `{name}`"),
    })
}

/// The parameter in `parameter.len()`, for the `len` of one of these types.
fn length_parameter(
    analysis: &Analysis,
    body: &Body,
    sized: [ItemId; 2],
    expr: &Expr,
) -> Option<LocalId> {
    let ExprKind::Call { callee, receiver: Some(receiver), .. } = &expr.kind else { return None };
    let ExprKind::Local(id) = receiver.kind else { return None };
    if !body.params.contains(&id) || !sized.contains(&callee.item) {
        return None;
    }
    let Signature::Type(signature) = analysis.signatures.get(callee.item) else { return None };
    let method = &signature.methods[callee.method? as usize];
    (&*method.name == "len").then_some(id)
}

struct Constants<'a> {
    analysis: &'a Analysis,
    values: HashMap<ItemId, Option<i64>>,
}

/// Each number, and their sum: `HEAD + 20 * i + 20 <= data.len()` needs more than each of them.
pub fn numbers(analysis: &Analysis, body: &Body) -> Vec<i64> {
    let mut found = Vec::new();
    let mut constants = Constants::new(analysis);
    body.requires.iter().for_each(|condition| constants.add_numbers(condition, &mut found));
    let sum = found.iter().try_fold(0_i64, |sum, number| sum.checked_add(*number));
    found.extend(sum);
    found.sort_unstable();
    found.dedup();
    found
}

impl<'a> Constants<'a> {
    fn new(analysis: &'a Analysis) -> Self {
        Self { analysis, values: HashMap::default() }
    }

    fn literal_input(
        &mut self,
        local: &ExprKind,
        value: &Expr,
        program: &Program,
        mut module: ModuleId,
    ) -> Option<(LocalId, Constant)> {
        let (local, promoted) = match local {
            ExprKind::Convert { conversion: Conversion::IntToNum, value } => (&value.kind, true),
            other => (other, false),
        };
        let ExprKind::Local(id) = local else { return None };
        let mut expression = value;
        while let ExprKind::Const(item) = expression.kind {
            module = item.module;
            expression = &self.analysis.body(BodyId { item, method: None })?.value;
        }
        if let Some(number) = self.known(expression) {
            return Some((*id, Constant::Number(number.to_string().into())));
        }
        // Promotion permits a comparison with a fraction, not a fractional int argument.
        if promoted {
            return None;
        }
        let source = &program.module(module).source.text;
        let literal = self.argument_literal(expression, source)?;
        Some((*id, literal))
    }

    fn length_input(
        &mut self,
        body: &Body,
        sized: [ItemId; 2],
        call: &Expr,
        value: &Expr,
    ) -> Option<(LocalId, usize)> {
        let local = length_parameter(self.analysis, body, sized, call)?;
        let length = usize::try_from(self.known(value)?).ok()?;
        Some((local, length))
    }

    fn argument_literal(&mut self, expr: &Expr, source: &str) -> Option<Constant> {
        let literal = if let ExprKind::Binary { operator: BinaryOp::Div, left, right } = &expr.kind
        {
            let (n, d) = (self.known(left)?, self.known(right)?);
            if d == 0 {
                return None;
            }
            Constant::Number(format!("{n}/{d}").into())
        } else {
            literal_value(expr, source)?
        };
        match literal {
            Constant::Bytes(_) | Constant::Str(_) | Constant::Float(_) => Some(literal),
            Constant::Number(_) if matches!(literal.value().data(), Some(Data::Ratio(_))) => {
                Some(literal)
            }
            _ => None,
        }
    }

    fn add_numbers(&mut self, expr: &Expr, found: &mut Vec<i64>) {
        if let Some(number) = self.known(expr) {
            return found.push(number);
        }
        let mut add = |expr: &Expr| self.add_numbers(expr, found);
        match &expr.kind {
            ExprKind::Not(value)
            | ExprKind::Negate(value)
            | ExprKind::Field { value, .. }
            | ExprKind::Convert { value, .. } => add(value),
            ExprKind::Binary { left, right, .. }
            | ExprKind::Index { value: left, index: right } => {
                add(left);
                add(right);
            }
            ExprKind::Call { receiver, args, .. } => {
                receiver.iter().for_each(|receiver| add(receiver));
                args.iter().for_each(|arg| add(&arg.value));
            }
            ExprKind::Closure { body, .. } => add(body),
            ExprKind::Block { statements, value: Some(value) } if statements.is_empty() => {
                add(value)
            }
            _ => {}
        }
    }

    /// The value of an expression that has only literals and constants.
    fn known(&mut self, expr: &Expr) -> Option<i64> {
        match &expr.kind {
            ExprKind::Literal(Constant::Number(text)) => whole_literal(text),
            ExprKind::Const(item) => self.constant(*item),
            ExprKind::Negate(value) => match &value.kind {
                // The magnitude of i64::MIN does not fit until the sign is applied.
                ExprKind::Literal(Constant::Number(text)) => {
                    whole_literal(&literal::negate_number(text))
                }
                _ => self.known(value)?.checked_neg(),
            },
            ExprKind::Convert { value, .. } => self.known(value),
            ExprKind::Binary { operator, left, right } => {
                whole_result(*operator, self.known(left)?, self.known(right)?)
            }
            _ => None,
        }
    }

    fn constant(&mut self, item: ItemId) -> Option<i64> {
        if let Some(value) = self.values.get(&item) {
            return *value;
        }
        let body = self.analysis.body(BodyId { item, method: None })?;
        let value = self.known(&body.value);
        self.values.insert(item, value);
        value
    }
}

fn whole_literal(text: &str) -> Option<i64> {
    if text.contains(['.', 'e', 'E']) {
        osso_runtime::number::parse_num(text)?.as_wide()?.try_into().ok()
    } else {
        text.parse().ok()
    }
}

fn whole_result(operator: BinaryOp, left: i64, right: i64) -> Option<i64> {
    match operator {
        BinaryOp::Add => left.checked_add(right),
        BinaryOp::Sub => left.checked_sub(right),
        BinaryOp::Mul => left.checked_mul(right),
        BinaryOp::Div if left.checked_rem(right)? == 0 => left.checked_div(right),
        _ => None,
    }
}
