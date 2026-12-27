//! Direct calls of closures, for release code.
//!
//! The function that makes a closure often calls it too. Such a call can name the code of the closure,
//! so `parts` can keep the captured values in slots, and LLVM can put the code in place of the call.

use crate::ir::{Callee, Function, FunctionId, Op, Slot};
use crate::lower::UNIT;
use crate::parts::{join, root};

/// What is known about the slots between which the code moves a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Nothing,
    Closure(FunctionId),
    Other,
}

pub fn call_directly(function: &mut Function) {
    if !function.code.iter().any(|op| matches!(op, Op::Closure { .. })) {
        return;
    }
    let mut webs: Vec<usize> = (0..function.slots as usize).collect();
    for op in &function.code {
        if let Op::Move { to, from } | Op::Take { to, from } | Op::Copy { to, from } = op {
            join(&mut webs, *to, *from);
        }
    }
    let web_of: Vec<usize> = (0..webs.len()).map(|slot| root(&mut webs, slot)).collect();
    let web = |slot: Slot| web_of[slot.0 as usize];
    let mut sources = vec![Source::Nothing; web_of.len()];
    let mut is_only_called = vec![true; web_of.len()];
    (0..function.params).for_each(|param| sources[web(Slot(param))] = Source::Other);
    for op in &function.code {
        match op {
            Op::Move { .. } | Op::Take { .. } | Op::Copy { .. } | Op::Drop { .. } => continue,
            Op::Closure { to, function, .. } => {
                let source = &mut sources[web(*to)];
                let is_new = matches!(source, Source::Nothing);
                let this = Source::Closure(*function);
                *source = if is_new || *source == this { this } else { Source::Other };
            }
            Op::AddressOf { slot, .. } => sources[web(*slot)] = Source::Other,
            _ => op.fills().into_iter().for_each(|slot| sources[web(slot)] = Source::Other),
        }
        let called = match op {
            Op::Call { callee: Callee::Value, args, .. } => Some(args[0]),
            _ => None,
        };
        op.visit_uses(|slot| is_only_called[web(slot)] &= called == Some(slot));
    }
    for op in &mut function.code {
        match op {
            Op::Call { callee, args, .. } if matches!(callee, Callee::Value) => {
                if let Source::Closure(code) = sources[web(args[0])] {
                    *callee = Callee::Function(code);
                    // A closure is the last argument of its own code.
                    args.rotate_left(1);
                }
            }
            Op::Closure { to, captures, .. } if captures.is_empty() => {
                let is_known = matches!(sources[web(*to)], Source::Closure(_));
                if is_known && is_only_called[web(*to)] {
                    *op = Op::Word { to: *to, word: UNIT };
                }
            }
            _ => {}
        }
    }
}
