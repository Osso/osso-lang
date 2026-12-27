//! An `if` with two sides that only calculate small ints, without a jump.
//!
//! The fast version calculates both sides and selects the results. The processor often predicts the
//! jump of such an `if` wrongly, and one wrong prediction costs more than both sides. LLVM cannot do
//! this, because the tests for big ints are jumps too. Here the tests of both sides come before the
//! choice. When one side does not fit, no slot has changed yet, and the general version does the `if`.

use super::{Slot, Writer};
use crate::ast::BinaryOp;
use crate::ir::{Callee, Direct, Function, Label, Op};
use crate::lower::UNIT;
use osso_runtime::value::Value;

/// The most calculations on one side. More of them can cost more than a wrong prediction.
const MAX_CALCULATIONS: usize = 3;

/// The slots that one side fills, with their words, and what has to be true for them.
#[derive(Default)]
struct Side {
    words: Vec<(Slot, String)>,
    conditions: Vec<String>,
}

impl Side {
    fn word(&self, slot: Slot) -> Option<&String> {
        self.words.iter().find(|(filled, _)| *filled == slot).map(|(_, word)| word)
    }

    fn fill(&mut self, slot: Slot, word: String) {
        self.words.retain(|(filled, _)| *filled != slot);
        self.words.push((slot, word));
    }
}

impl Writer<'_, '_> {
    /// Writes the choice that starts with the branch at `index`, if there is one. Gives the position of
    /// the operation after it.
    pub(super) fn choice(&mut self, function: &Function, index: usize) -> Option<usize> {
        let code = &function.code;
        let Op::Branch { condition, otherwise } = code[index] else { return None };
        if !self.is_fast {
            return None;
        }
        let (then, rest) = self.side(&code[index + 1..])?;
        let [Op::Jump(end), Op::Label(second), rest @ ..] = rest else { return None };
        if *second != otherwise || !is_only_target(function, otherwise) {
            return None;
        }
        let (other, rest) = self.side(rest)?;
        if !matches!(rest, [Op::Label(label), ..] if label == end) {
            return None;
        }
        let word = self.load(condition);
        let is_true = self.value(&format!("icmp eq i64 {word}, {}", Value::TRUE.into_word()));
        let (then, other) = (self.calculate(then), self.calculate(other));
        for fits in then.conditions.iter().chain(&other.conditions) {
            self.expect(fits, &format!("G{index}"));
            self.exits.insert(index);
        }
        let only_other = other.words.iter().filter(|(slot, _)| then.word(*slot).is_none());
        for (slot, _) in then.words.iter().chain(only_other) {
            let [first, second] = [&then, &other]
                .map(|side| side.word(*slot).cloned().unwrap_or_else(|| self.load(*slot)));
            let word = self.value(&format!("select i1 {is_true}, i64 {first}, i64 {second}"));
            self.store(*slot, &word);
        }
        Some(code.len() - rest.len())
    }

    /// The operations of one side and those after it, if the side is cheap and has only small ints.
    fn side<'c>(&self, code: &'c [Op]) -> Option<(&'c [Op], &'c [Op])> {
        let end = code.iter().position(|op| matches!(op, Op::Jump(_) | Op::Label(_)))?;
        let (side, rest) = code.split_at(end);
        // A slot with a word that is no object, such as the value `()` of an assignment.
        let mut units = Vec::new();
        let mut calculations = 0;
        for op in side {
            let is_possible = match op {
                Op::Word { to, .. } => {
                    units.push(*to);
                    !self.floats.contains(*to)
                }
                Op::Copy { to, from } | Op::Take { to, from } | Op::Move { to, from } => {
                    self.small.contains(*to) && self.small.contains(*from)
                }
                Op::Drop { slot } => self.small.contains(*slot) || units.contains(slot),
                _ => {
                    calculations += 1;
                    self.is_calculation(op)
                }
            };
            if !is_possible {
                return None;
            }
        }
        (calculations <= MAX_CALCULATIONS).then_some((side, rest))
    }

    /// Whether the operation can run without need: it is cheap and has a result for all small ints.
    fn is_calculation(&self, op: &Op) -> bool {
        let is_small = |slot: Slot| self.small.contains(slot);
        let is_power_of_two = |slot: Slot| {
            self.words.get(&slot).is_some_and(|word| word & 1 == 1 && (word >> 1).is_power_of_two())
        };
        match op {
            Op::Binary { operator, to, left, right, .. } => {
                let is_cheap = match operator {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => true,
                    BinaryOp::Rem => is_power_of_two(right.slot),
                    _ => false,
                };
                is_cheap && [*to, left.slot, right.slot].into_iter().all(is_small)
            }
            Op::Call { to, callee: Callee::Native(native), args } => {
                let is_cheap = match self.module.direct.get(native) {
                    Some(Direct::Min | Direct::Max | Direct::Abs) => true,
                    Some(Direct::Div) => is_power_of_two(args[1]),
                    _ => false,
                };
                is_cheap && is_small(*to) && args.iter().copied().all(is_small)
            }
            _ => false,
        }
    }

    /// Writes the instructions of one side, which change no slot.
    fn calculate(&mut self, code: &[Op]) -> Side {
        let mut side = Side::default();
        self.conditions = Some(Vec::new());
        for op in code {
            let mut read = |slot: Slot| side.word(slot).cloned().unwrap_or_else(|| self.load(slot));
            match op {
                Op::Word { to, word } => side.fill(*to, word.cast_signed().to_string()),
                Op::Copy { to, from } | Op::Move { to, from } => {
                    let word = read(*from);
                    side.fill(*to, word);
                }
                Op::Take { to, from } => {
                    let word = read(*from);
                    side.fill(*to, word);
                    side.fill(*from, UNIT.to_string());
                }
                Op::Drop { .. } => {}
                Op::Binary { operator, to, left, right, .. } => {
                    let (left, right) = (read(left.slot), read(right.slot));
                    let word = self.arithmetic(*operator, *to, (&left, &right), "");
                    side.fill(*to, word);
                }
                Op::Call { to, callee: Callee::Native(native), args } => {
                    let words: Vec<_> = args.iter().map(|slot| read(*slot)).collect();
                    let operation = self.module.direct[native];
                    let word =
                        self.direct_fast(operation, *to, (&words[0], &words[words.len() - 1]), "");
                    side.fill(*to, word);
                }
                _ => unreachable!("`side` accepts only the operations above"),
            }
        }
        side.conditions = self.conditions.take().expect("this function set it");
        side
    }
}

fn is_only_target(function: &Function, label: Label) -> bool {
    function.code.iter().filter(|op| op.target() == Some(label)).count() == 1
}
