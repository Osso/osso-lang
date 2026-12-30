//! The dev backend: one pass from the intermediate form to amd64 code.
//!
//! Every slot has a place in the frame, and each operation loads what it needs into registers.
//! `rbp` is the frame, `r15` the `Thread` of the runtime. Arguments go to the bottom of the frame,
//! where they are the parameter slots of the called function.

use crate::ast::BinaryOp;
use crate::ir::{
    Callee, Function, FunctionId, Helper, Label, Native, Op, Operand, Operands, Ownership,
    Position, Slot, Slots, compared_literals,
};
use crate::lower::{FALSE, TRUTH, UNIT};
use crate::resolve::ItemId;
use crate::types::Type;
use foldhash::HashMap;
use osso_runtime::code::{Constant, Thread};
use osso_runtime::entry::Entry;
use osso_runtime::value::{ERR, FIELDS, LIST, TYPE, VARIANT, VecLayout, bytes_layout, list_layout};
use serde::{Deserialize, Serialize};

/// A number that only the linker knows.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// The code of a function.
    Function(FunctionId),
    /// The type number of a declared type.
    Type(ItemId),
    /// The variant without data of a declared type, as a word.
    Tag(ItemId, u32),
    /// The number of a constant.
    Constant(Constant),
    /// The number of the constant that this function computes.
    Computed(FunctionId),
    /// The number of the constant that describes a type.
    Shape(Type),
    /// The number of the constant for a function of a Rust library.
    Foreign(Native),
    /// The number of a trait method.
    Method(ItemId, u32),
    /// The word that has the address of a runtime function.
    Native(Native),
}

/// Where a `Target` goes. A `Tag` has 8 bytes. The others have 4: a number, or for `Function` and
/// `Native` the distance from the end of these bytes.
#[derive(Clone, Debug)]
pub struct Fixup {
    pub at: usize,
    pub target: Target,
}

#[derive(Debug)]
pub struct Code {
    pub id: FunctionId,
    pub bytes: Vec<u8>,
    pub fixups: Vec<Fixup>,
    pub places: Vec<Place>,
    /// In declaration order, with offsets from `rbp`.
    pub variables: Vec<(Box<str>, i32)>,
    pub owned: Owned,
}

/// The slots that own a value during the calls that can panic.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Owned {
    /// Code position and head of the cleanup list. Zero ends a list.
    parts: Vec<(u32, u32)>,
    /// Frame offset and one-based index of the next older value.
    offsets: Vec<(i32, u32)>,
}

impl Owned {
    /// `at` is after the call.
    pub fn during(&self, at: u32, visit: &mut dyn FnMut(i32)) {
        let next = self.parts.partition_point(|part| part.0 < at);
        let Some(&(_, mut head)) = self.parts[..next].last() else { return };
        while head != 0 {
            let (offset, older) = self.offsets[head as usize - 1];
            visit(offset);
            head = older;
        }
    }
}

/// The source position of the code from `at` on, for panic reports.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Place<P = u32> {
    pub at: u32,
    /// Byte offset during emission, then line and scalar column in the linked trace.
    pub source: P,
    /// Runs of live entries in the function's variable table.
    pub live: Vec<std::ops::Range<u32>>,
}

#[derive(Clone, Copy, PartialEq)]
#[repr(u8)]
enum Register {
    Rax = 0,
    Rcx = 1,
    Rdx = 2,
    Rsp = 4,
    Rbp = 5,
    Rsi = 6,
    Rdi = 7,
    R10 = 10,
    R15 = 15,
}
use Register::*;

/// Condition codes of `jcc` and `setcc`.
#[derive(Clone, Copy)]
#[repr(u8)]
enum When {
    Overflow = 0,
    Below = 2,
    AboveEq = 3,
    Zero = 4,
    NotZero = 5,
    Less = 12,
    GreaterEq = 13,
    LessEq = 14,
    Greater = 15,
}

/// The parameter registers of Rust functions.
const PARAMS: [Register; 4] = [Rdi, Rsi, Rdx, Rcx];

/// A forward jump inside one operation.
#[must_use]
struct Jump(usize);

struct Emitter<'a> {
    function: &'a Function,
    bytes: Vec<u8>,
    fixups: Vec<Fixup>,
    labels: Vec<Option<usize>>,
    /// 4-byte jump distances to fill in, and their labels.
    jumps: Vec<(usize, Label)>,
    places: Vec<Place>,
    owned: Owned,
    last_owned: Slots,
    cleanup: Vec<(Slot, u32)>,
    /// The slots of literals whose bytes are in the code. They have no value.
    literals: HashMap<Slot, Box<[u8]>>,
}

pub fn emit(function: &Function) -> Code {
    let mut emitter = Emitter {
        function,
        bytes: Vec::with_capacity(function.code.len() * 24),
        fixups: Vec::new(),
        labels: vec![None; function.labels as usize],
        jumps: Vec::new(),
        places: Vec::new(),
        owned: Owned::default(),
        last_owned: Slots::new(function.slots),
        cleanup: Vec::new(),
        literals: compared_literals(function),
    };
    emitter.function();
    let variables =
        function.names.iter().map(|(slot, name)| (name.clone(), emitter.offset(*slot))).collect();
    Code {
        id: function.id,
        bytes: emitter.bytes,
        fixups: emitter.fixups,
        places: emitter.places,
        variables,
        owned: emitter.owned,
    }
}

/// A runtime function with the calling convention of compiled code.
pub fn native_wrapper(native: Native, params: u32) -> Function {
    let args = (0..params).map(Slot).collect();
    let result = Slot(params);
    let call = Op::Call { to: result, callee: Callee::Native(native), args };
    Function {
        id: FunctionId::Native(native),
        params,
        results: 1,
        address_params: Vec::new(),
        slots: params + 1,
        labels: 0,
        code: vec![call, Op::Return { value: result }],
        positions: Vec::new(),
        names: Vec::new(),
    }
}

/// The most arguments that one operation puts in the outgoing area.
fn outgoing(function: &Function) -> usize {
    let count = |op: &Op| match op {
        Op::Call { callee: Callee::Foreign(_), args, .. } => args.len() + 1,
        Op::Call { args: slots, .. }
        | Op::Record { fields: slots, .. }
        | Op::Closure { captures: slots, .. } => slots.len(),
        Op::Item { .. } => 2,
        Op::Err { .. } => 1,
        _ => 0,
    };
    function.code.iter().map(count).max().unwrap_or(0)
}

impl Emitter<'_> {
    // Encoding

    fn byte(&mut self, byte: u8) {
        self.bytes.push(byte);
    }

    fn int32(&mut self, value: i32) {
        self.bytes.extend(value.to_le_bytes());
    }

    /// A 64-bit instruction with a register and a memory operand `[base + offset]`.
    fn memory(&mut self, opcode: &[u8], register: u8, base: Register, offset: i32) {
        let (register_high, base_high) = (register >> 3, base as u8 >> 3);
        self.byte(0x48 | register_high << 2 | base_high);
        self.bytes.extend(opcode);
        self.byte(0b10 << 6 | (register & 7) << 3 | (base as u8 & 7));
        if base == Rsp {
            self.byte(0x24);
        }
        self.int32(offset);
    }

    /// A 64-bit instruction on two registers.
    fn registers(&mut self, opcode: &[u8], register: u8, other: Register) {
        self.byte(0x48 | (register >> 3) << 2 | other as u8 >> 3);
        self.bytes.extend(opcode);
        self.byte(0b11 << 6 | (register & 7) << 3 | (other as u8 & 7));
    }

    fn load(&mut self, to: Register, base: Register, offset: i32) {
        self.memory(&[0x8b], to as u8, base, offset);
    }

    fn store(&mut self, base: Register, offset: i32, from: Register) {
        self.memory(&[0x89], from as u8, base, offset);
    }

    fn address(&mut self, to: Register, base: Register, offset: i32) {
        self.memory(&[0x8d], to as u8, base, offset);
    }

    fn copy(&mut self, to: Register, from: Register) {
        self.registers(&[0x89], from as u8, to);
    }

    fn immediate(&mut self, to: Register, value: u64) {
        let high = to as u8 >> 3;
        if let Ok(value) = u32::try_from(value) {
            // `mov r32, imm32` also clears the upper half.
            if high != 0 {
                self.byte(0x41);
            }
            self.byte(0xb8 | (to as u8 & 7));
            self.bytes.extend(value.to_le_bytes());
            return;
        }
        self.byte(0x48 | high);
        self.byte(0xb8 | (to as u8 & 7));
        self.bytes.extend(value.to_le_bytes());
    }

    /// Bytes that the linker fills in.
    fn fixup(&mut self, target: Target) {
        let size = if matches!(target, Target::Tag(..)) { 8 } else { 4 };
        self.fixups.push(Fixup { at: self.bytes.len(), target });
        self.bytes.resize(self.bytes.len() + size, 0);
    }

    /// A number that the linker fills in, for one of the first 8 registers.
    fn number(&mut self, to: Register, target: Target) {
        self.byte(0xb8 | to as u8);
        self.fixup(target);
    }

    /// `test al, 3` and the like: sets Zero when none of the bits is set.
    fn test_bits(&mut self, register: Register, bits: u8) {
        self.byte(0x40 | register as u8 >> 3);
        self.bytes.extend([0xf6, 0b11 << 6 | (register as u8 & 7), bits]);
    }

    fn jump_if(&mut self, when: When) -> Jump {
        self.bytes.extend([0x0f, 0x80 | when as u8]);
        self.int32(0);
        Jump(self.bytes.len())
    }

    fn jump(&mut self) -> Jump {
        self.byte(0xe9);
        self.int32(0);
        Jump(self.bytes.len())
    }

    /// Makes a forward jump arrive here.
    fn arrive(&mut self, jump: Jump) {
        let distance = (self.bytes.len() - jump.0) as i32;
        self.bytes[jump.0 - 4..jump.0].copy_from_slice(&distance.to_le_bytes());
    }

    /// Makes a jump go to a label of the function.
    fn go_to(&mut self, jump: Jump, label: Label) {
        self.jumps.push((jump.0 - 4, label));
    }

    fn call_register(&mut self, register: Register) {
        if register as u8 >= 8 {
            self.byte(0x41);
        }
        self.bytes.extend([0xff, 0xd0 | (register as u8 & 7)]);
    }

    fn call_entry(&mut self, entry: Entry) {
        // call [r15 + offset]
        self.bytes.extend([0x41, 0xff, 0x97]);
        let offset = std::mem::offset_of!(Thread, entries) + 8 * entry as usize;
        self.int32(offset as i32);
    }

    // Frames

    fn enter(&mut self, size: usize) {
        self.byte(0x55);
        self.copy(Rbp, Rsp);
        if size > 0 {
            // sub rsp, imm32
            self.bytes.extend([0x48, 0x81, 0xec]);
            self.int32(size as i32);
        }
    }

    fn leave(&mut self) {
        self.bytes.extend([0xc9, 0xc3]);
    }

    fn offset(&self, slot: Slot) -> i32 {
        let (slot, params) = (slot.0 as i32, self.function.params as i32);
        if slot < params { 16 + 8 * slot } else { -8 * (slot - params + 1) }
    }

    fn load_slot(&mut self, to: Register, slot: Slot) {
        let offset = self.offset(slot);
        self.load(to, Rbp, offset);
    }

    fn store_slot(&mut self, slot: Slot, from: Register) {
        let offset = self.offset(slot);
        self.store(Rbp, offset, from);
    }

    fn slot_address(&mut self, to: Register, slot: Slot) {
        let offset = self.offset(slot);
        self.address(to, Rbp, offset);
    }

    fn function(&mut self) {
        let function = self.function;
        let words = (function.slots - function.params) as usize + outgoing(function);
        self.enter((words * 8).next_multiple_of(16));
        // cmp rsp, [r15 + stack_limit]
        self.memory(&[0x3b], Rsp as u8, R15, 0);
        let overflow = self.jump_if(When::Below);
        let mut positions = function.positions.iter().peekable();
        let mut ownership = Ownership::new(function);
        for (index, op) in function.code.iter().enumerate() {
            while let Some(position) = positions.next_if(|p| p.operation as usize == index) {
                self.place(position);
            }
            ownership.before(op);
            if op.can_panic() {
                self.own(&ownership.owned);
            }
            self.operation(op);
            ownership.after(op);
        }
        self.arrive(overflow);
        self.own(&Ownership::new(function).owned);
        // Only the parameters have a value, also when the first position is after a `let`.
        if let Some(mut position) = function.positions.first().cloned() {
            let params =
                function.names.partition_point(|(slot, _)| slot.0 < function.params) as u32;
            position.variables.retain_mut(|run| {
                run.end = run.end.min(params);
                run.start < run.end
            });
            self.place(&position);
        }
        self.call_entry(Entry::StackOverflow);
        for (at, label) in std::mem::take(&mut self.jumps) {
            let target = self.labels[label.0 as usize].expect("every label is in the code");
            let distance = target as i32 - (at as i32 + 4);
            self.bytes[at..at + 4].copy_from_slice(&distance.to_le_bytes());
        }
    }

    fn own(&mut self, slots: &Slots) {
        let Some(first) = self.last_owned.first_change(slots) else { return };
        // Older slots keep the same cleanup list. Link only the changed tail, newest first.
        let kept = self.cleanup.partition_point(|(slot, _)| slot.0 < first.0);
        self.cleanup.truncate(kept);
        let mut head = self.cleanup.last().map_or(0, |&(_, index)| index);
        for slot in slots.iter_from(first) {
            self.owned.offsets.push((self.offset(slot), head));
            head = self.owned.offsets.len() as u32;
            self.cleanup.push((slot, head));
        }
        self.owned.parts.push((self.bytes.len() as u32, head));
        self.last_owned.clone_from(slots);
    }

    fn place(&mut self, position: &Position) {
        let live = position.variables.clone();
        let at = self.bytes.len() as u32;
        // Only the last position before an operation counts.
        self.places.pop_if(|place| place.at == at);
        self.places.push(Place { at, source: position.span.start, live });
    }

    // Reference counts

    /// Adds a reference to the value in this register. Words without a pointer have no count.
    fn retain(&mut self, register: Register) {
        self.test_bits(register, 3);
        let skip = self.jump_if(When::NotZero);
        // inc qword [register]
        self.memory(&[0xff], 0, register, 0);
        self.arrive(skip);
    }

    /// Ends the reference in `rdi`.
    fn release(&mut self) {
        self.test_bits(Rdi, 3);
        let no_pointer = self.jump_if(When::NotZero);
        // cmp qword [rdi], 1
        self.bytes.extend([0x48, 0x83, 0x3f, 1]);
        let last = self.jump_if(When::Zero);
        // dec qword [rdi]
        self.memory(&[0xff], 1, Rdi, 0);
        let done = self.jump();
        self.arrive(last);
        self.call_entry(Entry::Free);
        self.arrive(done);
        self.arrive(no_pointer);
    }

    // Operations

    /// Copies slots to the outgoing area.
    fn pass(&mut self, slots: impl Iterator<Item = Slot>) {
        for (index, slot) in slots.enumerate() {
            self.load_slot(Rax, slot);
            self.store(Rsp, 8 * index as i32, Rax);
        }
    }

    fn operation(&mut self, op: &Op) {
        match op {
            Op::Word { to, word } => {
                self.immediate(Rax, *word);
                self.store_slot(*to, Rax);
            }
            Op::Tag { to, item, variant } => {
                self.byte(0x48);
                self.number(Rax, Target::Tag(*item, *variant));
                self.store_slot(*to, Rax);
            }
            Op::Constant { to, constant } => {
                self.constant(*to, Target::Constant(constant.clone()));
            }
            Op::PeekConstant { to, .. } if self.literals.contains_key(to) => {}
            Op::PeekConstant { to, constant } => {
                self.load_constant(Target::Constant(constant.clone()));
                self.store_slot(*to, Rax);
            }
            Op::Computed { to, function } => self.constant(*to, Target::Computed(*function)),
            Op::PeekComputed { to, function } => {
                self.load_constant(Target::Computed(*function));
                self.store_slot(*to, Rax);
            }
            Op::Shape { to, ty } => self.constant(*to, Target::Shape(ty.clone())),
            Op::Closure { to, function, captures } => {
                self.pass(captures.iter().copied());
                self.copy(Rdi, Rsp);
                self.immediate(Rsi, captures.len() as u64);
                // lea rdx, [rip + distance]
                self.bytes.extend([0x48, 0x8d, 0x15]);
                self.fixup(Target::Function(*function));
                self.call_entry(Entry::Closure);
                self.store_slot(*to, Rax);
            }
            Op::Copy { to, from } => {
                self.load_slot(Rax, *from);
                self.retain(Rax);
                self.store_slot(*to, Rax);
            }
            Op::Take { to, from } => {
                self.load_slot(Rax, *from);
                self.store_slot(*to, Rax);
                self.immediate(Rax, UNIT);
                self.store_slot(*from, Rax);
            }
            Op::Move { to, from } | Op::CopyAddress { to, from } => {
                self.load_slot(Rax, *from);
                self.store_slot(*to, Rax);
            }
            Op::Drop { slot } => {
                self.load_slot(Rdi, *slot);
                self.release();
            }
            Op::Record { to, item, variant, fields } => {
                self.pass(fields.iter().copied());
                match item {
                    Some(item) => self.number(Rdx, Target::Type(*item)),
                    None => self.immediate(Rdx, osso_runtime::value::TypeId::TUPLE.0.into()),
                }
                self.record(*to, fields.len(), *variant);
            }
            Op::Err { to, error } => {
                self.pass(std::iter::once(*error));
                self.immediate(Rdx, osso_runtime::value::TypeId::ERR.0.into());
                self.record(*to, 1, 0);
            }
            Op::Field { to, record, index } => {
                self.load_slot(Rax, *record);
                self.load(Rax, Rax, FIELDS as i32 + 8 * *index as i32);
                self.retain(Rax);
                self.store_slot(*to, Rax);
            }
            Op::TakeField { to, record, index } => {
                let offset = FIELDS as i32 + 8 * *index as i32;
                self.load_slot(Rdi, *record);
                self.load(Rax, Rdi, offset);
                // cmp qword [rdi], 1
                self.bytes.extend([0x48, 0x83, 0x3f, 1]);
                let shared = self.jump_if(When::NotZero);
                self.immediate(Rcx, UNIT);
                self.store(Rdi, offset, Rcx);
                let done = self.jump();
                self.arrive(shared);
                self.retain(Rax);
                self.arrive(done);
                self.store_slot(*to, Rax);
            }
            Op::TakeItem { to, list, index } => {
                self.load_slot(Rdi, *list);
                self.load_slot(Rcx, *index);
                // sar rcx, 1
                self.bytes.extend([0x48, 0xd1, 0xf9]);
                self.load(Rdx, Rdi, list_layout().items as i32);
                // mov rax, [rdx + rcx*8]
                self.bytes.extend([0x48, 0x8b, 0x04, 0xca]);
                // cmp qword [rdi], 1
                self.bytes.extend([0x48, 0x83, 0x3f, 1]);
                let shared = self.jump_if(When::NotZero);
                self.immediate(Rsi, UNIT);
                // mov [rdx + rcx*8], rsi
                self.bytes.extend([0x48, 0x89, 0x34, 0xca]);
                let done = self.jump();
                self.arrive(shared);
                self.retain(Rax);
                self.arrive(done);
                self.store_slot(*to, Rax);
            }
            Op::CompareBound { to, operator, value, bound, small_result } => {
                self.load_slot(Rdi, value.slot);
                self.immediate(Rax, if *small_result { FALSE + TRUTH } else { FALSE });
                self.test_bits(Rdi, 1);
                let done = self.jump_if(When::NotZero);
                self.load_constant(Target::Constant(Constant::Number(bound.clone())));
                self.copy(Rsi, Rax);
                self.retain(Rsi);
                self.load_slot(Rdi, value.slot);
                if value.is_kept {
                    self.retain(Rdi);
                }
                self.call_entry(operation(*operator));
                self.arrive(done);
                self.store_slot(*to, Rax);
            }
            Op::Binary { operator, to, left, right, operands } => {
                let literal = |slot| self.literals.get(slot).cloned();
                if *operands != Operands::ByteSequences {
                    self.binary(*operator, *to, *left, *right);
                } else if let Some(text) = literal(&right.slot) {
                    self.compare_literal(*operator, *to, *left, &text);
                } else if let Some(text) = literal(&left.slot) {
                    self.compare_literal(*operator, *to, *right, &text);
                } else {
                    self.binary(*operator, *to, *left, *right);
                }
            }
            Op::Negate { to, value } => {
                self.load_slot(Rdi, *value);
                self.call_entry(Entry::Negate);
                self.store_slot(*to, Rax);
            }
            Op::Not { to, value } => {
                self.load_slot(Rax, *value);
                // `xor rax, TRUTH` changes `false` to `true` and back.
                self.bytes.extend([0x48, 0x83, 0xf0, TRUTH as u8]);
                self.store_slot(*to, Rax);
            }
            Op::Call { to, callee, args } => self.call(*to, callee, args),
            Op::AddressOf { to, slot } => {
                self.slot_address(Rax, *slot);
                self.store_slot(*to, Rax);
            }
            Op::Item { to, collection, index, is_peek, .. } => {
                self.item(*to, *collection, *index, *is_peek);
            }
            Op::Peek { to, address } => {
                self.load_slot(Rax, *address);
                self.load(Rax, Rax, 0);
                self.store_slot(*to, Rax);
            }
            Op::Length { to, items, collection } => {
                self.load_slot(Rax, *collection);
                self.load(Rax, Rax, items.layout().length as i32);
                // lea rax, [rax + rax + 1]
                self.bytes.extend([0x48, 0x8d, 0x44, 0x00, 1]);
                self.store_slot(*to, Rax);
            }
            Op::PeekField { to, record, index } => {
                self.load_slot(Rax, *record);
                self.load(Rax, Rax, FIELDS as i32 + 8 * *index as i32);
                self.store_slot(*to, Rax);
            }
            Op::FieldAddress { to, record, index } => {
                self.load_slot(Rdi, *record);
                self.load(Rax, Rdi, 0);
                // cmp qword [rax], 1
                self.bytes.extend([0x48, 0x83, 0x38, 1]);
                let shared = self.jump_if(When::NotZero);
                self.address(Rax, Rax, FIELDS as i32 + 8 * *index as i32);
                let done = self.jump();
                self.arrive(shared);
                self.immediate(Rsi, (*index).into());
                self.call_entry(Entry::FieldAddress);
                self.arrive(done);
                self.store_slot(*to, Rax);
            }
            Op::ItemAddress { to, collection, index, create, .. } => {
                self.load_slot(Rdi, *collection);
                self.load_slot(Rsi, *index);
                self.load(Rax, Rdi, 0);
                let mut slow = self.find_item();
                // cmp qword [rax], 1
                self.bytes.extend([0x48, 0x83, 0x38, 1]);
                slow.push(self.jump_if(When::NotZero));
                // lea rax, [rdx + rcx*8]
                self.bytes.extend([0x48, 0x8d, 0x04, 0xca]);
                let done = self.jump();
                slow.into_iter().for_each(|jump| self.arrive(jump));
                self.immediate(Rdx, u64::from(*create));
                self.call_entry(Entry::ItemAddress);
                self.arrive(done);
                self.store_slot(*to, Rax);
            }
            Op::Load { to, address } => {
                self.load_slot(Rax, *address);
                self.load(Rax, Rax, 0);
                self.retain(Rax);
                self.store_slot(*to, Rax);
            }
            Op::Store { address, value } => {
                self.load_slot(Rax, *address);
                self.load_slot(Rcx, *value);
                self.load(Rdi, Rax, 0);
                self.store(Rax, 0, Rcx);
                self.release();
            }
            Op::Label(label) => self.labels[label.0 as usize] = Some(self.bytes.len()),
            Op::Jump(label) => {
                let jump = self.jump();
                self.go_to(jump, *label);
            }
            Op::Branch { condition, otherwise } => {
                self.load_slot(Rax, *condition);
                self.test_bits(Rax, TRUTH as u8);
                let jump = self.jump_if(When::Zero);
                self.go_to(jump, *otherwise);
            }
            Op::IsVariant { value, variant, otherwise } => {
                self.load_slot(Rax, *value);
                self.test_bits(Rax, 3);
                let tag = self.jump_if(When::NotZero);
                self.load(Rax, Rax, VARIANT as i32);
                let found = self.jump();
                self.arrive(tag);
                // shr eax, 3
                self.bytes.extend([0xc1, 0xe8, 3]);
                self.arrive(found);
                self.compare_eax(*variant as i32);
                let jump = self.jump_if(When::NotZero);
                self.go_to(jump, *otherwise);
            }
            Op::HasItem { items, collection, index, otherwise } => {
                let length = items.layout().length;
                self.load_slot(Rax, *collection);
                self.load_slot(Rcx, *index);
                self.test_bits(Rcx, 1);
                let large = self.jump_if(When::Zero);
                self.go_to(large, *otherwise);
                // sar rcx, 1
                self.bytes.extend([0x48, 0xd1, 0xf9]);
                // cmp rcx, [rax + length]; a negative position is a large number here.
                self.memory(&[0x3b], Rcx as u8, Rax, length as i32);
                let outside = self.jump_if(When::AboveEq);
                self.go_to(outside, *otherwise);
            }
            Op::IsType { value, item, otherwise } => {
                self.slot_address(Rdi, *value);
                self.call_entry(Entry::TypeOf);
                self.number(Rcx, Target::Type(*item));
                // cmp eax, ecx
                self.bytes.extend([0x39, 0xc8]);
                let jump = self.jump_if(When::NotZero);
                self.go_to(jump, *otherwise);
            }
            Op::IsItem { value, otherwise } => {
                self.load_slot(Rax, *value);
                // test rax, rax
                self.bytes.extend([0x48, 0x85, 0xc0]);
                let jump = self.jump_if(When::Zero);
                self.go_to(jump, *otherwise);
            }
            Op::IsOk { value, otherwise } => {
                self.load_slot(Rcx, *value);
                self.test_bits(Rcx, 3);
                let ok = self.jump_if(When::NotZero);
                self.load(Rcx, Rcx, TYPE as i32);
                self.immediate(Rax, ERR);
                // cmp rcx, rax
                self.bytes.extend([0x48, 0x39, 0xc1]);
                let jump = self.jump_if(When::Zero);
                self.go_to(jump, *otherwise);
                self.arrive(ok);
            }
            Op::Return { value } => {
                self.load_slot(Rax, *value);
                self.leave();
            }
            Op::SetPart { .. } | Op::Part { .. } => {
                unreachable!("only release code has versions of functions")
            }
            // ud2
            Op::Unreachable => self.bytes.extend([0x0f, 0x0b]),
        }
    }

    fn compare_eax(&mut self, value: i32) {
        self.byte(0x3d);
        self.int32(value);
    }

    /// The type number is already in the third parameter register.
    fn record(&mut self, to: Slot, count: usize, variant: u32) {
        self.copy(PARAMS[0], Rsp);
        self.immediate(PARAMS[1], count as u64);
        self.immediate(PARAMS[3], variant.into());
        self.call_entry(Entry::Record);
        self.store_slot(to, Rax);
    }

    fn constant(&mut self, to: Slot, constant: Target) {
        self.load_constant(constant);
        self.retain(Rax);
        self.store_slot(to, Rax);
    }

    /// Puts a constant in `rax`, without a reference of its own.
    fn load_constant(&mut self, constant: Target) {
        self.number(Rdi, constant);
        self.load(Rax, R15, 8);
        // mov rax, [rax + rdi*8]
        self.bytes.extend([0x48, 0x8b, 0x04, 0xf8]);
        // test rax, rax
        self.bytes.extend([0x48, 0x85, 0xc0]);
        let known = self.jump_if(When::NotZero);
        self.call_entry(Entry::Constant);
        self.arrive(known);
    }

    fn call(&mut self, to: Slot, callee: &Callee, args: &[Slot]) {
        match callee {
            Callee::Function(id) => {
                self.pass(args.iter().copied());
                self.byte(0xe8);
                self.fixup(Target::Function(*id));
            }
            Callee::Native(native) => {
                self.pass_to_native(args);
                // call [rip + distance]
                self.bytes.extend([0xff, 0x15]);
                self.fixup(Target::Native(*native));
            }
            Callee::Foreign(native) => {
                // The function itself is the first argument.
                self.load_constant(Target::Foreign(*native));
                self.retain(Rax);
                self.store(Rsp, 0, Rax);
                for (index, slot) in args.iter().enumerate() {
                    self.load_slot(Rax, *slot);
                    self.store(Rsp, 8 * (index as i32 + 1), Rax);
                }
                self.copy(Rdi, Rsp);
                self.immediate(Rsi, args.len() as u64 + 1);
                self.call_entry(Entry::Foreign);
            }
            Callee::Helper(helper) => {
                self.pass_to_native(args);
                self.call_entry(helper_entry(*helper));
            }
            Callee::Value => {
                self.slot_address(Rdi, args[0]);
                self.call_entry(Entry::CodeOf);
                self.copy(R10, Rax);
                // The function value itself is the last argument.
                self.pass(args[1..].iter().chain(&args[..1]).copied());
                self.call_register(R10);
            }
            Callee::Trait { item, method, by_address } => {
                if *by_address {
                    self.load_slot(Rdi, args[0]);
                } else {
                    self.slot_address(Rdi, args[0]);
                }
                self.number(Rsi, Target::Method(*item, *method));
                self.call_entry(Entry::FindMethod);
                self.copy(R10, Rax);
                self.pass(args.iter().copied());
                self.call_register(R10);
            }
        }
        self.store_slot(to, Rax);
    }

    fn pass_to_native(&mut self, args: &[Slot]) {
        self.pass(args.iter().copied());
        self.copy(Rdi, Rsp);
        self.immediate(Rsi, args.len() as u64);
    }

    /// Small ints are handled here, everything else in the runtime.
    fn binary(&mut self, operator: BinaryOp, to: Slot, left: Operand, right: Operand) {
        self.load_slot(Rdi, left.slot);
        self.load_slot(Rsi, right.slot);
        let fast = self.small_ints(operator);
        self.retain_kept([(Rdi, left), (Rsi, right)]);
        self.call_entry(operation(operator));
        if let Some(done) = fast {
            self.arrive(done);
        }
        self.store_slot(to, Rax);
    }

    /// Compare at most 16 bytes: the length, then one or two possibly overlapping integers.
    fn compare_literal(&mut self, operator: BinaryOp, to: Slot, text: Operand, bytes: &[u8]) {
        let VecLayout { items, length, .. } = bytes_layout();
        self.load_slot(Rdi, text.slot);
        // cmp qword [rdi + length], imm32
        self.memory(&[0x81], 7, Rdi, length as i32);
        self.int32(bytes.len() as i32);
        let mut different = vec![self.jump_if(When::NotZero)];
        if !bytes.is_empty() {
            self.load(Rdx, Rdi, items as i32);
            let size = 1 << bytes.len().ilog2().min(3);
            different.push(self.compare_bytes(0, &bytes[..size]));
            if bytes.len() > size {
                let start = bytes.len() - size;
                different.push(self.compare_bytes(start, &bytes[start..]));
            }
        }
        let (equal, other) = match operator {
            BinaryOp::Eq => (FALSE + TRUTH, FALSE),
            _ => (FALSE, FALSE + TRUTH),
        };
        self.immediate(Rax, equal);
        let done = self.jump();
        different.into_iter().for_each(|jump| self.arrive(jump));
        self.immediate(Rax, other);
        self.arrive(done);
        self.store_slot(to, Rax);
        if !text.is_kept {
            self.release();
        }
    }

    /// Compares 1, 2, 4 or 8 bytes at `rdx + start`. The jump is for different ones.
    fn compare_bytes(&mut self, start: usize, bytes: &[u8]) -> Jump {
        let number = bytes.iter().rev().fold(0, |number, byte| number << 8 | u64::from(*byte));
        self.immediate(Rcx, number);
        // cmp [rdx + start], rcx and its shorter forms
        let opcode: &[u8] = match bytes.len() {
            1 => &[0x38],
            2 => &[0x66, 0x39],
            4 => &[0x39],
            _ => &[0x48, 0x39],
        };
        self.bytes.extend(opcode);
        self.bytes.extend([0x4a, start as u8]);
        self.jump_if(When::NotZero)
    }

    /// The runtime ends the reference to each argument, so a value that stays needs one more.
    fn retain_kept(&mut self, operands: [(Register, Operand); 2]) {
        for (register, operand) in operands {
            if operand.is_kept {
                self.retain(register);
            }
        }
    }

    fn item(&mut self, to: Slot, collection: Operand, index: Operand, is_peek: bool) {
        self.load_slot(Rax, collection.slot);
        self.load_slot(Rsi, index.slot);
        let slow = self.find_item();
        // mov rax, [rdx + rcx*8]
        self.bytes.extend([0x48, 0x8b, 0x04, 0xca]);
        if !is_peek {
            self.retain(Rax);
        }
        self.store_slot(to, Rax);
        if !collection.is_kept {
            self.load_slot(Rdi, collection.slot);
            self.release();
        }
        let done = self.jump();
        slow.into_iter().for_each(|jump| self.arrive(jump));
        let operands = [(Rdi, collection), (Rsi, index)];
        self.load_slot(Rdi, collection.slot);
        self.retain_kept(operands);
        self.store(Rsp, 0, Rdi);
        self.store(Rsp, 8, Rsi);
        self.copy(Rdi, Rsp);
        self.immediate(Rsi, 2);
        self.call_entry(Entry::Index);
        self.store_slot(to, Rax);
        self.arrive(done);
    }

    /// For the value in `rax` and the index in `rsi`: puts the address of the first item in `rdx` and
    /// the position in `rcx`. The jumps are for all cases except a list that has the item.
    fn find_item(&mut self) -> Vec<Jump> {
        let VecLayout { items, length, .. } = list_layout();
        let mut slow = Vec::new();
        self.test_bits(Rax, 3);
        slow.push(self.jump_if(When::NotZero));
        // cmp dword [rax + TYPE], LIST
        self.bytes.extend([0x83, 0x78, TYPE as u8, LIST as u8]);
        slow.push(self.jump_if(When::NotZero));
        self.test_bits(Rsi, 1);
        slow.push(self.jump_if(When::Zero));
        self.copy(Rcx, Rsi);
        // sar rcx, 1
        self.bytes.extend([0x48, 0xd1, 0xf9]);
        // cmp rcx, [rax + length]; a negative position is a large number here.
        self.memory(&[0x3b], Rcx as u8, Rax, length as i32);
        slow.push(self.jump_if(When::AboveEq));
        self.load(Rdx, Rax, items as i32);
        slow
    }

    /// Computes into `rax` when both `rdi` and `rsi` are small ints, or for `==` and `!=` when both are
    /// no objects. The code after this handles the other cases.
    fn small_ints(&mut self, operator: BinaryOp) -> Option<Jump> {
        let mut slow = Vec::new();
        let compare = match operator {
            BinaryOp::Div | BinaryOp::Rem | BinaryOp::And | BinaryOp::Or => return None,
            BinaryOp::Eq => Some(When::Zero),
            BinaryOp::NotEq => Some(When::NotZero),
            BinaryOp::Less => Some(When::Less),
            BinaryOp::LessEq => Some(When::LessEq),
            BinaryOp::Greater => Some(When::Greater),
            BinaryOp::GreaterEq => Some(When::GreaterEq),
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => None,
        };
        if matches!(operator, BinaryOp::Eq | BinaryOp::NotEq) {
            // Words that are not objects are equal only when they are the same.
            for register in [Rdi, Rsi] {
                self.test_bits(register, 3);
                slow.push(self.jump_if(When::Zero));
            }
            // The two zeros are equal floats with different words. They have bit 63 and bit 1, and
            // bit 3 for the sign: lea rdx, [rsi + rsi]; and rdx, -17; cmp rdx, 4
            self.bytes
                .extend([0x48, 0x8d, 0x14, 0x36, 0x48, 0x83, 0xe2, 0xef, 0x48, 0x83, 0xfa, 4]);
            slow.push(self.jump_if(When::Zero));
        } else {
            // The low bit of the `and` is set only when both are small ints.
            self.copy(Rdx, Rdi);
            self.registers(&[0x21], Rsi as u8, Rdx);
            self.test_bits(Rdx, 1);
            slow.push(self.jump_if(When::Zero));
        }
        if let Some(when) = compare {
            // cmp rdi, rsi
            self.registers(&[0x39], Rsi as u8, Rdi);
            // setcc cl; movzx ecx, cl
            self.bytes.extend([0x0f, 0x90 | when as u8, 0xc1, 0x0f, 0xb6, 0xc9]);
            self.immediate(Rax, FALSE);
            // `true` is `TRUTH` more: lea rax, [rax + rcx*8]
            self.bytes.extend([0x48, 0x8d, 0x04, 0xc8]);
        } else {
            self.copy(Rax, Rdi);
            match operator {
                // (2a + 1) - 1 + (2b + 1)
                BinaryOp::Add => {
                    self.bytes.extend([0x48, 0xff, 0xc8]);
                    self.registers(&[0x01], Rsi as u8, Rax);
                }
                // (2a + 1) - (2b + 1), then the low bit
                BinaryOp::Sub => self.registers(&[0x29], Rsi as u8, Rax),
                // (2a) * b, then the low bit
                _ => {
                    self.bytes.extend([0x48, 0xff, 0xc8]);
                    self.copy(Rcx, Rsi);
                    self.bytes.extend([0x48, 0xd1, 0xf9]);
                    self.registers(&[0x0f, 0xaf], Rax as u8, Rcx);
                }
            }
            slow.push(self.jump_if(When::Overflow));
            // or rax, 1
            self.bytes.extend([0x48, 0x83, 0xc8, 1]);
        }
        let done = self.jump();
        slow.into_iter().for_each(|jump| self.arrive(jump));
        Some(done)
    }
}

pub fn helper_entry(helper: Helper) -> Entry {
    match helper {
        Helper::Interpolate => Entry::Interpolate,
        Helper::List => Entry::List,
        Helper::Map => Entry::Map,
        Helper::Range => Entry::Range,
        Helper::Slice => Entry::Slice,
        Helper::CharacterPrefix => Entry::CharacterPrefix,
        Helper::CharacterSlice => Entry::CharacterSlice,
        Helper::FirstSliceChar => Entry::FirstSliceChar,
        Helper::SliceCharCount => Entry::SliceCharCount,
        Helper::SplitLength => Entry::SplitLength,
        Helper::TextByte => Entry::TextByte,
        Helper::Iterate => Entry::Iterate,
        Helper::Next => Entry::Next,
        Helper::Find => Entry::Find,
        Helper::Pop => Entry::Pop,
        Helper::Shape => Entry::Shape,
        Helper::ContractFailed => Entry::ContractFailed,
        Helper::AssertFailed => Entry::AssertFailed,
        Helper::SetByte => Entry::SetByte,
    }
}

pub fn operation(operator: BinaryOp) -> Entry {
    match operator {
        BinaryOp::Add => Entry::Add,
        BinaryOp::Sub => Entry::Subtract,
        BinaryOp::Mul => Entry::Multiply,
        BinaryOp::Div => Entry::Divide,
        BinaryOp::Rem => Entry::Remainder,
        BinaryOp::Eq => Entry::Equal,
        BinaryOp::NotEq => Entry::NotEqual,
        BinaryOp::Less => Entry::Less,
        BinaryOp::LessEq => Entry::LessEqual,
        BinaryOp::Greater => Entry::Greater,
        BinaryOp::GreaterEq => Entry::GreaterEqual,
        BinaryOp::And | BinaryOp::Or => unreachable!("the lowering makes branches from these"),
    }
}
