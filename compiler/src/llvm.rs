//! The release backend: the same operations as `machine.rs`, as text for LLVM.
//!
//! A function `fN` gets the `Thread` and its arguments as values, so LLVM can put it into its
//! callers. A function that the runtime or a function value can call also has:
//! - `fNa`, which gets the `Thread` and the address of the arguments;
//! - `fNe`, the code address that the program sees. It takes the form of call that `osso_runtime`
//!   uses for dev code and goes on to `fNa`. The 8 bytes before it have the distance to `fNa`.

mod choice;

use crate::ast::BinaryOp;
use crate::borrow::{borrowed_args, borrowed_params, lent_slots};
use crate::ir::{
    Callee, Direct, Function, FunctionId, Helper, Items, Label, Native, Op, Operand, Operands,
    Ownership, Slot, Slots, compared_literals, float_slots, int_slots, masked_slots, word_slots,
};
use crate::lower::{TRUTH, UNIT};
use crate::machine::{Target, helper_entry, operation};
use crate::span::Span;
use crate::trace::SourceMap;
use foldhash::{HashMap, HashSet};
use osso_runtime::code::{Constant, Thread};
use osso_runtime::entry::Entry;
use osso_runtime::value::{
    ERR, FIELDS, FLOAT, FLOAT_BASE, FLOAT_TAG, FLOAT_TURN, LIST, TYPE, TypeId, VARIANT, Value,
    VecLayout, bytes_layout, list_layout,
};
use std::collections::BTreeSet;
use std::fmt::Write;
use std::mem::offset_of;
use std::ops::Range;

/// The number of operations from which a function stays a function. LLVM would put each function with
/// one caller into that caller, and its time grows faster than the size of a function.
const LARGE: usize = 100;
/// `clang` puts a function with at most this number of operations into its callers up to a higher
/// cost, because the way for large numbers makes such a function look twice as large as it is.
const SMALL: usize = 40;

/// The addresses of the code that the header names, in its order.
pub const CODE: &str = "osso_code";
/// One word for the address of each runtime function.
pub const NATIVES: &str = "osso_natives";

/// Names for panic reports.
pub struct Origin {
    /// Index of the source file.
    pub file: usize,
    pub name: String,
}

pub struct Program<'a> {
    pub functions: &'a [Function],
    /// For each function. A wrapper of a runtime function has none.
    pub origins: Vec<Option<Origin>>,
    pub files: Vec<SourceMap>,
    /// The functions that the header names.
    pub entries: Vec<FunctionId>,
    pub natives: usize,
    /// The runtime functions that have a direct form.
    pub direct: HashMap<Native, Direct>,
}

/// The number of operations of one unit. More units use more processors, but a unit does not know the
/// large functions of the others.
const UNIT_SIZE: usize = 3000;

/// The number of operations of a loop that can return to the fast version; see `large_loops`. The
/// smallest useful interpreter has about 100, and loops over numbers have fewer than 80.
const LARGE_LOOP: usize = 100;
const MAX_UNITS: usize = 16;
/// The number of operations up to which a unit has a copy of a function of another unit, so that LLVM
/// can put it into its callers.
const COPIED: usize = 40;

/// Writes the program as texts that can be compiled at the same time. `number` gives the number of
/// each target except a function.
pub fn generate(program: &Program, number: &mut dyn FnMut(Target) -> u64) -> Vec<String> {
    let ids: HashMap<FunctionId, usize> =
        program.functions.iter().map(|function| function.id).zip(0..).collect();
    let entries: Vec<usize> = program.entries.iter().map(|id| ids[id]).collect();
    let mut addressed: BTreeSet<usize> = entries.iter().copied().collect();
    let mut calls = Vec::new();
    let mut closures = Vec::new();
    for function in program.functions {
        let (mut called, mut made) = (BTreeSet::new(), BTreeSet::new());
        for op in &function.code {
            match op {
                Op::Call { callee: Callee::Function(id), .. } => called.insert(ids[id]),
                Op::Closure { function, .. } => made.insert(ids[function]),
                _ => false,
            };
        }
        addressed.extend(&made);
        calls.push(called);
        closures.push(made);
    }
    let units = units(program.functions);
    let is_copied = |index: usize| program.functions[index].code.len() <= COPIED;
    let foreign: Vec<_> = units.iter().map(|unit| foreign(unit, &calls, is_copied)).collect();
    let shared: BTreeSet<usize> = foreign.iter().flatten().copied().collect();
    let borrowed: HashMap<FunctionId, Slots> = program
        .functions
        .iter()
        .map(|function| (function.id, borrowed_params(function, &program.direct)))
        .collect();
    let mut texts = Vec::new();
    for (position, unit) in units.iter().enumerate() {
        let mut module = Module {
            out: String::new(),
            debug: Debug::new(program),
            files: &program.files,
            functions: program.functions,
            ids: &ids,
            direct: &program.direct,
            borrowed: &borrowed,
            number: &mut *number,
        };
        let own: Vec<usize> = addressed.range(unit.clone()).copied().collect();
        let mut codes: BTreeSet<usize> = own.iter().copied().collect();
        module.head(&own);
        if position == 0 {
            module.tables(program.natives, &entries);
            codes.extend(&entries);
        } else {
            writeln!(module.out, "@{NATIVES} = external global [{} x ptr]", program.natives)
                .unwrap();
        }
        let foreign = &foreign[position];
        let copied = foreign.iter().copied().filter(|index| is_copied(*index));
        for index in unit.clone().chain(copied) {
            codes.extend(&closures[index]);
        }
        for index in unit.clone() {
            let linkage = if shared.contains(&index) { "hidden" } else { "internal" };
            module.function(
                index,
                &program.functions[index],
                program.origins[index].as_ref(),
                linkage,
            );
        }
        for &index in foreign {
            let function = &program.functions[index];
            if is_copied(index) {
                let linkage = "available_externally hidden";
                module.function(index, function, program.origins[index].as_ref(), linkage);
            } else {
                let params = ", i64".repeat(function.params as usize);
                let ty = result_type(function);
                writeln!(module.out, "declare hidden {ty} @f{index}(ptr{params})").unwrap();
            }
        }
        for index in own {
            module.entry(index, &program.functions[index], program.origins[index].as_ref());
        }
        for index in codes {
            writeln!(module.out, "declare hidden void @f{index}e()").unwrap();
        }
        texts.push(module.out + &module.debug.out);
    }
    texts
}

/// The functions of other units that a unit calls, also from its copies of such functions.
fn foreign(
    unit: &Range<usize>,
    calls: &[BTreeSet<usize>],
    is_copied: impl Fn(usize) -> bool,
) -> BTreeSet<usize> {
    let mut foreign = BTreeSet::new();
    let mut open: Vec<usize> = unit.clone().collect();
    while let Some(index) = open.pop() {
        for &called in calls[index].iter().filter(|called| !unit.contains(called)) {
            if foreign.insert(called) && is_copied(called) {
                open.push(called);
            }
        }
    }
    foreign
}

/// Splits the functions into ranges with nearly the same number of operations.
fn units(functions: &[Function]) -> Vec<Range<usize>> {
    let total: usize = functions.iter().map(|function| function.code.len()).sum();
    let size = UNIT_SIZE.max(total.div_ceil(MAX_UNITS));
    let (mut units, mut start, mut operations) = (Vec::new(), 0, 0);
    for (index, function) in functions.iter().enumerate() {
        operations += function.code.len();
        if operations >= size || index + 1 == functions.len() {
            units.push(start..index + 1);
            (start, operations) = (index + 1, 0);
        }
    }
    units
}

struct Module<'a> {
    out: String,
    debug: Debug,
    /// The offsets at which the lines of each file start.
    files: &'a [SourceMap],
    functions: &'a [Function],
    ids: &'a HashMap<FunctionId, usize>,
    direct: &'a HashMap<Native, Direct>,
    /// The parameters of each function that its caller frees.
    borrowed: &'a HashMap<FunctionId, Slots>,
    number: &'a mut dyn FnMut(Target) -> u64,
}

/// Memory that the code reads and writes. Two kinds have no address in common, so a store to one does
/// not change what was read from another.
#[derive(Clone, Copy)]
enum Memory {
    /// The word of a value: in a slot, a field or an item.
    Value,
    /// The kind of an object, and the place and length of its data.
    Header,
    Count,
    Float,
    /// One item of `bytes`.
    Byte,
}

/// The metadata for the positions. With `LineTablesOnly`, LLVM would leave out the names of
/// functions that contain no other function.
struct Debug {
    out: String,
    next: usize,
    /// The number of the first tag of `Memory`.
    memory: usize,
}

impl Debug {
    fn new(program: &Program) -> Self {
        let mut debug = Self { out: String::new(), next: 0, memory: 0 };
        for source in &program.files {
            debug.add(&format!("!DIFile(filename: {}, directory: \"\")", quoted(&source.file)));
        }
        let unit = debug.next + 1;
        let signature = debug.add("!DISubroutineType(types: !{})");
        debug.add(
            "distinct !DICompileUnit(language: DW_LANG_C, file: !0, isOptimized: true, \
             runtimeVersion: 0, emissionKind: FullDebug)",
        );
        assert_eq!((signature + 1, unit), (unit, program.files.len() + 1));
        let version = debug.add("!{i32 2, !\"Debug Info Version\", i32 3}");
        writeln!(debug.out, "!llvm.dbg.cu = !{{!{unit}}}\n!llvm.module.flags = !{{!{version}}}")
            .unwrap();
        let root = debug.add("!{!\"osso\"}");
        let types = ["value", "header", "count", "float", "byte"]
            .map(|name| debug.add(&format!("!{{!\"{name}\", !{root}, i64 0}}")));
        debug.memory = debug.next;
        for ty in types {
            debug.add(&format!("!{{!{ty}, !{ty}, i64 0}}"));
        }
        debug
    }

    fn tag(&self, memory: Memory) -> String {
        format!(", !tbaa !{}", self.memory + memory as usize)
    }

    fn add(&mut self, text: &str) -> usize {
        writeln!(self.out, "!{} = {text}", self.next).unwrap();
        self.next += 1;
        self.next - 1
    }
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for byte in text.bytes() {
        match byte {
            b'"' | b'\\' | 0..=31 | 127.. => write!(out, "\\{byte:02X}").unwrap(),
            _ => out.push(byte.into()),
        }
    }
    out + "\""
}

impl Module<'_> {
    /// The tables that the program header describes.
    fn tables(&mut self, natives: usize, entries: &[usize]) {
        writeln!(
            self.out,
            "@{NATIVES} = externally_initialized global [{natives} x ptr] zeroinitializer"
        )
        .unwrap();
        let codes: Vec<_> = entries.iter().map(|index| format!("ptr @f{index}e")).collect();
        writeln!(self.out, "@{CODE} = constant [{} x ptr] [{}]", codes.len(), codes.join(", "))
            .unwrap();
    }

    fn head(&mut self, addressed: &[usize]) {
        let [value, header, count, float, byte] =
            [Memory::Value, Memory::Header, Memory::Count, Memory::Float, Memory::Byte]
                .map(|memory| self.debug.tag(memory));
        let out = &mut self.out;
        out.push_str("target triple = \"x86_64-pc-linux-gnu\"\n");
        let used: Vec<_> = addressed.iter().map(|index| format!("ptr @f{index}a")).collect();
        // LLVM does not accept an empty list here.
        if !used.is_empty() {
            writeln!(
                out,
                "@llvm.compiler.used = appending global [{} x ptr] [{}], section \"llvm.metadata\"",
                used.len(),
                used.join(", ")
            )
            .unwrap();
        }
        for name in ["sadd", "ssub", "smul"] {
            writeln!(out, "declare {{ i64, i1 }} @llvm.{name}.with.overflow.i64(i64, i64)")
                .unwrap();
        }
        out.push_str("declare ptr @llvm.frameaddress.p0(i32)\n");
        out.push_str("declare void @llvm.assume(i1)\n");
        out.push_str("declare i64 @llvm.fshl.i64(i64, i64, i64)\ndeclare i64 @llvm.fshr.i64(i64, i64, i64)\n");
        // It runs the blocks that free values, and never stops a panic.
        out.push_str("declare i32 @__gcc_personality_v0(...)\n");
        // The thread keeps the first result. Computed constants can unwind through this call.
        let constants = offset_of!(Thread, constants);
        let init = load_entry("%init", Entry::Constant);
        writeln!(
            out,
            "define internal i64 @peek_constant(ptr %t, i64 %index) alwaysinline uwtable {{
  %table = getelementptr i8, ptr %t, i64 {constants}
  %base = load ptr, ptr %table, !invariant.load !{{}}
  %place = getelementptr i64, ptr %base, i64 %index
  %word = load i64, ptr %place
  %missing = icmp eq i64 %word, 0
  br i1 %missing, label %first, label %known
first:
  {init}
  %value = call i64 %init(i64 %index) nomerge
  ret i64 %value
known:
  ret i64 %word
}}"
        )
        .unwrap();
        // The runtime counts references with plain additions too: a value belongs to one thread.
        write!(
            out,
            "define internal void @retain(i64 %v) alwaysinline {{
  %bits = and i64 %v, 3
  %no = icmp ne i64 %bits, 0
  br i1 %no, label %done, label %count
count:
  %p = inttoptr i64 %v to ptr
  %old = load i64, ptr %p{count}
  %new = add i64 %old, 1
  store i64 %new, ptr %p{count}
  br label %done
done:
  ret void
}}
define internal void @retain_int(i64 %v) alwaysinline {{
  %small = trunc i64 %v to i1
  br i1 %small, label %done, label %big
big:
  call void @retain(i64 %v)
  br label %done
done:
  ret void
}}
define internal void @release(ptr %t, i64 %v) alwaysinline {{
  %bits = and i64 %v, 3
  %no = icmp ne i64 %bits, 0
  br i1 %no, label %done, label %count
count:
  %p = inttoptr i64 %v to ptr
  %old = load i64, ptr %p{count}
  %last = icmp eq i64 %old, 1
  br i1 %last, label %free, label %less
less:
  %new = sub i64 %old, 1
  store i64 %new, ptr %p{count}
  br label %done
free:
",
        )
        .unwrap();
        writeln!(out, "  {}", load_entry("%f", Entry::Free)).unwrap();
        out.push_str("  call void %f(i64 %v)\n  br label %done\ndone:\n  ret void\n}\n");
        // Most texts differ in the length or in the first byte.
        let layout = bytes_layout();
        writeln!(
            out,
            "define internal i1 @same_text(ptr %t, i64 %v, i64 %w) {{
  %same = icmp eq i64 %v, %w
  br i1 %same, label %yes, label %lengths
lengths:
  %a = inttoptr i64 %v to ptr
  %b = inttoptr i64 %w to ptr
  %ap = getelementptr i8, ptr %a, i64 {length}
  %bp = getelementptr i8, ptr %b, i64 {length}
  %n = load i64, ptr %ap{header}
  %m = load i64, ptr %bp{header}
  %same_length = icmp eq i64 %n, %m
  br i1 %same_length, label %contents, label %no
contents:
  %is_empty = icmp eq i64 %n, 0
  br i1 %is_empty, label %yes, label %first
first:
  %ai = getelementptr i8, ptr %a, i64 {items}
  %bi = getelementptr i8, ptr %b, i64 {items}
  %as = load ptr, ptr %ai{header}
  %bs = load ptr, ptr %bi{header}
  %x = load i8, ptr %as{byte}
  %y = load i8, ptr %bs{byte}
  %same_first = icmp eq i8 %x, %y
  br i1 %same_first, label %all, label %no
all:
  {entry}
  %r = call zeroext i1 %f(ptr %as, ptr %bs, i64 %n)
  ret i1 %r
yes:
  ret i1 true
no:
  ret i1 false
}}",
            length = layout.length,
            items = layout.items,
            entry = load_entry("%f", Entry::SameBytes),
        )
        .unwrap();
        // A `rare_` function keeps all registers. A normal call destroys the registers for floats, so
        // one on a rare path of a loop would put each float of the loop in memory. The unwinder does
        // not restore these registers, so such a function must not panic.
        //
        // The two forms of a float; see `Value::float`.
        writeln!(
            out,
            "define internal i64 @float(ptr %t, double %d) alwaysinline {{
  %bits = bitcast double %d to i64
  %moved = add i64 %bits, {FLOAT_BASE}
  %w = call i64 @llvm.fshl.i64(i64 %moved, i64 %moved, i64 {FLOAT_TURN})
  %tag = and i64 %w, 7
  %is_usual = icmp eq i64 %tag, {FLOAT_TAG}
  br i1 %is_usual, label %word, label %other, !prof !{{!\"branch_weights\", i32 2000, i32 1}}
word:
  ret i64 %w
other:
  %is_zero = fcmp oeq double %d, 0.0
  br i1 %is_zero, label %word, label %object
object:
  %v = call preserve_allcc i64 {make}(ptr %t, double %d)
  ret i64 %v
}}
define internal double @number(i64 %v) alwaysinline {{
  %tag = and i64 %v, 2
  %is_word = icmp ne i64 %tag, 0
  br i1 %is_word, label %word, label %object, !prof !{{!\"branch_weights\", i32 2000, i32 1}}
word:
  %moved = call i64 @llvm.fshr.i64(i64 %v, i64 %v, i64 {FLOAT_TURN})
  %bits = sub i64 %moved, {FLOAT_BASE}
  %d = bitcast i64 %bits to double
  ret double %d
object:
  %p = inttoptr i64 %v to ptr
  %place = getelementptr i8, ptr %p, i64 {FLOAT}
  %e = load double, ptr %place{float}
  ret double %e
}}
define internal void @put_float(ptr %t, ptr %to, double %d) alwaysinline {{
  %v = load i64, ptr %to{value}
  %w = call i64 @float(ptr %t, double %d)
  store i64 %w, ptr %to{value}
  call void @release_number(ptr %t, i64 %v)
  ret void
}}
define internal void @release_number(ptr %t, i64 %v) alwaysinline {{
  %bits = and i64 %v, 3
  %no = icmp ne i64 %bits, 0
  br i1 %no, label %done, label %count, !prof !{{!\"branch_weights\", i32 2000, i32 1}}
count:
  %p = inttoptr i64 %v to ptr
  %old = load i64, ptr %p{count}
  %last = icmp eq i64 %old, 1
  br i1 %last, label %free, label %less
less:
  %new = sub i64 %old, 1
  store i64 %new, ptr %p{count}
  br label %done
free:
  call preserve_allcc void {free}(ptr %t, i64 %v)
  br label %done
done:
  ret void
}}",
            make = rare(Entry::Float),
            free = rare(Entry::Free),
        )
        .unwrap();
        let two = "i64 %a, i64 %b";
        for (entry, args) in [
            (Entry::Free, "i64 %a"),
            (Entry::Float, "double %a"),
            (Entry::Add, two),
            (Entry::Subtract, two),
            (Entry::Multiply, two),
            (Entry::Less, two),
            (Entry::LessEqual, two),
            (Entry::Greater, two),
            (Entry::GreaterEqual, two),
        ] {
            let name = rare(entry);
            let load = load_entry("%f", entry);
            let (ty, call, result) = match entry {
                Entry::Free => ("void", "call void", "ret void"),
                _ => ("i64", "%r = call i64", "ret i64 %r"),
            };
            writeln!(
                out,
                "define internal preserve_allcc {ty} {name}(ptr %t, {args}) noinline cold nounwind uwtable {{
  {load}
  {call} %f({args})
  {result}
}}"
            )
            .unwrap();
        }
    }

    /// LLVM forgets the positions of code that it puts into a function without a subprogram, so
    /// `fNa` has one too. Its own position is line 0, which a report does not show.
    fn entry(&mut self, index: usize, function: &Function, origin: Option<&Origin>) {
        let (mut debug, mut location) = (String::new(), String::new());
        if let Some(origin) = origin {
            let program = self.subprogram(origin);
            let line = format!("!DILocation(line: 0, scope: !{program})");
            debug = format!(" !dbg !{program}");
            location = format!(", !dbg !{}", self.debug.add(&line));
        }
        let mut args = String::from("ptr %t");
        writeln!(self.out, "define internal i64 @f{index}a(ptr %t, ptr %args) uwtable personality ptr @__gcc_personality_v0{debug} {{")
            .unwrap();
        for param in 0..function.params {
            writeln!(self.out, "  %p{param} = getelementptr i64, ptr %args, i64 {param}").unwrap();
            writeln!(self.out, "  %a{param} = load i64, ptr %p{param}").unwrap();
            write!(args, ", i64 %a{param}").unwrap();
        }
        let frees: String = self.borrowed[&function.id]
            .iter()
            .map(|slot| format!("  call void @release(ptr %t, i64 %a{}){location}\n", slot.0))
            .collect();
        if frees.is_empty() {
            writeln!(self.out, "  %r = call i64 @f{index}({args}){location}\n  ret i64 %r\n}}")
        } else {
            writeln!(
                self.out,
                "  %r = invoke i64 @f{index}({args}) to label %done unwind label %panic{location}\n\
                 done:\n{frees}  ret i64 %r\n\
                 panic:\n  %p = landingpad {{ ptr, i32 }} cleanup{location}\n\
                 {frees}  resume {{ ptr, i32 }} %p{location}\n}}"
            )
        }
        .unwrap();
        for line in [
            ".text".into(),
            ".p2align 4".into(),
            ".skip 8".into(),
            format!(".quad f{index}a - ."),
            format!(".hidden f{index}e"),
            format!(".globl f{index}e"),
            format!("f{index}e:"),
            "leaq 8(%rsp), %rsi".into(),
            "movq %r15, %rdi".into(),
            format!("jmp f{index}a"),
        ] {
            writeln!(self.out, "module asm \"{line}\"").unwrap();
        }
    }

    /// Gives the number of the metadata for a function.
    fn subprogram(&mut self, origin: &Origin) -> usize {
        let unit = self.files.len() + 1;
        self.debug.add(&format!(
            "distinct !DISubprogram(name: {}, scope: !{file}, file: !{file}, line: 0, \
             type: !{}, spFlags: DISPFlagDefinition | DISPFlagLocalToUnit | \
             DISPFlagOptimized, unit: !{unit})",
            quoted(&origin.name),
            unit - 1,
            file = origin.file
        ))
    }

    fn function(
        &mut self,
        index: usize,
        function: &Function,
        origin: Option<&Origin>,
        linkage: &str,
    ) {
        let params: String = (0..function.params).map(|param| format!(", i64 %a{param}")).collect();
        let program = origin.map(|origin| self.subprogram(origin));
        let debug = program.map_or(String::new(), |program| format!(" !dbg !{program}"));
        let inline = match function.code.len() {
            0..=SMALL => " inlinehint",
            size if size > LARGE => " noinline",
            _ => "",
        };
        let ty = result_type(function);
        writeln!(self.out, "define {linkage} {ty} @f{index}(ptr %t{params}){inline} uwtable personality ptr @__gcc_personality_v0{debug} {{")
            .unwrap();
        let loops = outer_loops(function);
        // Expanding each lookup and reference count adds several blocks. A long mixed
        // list needs compact lookups, but should not slow unrelated loops.
        let many_constants =
            function.code.iter().filter(|op| loads_constant(op)).nth(LARGE).is_some();
        let compact = function.code.len() >= UNIT_SIZE && loops.is_empty();
        let mut writer = Writer {
            module: self,
            compact,
            many_constants,
            helper_attr: "",
            next: 0,
            location: String::new(),
            current: String::new(),
            pad: None,
            pads: HashMap::default(),
            floats: Slots::default(),
            small: Slots::default(),
            ints: Slots::default(),
            exits: HashSet::default(),
            conditions: None,
            is_fast: false,
            words: HashMap::default(),
            masked: Slots::default(),
            literals: HashMap::default(),
            borrowed: Slots::default(),
            lent: Slots::default(),
            position: 0,
            results: function.results,
        };
        let place = program.zip(origin.map(|origin| origin.file));
        writer.locate(place, None);
        writer.body(function, place, &loops);
        self.out.push_str("}\n");
    }
}

/// The function that keeps all registers; see `head`.
fn rare(entry: Entry) -> String {
    format!("@rare{}", entry as usize)
}

fn load_entry(to: &str, entry: Entry) -> String {
    let offset = offset_of!(Thread, entries) + 8 * entry as usize;
    format!(
        "{to}p = getelementptr i8, ptr %t, i64 {offset}\n  {to} = load ptr, ptr {to}p, !invariant.load !{{}}"
    )
}

/// A comparison with NaN is false, except `!=`.
fn float_instruction(operator: BinaryOp) -> &'static str {
    match operator {
        BinaryOp::Add => "fadd",
        BinaryOp::Sub => "fsub",
        BinaryOp::Mul => "fmul",
        BinaryOp::Div => "fdiv",
        BinaryOp::Eq => "fcmp oeq",
        BinaryOp::NotEq => "fcmp une",
        BinaryOp::Less => "fcmp olt",
        BinaryOp::LessEq => "fcmp ole",
        BinaryOp::Greater => "fcmp ogt",
        BinaryOp::GreaterEq => "fcmp oge",
        BinaryOp::Rem | BinaryOp::And | BinaryOp::Or => unreachable!("not an operation on floats"),
    }
}

fn loads_constant(op: &Op) -> bool {
    matches!(
        op,
        Op::Constant { .. }
            | Op::PeekConstant { .. }
            | Op::Computed { .. }
            | Op::PeekComputed { .. }
            | Op::Shape { .. }
    )
}

/// Writes the instructions of one function.
struct Writer<'a, 'm> {
    module: &'a mut Module<'m>,
    compact: bool,
    many_constants: bool,
    helper_attr: &'static str,
    next: usize,
    /// The end of each instruction, with its source position.
    location: String,
    /// The block that gets the next instruction.
    current: String,
    /// Where a panic of the current operation continues, if the frame owns values.
    pad: Option<String>,
    /// The blocks that free values, and those values. Many operations share one.
    pads: HashMap<Slots, String>,
    /// The slots with a `double`; see `float_slots`. They own no object.
    floats: Slots,
    /// The slots that have a small int in the fast version; see `version`.
    small: Slots,
    /// The slots that nearly always have a small int; see `int_slots`.
    ints: Slots,
    is_fast: bool,
    /// The slots that always have the same word; see `word_slots`.
    words: HashMap<Slot, u64>,
    /// The ints of which only the lowest bits have an effect; see `masked_slots`.
    masked: Slots,
    /// The literals that need no object; see `compared_literals`.
    literals: HashMap<Slot, Box<[u8]>>,
    /// The parameters that the caller frees, and the arguments without a reference; see `borrow.rs`.
    borrowed: Slots,
    lent: Slots,
    /// The number of words that the function returns.
    results: u32,
    /// The index of the current operation.
    position: usize,
    /// The operations of the general version where the fast version can continue.
    exits: HashSet<usize>,
    /// What has to be true for the small ints of one side of a choice; see `choice.rs`.
    conditions: Option<Vec<String>>,
}

impl Writer<'_, '_> {
    fn locate(&mut self, place: Option<(usize, usize)>, span: Option<Span>) {
        let Some((program, file)) = place else { return };
        let (line, column) = span.map_or((0, 0), |span| {
            let (line, column) = self.module.files[file].line_column(span.start);
            // LLVM has 16 bits for a column.
            (line, column.min(u16::MAX.into()))
        });
        let text = format!("!DILocation(line: {line}, column: {column}, scope: !{program})");
        self.location = format!(", !dbg !{}", self.module.debug.add(&text));
    }

    fn line(&mut self, text: &str) {
        writeln!(self.module.out, "  {text}{}", self.location).unwrap();
    }

    /// An instruction with a result.
    fn value(&mut self, text: &str) -> String {
        let name = self.name();
        self.line(&format!("{name} = {text}"));
        name
    }

    fn name(&mut self) -> String {
        self.next += 1;
        format!("%v{}", self.next)
    }

    fn block(&mut self) -> String {
        self.next += 1;
        format!("b{}", self.next)
    }

    fn start(&mut self, block: &str) {
        writeln!(self.module.out, "{block}:").unwrap();
        self.current = block.to_string();
    }

    /// A call that a panic can pass through. LLVM does not join two of them: the joined call has no line for
    /// the message.
    fn call_or_free(&mut self, call: &str) -> String {
        let call = format!("{call} nomerge");
        let Some(pad) = &self.pad else { return self.value(&format!("call {call}")) };
        let invoke = format!("invoke {call} to label %");
        let end = format!(" unwind label %{pad}");
        let next = self.block();
        let result = self.value(&format!("{invoke}{next}{end}"));
        self.start(&next);
        result
    }

    /// The block that frees these values during a panic.
    fn pad_for(&mut self, owned: &Slots) -> Option<String> {
        owned.iter().next()?;
        if !self.pads.contains_key(owned) {
            let block = self.block();
            self.pads.insert(owned.clone(), block);
        }
        self.pads.get(owned).cloned()
    }

    /// Writes the blocks of `pad_for`.
    fn write_pads(&mut self) {
        let mut pads: Vec<_> = std::mem::take(&mut self.pads).into_iter().collect();
        // The same program gives the same text.
        pads.sort_by(|(_, a), (_, b)| a.cmp(b));
        // Most sets differ in their newest values only, so the code after those is shared.
        let mut frees = HashMap::default();
        for (mut owned, block) in pads {
            self.start(&block);
            let panic = self.value("landingpad { ptr, i32 } cleanup");
            self.line(&format!("store {{ ptr, i32 }} {panic}, ptr %panic"));
            loop {
                let known = frees.get(&owned).cloned();
                let is_known = known.is_some();
                let free = known.unwrap_or_else(|| self.block());
                self.line(&format!("br label %{free}"));
                if is_known {
                    break;
                }
                self.start(&free);
                frees.insert(owned.clone(), free);
                let Some(slot) = owned.pop() else {
                    let panic = self.value("load { ptr, i32 }, ptr %panic");
                    self.line(&format!("resume {{ ptr, i32 }} {panic}"));
                    break;
                };
                let value = self.load(slot);
                self.release(&value);
            }
        }
    }

    /// The value of a slot. A float gets a new object, which the operation has to take.
    fn load(&mut self, slot: Slot) -> String {
        if self.floats.contains(slot) {
            let number = self.load_float(slot);
            return self.value(&format!("call i64 @float(ptr %t, double {number})"));
        }
        if let Some(word) = self.words.get(&slot) {
            return word.cast_signed().to_string();
        }
        self.load_word(&format!("%s{}", slot.0))
    }

    /// Puts a value in a slot, which then owns it.
    fn store(&mut self, slot: Slot, value: &str) {
        if self.floats.contains(slot) {
            let number = self.number_in(value);
            self.store_float(slot, &number);
            return self.release(value);
        }
        self.store_word(value, &format!("%s{}", slot.0));
    }

    fn entry(&mut self, entry: Entry, result: &str, args: &str) -> String {
        let offset = offset_of!(Thread, entries) + 8 * entry as usize;
        let place = self.value(&format!("getelementptr i8, ptr %t, i64 {offset}"));
        let function = self.value(&format!("load ptr, ptr {place}, !invariant.load !{{}}"));
        if result == "void" {
            self.line(&format!("call void {function}({args})"));
            return String::new();
        }
        let call = format!("{result} {function}({args})");
        // These only read or build values.
        match entry {
            Entry::CodeOf | Entry::FindMethod => self.value(&format!("call {call}")),
            _ => self.call_or_free(&call),
        }
    }

    fn number(&mut self, target: Target) -> u64 {
        (self.module.number)(target)
    }

    /// Continues at `then` when the condition is true.
    fn branch(&mut self, condition: &str, then: &str, otherwise: &str) {
        self.line(&format!("br i1 {condition}, label %{then}, label %{otherwise}"));
    }

    /// Puts words in the argument area and gives its address.
    fn pass(&mut self, words: &[String]) -> String {
        for (index, word) in words.iter().enumerate() {
            let place = self.value(&format!("getelementptr i64, ptr %args, i64 {index}"));
            self.line(&format!("store i64 {word}, ptr {place}"));
        }
        "%args".into()
    }

    fn load_all(&mut self, slots: &[Slot]) -> Vec<String> {
        slots.iter().map(|slot| self.load(*slot)).collect()
    }

    /// The address of a copy of the word, for a runtime function that only reads it. The address of
    /// the slot itself would keep the slot in memory.
    fn borrowed(&mut self, word: &str) -> String {
        self.line(&format!("store i64 {word}, ptr %borrowed"));
        "%borrowed".into()
    }

    fn body(
        &mut self,
        function: &Function,
        place: Option<(usize, usize)>,
        loops: &[(usize, usize)],
    ) {
        let area = function.code.iter().map(outgoing).max().unwrap_or(0);
        self.start("entry");
        self.borrowed = self.module.borrowed[&function.id].clone();
        // The caller frees such an argument after the call, so it has to be an object in its slot.
        let mut passed = Slots::new(function.slots);
        for op in &function.code {
            borrowed_args(op, self.module.borrowed).for_each(|slot| passed.insert(slot));
        }
        self.floats = float_slots(function, self.module.direct).without(&passed);
        self.lent = lent_slots(function, self.module.borrowed, &self.floats);
        self.words = word_slots(function);
        self.masked = masked_slots(function, self.module.direct, &self.words);
        self.literals = compared_literals(function);
        for slot in 0..function.slots {
            let ty = if self.floats.contains(Slot(slot)) { "double" } else { "i64" };
            self.line(&format!("%s{slot} = alloca {ty}"));
        }
        // The words of a result except the first, on their way from or to their slots.
        let parts = function.code.iter().map(|op| match op {
            Op::SetPart { index, .. } | Op::Part { index, .. } => *index,
            _ => 0,
        });
        for index in 1..=parts.max().unwrap_or(0) {
            self.line(&format!("%r{index} = alloca i64"));
        }
        self.line("%borrowed = alloca i64");
        self.line("%panic = alloca { ptr, i32 }");
        self.line(&format!("%args = alloca [{area} x i64]"));
        for param in 0..function.params {
            self.store(Slot(param), &format!("%a{param}"));
        }
        if function.code.iter().any(can_recurse) {
            let owned =
                Ownership::new(function).owned.without(&self.floats).without(&self.borrowed);
            self.pad = self.pad_for(&owned);
            self.locate(place, function.positions.first().map(|position| position.span));
            self.check_stack();
        }
        self.ints = int_slots(function, self.module.direct).without(&self.floats);
        self.small = self.ints.clone();
        if self.small.iter().next().is_some() {
            for param in (0..function.params).map(Slot) {
                self.leave_if_big(param, 0);
            }
            self.version(function, place, &[]);
            self.small = Slots::new(function.slots);
            if !self.exits.is_empty() {
                self.end_block();
            }
        }
        if !self.is_fast || !self.exits.is_empty() {
            self.version(function, place, &large_loops(loops));
        }
        self.write_pads();
    }

    /// Writes the operations. When `small` has slots, this is the fast version, which relies on small
    /// ints in them. For a big int it continues at the same operation of the general version, which
    /// uses the same slots.
    fn version(&mut self, function: &Function, place: Option<(usize, usize)>, returns: &[usize]) {
        self.is_fast = self.small.iter().next().is_some();
        let mut ownership = Ownership::new(function);
        // As `ownership`, but also with the slots that own no reference.
        let mut filled = Ownership::new(function);
        let mut positions = function.positions.iter().peekable();
        // The operations before this one are part of a choice, which is complete.
        let mut next = 0;
        for (index, op) in function.code.iter().enumerate() {
            while let Some(position) = positions.next_if(|p| p.operation as usize == index) {
                self.locate(place, Some(position.span));
            }
            if !self.is_fast && self.exits.contains(&index) {
                self.line(&format!("br label %G{index}"));
                self.start(&format!("G{index}"));
            }
            self.position = index;
            self.helper_attr = if self.compact || (self.many_constants && loads_constant(op)) {
                " noinline"
            } else {
                ""
            };
            ownership.before(op);
            filled.before(op);
            if let Op::Jump(label) = op
                && returns.contains(&index)
            {
                self.return_if_small(*label, &filled.owned);
            }
            let mut owned = ownership.owned.clone();
            let kept = borrowed_args(op, self.module.borrowed);
            kept.filter(|slot| !self.lent.contains(*slot)).for_each(|slot| owned.insert(slot));
            let owned = owned.without(&self.floats).without(&self.small).without(&self.borrowed);
            self.pad = if op.can_panic() { self.pad_for(&owned) } else { None };
            if index >= next {
                if let Some(end) = self.choice(function, index) {
                    next = end;
                } else if !self.float_operation(op) {
                    self.operation(op);
                }
                if let Some(slot) = op.fills()
                    && !self.is_small(op)
                {
                    self.leave_if_big(slot, index + 1);
                }
            }
            ownership.after(op);
            filled.after(op);
            if let Some(slot) = op.fills()
                && self.lent.contains(slot)
            {
                ownership.owned.remove(slot);
            }
        }
        // The last block can be empty, after an operation that does not continue.
        self.line("unreachable");
    }

    /// Whether the function has a `double` that a normal call would put in memory; see `head`.
    fn has_floats(&self) -> bool {
        self.floats.iter().next().is_some()
    }

    /// Whether an operation certainly gives a small int.
    fn is_small(&self, op: &Op) -> bool {
        match op {
            Op::Word { word, .. } => word & 1 == 1,
            Op::Length { .. } => true,
            Op::Move { from, .. } | Op::Take { from, .. } | Op::Copy { from, .. } => {
                self.small.contains(*from)
            }
            // The other results left the fast version; see `join`.
            Op::Item { is_peek, .. } => !is_peek,
            Op::Binary { operator, .. } => {
                matches!(operator, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Rem)
            }
            Op::Call { callee: Callee::Native(native), .. } => {
                self.module.direct.contains_key(native)
            }
            _ => false,
        }
    }

    /// Continues in the general version, before the operation `next`, when the slot has to have a small
    /// int and has another value.
    fn leave_if_big(&mut self, slot: Slot, next: usize) {
        if self.small.contains(slot) {
            let word = self.load(slot);
            let is_small = self.value(&format!("trunc i64 {word} to i1"));
            self.expect(&is_small, &format!("G{next}"));
            self.exits.insert(next);
        }
    }

    /// Before the next round of a loop in the general version: continues in the fast version when all
    /// its ints are small again. `filled` are the slots that have a value.
    fn return_if_small(&mut self, label: Label, filled: &Slots) {
        let ints: Vec<Slot> = self.ints.iter().filter(|slot| filled.contains(*slot)).collect();
        if self.ints.iter().next().is_none() {
            return;
        }
        let mut all = "-1".to_string();
        for slot in ints {
            let word = self.load(slot);
            all = self.value(&format!("and i64 {all}, {word}"));
        }
        let are_small = self.value(&format!("trunc i64 {all} to i1"));
        let next = self.block();
        self.line(&format!("br i1 {are_small}, label %F{}, label %{next}", label.0));
        self.start(&next);
    }

    /// Adds a reference to a value for a slot.
    fn retain(&mut self, word: &str, to: Slot) {
        if self.lent.contains(to) {
            return;
        }
        let name = if self.small.contains(to) { "retain_int" } else { "retain" };
        self.retain_word(name, word);
    }

    fn retain_word(&mut self, name: &str, word: &str) {
        self.line(&format!("call void @{name}(i64 {word}){}", self.helper_attr));
    }

    fn release(&mut self, word: &str) {
        self.line(&format!("call void @release(ptr %t, i64 {word}){}", self.helper_attr));
    }

    fn label(&self, label: u32) -> String {
        format!("{}{label}", if self.is_fast { "F" } else { "L" })
    }

    fn check_stack(&mut self) {
        let (full, enough) = (self.block(), self.block());
        let frame = self.value("call ptr @llvm.frameaddress.p0(i32 0)");
        let frame = self.value(&format!("ptrtoint ptr {frame} to i64"));
        let limit = self.value("load i64, ptr %t, !invariant.load !{}");
        let is_full = self.value(&format!("icmp ult i64 {frame}, {limit}"));
        self.branch(&is_full, &full, &enough);
        self.start(&full);
        self.entry(Entry::StackOverflow, "i64", "");
        self.line("unreachable");
        self.start(&enough);
    }

    fn end_block(&mut self) {
        let next = self.block();
        self.start(&next);
    }

    fn operation(&mut self, op: &Op) {
        match op {
            Op::Word { to, word } => self.store(*to, &word.to_string()),
            Op::Tag { to, item, variant } => {
                let word = self.number(Target::Tag(*item, *variant));
                self.store(*to, &word.to_string());
            }
            Op::Constant { to, constant } => {
                self.fill_constant(*to, Target::Constant(constant.clone()));
            }
            Op::PeekConstant { to, .. } if self.literals.contains_key(to) => {}
            Op::PeekConstant { to, constant } => {
                let value = self.peek_constant(Target::Constant(constant.clone()));
                self.store(*to, &value);
            }
            Op::Computed { to, function } => {
                self.fill_constant(*to, Target::Computed(*function));
            }
            Op::PeekComputed { to, function } => {
                let value = self.peek_constant(Target::Computed(*function));
                self.store(*to, &value);
            }
            Op::Shape { to, ty } => {
                self.fill_constant(*to, Target::Shape(ty.clone()));
            }
            Op::Closure { to, function, captures } => {
                let words = self.load_all(captures);
                let args = self.pass(&words);
                let code = self.module.ids[function];
                let args = format!("ptr {args}, i64 {}, ptr @f{code}e", words.len());
                let value = self.entry(Entry::Closure, "i64", &args);
                self.store(*to, &value);
            }
            Op::Copy { to, from } => {
                let value = self.load(*from);
                if !self.small.contains(*from) {
                    self.retain(&value, *to);
                }
                self.store(*to, &value);
            }
            Op::Take { to, from } => {
                let value = self.load(*from);
                self.store(*to, &value);
                self.store(*from, &UNIT.to_string());
            }
            Op::Move { to, from } | Op::CopyAddress { to, from } => {
                let value = self.load(*from);
                self.store(*to, &value);
            }
            Op::Drop { slot } if self.small.contains(*slot) || self.borrowed.contains(*slot) => {}
            Op::Drop { slot } => {
                let value = self.load(*slot);
                let is_number = self.has_floats() && self.ints.contains(*slot);
                let name = if is_number { "release_number" } else { "release" };
                self.line(&format!("call void @{name}(ptr %t, i64 {value})"));
            }
            Op::Record { to, item, variant, fields } => {
                let ty =
                    item.map_or(TypeId::TUPLE.0.into(), |item| self.number(Target::Type(item)));
                self.record(*to, ty, *variant, fields);
            }
            Op::Err { to, error } => self.record(*to, TypeId::ERR.0.into(), 0, &[*error]),
            Op::Field { to, record, index } => {
                let record = self.load(*record);
                let value = self.part_of_object(
                    Memory::Value,
                    &record,
                    "i64",
                    FIELDS + 8 * *index as usize,
                );
                self.retain(&value, *to);
                self.store(*to, &value);
            }
            Op::TakeField { to, record, index } => {
                let record = self.load(*record);
                let offset = FIELDS + 8 * *index as usize;
                let field = self.value(&format!("add i64 {record}, {offset}"));
                let field = self.value(&format!("inttoptr i64 {field} to ptr"));
                self.take_part(*to, &record, &field);
            }
            Op::TakeItem { to, list, index } => {
                let (list, index) = (self.load(*list), self.load(*index));
                let index = self.value(&format!("ashr i64 {index}, 1"));
                let items = self.part_of_object(Memory::Header, &list, "ptr", list_layout().items);
                let item = self.value(&format!("getelementptr i64, ptr {items}, i64 {index}"));
                self.take_part(*to, &list, &item);
            }
            Op::CompareBound { to, operator, value, bound, small_result } => {
                let fast = Value::bool(*small_result).into_word().to_string();
                let result = self.compare_bound(*value, *operator, bound, &fast, *to);
                self.store(*to, &result);
            }
            Op::Binary { operator, operands, to, left, right } => {
                let value = match (operands, operator) {
                    (Operands::ByteSequences, BinaryOp::Eq | BinaryOp::NotEq) => {
                        self.byte_equality(*operator, *left, *right)
                    }
                    _ => self.binary((*operator, *operands), *to, *left, *right),
                };
                self.store(*to, &value);
            }
            Op::Item { to, collection, index, is_peek: true, .. } => {
                let value = self.peek_item(*collection, *index);
                self.store(*to, &value);
            }
            Op::Item { to, items: Items::Bytes, collection, index, .. } => {
                let value = self.byte(*collection, *index);
                self.store(*to, &value);
            }
            Op::Item { to, items, collection, index, .. } => {
                let value = self.item(*items == Items::List, *to, *collection, *index);
                self.store(*to, &value);
            }
            Op::Peek { to, address } => {
                let address = self.pointer(*address);
                let value = self.load_word(&address);
                self.store(*to, &value);
            }
            Op::PeekField { to, record, index } => {
                let record = self.load(*record);
                let value = self.part_of_object(
                    Memory::Value,
                    &record,
                    "i64",
                    FIELDS + 8 * *index as usize,
                );
                self.store(*to, &value);
            }
            Op::Negate { to, value } => {
                let value = self.load(*value);
                let value = self.entry(Entry::Negate, "i64", &format!("i64 {value}"));
                self.store(*to, &value);
            }
            Op::Length { to, items, collection } => {
                let (collection, offset) = (self.load(*collection), items.layout().length);
                let length = self.part_of_object(Memory::Header, &collection, "i64", offset);
                let value = self.small_int(&length);
                self.store(*to, &value);
            }
            Op::Not { to, value } => {
                let value = self.load(*value);
                let value = self.value(&format!("xor i64 {value}, {TRUTH}"));
                self.store(*to, &value);
            }
            Op::Call { to, callee, args } => {
                let value = self.call(callee, *to, args);
                self.store(*to, &value);
                for slot in borrowed_args(op, self.module.borrowed) {
                    if !self.lent.contains(slot) && !self.small.contains(slot) {
                        let value = self.load(slot);
                        self.release(&value);
                    }
                }
            }
            Op::AddressOf { to, slot } => {
                let address = self.value(&format!("ptrtoint ptr %s{} to i64", slot.0));
                self.store(*to, &address);
            }
            Op::FieldAddress { to, record, index } => {
                let (own, shared, done) = (self.block(), self.block(), self.block());
                let place = self.pointer(*record);
                let record = self.load_word(&place);
                let is_own = self.is_own(&record);
                self.branch(&is_own, &own, &shared);
                self.start(&own);
                let offset = FIELDS + 8 * *index as usize;
                let address = self.value(&format!("add i64 {record}, {offset}"));
                self.store(*to, &address);
                self.line(&format!("br label %{done}"));
                self.start(&shared);
                let args = format!("ptr {place}, i64 {index}");
                let address = self.entry(Entry::FieldAddress, "i64", &args);
                self.store(*to, &address);
                self.line(&format!("br label %{done}"));
                self.start(&done);
            }
            Op::ItemAddress { to, is_list, collection, index: index_slot, create } => {
                let (own, slow, done) = (self.block(), self.block(), self.block());
                let place = self.pointer(*collection);
                let index = self.load(*index_slot);
                let list = self.load_word(&place);
                let item = self.find_item(*is_list, &list, (&index, *index_slot), &slow);
                let is_own = self.is_own(&list);
                self.branch(&is_own, &own, &slow);
                self.start(&own);
                let address = self.value(&format!("ptrtoint ptr {item} to i64"));
                self.store(*to, &address);
                self.line(&format!("br label %{done}"));
                self.start(&slow);
                let args = format!("ptr {place}, i64 {index}, i1 zeroext {create}");
                let address = self.entry(Entry::ItemAddress, "i64", &args);
                self.store(*to, &address);
                self.line(&format!("br label %{done}"));
                self.start(&done);
            }
            Op::Load { to, address } => {
                let address = self.pointer(*address);
                let value = self.load_word(&address);
                self.retain(&value, *to);
                self.store(*to, &value);
            }
            Op::Store { address, value } => {
                let address = self.pointer(*address);
                let value = self.load(*value);
                let old = self.load_word(&address);
                self.store_word(&value, &address);
                self.release(&old);
            }
            Op::Label(label) => {
                self.line(&format!("br label %{}", self.label(label.0)));
                self.start(&self.label(label.0));
            }
            Op::Jump(label) => {
                self.line(&format!("br label %{}", self.label(label.0)));
                self.end_block();
            }
            Op::Branch { condition, otherwise } => {
                let value = self.load(*condition);
                let is_true =
                    self.value(&format!("icmp eq i64 {value}, {}", Value::TRUE.into_word()));
                self.continue_if(&is_true, otherwise.0);
            }
            Op::IsVariant { value, variant, otherwise } => {
                let value = self.load(*value);
                let found = self.part_of_tag(
                    &value,
                    |writer, value| {
                        let low = writer.value(&format!("trunc i64 {value} to i32"));
                        writer.value(&format!("lshr i32 {low}, 3"))
                    },
                    |writer, value| writer.part_of_object(Memory::Header, value, "i32", VARIANT),
                );
                let is_variant = self.value(&format!("icmp eq i32 {found}, {variant}"));
                self.continue_if(&is_variant, otherwise.0);
            }
            Op::IsType { value, item, otherwise } => {
                let ty = self.number(Target::Type(*item));
                let value = self.load(*value);
                let found = self.part_of_tag(
                    &value,
                    |writer, value| {
                        let high = writer.value(&format!("lshr i64 {value}, 32"));
                        writer.value(&format!("trunc i64 {high} to i32"))
                    },
                    |writer, value| {
                        let borrowed = writer.borrowed(value);
                        writer.entry(Entry::TypeOf, "i32", &format!("ptr {borrowed}"))
                    },
                );
                let is_type = self.value(&format!("icmp eq i32 {found}, {ty}"));
                self.continue_if(&is_type, otherwise.0);
            }
            Op::HasItem { items, collection, index, otherwise } => {
                let layout = items.layout();
                let (collection, position) = (self.load(*collection), self.load(*index));
                if !self.small.contains(*index) {
                    let is_small = self.value(&format!("trunc i64 {position} to i1"));
                    self.continue_if(&is_small, otherwise.0);
                }
                let position = self.value(&format!("ashr i64 {position}, 1"));
                let length = self.part_of_object(Memory::Header, &collection, "i64", layout.length);
                // A negative index is a large number here.
                let is_inside = self.value(&format!("icmp ult i64 {position}, {length}"));
                self.continue_if(&is_inside, otherwise.0);
            }
            Op::IsItem { value, otherwise } => {
                let value = self.load(*value);
                let is_item = self.value(&format!("icmp ne i64 {value}, 0"));
                self.continue_if(&is_item, otherwise.0);
            }
            Op::IsOk { value, otherwise } => self.is_ok(*value, otherwise.0),
            Op::SetPart { index, value } => {
                let value = self.load(*value);
                self.store_word(&value, &format!("%r{index}"));
            }
            Op::Part { to, index } => {
                let value = self.load_word(&format!("%r{index}"));
                self.store(*to, &value);
            }
            Op::Return { value } => {
                let value = self.load(*value);
                self.give(value);
                self.end_block();
            }
            Op::Unreachable => {
                self.line("unreachable");
                self.end_block();
            }
        }
    }

    fn give(&mut self, value: String) {
        if self.results == 1 {
            return self.line(&format!("ret i64 {value}"));
        }
        let ty = words_type(self.results);
        let mut all = self.value(&format!("insertvalue {ty} poison, i64 {value}, 0"));
        for index in 1..self.results {
            let part = self.load_word(&format!("%r{index}"));
            all = self.value(&format!("insertvalue {ty} {all}, i64 {part}, {index}"));
        }
        self.line(&format!("ret {ty} {all}"));
    }

    fn continue_if(&mut self, condition: &str, otherwise: u32) {
        let next = self.block();
        self.branch(condition, &next, &self.label(otherwise));
        self.start(&next);
    }

    fn pointer(&mut self, slot: Slot) -> String {
        let address = self.load(slot);
        self.value(&format!("inttoptr i64 {address} to ptr"))
    }

    /// The word of a value that is in a slot, a field or an item.
    /// Moves a value out of an object without another reference, and copies it from a shared one.
    fn take_part(&mut self, to: Slot, object: &str, place: &str) {
        let (own, shared, done) = (self.block(), self.block(), self.block());
        let value = self.load_word(place);
        self.store(to, &value);
        let is_own = self.is_own(object);
        self.branch(&is_own, &own, &shared);
        self.start(&own);
        self.store_word(&UNIT.to_string(), place);
        self.line(&format!("br label %{done}"));
        self.start(&shared);
        self.retain_word("retain", &value);
        self.line(&format!("br label %{done}"));
        self.start(&done);
    }

    fn load_word(&mut self, place: &str) -> String {
        let tag = self.module.debug.tag(Memory::Value);
        self.value(&format!("load i64, ptr {place}{tag}"))
    }

    fn store_word(&mut self, word: &str, place: &str) {
        let tag = self.module.debug.tag(Memory::Value);
        self.line(&format!("store i64 {word}, ptr {place}{tag}"));
    }

    /// The part at an offset in the object of this value.
    fn part_of_object(&mut self, memory: Memory, value: &str, ty: &str, offset: usize) -> String {
        let object = self.value(&format!("inttoptr i64 {value} to ptr"));
        let place = self.value(&format!("getelementptr i8, ptr {object}, i64 {offset}"));
        let tag = self.module.debug.tag(memory);
        self.value(&format!("load {ty}, ptr {place}{tag}"))
    }

    /// A number from a value: `read` finds it in a value without data, `other_part` in the others.
    fn part_of_tag(
        &mut self,
        value: &str,
        read: impl FnOnce(&mut Self, &str) -> String,
        other_part: impl FnOnce(&mut Self, &str) -> String,
    ) -> String {
        let (tag, other, done) = (self.block(), self.block(), self.block());
        let bits = self.value(&format!("and i64 {value}, 7"));
        let is_tag = self.value(&format!("icmp eq i64 {bits}, 2"));
        self.branch(&is_tag, &tag, &other);
        self.start(&tag);
        let fast = read(self, value);
        self.line(&format!("br label %{done}"));
        self.start(&other);
        let slow = other_part(self, value);
        self.line(&format!("br label %{done}"));
        self.start(&done);
        self.value(&format!("phi i32 [ {fast}, %{tag} ], [ {slow}, %{other} ]"))
    }

    /// Only an object can be a failure.
    fn is_ok(&mut self, value: Slot, otherwise: u32) {
        let (object, ok) = (self.block(), self.block());
        let value = self.load(value);
        let bits = self.value(&format!("and i64 {value}, 3"));
        let is_object = self.value(&format!("icmp eq i64 {bits}, 0"));
        self.branch(&is_object, &object, &ok);
        self.start(&object);
        let kind = self.part_of_object(Memory::Header, &value, "i64", TYPE);
        let is_err = self.value(&format!("icmp eq i64 {kind}, {ERR}"));
        self.branch(&is_err, &self.label(otherwise), &ok);
        self.start(&ok);
    }

    fn record(&mut self, to: Slot, ty: u64, variant: u32, fields: &[Slot]) {
        let words = self.load_all(fields);
        let args = self.pass(&words);
        let args = format!("ptr {args}, i64 {}, i32 {ty}, i32 {variant}", words.len());
        let value = self.entry(Entry::Record, "i64", &args);
        self.store(to, &value);
    }

    /// A new reference to a constant.
    fn constant(&mut self, target: Target) -> String {
        let value = self.peek_constant(target);
        self.retain_word("retain", &value);
        value
    }

    fn fill_constant(&mut self, to: Slot, target: Target) {
        let value = self.peek_constant(target);
        self.retain(&value, to);
        self.store(to, &value);
    }

    /// A constant without a new reference: the thread keeps it.
    fn peek_constant(&mut self, target: Target) -> String {
        let index = self.number(target);
        self.call_or_free(&format!("i64 @peek_constant(ptr %t, i64 {index}){}", self.helper_attr))
    }

    fn native(&mut self, native: Native, words: &[String]) -> String {
        let index = self.number(Target::Native(native));
        let place = self.value(&format!("getelementptr ptr, ptr @{NATIVES}, i64 {index}"));
        let function = self.value(&format!("load ptr, ptr {place}, !invariant.load !{{}}"));
        let args = self.pass(words);
        self.call_or_free(&format!("i64 {function}(ptr {args}, i64 {})", words.len()))
    }

    /// Small ints need no call.
    fn direct(
        &mut self,
        operation: Direct,
        native: Native,
        to: Slot,
        words: &[String],
        slots: &[Slot],
    ) -> String {
        // `abs` has one argument.
        let (left, right) = (&words[0], words.last().expect("a method has `self`"));
        let (slow, fast_end, done) = (self.block(), self.block(), self.block());
        let known: Vec<_> = words.iter().map(String::as_str).zip(slots.iter().copied()).collect();
        self.expect_small(&known, &slow);
        let fast = self.direct_fast(operation, to, (left, right), &slow);
        self.line(&format!("br label %{fast_end}"));
        self.start(&fast_end);
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        let result = self.native(native, words);
        let joined = self.join(to, (&fast, &fast_end), &result, &done);
        if matches!(operation, Direct::And) {
            self.assume_small_when_masked(&joined, words);
        }
        joined
    }

    /// `x.bit_and(mask)` is from 0 to `mask` when the mask is not negative. With a constant mask, LLVM
    /// then knows that the result is never a big number, so its uses need no other path.
    fn assume_small_when_masked(&mut self, result: &str, masks: &[String]) {
        let is_small = self.value(&format!("trunc i64 {result} to i1"));
        for mask in masks {
            let tag = self.value(&format!("trunc i64 {mask} to i1"));
            let is_positive = self.value(&format!("icmp sge i64 {mask}, 0"));
            let is_mask = self.value(&format!("and i1 {tag}, {is_positive}"));
            let is_other = self.value(&format!("xor i1 {is_mask}, true"));
            let holds = self.value(&format!("or i1 {is_other}, {is_small}"));
            self.line(&format!("call void @llvm.assume(i1 {holds})"));
        }
    }

    /// Continues at `slow` for the smallest small int, whose absolute value is not small.
    fn small_abs(&mut self, word: &str, slow: &str) -> String {
        let is_smallest = self.value(&format!("icmp eq i64 {word}, {}", i64::MIN + 1));
        let has_small_result = self.value(&format!("xor i1 {is_smallest}, true"));
        self.expect(&has_small_result, slow);
        let negated = self.value(&format!("sub i64 2, {word}"));
        self.value(&format!("call i64 @llvm.smax.i64(i64 {word}, i64 {negated})"))
    }

    /// The result for words of small ints.
    fn direct_fast(
        &mut self,
        operation: Direct,
        to: Slot,
        (left, right): (&str, &str),
        slow: &str,
    ) -> String {
        match operation {
            Direct::And => self.value(&format!("and i64 {left}, {right}")),
            Direct::Or => self.value(&format!("or i64 {left}, {right}")),
            Direct::Xor => {
                let bits = self.value(&format!("xor i64 {left}, {right}"));
                self.value(&format!("or i64 {bits}, 1"))
            }
            Direct::Left | Direct::Right => self.shift(operation, to, (left, right), slow),
            Direct::Div => self.floor_division(left, right, slow).0,
            // Words of small ints have the order of the ints.
            Direct::Min => self.value(&format!("call i64 @llvm.smin.i64(i64 {left}, i64 {right})")),
            Direct::Max => self.value(&format!("call i64 @llvm.smax.i64(i64 {left}, i64 {right})")),
            Direct::Abs => self.small_abs(left, slow),
            Direct::ToFloat
            | Direct::FloatAbs
            | Direct::Sqrt
            | Direct::FloatMin
            | Direct::FloatMax
            | Direct::Floor
            | Direct::Ceil
            | Direct::Round
            | Direct::Push(_) => {
                unreachable!("`float_operation` or `push` does it")
            }
        }
    }

    /// Continues at `slow` when the count is not from 0 to 63, or the result is not small.
    fn shift(
        &mut self,
        operation: Direct,
        to: Slot,
        (value, count): (&str, &str),
        slow: &str,
    ) -> String {
        let count = self.value(&format!("lshr i64 {count}, 1"));
        let is_valid = self.value(&format!("icmp ult i64 {count}, 64"));
        self.expect(&is_valid, slow);
        let shifted = if matches!(operation, Direct::Left) {
            let even = self.value(&format!("sub i64 {value}, 1"));
            let shifted = self.value(&format!("shl i64 {even}, {count}"));
            if !self.masked.contains(to) {
                let back = self.value(&format!("ashr i64 {shifted}, {count}"));
                let fits = self.value(&format!("icmp eq i64 {back}, {even}"));
                self.expect(&fits, slow);
            }
            shifted
        } else {
            self.value(&format!("ashr i64 {value}, {count}"))
        };
        self.value(&format!("or i64 {shifted}, 1"))
    }

    fn call(&mut self, callee: &Callee, to: Slot, args: &[Slot]) -> String {
        let mut words = self.load_all(args);
        match callee {
            Callee::Function(id) => {
                let words: String = words.iter().map(|word| format!(", i64 {word}")).collect();
                let index = self.module.ids[id];
                let results = self.module.functions[index].results;
                if results == 1 {
                    return self.call_or_free(&format!("i64 @f{index}(ptr %t{words})"));
                }
                let ty = words_type(results);
                let all = self.call_or_free(&format!("{ty} @f{index}(ptr %t{words})"));
                for part in 1..results {
                    let word = self.value(&format!("extractvalue {ty} {all}, {part}"));
                    self.store_word(&word, &format!("%r{part}"));
                }
                self.value(&format!("extractvalue {ty} {all}, 0"))
            }
            Callee::Native(native) => match self.module.direct.get(native) {
                Some(Direct::Push(items)) => self.push(*items, *native, &words, args),
                Some(operation) => self.direct(*operation, *native, to, &words, args),
                None => self.native(*native, &words),
            },
            Callee::Foreign(native) => {
                // The function itself is the first argument.
                words.insert(0, self.constant(Target::Foreign(*native)));
                self.call_with_area(Entry::Foreign, &words)
            }
            Callee::Helper(Helper::SetByte) => self.set_byte(&words, args),
            Callee::Helper(Helper::Pop) => self.pop(&words),
            Callee::Helper(helper) => self.call_with_area(helper_entry(*helper), &words),
            Callee::Value => {
                let function = self.borrowed(&words[0]);
                let code = self.entry(Entry::CodeOf, "ptr", &format!("ptr {function}"));
                // The function value itself is the last argument.
                words.rotate_left(1);
                self.call_code(&code, &words)
            }
            Callee::Trait { item, method, by_address } => {
                let number = self.number(Target::Method(*item, *method));
                let receiver = if *by_address {
                    self.value(&format!("inttoptr i64 {} to ptr", words[0]))
                } else {
                    self.borrowed(&words[0])
                };
                let args = format!("ptr {receiver}, i32 {number}");
                let code = self.entry(Entry::FindMethod, "ptr", &args);
                self.call_code(&code, &words)
            }
        }
    }

    fn call_with_area(&mut self, entry: Entry, words: &[String]) -> String {
        let args = self.pass(words);
        self.entry(entry, "i64", &format!("ptr {args}, i64 {}", words.len()))
    }

    /// Calls the `fNa` of a code address `fNe`.
    fn call_code(&mut self, code: &str, words: &[String]) -> String {
        let place = self.value(&format!("getelementptr i8, ptr {code}, i64 -8"));
        let distance = self.value(&format!("load i64, ptr {place}, !invariant.load !{{}}"));
        let function = self.value(&format!("getelementptr i8, ptr {place}, i64 {distance}"));
        let args = self.pass(words);
        self.call_or_free(&format!("i64 {function}(ptr %t, ptr {args})"))
    }

    /// Does an operation on floats, or on a slot with a `double`, without the runtime. `false`: this is
    /// another operation.
    fn float_operation(&mut self, op: &Op) -> bool {
        match op {
            Op::Negate { to, value } => {
                let number = self.float((*value).into());
                let result = self.value(&format!("fneg double {number}"));
                self.end_float(*to, &result);
            }
            Op::Binary { operator, to, left, right, .. } if op.is_on_floats() => {
                let (left, right) = (self.float(*left), self.float(*right));
                let name = float_instruction(*operator);
                let result = self.value(&format!("{name} double {left}, {right}"));
                if name.starts_with("fcmp") {
                    let result = self.bool(&result);
                    self.store(*to, &result);
                } else {
                    self.end_float(*to, &result);
                }
            }
            Op::Call { to, callee: Callee::Native(native), args } => {
                let Some(operation) = self.module.direct.get(native) else { return false };
                let number = match operation {
                    Direct::ToFloat => self.int_to_float(*native, args[0]),
                    Direct::FloatAbs | Direct::Sqrt => {
                        let name = if *operation == Direct::Sqrt { "sqrt" } else { "fabs" };
                        let number = self.float(args[0].into());
                        self.value(&format!("call double @llvm.{name}.f64(double {number})"))
                    }
                    Direct::FloatMin => self.first_float("olt", args[0], args[1]),
                    Direct::FloatMax => self.first_float("ogt", args[0], args[1]),
                    Direct::Floor | Direct::Ceil | Direct::Round => {
                        let int = self.rounded(*operation, *native, *to, args[0]);
                        self.store(*to, &int);
                        return true;
                    }
                    _ => return false,
                };
                self.end_float(*to, &number);
            }
            Op::Store { address, value } if self.floats.contains(*value) => {
                let address = self.pointer(*address);
                let number = self.load_float(*value);
                self.line(&format!("call void @put_float(ptr %t, ptr {address}, double {number})"));
            }
            Op::Drop { slot } => return self.floats.contains(*slot),
            Op::Move { from, .. } | Op::Take { from, .. } | Op::Copy { from, .. }
                if self.floats.contains(*from) =>
            {
                let number = self.load_float(*from);
                self.end_float(op.fills().expect("it fills a slot"), &number);
            }
            _ => {
                return op.fills().is_some_and(|to| self.floats.contains(to))
                    && self.read_float(op);
            }
        }
        true
    }

    /// Fills a slot for a `double` from a value that stays where it is. `false`: the operation gives a
    /// value of its own.
    fn read_float(&mut self, op: &Op) -> bool {
        let (to, number) = match op {
            Op::Constant { to, constant: Constant::Float(bits) } => (to, format!("0x{bits:016X}")),
            Op::Copy { to, from } | Op::CopyAddress { to, from } => {
                (to, self.float(Operand::kept(*from)))
            }
            Op::Field { to, record, index }
            | Op::TakeField { to, record, index }
            | Op::PeekField { to, record, index } => {
                let record = self.load(*record);
                let value = self.part_of_object(
                    Memory::Value,
                    &record,
                    "i64",
                    FIELDS + 8 * *index as usize,
                );
                (to, self.number_in(&value))
            }
            Op::Load { to, address } | Op::Peek { to, address } => {
                let address = self.pointer(*address);
                let value = self.load_word(&address);
                (to, self.number_in(&value))
            }
            Op::Item { to, collection, index, is_peek: true, .. } => {
                let value = self.peek_item(*collection, *index);
                (to, self.number_in(&value))
            }
            _ => return false,
        };
        self.store_float(*to, &number);
        true
    }

    fn int_to_float(&mut self, native: Native, slot: Slot) -> String {
        let word = self.load(slot);
        let (slow, done) = (self.block(), self.block());
        self.expect_small(&[(&word, slot)], &slow);
        let int = self.value(&format!("ashr i64 {word}, 1"));
        let fast = self.value(&format!("sitofp i64 {int} to double"));
        let fast_end = self.current.clone();
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        let object = self.native(native, &[word]);
        let number = self.number_in(&object);
        self.release(&object);
        let slow_end = self.current.clone();
        self.line(&format!("br label %{done}"));
        self.start(&done);
        self.value(&format!("phi double [ {fast}, %{fast_end} ], [ {number}, %{slow_end} ]"))
    }

    /// The second number when it comes before the first one in this order, or is NaN.
    fn first_float(&mut self, order: &str, left: Slot, right: Slot) -> String {
        let (left, right) = (self.float(left.into()), self.float(right.into()));
        let is_before = self.value(&format!("fcmp {order} double {right}, {left}"));
        let is_nan = self.value(&format!("fcmp uno double {right}, {right}"));
        let is_right = self.value(&format!("or i1 {is_before}, {is_nan}"));
        self.value(&format!("select i1 {is_right}, double {right}, double {left}"))
    }

    /// The nearest int of a float in one direction. The runtime makes the big ones.
    fn rounded(&mut self, operation: Direct, native: Native, to: Slot, slot: Slot) -> String {
        let number = self.float(slot.into());
        let (slow, done) = (self.block(), self.block());
        let size = self.value(&format!("call double @llvm.fabs.f64(double {number})"));
        let is_small =
            self.value(&format!("fcmp olt double {size}, 0x{:016X}", 2f64.powi(61).to_bits()));
        self.expect(&is_small, &slow);
        // The part before the point, and the exact rest.
        let whole = self.value(&format!("fptosi double {number} to i64"));
        let start = self.value(&format!("sitofp i64 {whole} to double"));
        let rest = self.value(&format!("fsub double {number}, {start}"));
        let steps: &[_] = match operation {
            Direct::Floor => &[("sub", "olt", "0.0")],
            Direct::Ceil => &[("add", "ogt", "0.0")],
            _ => &[("add", "oge", "0.5"), ("sub", "ole", "-0.5")],
        };
        let mut int = whole;
        for (step, order, limit) in steps {
            let has_step = self.value(&format!("fcmp {order} double {rest}, {limit}"));
            let one = self.value(&format!("zext i1 {has_step} to i64"));
            int = self.value(&format!("{step} i64 {int}, {one}"));
        }
        let fast = self.small_int(&int);
        let fast_end = self.current.clone();
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        let value = self.value(&format!("call i64 @float(ptr %t, double {number})"));
        let result = self.native(native, &[value]);
        self.join(to, (&fast, &fast_end), &result, &done)
    }

    fn load_float(&mut self, slot: Slot) -> String {
        self.value(&format!("load double, ptr %s{}", slot.0))
    }

    fn store_float(&mut self, slot: Slot, number: &str) {
        self.line(&format!("store double {number}, ptr %s{}", slot.0));
    }

    /// The number of a value that is a float.
    fn number_in(&mut self, value: &str) -> String {
        self.value(&format!("call double @number(i64 {value})"))
    }

    /// The number of an operand.
    fn float(&mut self, operand: Operand) -> String {
        if self.floats.contains(operand.slot) {
            return self.load_float(operand.slot);
        }
        let value = self.load(operand.slot);
        let number = self.number_in(&value);
        if !operand.is_kept {
            self.line(&format!("call void @release_number(ptr %t, i64 {value})"));
        }
        number
    }

    /// Puts the result of an operation on floats in a slot.
    fn end_float(&mut self, to: Slot, number: &str) {
        if self.floats.contains(to) {
            return self.store_float(to, number);
        }
        let value = self.value(&format!("call i64 @float(ptr %t, double {number})"));
        self.store(to, &value);
    }

    /// The value of an `i1`.
    fn bool(&mut self, condition: &str) -> String {
        let (yes, no) = (Value::TRUE.into_word(), Value::FALSE.into_word());
        self.value(&format!("select i1 {condition}, i64 {yes}, i64 {no}"))
    }

    /// `==` and `!=`: an object is never equal to a word that is no object, so only two objects need
    /// the runtime, and the two zeros, which are equal.
    fn equality(&mut self, operator: BinaryOp, first: Operand, second: Operand) -> String {
        let (left, right) = (&self.load(first.slot), &self.load(second.slot));
        let compare = if operator == BinaryOp::Eq { "eq" } else { "ne" };
        if self.small.contains(first.slot) && self.small.contains(second.slot) {
            let same = self.value(&format!("icmp {compare} i64 {left}, {right}"));
            return self.bool(&same);
        }
        let operands = [(left, first), (right, second)];
        let (words, objects, done) = (self.block(), self.block(), self.block());
        let either = self.value(&format!("or i64 {left}, {right}"));
        let bits = self.value(&format!("and i64 {either}, 3"));
        let has_word = self.value(&format!("icmp ne i64 {bits}, 0"));
        // The words of the two zeros: bit 63 and bit 1, and bit 3 for the sign.
        let shifted = self.value(&format!("shl i64 {right}, 1"));
        let unsigned = self.value(&format!("and i64 {shifted}, -17"));
        let is_other = self.value(&format!("icmp ne i64 {unsigned}, 4"));
        let is_fast = self.value(&format!("and i1 {has_word}, {is_other}"));
        self.branch(&is_fast, &words, &objects);
        self.start(&words);
        let same = self.value(&format!("icmp {compare} i64 {left}, {right}"));
        let fast = self.bool(&same);
        for (word, operand) in operands {
            if !operand.is_kept {
                self.release(word);
            }
        }
        self.line(&format!("br label %{done}"));
        self.start(&objects);
        self.retain_kept(operands);
        let slow = self.entry(operation(operator), "i64", &format!("i64 {left}, i64 {right}"));
        let objects = self.current.clone();
        self.line(&format!("br label %{done}"));
        self.start(&done);
        self.value(&format!("phi i64 [ {fast}, %{words} ], [ {slow}, %{objects} ]"))
    }

    /// Compares with a literal of at most 16 bytes: first the length, then all bytes as integers.
    fn is_literal(&mut self, word: &str, bytes: &[u8]) -> String {
        let layout = bytes_layout();
        let length = self.part_of_object(Memory::Header, word, "i64", layout.length);
        let same_length = self.value(&format!("icmp eq i64 {length}, {}", bytes.len()));
        if bytes.is_empty() {
            return same_length;
        }
        let (contents, done) = (self.block(), self.block());
        let before = self.current.clone();
        self.branch(&same_length, &contents, &done);
        self.start(&contents);
        let items = self.part_of_object(Memory::Header, word, "ptr", layout.items);
        // Two integers can have bytes in common.
        let size = bytes.len().min(8);
        let mut same = self.same_integer(&items, 0, &bytes[..size]);
        if bytes.len() > size {
            let start = bytes.len() - size;
            let end = self.same_integer(&items, start, &bytes[start..]);
            same = self.value(&format!("and i1 {same}, {end}"));
        }
        self.line(&format!("br label %{done}"));
        self.start(&done);
        self.value(&format!("phi i1 [ false, %{before} ], [ {same}, %{contents} ]"))
    }

    fn same_integer(&mut self, items: &str, start: usize, bytes: &[u8]) -> String {
        let bits = 8 * bytes.len();
        let expected =
            bytes.iter().rev().fold(0, |number: u64, byte| number << 8 | u64::from(*byte));
        let place = self.value(&format!("getelementptr i8, ptr {items}, i64 {start}"));
        let tag = self.module.debug.tag(Memory::Byte);
        let found = self.value(&format!("load i{bits}, ptr {place}, align 1{tag}"));
        self.value(&format!("icmp eq i{bits} {found}, {expected}"))
    }

    /// `==` and `!=` for two texts or two byte sequences.
    fn byte_equality(&mut self, operator: BinaryOp, first: Operand, second: Operand) -> String {
        let literal = |slot| self.literals.get(slot).cloned();
        let (mut result, operands) = if let Some(text) = literal(&second.slot) {
            let left = self.load(first.slot);
            (self.is_literal(&left, &text), vec![(left, first)])
        } else if let Some(text) = literal(&first.slot) {
            let right = self.load(second.slot);
            (self.is_literal(&right, &text), vec![(right, second)])
        } else {
            let (left, right) = (self.load(first.slot), self.load(second.slot));
            let call = format!("call i1 @same_text(ptr %t, i64 {left}, i64 {right})");
            (self.value(&call), vec![(left, first), (right, second)])
        };
        if operator == BinaryOp::NotEq {
            result = self.value(&format!("xor i1 {result}, true"));
        }
        for (word, operand) in operands {
            if !operand.is_kept {
                self.release(&word);
            }
        }
        self.bool(&result)
    }

    /// Small ints are handled here, everything else in the runtime.
    fn compare_bound(
        &mut self,
        value: Operand,
        operator: BinaryOp,
        bound: &str,
        fast: &str,
        to: Slot,
    ) -> String {
        if self.small.contains(value.slot) {
            return fast.into();
        }
        let left = self.load(value.slot);
        let (slow, done) = (self.block(), self.block());
        self.expect_small(&[(&left, value.slot)], &slow);
        let end = self.current.clone();
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        let right = self.constant(Target::Constant(Constant::Number(bound.into())));
        if value.is_kept {
            self.retain_word("retain", &left);
        }
        let result = self.entry(operation(operator), "i64", &format!("i64 {left}, i64 {right}"));
        self.join(to, (fast, &end), &result, &done)
    }

    fn binary(
        &mut self,
        (operator, kind): (BinaryOp, Operands),
        to: Slot,
        first: Operand,
        second: Operand,
    ) -> String {
        if matches!(operator, BinaryOp::Eq | BinaryOp::NotEq) {
            return self.equality(operator, first, second);
        }
        let entry = operation(operator);
        let (left, right) = (&self.load(first.slot), &self.load(second.slot));
        let operands = [(left, first), (right, second)];
        let slow_args = format!("i64 {left}, i64 {right}");
        let compare = match operator {
            BinaryOp::Less => "slt",
            BinaryOp::LessEq => "sle",
            BinaryOp::Greater => "sgt",
            BinaryOp::GreaterEq => "sge",
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Rem => "",
            _ => {
                self.retain_kept(operands);
                return self.entry(entry, "i64", &slow_args);
            }
        };
        let (slow, done) = (self.block(), self.block());
        self.expect_small(&operands.map(|(word, operand)| (word.as_str(), operand.slot)), &slow);
        let fast = if compare.is_empty() {
            self.arithmetic(operator, to, (left, right), &slow)
        } else {
            let result = self.value(&format!("icmp {compare} i64 {left}, {right}"));
            self.bool(&result)
        };
        let end = self.block();
        self.line(&format!("br label %{end}"));
        self.start(&end);
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        self.retain_kept(operands);
        let result = if self.has_floats() && kind == Operands::Ints && operator != BinaryOp::Rem {
            let name = rare(entry);
            self.value(&format!("call preserve_allcc i64 {name}(ptr %t, {slow_args})"))
        } else {
            self.entry(entry, "i64", &slow_args)
        };
        self.join(to, (&fast, &end), &result, &done)
    }

    /// Ends the slow path of an operation, whose fast path ended in a block with a word. For a slot with
    /// a small int, the slow path nearly always has a big one, so it continues in the general version.
    /// Then the fast version has no call there, and no second test of the result.
    fn join(&mut self, to: Slot, (fast, end): (&str, &str), slow: &str, done: &str) -> String {
        if self.small.contains(to) {
            self.store(to, slow);
            let next = self.position + 1;
            self.line(&format!("br label %G{next}"));
            self.exits.insert(next);
            self.start(done);
            return fast.to_string();
        }
        let last = self.current.clone();
        self.line(&format!("br label %{done}"));
        self.start(done);
        self.value(&format!("phi i64 [ {fast}, %{end} ], [ {slow}, %{last} ]"))
    }

    /// The runtime ends the reference to each argument, so a value that stays needs one more.
    fn retain_kept(&mut self, operands: [(&String, Operand); 2]) {
        for (word, operand) in operands {
            if operand.is_kept && !self.small.contains(operand.slot) {
                self.retain_word("retain", word);
            }
        }
    }

    fn item(&mut self, is_list: bool, to: Slot, collection: Operand, index: Operand) -> String {
        let (list, position) = (self.load(collection.slot), self.load(index.slot));
        let (slow, done) = (self.block(), self.block());
        let item = self.find_item(is_list, &list, (&position, index.slot), &slow);
        let fast = self.load_word(&item);
        if self.small.contains(to) {
            let is_small = self.value(&format!("trunc i64 {fast} to i1"));
            self.expect(&is_small, &slow);
        } else {
            self.retain(&fast, to);
        }
        if !collection.is_kept {
            self.release(&list);
        }
        let found = self.current.clone();
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        self.retain_kept([(&list, collection), (&position, index)]);
        let result = self.call_with_area(Entry::Index, &[list, position]);
        self.join(to, (&fast, &found), &result, &done)
    }

    /// The item of a list, without a reference of its own. When there is no such item, the runtime panics.
    fn peek_item(&mut self, list: Operand, index: Operand) -> String {
        let (words, slow) = ([self.load(list.slot), self.load(index.slot)], self.block());
        let item = self.find_item(true, &words[0], (&words[1], index.slot), &slow);
        let (value, done) = (self.load_word(&item), self.block());
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        self.retain_kept([(&words[0], list), (&words[1], index)]);
        self.call_with_area(Entry::Index, &words);
        self.line("unreachable");
        self.start(&done);
        value
    }

    /// The address of an item. Continues at `slow` in all cases except a list that has the item.
    fn find_item(
        &mut self,
        is_list: bool,
        list: &str,
        (index, position): (&str, Slot),
        slow: &str,
    ) -> String {
        if !is_list {
            let bits = self.value(&format!("and i64 {list}, 3"));
            let is_object = self.value(&format!("icmp eq i64 {bits}, 0"));
            self.expect(&is_object, slow);
            let kind = self.part_of_object(Memory::Header, list, "i32", TYPE);
            let is_list = self.value(&format!("icmp eq i32 {kind}, {LIST}"));
            self.expect(&is_list, slow);
        }
        self.address_inside(list, ("i64", list_layout()), (index, position), slow)
    }

    /// The address of an item in the memory of a list or of `bytes`. Continues at `slow` when there is
    /// no such item.
    fn address_inside(
        &mut self,
        collection: &str,
        (ty, layout): (&str, VecLayout),
        (index, position): (&str, Slot),
        slow: &str,
    ) -> String {
        self.expect_small(&[(index, position)], slow);
        let index = self.value(&format!("ashr i64 {index}, 1"));
        let length = self.part_of_object(Memory::Header, collection, "i64", layout.length);
        // A negative index is a large number here.
        let is_inside = self.value(&format!("icmp ult i64 {index}, {length}"));
        self.expect(&is_inside, slow);
        let items = self.part_of_object(Memory::Header, collection, "ptr", layout.items);
        self.value(&format!("getelementptr {ty}, ptr {items}, i64 {index}"))
    }

    fn byte_address(&mut self, data: &str, index: (&str, Slot), slow: &str) -> String {
        self.address_inside(data, ("i8", bytes_layout()), index, slow)
    }

    /// One item of `bytes`. When there is no such item, the runtime panics.
    fn byte(&mut self, data: Operand, index: Operand) -> String {
        let (words, slow) = ([self.load(data.slot), self.load(index.slot)], self.block());
        let place = self.byte_address(&words[0], (&words[1], index.slot), &slow);
        let tag = self.module.debug.tag(Memory::Byte);
        let byte = self.value(&format!("load i8, ptr {place}{tag}"));
        let byte = self.value(&format!("zext i8 {byte} to i64"));
        let value = self.small_int(&byte);
        if !data.is_kept {
            self.release(&words[0]);
        }
        let done = self.block();
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        self.retain_kept([(&words[0], data), (&words[1], index)]);
        self.call_with_area(Entry::Index, &words);
        self.line("unreachable");
        self.start(&done);
        value
    }

    /// `push` of a list or of `bytes` that has space for one more item. The runtime makes space, copies
    /// a shared value, and panics for a wrong byte.
    fn push(&mut self, items: Items, native: Native, words: &[String], args: &[Slot]) -> String {
        let [address, item] = words else { unreachable!("`push` has two arguments") };
        let (slow, done) = (self.block(), self.block());
        let variable = self.value(&format!("inttoptr i64 {address} to ptr"));
        let object = self.load_word(&variable);
        let (layout, ty, memory, item) = if items == Items::Bytes {
            let byte = self.small_byte((item, args[1]), &slow);
            (bytes_layout(), "i8", Memory::Byte, byte)
        } else {
            (list_layout(), "i64", Memory::Value, item.clone())
        };
        let is_own = self.is_own(&object);
        self.expect(&is_own, &slow);
        let length = self.part_of_object(Memory::Header, &object, "i64", layout.length);
        let capacity = self.part_of_object(Memory::Header, &object, "i64", layout.capacity);
        let has_space = self.value(&format!("icmp ult i64 {length}, {capacity}"));
        self.expect(&has_space, &slow);
        let first = self.part_of_object(Memory::Header, &object, "ptr", layout.items);
        let place = self.value(&format!("getelementptr {ty}, ptr {first}, i64 {length}"));
        let tag = self.module.debug.tag(memory);
        self.line(&format!("store {ty} {item}, ptr {place}{tag}"));
        let longer = self.value(&format!("add i64 {length}, 1"));
        let object = self.value(&format!("inttoptr i64 {object} to ptr"));
        let place = self.value(&format!("getelementptr i8, ptr {object}, i64 {}", layout.length));
        let tag = self.module.debug.tag(Memory::Header);
        self.line(&format!("store i64 {longer}, ptr {place}{tag}"));
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        self.native(native, words);
        self.line(&format!("br label %{done}"));
        self.start(&done);
        UNIT.to_string()
    }

    /// `Helper::Pop`. The runtime copies a shared list, and answers for an empty one.
    fn pop(&mut self, words: &[String]) -> String {
        let (slow, done) = (self.block(), self.block());
        let variable = self.value(&format!("inttoptr i64 {} to ptr", words[0]));
        let object = self.load_word(&variable);
        let is_own = self.is_own(&object);
        self.expect(&is_own, &slow);
        let layout = list_layout();
        let length = self.part_of_object(Memory::Header, &object, "i64", layout.length);
        let has_item = self.value(&format!("icmp ne i64 {length}, 0"));
        self.expect(&has_item, &slow);
        let shorter = self.value(&format!("sub i64 {length}, 1"));
        let first = self.part_of_object(Memory::Header, &object, "ptr", layout.items);
        let place = self.value(&format!("getelementptr i64, ptr {first}, i64 {shorter}"));
        let tag = self.module.debug.tag(Memory::Value);
        let item = self.value(&format!("load i64, ptr {place}{tag}"));
        let object = self.value(&format!("inttoptr i64 {object} to ptr"));
        let place = self.value(&format!("getelementptr i8, ptr {object}, i64 {}", layout.length));
        let tag = self.module.debug.tag(Memory::Header);
        self.line(&format!("store i64 {shorter}, ptr {place}{tag}"));
        let fast = self.current.clone();
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        let other = self.call_with_area(Entry::Pop, words);
        let last = self.current.clone();
        self.line(&format!("br label %{done}"));
        self.start(&done);
        self.value(&format!("phi i64 [ {item}, %{fast} ], [ {other}, %{last} ]"))
    }

    /// The byte of a value. Continues at `slow` when the value is not from 0 to 255.
    fn small_byte(&mut self, value: (&str, Slot), slow: &str) -> String {
        self.expect_small(&[value], slow);
        let byte = self.value(&format!("ashr i64 {}, 1", value.0));
        let is_byte = self.value(&format!("icmp ult i64 {byte}, 256"));
        self.expect(&is_byte, slow);
        self.value(&format!("trunc i64 {byte} to i8"))
    }

    /// `Helper::SetByte`. The runtime copies shared `bytes`, and panics for a wrong index or value.
    fn set_byte(&mut self, words: &[String], args: &[Slot]) -> String {
        let [address, index, value] = words else { unreachable!("the helper has three arguments") };
        let (slow, done) = (self.block(), self.block());
        let variable = self.value(&format!("inttoptr i64 {address} to ptr"));
        let data = self.load_word(&variable);
        let place = self.byte_address(&data, (index, args[1]), &slow);
        let byte = self.small_byte((value, args[2]), &slow);
        let is_own = self.is_own(&data);
        self.expect(&is_own, &slow);
        let tag = self.module.debug.tag(Memory::Byte);
        self.line(&format!("store i8 {byte}, ptr {place}{tag}"));
        self.line(&format!("br label %{done}"));
        self.start(&slow);
        self.call_with_area(Entry::SetByte, words);
        self.line(&format!("br label %{done}"));
        self.start(&done);
        UNIT.to_string()
    }

    /// Whether this object has only one reference, so that it can change.
    fn is_own(&mut self, object: &str) -> String {
        let count = self.part_of_object(Memory::Count, object, "i64", 0);
        self.value(&format!("icmp eq i64 {count}, 1"))
    }

    /// Continues at `slow` when a word is not a small int.
    fn expect_small(&mut self, words: &[(&str, Slot)], slow: &str) {
        for (word, slot) in words {
            if !self.small.contains(*slot) {
                let is_small = self.value(&format!("trunc i64 {word} to i1"));
                self.expect(&is_small, slow);
            }
        }
    }

    /// Continues here in the usual case. The side of a choice only keeps the condition.
    fn expect(&mut self, condition: &str, otherwise: &str) {
        if let Some(conditions) = &mut self.conditions {
            return conditions.push(condition.to_string());
        }
        let next = self.block();
        self.line(&format!(
            "br i1 {condition}, label %{next}, label %{otherwise}, \
             !prof !{{!\"branch_weights\", i32 1000, i32 1}}"
        ));
        self.start(&next);
    }

    /// The quotient, rounded down, and the remainder of two small ints. Continues at `slow` when the
    /// divisor is not positive.
    fn floor_division(&mut self, left: &str, right: &str, slow: &str) -> (String, String) {
        let is_positive = self.value(&format!("icmp sgt i64 {right}, 1"));
        self.expect(&is_positive, slow);
        let left = self.value(&format!("ashr i64 {left}, 1"));
        // LLVM does not find this form of a division by a power of two.
        let divisor = right.parse::<i64>().map_or(0, |word| word >> 1);
        if divisor.cast_unsigned().is_power_of_two() {
            let shift = divisor.trailing_zeros();
            let quotient = self.value(&format!("ashr i64 {left}, {shift}"));
            let rest = self.value(&format!("and i64 {left}, {}", divisor - 1));
            return (self.small_int(&quotient), self.small_int(&rest));
        }
        let right = self.value(&format!("ashr i64 {right}, 1"));
        let quotient = self.value(&format!("sdiv i64 {left}, {right}"));
        let rest = self.value(&format!("srem i64 {left}, {right}"));
        let is_below = self.value(&format!("icmp slt i64 {rest}, 0"));
        let one_less = self.value(&format!("sub i64 {quotient}, 1"));
        let one_more = self.value(&format!("add i64 {rest}, {right}"));
        let quotient = self.value(&format!("select i1 {is_below}, i64 {one_less}, i64 {quotient}"));
        let rest = self.value(&format!("select i1 {is_below}, i64 {one_more}, i64 {rest}"));
        (self.small_int(&quotient), self.small_int(&rest))
    }

    /// The word of a number that fits in the small form.
    fn small_int(&mut self, number: &str) -> String {
        let double = self.value(&format!("shl i64 {number}, 1"));
        self.value(&format!("or i64 {double}, 1"))
    }

    /// The product of a small int and a positive constant. The test is on the int and not on the
    /// product, so the processor can continue with the product before the test is complete.
    fn multiple(&mut self, word: &str, factor: i64, slow: &str) -> String {
        if factor == 1 {
            return word.to_owned();
        }
        let (smallest, largest) = ((i64::MIN >> 1) / factor, (i64::MAX >> 1) / factor);
        let distance = self.value(&format!("sub i64 {word}, {}", 2 * smallest + 1));
        let fits = self.value(&format!("icmp ule i64 {distance}, {}", 2 * (largest - smallest)));
        self.expect(&fits, slow);
        let product = self.value(&format!("mul i64 {word}, {factor}"));
        self.value(&format!("sub i64 {product}, {}", factor - 1))
    }

    /// Words are odd, so the first one that is too large is `i64::MAX - even + 2`. LLVM can prove that
    /// a word below another one is not `i64::MAX`, and then `i + 1` in a loop needs no test.
    fn sum_with_constant(&mut self, word: &str, even: i64, slow: &str) -> String {
        let fits = self.value(&format!("icmp slt i64 {word}, {}", i64::MAX - (even - 2)));
        self.expect(&fits, slow);
        self.value(&format!("add i64 {word}, {even}"))
    }

    /// A small int with the 63 lowest bits of the result.
    fn lowest_bits(&mut self, operator: BinaryOp, left: &str, right: &str) -> String {
        if operator == BinaryOp::Mul {
            let even = self.value(&format!("sub i64 {left}, 1"));
            let factor = self.value(&format!("ashr i64 {right}, 1"));
            let product = self.value(&format!("mul i64 {even}, {factor}"));
            return self.value(&format!("or i64 {product}, 1"));
        }
        let name = if operator == BinaryOp::Add { "add" } else { "sub" };
        let even = self.value(&format!("sub i64 {right}, 1"));
        self.value(&format!("{name} i64 {left}, {even}"))
    }

    /// The word of a small int `n` is `2n + 1`. A sum or difference with the even `2n` of the right
    /// side is a word again, and it overflows only when the result is not small.
    fn arithmetic(
        &mut self,
        operator: BinaryOp,
        to: Slot,
        (left, right): (&str, &str),
        slow: &str,
    ) -> String {
        if operator != BinaryOp::Rem && self.masked.contains(to) {
            return self.lowest_bits(operator, left, right);
        }
        if operator == BinaryOp::Mul {
            for (word, factor) in [(left, right), (right, left)] {
                if let Ok(factor @ 3..) = factor.parse::<i64>() {
                    return self.multiple(word, factor >> 1, slow);
                }
            }
        }
        if operator == BinaryOp::Add
            && let Ok(word @ 3..) = right.parse::<i64>()
        {
            return self.sum_with_constant(left, word - 1, slow);
        }
        let (name, left, right) = match operator {
            BinaryOp::Rem => return self.floor_division(left, right, slow).1,
            BinaryOp::Mul => (
                "smul",
                self.value(&format!("sub i64 {left}, 1")),
                self.value(&format!("ashr i64 {right}, 1")),
            ),
            _ => {
                let name = if operator == BinaryOp::Add { "sadd" } else { "ssub" };
                (name, left.to_string(), self.value(&format!("sub i64 {right}, 1")))
            }
        };
        let args = format!("i64 {left}, i64 {right}");
        let pair =
            self.value(&format!("call {{ i64, i1 }} @llvm.{name}.with.overflow.i64({args})"));
        let overflows = self.value(&format!("extractvalue {{ i64, i1 }} {pair}, 1"));
        let fits = self.value(&format!("xor i1 {overflows}, true"));
        self.expect(&fits, slow);
        let result = self.value(&format!("extractvalue {{ i64, i1 }} {pair}, 0"));
        if operator == BinaryOp::Mul { self.value(&format!("or i64 {result}, 1")) } else { result }
    }
}

/// The words that an operation puts in the argument area.
fn outgoing(op: &Op) -> usize {
    match op {
        Op::Call { args, .. } => args.len() + 1,
        Op::Record { fields: slots, .. } | Op::Closure { captures: slots, .. } => slots.len(),
        Op::Item { .. } => 2,
        Op::Err { .. } => 1,
        _ => 0,
    }
}

/// The jumps back to the start of a large loop that is in no other loop, such as the loop of an
/// interpreter. LLVM improves a small loop much more when nothing else enters it: with a way back
/// from the general version, a product of matrices took 20% more instructions.
fn large_loops(loops: &[(usize, usize)]) -> Vec<usize> {
    loops.iter().filter(|(start, end)| end - start >= LARGE_LOOP).map(|(_, end)| *end).collect()
}

fn outer_loops(function: &Function) -> Vec<(usize, usize)> {
    let mut labels = HashMap::default();
    let mut loops: Vec<(usize, usize)> = Vec::new();
    for (index, op) in function.code.iter().enumerate() {
        match op {
            Op::Label(label) => _ = labels.insert(*label, index),
            Op::Jump(label) => {
                if let Some(start) = labels.get(label) {
                    loops.retain(|(inner, _)| inner <= start);
                    loops.push((*start, index));
                }
            }
            _ => {}
        }
    }
    loops
}

fn result_type(function: &Function) -> String {
    if function.results == 1 { "i64".into() } else { words_type(function.results) }
}

fn words_type(count: u32) -> String {
    format!("{{ {} }}", vec!["i64"; count as usize].join(", "))
}

fn can_recurse(op: &Op) -> bool {
    let Op::Call { callee, .. } = op else { return false };
    matches!(callee, Callee::Function(_) | Callee::Value | Callee::Trait { .. })
}
