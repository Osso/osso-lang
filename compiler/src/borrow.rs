//! Arguments without a reference of their own, for release code.
//!
//! A parameter that a function only reads is borrowed: the caller keeps the value until the call
//! ends. An argument that is a copy of a variable is then lent: the copy needs no reference either.

use crate::ir::{Callee, Direct, Function, FunctionId, Native, Op, Slot, Slots, float_slots};
use foldhash::HashMap;

/// The parameters that the function only reads. The code that calls it frees them.
pub fn borrowed_params(function: &Function, direct: &HashMap<Native, Direct>) -> Slots {
    let mut params = Slots::new(function.slots);
    (0..function.params).for_each(|param| params.insert(Slot(param)));
    params = params.without(&float_slots(function, direct));
    function.address_params.iter().for_each(|slot| params.remove(*slot));
    for op in &function.code {
        if !matches!(op, Op::Drop { .. }) {
            op.takes().for_each(|slot| params.remove(slot));
        }
        op.fills().into_iter().for_each(|slot| params.remove(slot));
        if let Op::Take { from: slot, .. }
        | Op::TakeField { record: slot, .. }
        | Op::AddressOf { slot, .. }
        | Op::IsItem { value: slot, .. } = op
        {
            params.remove(*slot);
        }
    }
    params
}

/// The arguments that the function passes to borrowed parameters.
pub fn borrowed_args<'a>(
    op: &'a Op,
    params: &'a HashMap<FunctionId, Slots>,
) -> impl Iterator<Item = Slot> + 'a {
    let (borrowed, args): (Option<&Slots>, &[Slot]) = match op {
        Op::Call { callee: Callee::Function(id), args, .. } => (params.get(id), args),
        _ => (None, &[]),
    };
    let is_borrowed =
        move |param: u32| borrowed.is_some_and(|borrowed| borrowed.contains(Slot(param)));
    args.iter().zip(0..).filter(move |(_, param)| is_borrowed(*param)).map(|(slot, _)| *slot)
}

/// The slots with a copy or a constant that only a borrowed parameter gets, while its source certainly stays the
/// same. They need no reference of their own.
///
/// A copy from one of `floats` is a new object, which somebody has to free.
pub fn lent_slots(
    function: &Function,
    params: &HashMap<FunctionId, Slots>,
    floats: &Slots,
) -> Slots {
    let mut addressed = Slots::new(function.slots);
    let mut addresses = Slots::new(function.slots);
    let mut filled = vec![Vec::new(); function.slots as usize];
    let mut uses = vec![0; function.slots as usize];
    function.address_params.iter().for_each(|slot| addresses.insert(*slot));
    for (index, op) in function.code.iter().enumerate() {
        op.visit_uses(|slot| uses[slot.0 as usize] += 1);
        if let Some(to) = op.fills() {
            filled[to.0 as usize].push(index);
            if op.fills_address() {
                addresses.insert(to);
            }
        }
        if let Op::AddressOf { slot, .. } = op {
            addressed.insert(*slot);
        }
    }
    let mut lent = Slots::new(function.slots);
    for (call, op) in function.code.iter().enumerate() {
        for slot in borrowed_args(op, params) {
            let [fill] = filled[slot.0 as usize][..] else { continue };
            if fill > call || uses[slot.0 as usize] != 1 || slot.0 < function.params {
                continue;
            }
            let until_call = &function.code[fill + 1..=call];
            let stays = match &function.code[fill] {
                Op::Copy { from, .. } | Op::Field { record: from, .. } => {
                    !floats.contains(*from)
                        && !addressed.contains(*from)
                        && !addresses.contains(*from)
                        && until_call.iter().all(|op| !changes(op, *from))
                }
                Op::Load { .. } => until_call.iter().all(|op| {
                    !changes_memory(op, &addresses)
                        && !addressed.iter().any(|slot| changes(op, slot))
                }),
                // The thread keeps it.
                Op::Constant { .. } | Op::Computed { .. } => true,
                _ => false,
            };
            if stays {
                lent.insert(slot);
            }
        }
    }
    lent
}

fn changes(op: &Op, slot: Slot) -> bool {
    op.fills() == Some(slot)
        || op.takes().any(|taken| taken == slot)
        || matches!(op, Op::Take { from, .. } | Op::TakeField { record: from, .. } if *from == slot)
}

/// Whether the operation can change a value that an address of this function leads to.
fn changes_memory(op: &Op, addresses: &Slots) -> bool {
    match op {
        Op::Store { .. } | Op::ItemAddress { .. } | Op::FieldAddress { .. } => true,
        Op::Call { args, .. } => args.iter().any(|slot| addresses.contains(*slot)),
        _ => false,
    }
}
