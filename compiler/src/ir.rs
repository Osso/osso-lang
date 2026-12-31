//! The intermediate form that every backend reads: simple operations on numbered slots.
//!
//! Ownership is explicit. A slot that holds a value owns one reference to it. `Copy` adds a
//! reference, `Move` and all calls take the references of their operands, and `Drop` ends one.
//! A panic ends the task and does not run any `Drop`.

pub use osso_runtime::code::Constant;

use crate::ast::BinaryOp;
use crate::check::BodyId;
use crate::resolve::ItemId;
use crate::span::Span;
use crate::types::Type;
use foldhash::HashMap;
use osso_runtime::value::{VecLayout, bytes_layout, list_layout};
use std::fmt;
use std::slice::from_ref;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Label(pub u32);

/// Identifies compiled code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FunctionId {
    Body(BodyId),
    /// A body with the result `Option<T>`, which gives the word of the value, or 0 for `None`. So a
    /// caller that takes the result apart needs no object.
    Opened(BodyId),
    /// A version of another function of the body; see `parts`. Only in release code.
    Version {
        body: BodyId,
        of: Original,
        in_parts: InParts,
    },
    /// A closure in a body, by its position there.
    Closure(BodyId, u32),
    /// The default value of a parameter.
    Default(BodyId, u32),
    /// A runtime function that is called as a trait method.
    Native(Native),
}

/// The function that a version comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Original {
    Body,
    Opened,
    Closure(u32),
}

/// The parameters, by their position, and then the result that have a slot for each field instead of an
/// object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InParts(u64);

impl InParts {
    pub const NONE: Self = Self(0);
    /// The number of parameters and results that it can tell apart.
    pub const MOST: usize = u64::BITS as usize;

    pub fn from(is_in_parts: impl Iterator<Item = bool>) -> Self {
        Self(is_in_parts.zip(0..).filter(|(is_in, _)| *is_in).map(|(_, at)| 1 << at).sum())
    }

    pub fn has(self, position: usize) -> bool {
        position < Self::MOST && self.0 >> position & 1 == 1
    }
}

impl FunctionId {
    pub fn version(self, in_parts: InParts) -> Self {
        let (body, of) = match self {
            _ if in_parts == InParts::NONE => return self,
            FunctionId::Body(body) => (body, Original::Body),
            FunctionId::Opened(body) => (body, Original::Opened),
            FunctionId::Closure(body, index) => (body, Original::Closure(index)),
            _ => return self,
        };
        FunctionId::Version { body, of, in_parts }
    }
}

#[derive(Clone, Debug)]
pub struct Function {
    pub id: FunctionId,
    /// Parameters are in the first slots. A closure gets itself as its last parameter, and its
    /// captured values are the fields of that parameter.
    pub params: u32,
    /// The number of words of the result. More than one only in `FunctionId::Version`.
    pub results: u32,
    /// The `mut` parameters, which hold the address of the caller's variable.
    pub address_params: Vec<Slot>,
    pub slots: u32,
    pub labels: u32,
    pub code: Vec<Op>,
    /// In the order of the code, for panic reports.
    pub positions: Vec<Position>,
    /// The names of slots that hold variables, for panic reports.
    pub names: Vec<(Slot, Box<str>)>,
}

/// Holds from its operation up to the next position.
#[derive(Clone, Debug)]
pub struct Position {
    pub operation: u32,
    pub span: Span,
    /// The variables that have a value, as indexes into `Function::names`.
    pub variables: Vec<std::ops::Range<u32>>,
}

/// A function of the runtime that is declared in `std` without a body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Native {
    pub item: ItemId,
    pub method: Option<u32>,
    /// It gives the word of the value, or 0 for `None`, instead of an `Option`.
    pub is_opened: bool,
}

/// A value that an operation reads.
#[derive(Clone, Copy, Debug)]
pub struct Operand {
    pub slot: Slot,
    /// The value stays in its slot. If not, the operation takes it.
    pub is_kept: bool,
}

impl Operand {
    pub fn kept(slot: Slot) -> Self {
        Self { slot, is_kept: true }
    }

    fn taken(&self) -> &[Slot] {
        if self.is_kept { &[] } else { from_ref(&self.slot) }
    }
}

impl From<Slot> for Operand {
    fn from(slot: Slot) -> Self {
        Self { slot, is_kept: false }
    }
}

/// What is known about the collection of an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Items {
    List,
    Bytes,
    /// Only for `Op::Length`.
    Text,
    Other,
}

impl Items {
    /// Where the object has its items. Not for `Items::Other`.
    pub fn layout(self) -> VecLayout {
        match self {
            Items::List => list_layout(),
            // A `String` is a `Vec` of its bytes.
            Items::Bytes | Items::Text => bytes_layout(),
            Items::Other => unreachable!("only the runtime knows where the items are"),
        }
    }
}

/// Functions that the language itself needs. All take ownership of their arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Helper {
    /// Joins the texts of all arguments.
    Interpolate,
    List,
    /// Keys and values alternate.
    Map,
    /// `start`, `end`, `inclusive`.
    Range,
    /// A part of a list, `bytes` or text: the whole, `start`, `end`, `inclusive`.
    Slice,
    /// Text and the maximum number of Unicode scalars to keep.
    CharacterPrefix,
    /// Like `Slice`, but with text bounds in Unicode scalars.
    CharacterSlice,
    /// Read scalar zero from a checked text slice without copying the slice.
    FirstSliceChar,
    /// Count scalars in a checked text slice without copying it.
    SliceCharCount,
    /// Count split fields without making the list or copying the fields.
    SplitLength,
    /// Index the UTF-8 bytes of a text with the bounds check of `bytes`.
    TextByte,
    /// An iterator over text scalars, a map, a set or a range.
    Iterate,
    /// The next item of the iterator at an address, or the word 0, which is not a value.
    Next,
    /// The value of a key of a map, or the word 0, which is not a value.
    Find,
    /// Removes the last item of the list at an address. It is the word 0 when there is none.
    Pop,
    /// Fills the parameters of a type description.
    Shape,
    /// Panics: a contract does not hold. The argument is its text.
    ContractFailed,
    /// Panics: the value of an `assert` is false. The arguments are the compared values, if any.
    AssertFailed,
    /// Changes one byte. The arguments are the address of the `bytes`, the index and the new value.
    SetByte,
}

#[derive(Clone, Debug)]
pub enum Callee {
    Function(FunctionId),
    Native(Native),
    /// A function of a Rust library.
    Foreign(Native),
    Helper(Helper),
    /// The first argument is the function value.
    Value,
    /// Finds the method from the type of the first argument, which is an address for `mut self`.
    Trait {
        item: ItemId,
        method: u32,
        by_address: bool,
    },
}

/// What is known about the operands of an operation. In generic code nothing is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operands {
    Ints,
    Floats,
    /// Two `str` values or two `bytes` values. Equality compares their bytes.
    ByteSequences,
    Unknown,
}

#[derive(Clone, Debug)]
pub enum Op {
    /// A small int or a value without data.
    Word {
        to: Slot,
        word: u64,
    },
    /// A value without data of a declared type.
    Tag {
        to: Slot,
        item: ItemId,
        variant: u32,
    },
    Constant {
        to: Slot,
        constant: Constant,
    },
    /// The same without a reference of its own.
    PeekConstant {
        to: Slot,
        constant: Constant,
    },
    /// The value of a constant that is more than a literal. The function computes it, once per thread.
    Computed {
        to: Slot,
        function: FunctionId,
    },
    /// The same without a reference of its own.
    PeekComputed {
        to: Slot,
        function: FunctionId,
    },
    /// The description of a type, for `T: Reflect`.
    Shape {
        to: Slot,
        ty: Type,
    },
    /// The function as a value, with the captured values.
    Closure {
        to: Slot,
        function: FunctionId,
        captures: Vec<Slot>,
    },
    Copy {
        to: Slot,
        from: Slot,
    },
    Move {
        to: Slot,
        from: Slot,
    },
    /// Moves the value of a variable that has no further use. The slot then holds `()`, so its drop
    /// does nothing.
    Take {
        to: Slot,
        from: Slot,
    },
    Drop {
        slot: Slot,
    },
    Record {
        to: Slot,
        item: Option<ItemId>,
        variant: u32,
        fields: Vec<Slot>,
    },
    /// The failure of a fallible value.
    Err {
        to: Slot,
        error: Slot,
    },
    /// A copy of a field, or of a captured value of a closure. The record stays in its slot.
    Field {
        to: Slot,
        record: Slot,
        index: u32,
    },
    /// The same for a field that nothing reads again. When the record has no other reference, the
    /// value moves out, and the field then holds `()`.
    TakeField {
        to: Slot,
        record: Slot,
        index: u32,
    },
    /// Only boxed values need to load the bound, which lies outside the small int range.
    CompareBound {
        to: Slot,
        operator: BinaryOp,
        value: Operand,
        bound: Box<str>,
        small_result: bool,
    },
    Binary {
        operator: BinaryOp,
        operands: Operands,
        to: Slot,
        left: Operand,
        right: Operand,
    },
    /// A copy of the item at an index, or a panic.
    Item {
        to: Slot,
        items: Items,
        collection: Operand,
        index: Operand,
        /// The slot gets no reference of its own, as in `Peek`. Only for lists.
        is_peek: bool,
    },
    /// The next item of a loop, after `HasItem`. When the list has no other reference, the item moves
    /// out, and the list then holds `()` there. Both operands stay in their slots.
    TakeItem {
        to: Slot,
        list: Slot,
        index: Slot,
    },
    /// The number of items of a list, or of bytes of `bytes` or text. The collection stays in its slot.
    Length {
        to: Slot,
        /// Not `Items::Other`.
        items: Items,
        collection: Slot,
    },
    Negate {
        to: Slot,
        value: Slot,
    },
    Not {
        to: Slot,
        value: Slot,
    },
    Call {
        to: Slot,
        callee: Callee,
        args: Vec<Slot>,
    },
    /// Addresses are not values: they are never copied or dropped.
    AddressOf {
        to: Slot,
        slot: Slot,
    },
    /// Copies an address to a slot that several paths fill.
    CopyAddress {
        to: Slot,
        from: Slot,
    },
    /// The address of a field. A shared record is copied first.
    FieldAddress {
        to: Slot,
        record: Slot,
        index: u32,
    },
    /// The address of an item. `create` adds a missing map key.
    ItemAddress {
        to: Slot,
        is_list: bool,
        collection: Slot,
        index: Slot,
        create: bool,
    },
    Load {
        to: Slot,
        address: Slot,
    },
    /// The value at an address, without a reference of its own: it is never dropped, and the program
    /// cannot change the variable while it is in use.
    Peek {
        to: Slot,
        address: Slot,
    },
    /// A field, as in `Peek`.
    PeekField {
        to: Slot,
        record: Slot,
        index: u32,
    },
    /// Drops the old value.
    Store {
        address: Slot,
        value: Slot,
    },
    Label(Label),
    Jump(Label),
    /// Tests a bool.
    Branch {
        condition: Slot,
        otherwise: Label,
    },
    /// Continues when the value is this variant. The value stays in its slot.
    IsVariant {
        value: Slot,
        variant: u32,
        otherwise: Label,
    },
    /// Continues when the value has this declared type.
    IsType {
        value: Slot,
        item: ItemId,
        otherwise: Label,
    },
    /// Continues when `Helper::Next`, `Helper::Find` or `Helper::Pop` gave a value. At the label, the slot has no value.
    IsItem {
        value: Slot,
        otherwise: Label,
    },
    /// Continues when a list or `bytes` has an item at the index.
    HasItem {
        /// Not `Items::Other`.
        items: Items,
        collection: Slot,
        index: Slot,
        otherwise: Label,
    },
    /// Continues when the fallible value is a success.
    IsOk {
        value: Slot,
        otherwise: Label,
    },
    /// Gives a word of the result except the first, directly before `Return`.
    SetPart {
        index: u32,
        value: Slot,
    },
    /// A word of the result except the first, directly after the call.
    Part {
        to: Slot,
        index: u32,
    },
    Return {
        value: Slot,
    },
    /// Reached only after a call that does not return.
    Unreachable,
}

impl fmt::Debug for Slot {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        write!(out, "%{}", self.0)
    }
}

impl fmt::Debug for Label {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        write!(out, "L{}", self.0)
    }
}

/// A runtime function that release code does itself, for the ints only when they are small.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direct {
    And,
    Or,
    Xor,
    Left,
    Right,
    Div,
    Min,
    Max,
    Abs,
    ToFloat,
    FloatAbs,
    Sqrt,
    FloatMin,
    FloatMax,
    Floor,
    Ceil,
    Round,
    /// To a list or to `bytes` with space for one more item.
    Push(Items),
}

impl Direct {
    /// `name` is the path in the prelude.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "int::bit_and" => Direct::And,
            "int::bit_or" => Direct::Or,
            "int::bit_xor" => Direct::Xor,
            "int::shift_left" => Direct::Left,
            "int::shift_right" => Direct::Right,
            "int::div" => Direct::Div,
            "int::min" => Direct::Min,
            "int::max" => Direct::Max,
            "int::abs" => Direct::Abs,
            "int::to_float" => Direct::ToFloat,
            "float::abs" => Direct::FloatAbs,
            "float::sqrt" => Direct::Sqrt,
            "float::min" => Direct::FloatMin,
            "float::max" => Direct::FloatMax,
            "float::floor" => Direct::Floor,
            "float::ceil" => Direct::Ceil,
            "float::round" => Direct::Round,
            "List::push" => Direct::Push(Items::List),
            "bytes::push" => Direct::Push(Items::Bytes),
            _ => return None,
        })
    }
}

/// The slots that can have a float as a plain number instead of a value: an operation on floats uses
/// them, and nothing needs their address or looks at what kind of value they have.
pub fn float_slots(function: &Function, direct: &HashMap<Native, Direct>) -> Slots {
    let values = value_slots(function);
    let mut floats = Slots::new(function.slots);
    let add = |floats: &mut Slots, slot: Slot| {
        if !values.contains(slot) {
            floats.insert(slot);
        }
    };
    // In this order, a value that moves to such a slot is found after the slot.
    for op in function.code.iter().rev() {
        match op {
            Op::Move { to, from } if floats.contains(*to) => add(&mut floats, *from),
            _ if op.is_on_floats() => {
                op.visit_uses(|slot| add(&mut floats, slot));
                if !op.is_comparison() {
                    op.fills().into_iter().for_each(|slot| add(&mut floats, slot));
                }
            }
            Op::Call { to, callee: Callee::Native(native), args } => match direct.get(native) {
                Some(Direct::ToFloat) => add(&mut floats, *to),
                Some(Direct::FloatAbs | Direct::Sqrt | Direct::FloatMin | Direct::FloatMax) => {
                    args.iter().chain([to]).for_each(|slot| add(&mut floats, *slot))
                }
                Some(Direct::Floor | Direct::Ceil | Direct::Round) => add(&mut floats, args[0]),
                _ => {}
            },
            _ => {}
        }
    }
    floats
}

/// The slots that need a whole value, such as one that can be an error.
fn value_slots(function: &Function) -> Slots {
    let mut values = Slots::new(function.slots);
    for op in &function.code {
        match op {
            Op::AddressOf { slot, .. }
            | Op::CopyAddress { from: slot, .. }
            | Op::IsVariant { value: slot, .. }
            | Op::IsType { value: slot, .. }
            | Op::IsItem { value: slot, .. }
            | Op::IsOk { value: slot, .. } => values.insert(*slot),
            _ if !op.is_on_floats() => op.keeps().for_each(|slot| values.insert(slot)),
            _ => {}
        }
    }
    values
}

/// The slots that one operation fills, with a word that is in the code. They have this word at each use.
pub fn word_slots(function: &Function) -> HashMap<Slot, u64> {
    let mut words = HashMap::default();
    let mut others = Slots::new(function.slots);
    (0..function.params).for_each(|param| others.insert(Slot(param)));
    for op in &function.code {
        match op {
            Op::Word { to, word } if words.insert(*to, *word).is_none() => {}
            Op::AddressOf { to, slot } => {
                [to, slot].into_iter().for_each(|slot| others.insert(*slot))
            }
            _ => op.fills().into_iter().for_each(|slot| others.insert(slot)),
        }
    }
    words.retain(|slot, _| !others.contains(*slot));
    words
}

/// The ints of which only the lowest bits have an effect: their one use is a mask, as in
/// `(a * b).bit_and(0xFFFF)` and `(a + b) % 65536`, or a sum or a product that is itself such an int.
pub fn masked_slots(
    function: &Function,
    direct: &HashMap<Native, Direct>,
    words: &HashMap<Slot, u64>,
) -> Slots {
    let mut uses = vec![0; function.slots as usize];
    for op in &function.code {
        if !matches!(op, Op::Drop { .. }) {
            op.visit_uses(|slot| uses[slot.0 as usize] += 1);
        }
    }
    let number = |slot: &Slot| words.get(slot).filter(|word| *word & 1 == 1).map(|word| word >> 1);
    let is_mask = |slot: &Slot| number(slot).is_some_and(|number| number <= i64::MAX as u64 >> 1);
    let mut masked = Slots::new(function.slots);
    // In this order, the use of an int is found before the operation that makes it.
    for op in function.code.iter().rev() {
        let is_masked = op.fills().is_some_and(|to| masked.contains(to));
        let operands = match op {
            Op::Binary { operands: Operands::Ints, operator, left, right, .. } => match operator {
                BinaryOp::Rem if number(&right.slot).is_some_and(u64::is_power_of_two) => {
                    vec![left.slot]
                }
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul if is_masked => {
                    vec![left.slot, right.slot]
                }
                _ => continue,
            },
            Op::Call { callee: Callee::Native(native), args, .. } => match direct.get(native) {
                Some(Direct::And) if is_masked || args.iter().any(is_mask) => args.clone(),
                Some(Direct::Or | Direct::Xor) if is_masked => args.clone(),
                Some(Direct::Left) if is_masked => vec![args[0]],
                _ => continue,
            },
            Op::Move { from, .. } | Op::Take { from, .. } if is_masked => vec![*from],
            _ => continue,
        };
        for slot in operands {
            if uses[slot.0 as usize] == 1 {
                masked.insert(slot);
            }
        }
    }
    masked
}

/// Short text and byte literals used only for equality need no object in the generated code.
pub fn compared_literals(function: &Function) -> HashMap<Slot, Box<[u8]>> {
    let mut literals = HashMap::default();
    let mut others = Slots::new(function.slots);
    for op in &function.code {
        let literal = match op {
            Op::PeekConstant { to, constant: Constant::Str(text) } => Some((*to, text.as_bytes())),
            Op::PeekConstant { to, constant: Constant::Bytes(data) } => Some((*to, data.as_ref())),
            _ => None,
        };
        if let Some((slot, data)) = literal
            && data.len() <= 16
            && literals.insert(slot, data.into()).is_none()
        {
            continue;
        }
        if let Some(slot) = op.fills() {
            others.insert(slot);
        }
        match op {
            Op::Binary {
                operands: Operands::ByteSequences,
                operator: BinaryOp::Eq | BinaryOp::NotEq,
                left,
                right,
                ..
            } => {
                // One of the two has to be an object.
                if literals.contains_key(&right.slot) {
                    others.insert(left.slot);
                }
            }
            _ => op.visit_uses(|slot| others.insert(slot)),
        }
    }
    literals.retain(|slot, _| !others.contains(*slot));
    literals
}

/// The slots that probably always have a small int: operations on ints use or fill them. The code
/// that relies on it has to look at each value that it puts there.
pub fn int_slots(function: &Function, direct: &HashMap<Native, Direct>) -> Slots {
    let mut ints = Slots::new(function.slots);
    for op in &function.code {
        match op {
            Op::CompareBound { value, .. } => ints.insert(value.slot),
            Op::Binary { operands: Operands::Ints, operator, .. } => {
                op.visit_uses(|slot| ints.insert(slot));
                // A quotient is a `num`.
                if !op.is_comparison() && *operator != BinaryOp::Div {
                    op.fills().into_iter().for_each(|slot| ints.insert(slot));
                }
            }
            Op::Call { to, callee: Callee::Native(native), args } => match direct.get(native) {
                None
                | Some(
                    Direct::FloatAbs
                    | Direct::Sqrt
                    | Direct::FloatMin
                    | Direct::FloatMax
                    | Direct::Push(Items::List),
                ) => {}
                Some(Direct::Floor | Direct::Ceil | Direct::Round) => ints.insert(*to),
                Some(Direct::Push(Items::Bytes)) => ints.insert(args[1]),
                Some(Direct::ToFloat) => ints.insert(args[0]),
                Some(_) => args.iter().chain([to]).for_each(|slot| ints.insert(*slot)),
            },
            Op::Item { items: Items::Bytes, to, index, .. } => {
                ints.insert(*to);
                ints.insert(index.slot);
            }
            Op::HasItem { index: slot, .. } | Op::Length { to: slot, .. } => ints.insert(*slot),
            Op::Call { callee: Callee::Helper(Helper::SetByte), args, .. } => {
                args[1..].iter().for_each(|slot| ints.insert(*slot));
            }
            Op::Item { items: Items::List, index: Operand { slot, .. }, .. }
            | Op::ItemAddress { is_list: true, index: slot, .. } => ints.insert(*slot),
            _ => {}
        }
    }
    // A value moves through few slots, so one pass in each direction finds nearly all.
    for op in function.code.iter().rev().chain(&function.code) {
        if let Op::Move { to, from } | Op::Take { to, from } | Op::Copy { to, from } = op
            && (ints.contains(*to) || ints.contains(*from))
        {
            ints.insert(*to);
            ints.insert(*from);
        }
    }
    for op in &function.code {
        match op {
            Op::AddressOf { slot, .. }
            | Op::IsItem { value: slot, .. }
            // `None` of an opened `Option`.
            | Op::Word { to: slot, word: 0 }
            | Op::Constant { to: slot, .. } => ints.remove(*slot),
            _ => {}
        }
    }
    ints
}

impl Op {
    /// The slots that this operation takes a value from.
    pub fn takes(&self) -> impl Iterator<Item = Slot> {
        let (first, second): (&[Slot], &[Slot]) = match self {
            Op::Closure { captures: slots, .. }
            | Op::Record { fields: slots, .. }
            | Op::Call { args: slots, .. } => (slots, &[]),
            Op::Move { from: slot, .. }
            | Op::Drop { slot }
            | Op::Err { error: slot, .. }
            | Op::Negate { value: slot, .. }
            | Op::Not { value: slot, .. }
            | Op::Store { value: slot, .. }
            | Op::Branch { condition: slot, .. }
            | Op::ItemAddress { index: slot, .. }
            | Op::SetPart { value: slot, .. }
            | Op::Return { value: slot } => (from_ref(slot), &[]),
            Op::Binary { left, right, .. } | Op::Item { collection: left, index: right, .. } => {
                (left.taken(), right.taken())
            }
            Op::CompareBound { value, .. } => (value.taken(), &[]),
            _ => (&[], &[]),
        };
        first.iter().chain(second).copied()
    }

    /// The slots that keep the value that this operation reads.
    fn keeps(&self) -> impl Iterator<Item = Slot> {
        let operands = match self {
            Op::Binary { left, right, .. } | Op::Item { collection: left, index: right, .. } => {
                [Some(left), Some(right)]
            }
            Op::CompareBound { value, .. } => [Some(value), None],
            _ => [None, None],
        };
        operands.into_iter().flatten().filter(|operand| operand.is_kept).map(|operand| operand.slot)
    }

    /// Every slot that this operation uses: those that it takes, borrows or reads an address from.
    pub fn visit_uses(&self, mut visit: impl FnMut(Slot)) {
        match self {
            Op::Closure { captures: slots, .. }
            | Op::Record { fields: slots, .. }
            | Op::Call { args: slots, .. } => slots.iter().copied().for_each(visit),
            Op::Binary { left, right, .. } | Op::Item { collection: left, index: right, .. } => {
                visit(left.slot);
                visit(right.slot);
            }
            Op::CompareBound { value, .. } => visit(value.slot),
            Op::ItemAddress { collection: first, index: second, .. }
            | Op::HasItem { collection: first, index: second, .. }
            | Op::TakeItem { list: first, index: second, .. }
            | Op::Store { address: first, value: second } => {
                visit(*first);
                visit(*second);
            }
            Op::Copy { from: slot, .. }
            | Op::Take { from: slot, .. }
            | Op::Move { from: slot, .. }
            | Op::CopyAddress { from: slot, .. }
            | Op::Drop { slot }
            | Op::AddressOf { slot, .. }
            | Op::Err { error: slot, .. }
            | Op::Negate { value: slot, .. }
            | Op::Not { value: slot, .. }
            | Op::Branch { condition: slot, .. }
            | Op::SetPart { value: slot, .. }
            | Op::Return { value: slot }
            | Op::Field { record: slot, .. }
            | Op::TakeField { record: slot, .. }
            | Op::FieldAddress { record: slot, .. }
            | Op::PeekField { record: slot, .. }
            | Op::Length { collection: slot, .. }
            | Op::Load { address: slot, .. }
            | Op::Peek { address: slot, .. }
            | Op::IsVariant { value: slot, .. }
            | Op::IsType { value: slot, .. }
            | Op::IsItem { value: slot, .. }
            | Op::IsOk { value: slot, .. } => visit(*slot),
            Op::Word { .. }
            | Op::Tag { .. }
            | Op::Constant { .. }
            | Op::PeekConstant { .. }
            | Op::Shape { .. }
            | Op::Computed { .. }
            | Op::PeekComputed { .. }
            | Op::Label(_)
            | Op::Jump(_)
            | Op::Part { .. }
            | Op::Unreachable => {}
        }
    }

    /// Changes every slot that this operation names.
    pub fn change_slots(&mut self, mut change: impl FnMut(&mut Slot)) {
        match self {
            Op::Closure { to, captures: slots, .. }
            | Op::Record { to, fields: slots, .. }
            | Op::Call { to, args: slots, .. } => {
                change(to);
                slots.iter_mut().for_each(change);
            }
            Op::CompareBound { to, value, .. } => {
                change(to);
                change(&mut value.slot);
            }
            Op::Binary { to, left, right, .. }
            | Op::Item { to, collection: left, index: right, .. } => {
                [to, &mut left.slot, &mut right.slot].into_iter().for_each(change);
            }
            Op::ItemAddress { to, collection: first, index: second, .. }
            | Op::TakeItem { to, list: first, index: second } => {
                [to, first, second].into_iter().for_each(change);
            }
            Op::Copy { to: first, from: second }
            | Op::Take { to: first, from: second }
            | Op::Move { to: first, from: second }
            | Op::CopyAddress { to: first, from: second }
            | Op::AddressOf { to: first, slot: second }
            | Op::Err { to: first, error: second }
            | Op::Negate { to: first, value: second }
            | Op::Not { to: first, value: second }
            | Op::Field { to: first, record: second, .. }
            | Op::TakeField { to: first, record: second, .. }
            | Op::FieldAddress { to: first, record: second, .. }
            | Op::PeekField { to: first, record: second, .. }
            | Op::Length { to: first, collection: second, .. }
            | Op::Load { to: first, address: second }
            | Op::Peek { to: first, address: second }
            | Op::HasItem { collection: first, index: second, .. }
            | Op::Store { address: first, value: second } => {
                [first, second].into_iter().for_each(change);
            }
            Op::Word { to: slot, .. }
            | Op::Tag { to: slot, .. }
            | Op::Constant { to: slot, .. }
            | Op::PeekConstant { to: slot, .. }
            | Op::Shape { to: slot, .. }
            | Op::Computed { to: slot, .. }
            | Op::PeekComputed { to: slot, .. }
            | Op::Part { to: slot, .. }
            | Op::SetPart { value: slot, .. }
            | Op::Drop { slot }
            | Op::Branch { condition: slot, .. }
            | Op::Return { value: slot }
            | Op::IsVariant { value: slot, .. }
            | Op::IsType { value: slot, .. }
            | Op::IsItem { value: slot, .. }
            | Op::IsOk { value: slot, .. } => change(slot),
            Op::Label(_) | Op::Jump(_) | Op::Unreachable => {}
        }
    }

    /// The slot that this operation fills.
    pub fn fills(&self) -> Option<Slot> {
        match self {
            Op::Word { to, .. }
            | Op::Tag { to, .. }
            | Op::Constant { to, .. }
            | Op::PeekConstant { to, .. }
            | Op::Shape { to, .. }
            | Op::Computed { to, .. }
            | Op::PeekComputed { to, .. }
            | Op::Closure { to, .. }
            | Op::Copy { to, .. }
            | Op::Move { to, .. }
            | Op::Take { to, .. }
            | Op::Record { to, .. }
            | Op::Err { to, .. }
            | Op::Field { to, .. }
            | Op::TakeField { to, .. }
            | Op::Binary { to, .. }
            | Op::CompareBound { to, .. }
            | Op::Item { to, .. }
            | Op::TakeItem { to, .. }
            | Op::Peek { to, .. }
            | Op::PeekField { to, .. }
            | Op::Length { to, .. }
            | Op::Negate { to, .. }
            | Op::Not { to, .. }
            | Op::Call { to, .. }
            | Op::AddressOf { to, .. }
            | Op::CopyAddress { to, .. }
            | Op::FieldAddress { to, .. }
            | Op::ItemAddress { to, .. }
            | Op::Part { to, .. }
            | Op::Load { to, .. } => Some(*to),
            _ => None,
        }
    }

    /// Whether the slot that this operation fills holds an address, or a value that it does not own.
    pub fn fills_address(&self) -> bool {
        matches!(
            self,
            Op::AddressOf { .. }
                | Op::CopyAddress { .. }
                | Op::FieldAddress { .. }
                | Op::ItemAddress { .. }
                | Op::Peek { .. }
                | Op::PeekConstant { .. }
                | Op::PeekComputed { .. }
                | Op::PeekField { .. }
                | Op::Item { is_peek: true, .. }
        )
    }

    /// The label that this operation can continue at.
    pub fn target(&self) -> Option<Label> {
        match self {
            Op::Jump(label)
            | Op::Branch { otherwise: label, .. }
            | Op::IsVariant { otherwise: label, .. }
            | Op::IsType { otherwise: label, .. }
            | Op::IsItem { otherwise: label, .. }
            | Op::HasItem { otherwise: label, .. }
            | Op::IsOk { otherwise: label, .. } => Some(*label),
            _ => None,
        }
    }

    /// Whether release code does this operation on floats without the runtime.
    pub fn is_on_floats(&self) -> bool {
        match self {
            Op::Binary { operator, operands: Operands::Floats, .. } => *operator != BinaryOp::Rem,
            Op::Negate { .. } => true,
            _ => false,
        }
    }

    fn is_comparison(&self) -> bool {
        use BinaryOp::{Add, Div, Mul, Rem, Sub};
        let is_arithmetic = |operator: &_| matches!(operator, Add | Sub | Mul | Div | Rem);
        matches!(self, Op::Binary { operator, .. } if !is_arithmetic(operator))
    }

    /// Whether a panic can pass through this operation.
    pub fn can_panic(&self) -> bool {
        matches!(
            self,
            Op::Call { .. }
                | Op::Computed { .. }
                | Op::PeekComputed { .. }
                | Op::Binary { .. }
                | Op::CompareBound { .. }
                | Op::Item { .. }
                | Op::ItemAddress { .. }
        )
    }

    /// Whether the next operation can follow this one.
    pub fn falls_through(&self) -> bool {
        !matches!(self, Op::Jump(_) | Op::Return { .. } | Op::Unreachable)
    }
}

/// A set of slots.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Slots(Vec<u64>);

impl Slots {
    pub fn new(count: u32) -> Self {
        Self(vec![0; (count as usize).div_ceil(64)])
    }

    pub fn insert(&mut self, slot: Slot) {
        self.0[slot.0 as usize / 64] |= 1 << (slot.0 % 64);
    }

    pub fn contains(&self, slot: Slot) -> bool {
        self.0[slot.0 as usize / 64] & (1 << (slot.0 % 64)) != 0
    }

    /// Without the slots of another set.
    pub fn without(&self, other: &Slots) -> Slots {
        Slots(self.0.iter().zip(&other.0).map(|(slots, others)| slots & !others).collect())
    }

    pub fn remove(&mut self, slot: Slot) {
        self.0[slot.0 as usize / 64] &= !(1 << (slot.0 % 64));
    }

    /// Removes the newest slot.
    pub fn pop(&mut self) -> Option<Slot> {
        let index = self.0.iter().rposition(|word| *word != 0)?;
        let slot = Slot(index as u32 * 64 + self.0[index].ilog2());
        self.remove(slot);
        Some(slot)
    }

    /// The first slot that belongs to only one of two sets in the same frame.
    pub(crate) fn first_change(&self, other: &Self) -> Option<Slot> {
        self.0.iter().zip(&other.0).enumerate().find_map(|(index, (a, b))| {
            let changed = a ^ b;
            (changed != 0).then(|| Slot(index as u32 * 64 + changed.trailing_zeros()))
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = Slot> {
        self.iter_from(Slot(0))
    }

    pub(crate) fn iter_from(&self, first: Slot) -> impl Iterator<Item = Slot> {
        let start = first.0 / 64;
        self.0[start as usize..].iter().zip(start..).flat_map(move |(word, index)| {
            let word = if index == start { *word & (u64::MAX << (first.0 % 64)) } else { *word };
            // Each step removes the lowest bit.
            let rest = std::iter::successors(Some(word), |word| Some(word & word.wrapping_sub(1)));
            rest.take_while(|word| *word != 0)
                .map(move |word| Slot(index * 64 + word.trailing_zeros()))
        })
    }
}

/// Follows the code of a function in its order and knows which slots own a value. A panic frees
/// these. It relies on what `verify` checks: all paths to a label agree.
pub struct Ownership {
    /// During an operation, this is without the values that the operation takes.
    pub owned: Slots,
    at_label: Vec<Option<Slots>>,
    is_reached: bool,
}

impl Ownership {
    pub fn new(function: &Function) -> Self {
        let mut owned = Slots::new(function.slots);
        (0..function.params).map(Slot).for_each(|slot| owned.insert(slot));
        function.address_params.iter().for_each(|slot| owned.remove(*slot));
        Self { owned, at_label: vec![None; function.labels as usize], is_reached: true }
    }

    pub fn before(&mut self, op: &Op) {
        if let Op::Label(label) = op
            && !self.is_reached
        {
            let known = self.at_label[label.0 as usize].take();
            self.is_reached = known.is_some();
            self.owned = known.unwrap_or_else(|| Slots(vec![0; self.owned.0.len()]));
        }
        op.takes().for_each(|slot| self.owned.remove(slot));
    }

    pub fn after(&mut self, op: &Op) {
        if let Some(slot) = op.fills()
            && !op.fills_address()
        {
            self.owned.insert(slot);
        }
        if let Some(label) = op.target()
            && self.is_reached
        {
            let there = self.at_label[label.0 as usize].get_or_insert_with(|| self.owned.clone());
            if let Op::IsItem { value, .. } = op {
                there.remove(*value);
            }
        }
        self.is_reached &= op.falls_through();
    }
}

/// Checks that every path fills a slot before it uses it, and drops or moves every value exactly
/// once. This finds leaks and double frees in the lowering without running the program.
pub fn verify(function: &Function) -> Result<(), String> {
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum State {
        Empty,
        Full,
        Address,
    }
    let fail = |at: usize, message: String| {
        let op = function.code.get(at);
        Err(format!("{:?}, operation {at} {op:?}: {message}", function.id))
    };
    let mut start = vec![State::Empty; function.slots as usize];
    start[..function.params as usize].fill(State::Full);
    for slot in &function.address_params {
        start[slot.0 as usize] = State::Address;
    }
    let mut at_label: Vec<Option<Vec<State>>> = vec![None; function.labels as usize];
    let mut positions = vec![usize::MAX; function.labels as usize];
    for (index, op) in function.code.iter().enumerate() {
        if let Op::Label(label) = op {
            positions[label.0 as usize] = index;
        }
    }
    let mut work = vec![(0, start)];
    while let Some((mut at, mut slots)) = work.pop() {
        loop {
            let Some(op) = function.code.get(at) else {
                return fail(at, "the code runs past its end".into());
            };
            if let Op::Label(label) = op {
                let known = at_label[label.0 as usize].get_or_insert_with(Vec::new);
                if *known == slots {
                    break;
                }
                let is_first = known.is_empty();
                for (index, slot) in slots.iter_mut().enumerate() {
                    match known.get(index) {
                        Some(State::Full) if *slot != State::Full => {}
                        Some(state) if *state != State::Full && *slot == State::Full => {}
                        // An address that only one path has cannot be used after the label.
                        Some(state) if state != slot => {
                            *slot = State::Empty;
                            continue;
                        }
                        _ => continue,
                    }
                    return fail(at, format!("%{index} has a value on only one of two paths"));
                }
                if !is_first && *known == slots {
                    break;
                }
                known.clone_from(&slots);
            }
            if let Some(slot) = op.keeps().find(|slot| slots[slot.0 as usize] == State::Empty) {
                return fail(at, format!("{slot:?} has no value"));
            }
            for slot in op.takes() {
                // A call can also get addresses, which it does not take.
                if slots[slot.0 as usize] == State::Address && matches!(op, Op::Call { .. }) {
                    continue;
                }
                if slots[slot.0 as usize] != State::Full {
                    return fail(at, format!("{slot:?} has no value"));
                }
                slots[slot.0 as usize] = State::Empty;
            }
            if let Some(slot) = op.fills() {
                if slots[slot.0 as usize] == State::Full {
                    return fail(at, format!("{slot:?} still has a value"));
                }
                slots[slot.0 as usize] =
                    if op.fills_address() { State::Address } else { State::Full };
            }
            if let Op::Return { .. } = op
                && let Some(slot) = slots.iter().position(|state| *state == State::Full)
            {
                return fail(at, format!("%{slot} is not dropped"));
            }
            if let Some(label) = op.target() {
                let mut there = slots.clone();
                if let Op::IsItem { value, .. } = op {
                    there[value.0 as usize] = State::Empty;
                }
                work.push((positions[label.0 as usize], there));
            }
            if !op.falls_through() {
                break;
            }
            at += 1;
        }
    }
    Ok(())
}
