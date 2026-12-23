//! Puts compiled code in memory, connects it to the runtime, and runs it.

use crate::analysis::Analysis;
use crate::ast::ItemKind;
use crate::check::BodyId;
use crate::ir::{Callee, FunctionId, Native};
use crate::lower::{Context, lower};
use crate::machine::{Code, Target, emit, emit_native_wrapper};
use crate::program::{Program, map_parallel};
use crate::resolve::{ItemId, Meaning};
use crate::signature::{Signature, TypeBody, VariantFields};
use crate::standard::PRELUDE;
use crate::trace::Trace;
use crate::types::Type;
use osso_runtime::code::{self, Panic, Tables};
use osso_runtime::native;
use osso_runtime::operations::{Hook, TypeInfo, VariantInfo, set_hooks, set_types};
use osso_runtime::value::{TypeId, Value};
use std::collections::HashMap;

/// The stack of the main thread of a program. The system gives memory only for used pages.
const STACK: usize = 1 << 30;

pub enum Outcome {
    Done,
    /// `main` returned this error.
    Failed(String),
    Panicked(Panic),
}

/// Compiles a program and runs `main` of the module `name`. A process can do this once, because
/// the runtime tables are global.
pub fn run(program: &Program, analysis: &Analysis, name: &str) -> Result<Outcome, String> {
    let main = find_main(program, analysis, name)?;
    let context = Context::new(program, analysis);
    let codes: Vec<Vec<Code>> = map_parallel(&analysis.bodies, |(id, body)| {
        lower(&context, *id, body).iter().map(emit).collect()
    });
    let codes: Vec<Code> = codes.into_iter().flatten().collect();
    let addresses = Linker::new(program, analysis, &context).link(codes)?;
    let entry = addresses[&FunctionId::Body(main)];
    Ok(run_main(entry))
}

fn find_main(program: &Program, analysis: &Analysis, name: &str) -> Result<BodyId, String> {
    let module = program.find(name).ok_or_else(|| format!("there is no module `{name}`"))?;
    let item = match analysis.resolved.scopes[module.0 as usize].get("main") {
        Some(Meaning::Item(item)) if item.module == module => item,
        _ => return Err(format!("the module `{name}` has no function `main`")),
    };
    let Signature::Function(signature) = analysis.signatures.get(item) else {
        return Err("`main` is not a function".into());
    };
    let value = match &signature.result {
        Type::Fallible { value, .. } => value,
        value => value,
    };
    if !signature.params.is_empty() || !signature.generics.is_empty() || *value != Type::unit() {
        return Err("`main` takes no parameters and returns nothing, or `() ! Error`".into());
    }
    Ok(BodyId { item, method: None })
}

fn run_main(entry: usize) -> Outcome {
    let work = move || {
        code::run(STACK - (64 << 10), || {
            let result = code::call(entry, Vec::new());
            if result.is_err() {
                let error = osso_runtime::operations::show(&result.fields()[0]);
                return Outcome::Failed(error);
            }
            Outcome::Done
        })
    };
    let thread = std::thread::Builder::new().name("main".into()).stack_size(STACK).spawn(work);
    match thread.expect("the system can start a thread").join() {
        Ok(outcome) => outcome,
        Err(payload) => match payload.downcast::<Panic>() {
            Ok(panic) => Outcome::Panicked(*panic),
            Err(other) => std::panic::resume_unwind(other),
        },
    }
}

struct Linker<'a> {
    program: &'a Program,
    analysis: &'a Analysis,
    context: &'a Context<'a>,
    types: HashMap<ItemId, TypeId>,
    /// The numbers of trait methods, in the order of their first use.
    methods: HashMap<(ItemId, u32), u32>,
    constants: Vec<code::Constant>,
}

impl<'a> Linker<'a> {
    fn new(program: &'a Program, analysis: &'a Analysis, context: &'a Context<'a>) -> Self {
        let mut linker = Self {
            program,
            analysis,
            context,
            types: HashMap::new(),
            methods: HashMap::new(),
            constants: Vec::new(),
        };
        set_types(linker.number_types());
        linker
    }

    /// Gives each struct and enum a number and returns what the runtime needs to show them.
    fn number_types(&mut self) -> Vec<TypeInfo> {
        let mut infos = Vec::new();
        for module in self.program.ids() {
            let is_prelude = self.program.module(module).source.name == PRELUDE;
            for index in 0..self.program.module(module).tree.items.len() as u32 {
                let item = ItemId { module, index };
                let Some(signature) = self.analysis.signatures.of_type(item) else { continue };
                let builtin = if is_prelude { builtin_type(&signature.name) } else { None };
                if let Some(ty) = builtin {
                    self.types.insert(item, ty);
                    continue;
                }
                let names = |fields: &[crate::signature::FieldSignature]| {
                    Some(fields.iter().map(|field| field.name.to_string()).collect())
                };
                let name = signature.name.to_string();
                let (is_enum, variants) = match &signature.body {
                    TypeBody::Trait => continue,
                    TypeBody::Struct(fields) => {
                        (false, vec![VariantInfo { name: name.clone(), fields: names(fields) }])
                    }
                    TypeBody::Enum(variants) => {
                        let variant = |(name, fields): &(Box<str>, VariantFields)| VariantInfo {
                            name: name.to_string(),
                            fields: match fields {
                                VariantFields::Record(fields) => names(fields),
                                _ => None,
                            },
                        };
                        (true, variants.iter().map(variant).collect())
                    }
                };
                let number = TypeId::FIRST_DECLARED.0 + infos.len() as u32;
                self.types.insert(item, TypeId(number));
                let module = self.program.module(module).source.name.clone();
                infos.push(TypeInfo { module, name, is_enum, variants });
            }
        }
        infos
    }

    fn link(mut self, mut codes: Vec<Code>) -> Result<HashMap<FunctionId, usize>, String> {
        let implementations = self.context.implementations();
        // Trait methods that the runtime implements need code with the compiled convention.
        let mut wrappers = Vec::new();
        for (_, _, _, callee) in &implementations {
            if let Callee::Native(native) = callee
                && !wrappers.iter().any(|(known, _)| known == native)
            {
                let count = self.native_params(*native);
                wrappers.push((*native, emit_native_wrapper(self.native(*native)?, count)));
            }
        }
        let align = |size: usize| size.next_multiple_of(16);
        let sizes = codes.iter().map(|code| code.bytes.len());
        let sizes = sizes.chain(wrappers.iter().map(|(_, bytes)| bytes.len()));
        let memory = Memory::new(sizes.map(align).sum())?;
        let mut at = memory.address;
        let mut addresses = HashMap::with_capacity(codes.len());
        let mut trace = Trace::new(self.program);
        for code in &mut codes {
            addresses.insert(code.id, at);
            trace.add(code, at, &self.analysis.signatures);
            at += align(code.bytes.len());
        }
        code::set_tracer(Box::new(move |frames| trace.describe(frames)));
        let mut natives = HashMap::new();
        for (native, bytes) in &wrappers {
            memory.write(at, bytes);
            natives.insert(*native, at);
            at += align(bytes.len());
        }
        for code in codes {
            let mut bytes = code.bytes;
            for fixup in code.fixups {
                let word = self.word(fixup.target, &addresses)?;
                bytes[fixup.at..fixup.at + 8].copy_from_slice(&word.to_le_bytes());
            }
            memory.write(addresses[&code.id], &bytes);
        }
        memory.finish()?;
        self.set_tables(&implementations, |callee| match callee {
            Callee::Function(id) => addresses[id],
            Callee::Native(native) => natives[native],
            _ => unreachable!("an implementation is a known function"),
        });
        Ok(addresses)
    }

    fn word(
        &mut self,
        target: Target,
        addresses: &HashMap<FunctionId, usize>,
    ) -> Result<u64, String> {
        Ok(match target {
            Target::Function(id) => addresses[&id] as u64,
            Target::Type(item) => self.types[&item].0.into(),
            Target::Tag(item, variant) => Value::tag(self.types[&item], variant).into_word(),
            Target::Constant(constant) => {
                self.constants.push(constant);
                self.constants.len() as u64 - 1
            }
            Target::Method(item, method) => self.method_number(item, method).into(),
            Target::Native(native) => self.native(native)? as u64,
        })
    }

    fn method_number(&mut self, item: ItemId, method: u32) -> u32 {
        let next = self.methods.len() as u32;
        *self.methods.entry((item, method)).or_insert(next)
    }

    /// The address of a runtime function, from its path in `std`.
    fn native(&self, native: Native) -> Result<usize, String> {
        let (module, name) = native_name(self.program, self.analysis, native);
        let found = native::find(&module, &name);
        found
            .map(|function| function as *const () as usize)
            .ok_or_else(|| format!("the runtime has no `{module}::{name}`"))
    }

    fn native_params(&self, native: Native) -> usize {
        let signature = match (self.analysis.signatures.get(native.item), native.method) {
            (Signature::Function(signature), _) => signature,
            (Signature::Type(signature), Some(method)) => &signature.methods[method as usize],
            _ => unreachable!("a runtime function is a function or a method"),
        };
        usize::from(signature.receiver.is_some()) + signature.params.len()
    }

    fn set_tables(
        mut self,
        implementations: &[(ItemId, u32, Type, Callee)],
        address: impl Fn(&Callee) -> usize,
    ) {
        let mut methods = HashMap::new();
        let mut hooks = HashMap::new();
        for (item, method, implementer, callee) in implementations {
            let Type::Named(named) = implementer else { continue };
            let ty = self.types[&named.item];
            let number = self.method_number(*item, *method);
            methods.insert((ty, number), address(callee));
            // An integral num looks like an int.
            if ty == TypeId::RATIO {
                methods.entry((TypeId::INT, number)).or_insert_with(|| address(callee));
            }
            if let Callee::Function(_) = callee
                && let Some(hook) = self.hook(*item)
            {
                hooks.insert((ty, hook), address(callee));
            }
        }
        // `show` works on every type, so all types without their own one share the runtime's.
        set_hooks(hooks);
        code::set_tables(Tables { constants: self.constants, methods });
    }

    fn hook(&self, item: ItemId) -> Option<Hook> {
        let module = self.program.module(item.module);
        match &module.tree.items[item.index as usize].kind {
            ItemKind::Trait(tree) if module.source.name == PRELUDE => match &*tree.name.text {
                "Show" => Some(Hook::Show),
                "Ord" => Some(Hook::Compare),
                _ => None,
            },
            _ => None,
        }
    }
}

/// The module and the path in it, such as `List::push`.
fn native_name(program: &Program, analysis: &Analysis, native: Native) -> (String, String) {
    let module = program.module(native.item.module).source.name.clone();
    let name = match (analysis.signatures.get(native.item), native.method) {
        (Signature::Function(signature), _) => signature.name.to_string(),
        (Signature::Type(signature), Some(method)) => {
            format!("{}::{}", signature.name, signature.methods[method as usize].name)
        }
        _ => unreachable!("a runtime function is a function or a method"),
    };
    (module, name)
}

/// The types of the prelude that have their own form at run time.
fn builtin_type(name: &str) -> Option<TypeId> {
    Some(match name {
        "bool" => TypeId::BOOL,
        "int" => TypeId::INT,
        "num" => TypeId::RATIO,
        "float" => TypeId::FLOAT,
        "str" => TypeId::STR,
        "bytes" => TypeId::BYTES,
        "Option" => TypeId::OPTION,
        "Range" => TypeId::RANGE,
        "List" => TypeId::LIST,
        "Map" => TypeId::MAP,
        "Set" => TypeId::SET,
        _ => return None,
    })
}

/// Memory for code. It stays until the process ends.
struct Memory {
    address: usize,
    size: usize,
}

unsafe extern "C" {
    /// Tells the unwinder of the C runtime about frames in a new code region.
    fn __register_frame(table: *const u8);
}

impl Memory {
    fn new(size: usize) -> Result<Self, String> {
        let size = size.max(1);
        // SAFETY: a new private mapping does not touch existing memory.
        let address = unsafe {
            let access = libc::PROT_READ | libc::PROT_WRITE;
            let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
            libc::mmap(std::ptr::null_mut(), size, access, flags, -1, 0)
        };
        if address == libc::MAP_FAILED {
            return Err(format!("no memory for code: {}", std::io::Error::last_os_error()));
        }
        Ok(Self { address: address as usize, size })
    }

    fn write(&self, address: usize, bytes: &[u8]) {
        assert!(address >= self.address && address + bytes.len() <= self.address + self.size);
        // SAFETY: the assertion keeps the copy inside the mapping, which is still writable.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), address as *mut u8, bytes.len());
        }
    }

    /// Makes the code executable and registers its frames, so that a panic can pass through them.
    fn finish(&self) -> Result<(), String> {
        // SAFETY: the mapping belongs to this struct, and nothing writes to it any more.
        let result = unsafe {
            let access = libc::PROT_READ | libc::PROT_EXEC;
            libc::mprotect(self.address as *mut libc::c_void, self.size, access)
        };
        if result != 0 {
            return Err(format!("code cannot run: {}", std::io::Error::last_os_error()));
        }
        let table: &'static [u8] = Vec::leak(self.unwind_table());
        // SAFETY: the table has the format of `.eh_frame`, ends with a zero, and is never freed.
        unsafe { __register_frame(table.as_ptr()) };
        Ok(())
    }

    /// One rule for the whole region: the frame is at `rbp`, below the return address. It holds at
    /// every call, and a panic starts only in calls.
    fn unwind_table(&self) -> Vec<u8> {
        let entry = |mut body: Vec<u8>| {
            // Zero is the instruction `nop`.
            body.resize((body.len() + 4).next_multiple_of(8) - 4, 0);
            [&(body.len() as u32).to_le_bytes()[..], &body].concat()
        };
        let mut common = vec![0, 0, 0, 0, 1];
        common.extend(b"zR\0");
        // Code alignment 1, data alignment -8, return address in column 16, absolute pointers.
        common.extend([1, 0x78, 16, 1, 0]);
        // The caller's frame is at rbp + 16; rbp is 16 below it, the return address 8 below it.
        common.extend([0x0c, 6, 16, 0x80 | 6, 2, 0x80 | 16, 1]);
        let common = entry(common);
        let mut region = (common.len() as u32 + 4).to_le_bytes().to_vec();
        region.extend((self.address as u64).to_le_bytes());
        region.extend((self.size as u64).to_le_bytes());
        region.push(0);
        [common, entry(region), vec![0; 4]].concat()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::standard;

    #[test]
    fn the_runtime_has_every_function_of_std() {
        let program = Program::parse(standard::sources().collect());
        let analysis = analyze(&program).unwrap_or_else(|_| panic!("std has no errors"));
        let mut missing = Vec::new();
        for module in program.ids() {
            for index in 0..program.module(module).tree.items.len() as u32 {
                let item = ItemId { module, index };
                let mut check = |method: Option<u32>| {
                    let (module, name) = native_name(&program, &analysis, Native { item, method });
                    if native::find(&module, &name).is_none() {
                        missing.push(name);
                    }
                };
                match analysis.signatures.get(item) {
                    Signature::Function(signature) if !signature.has_body => check(None),
                    Signature::Type(signature) if signature.body != TypeBody::Trait => {
                        for (index, method) in signature.methods.iter().enumerate() {
                            if !method.has_body {
                                check(Some(index as u32));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // The lowering replaces `assert` with its own report.
        assert_eq!(missing, ["assert"]);
    }
}
