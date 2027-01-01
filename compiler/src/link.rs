//! Joins the code of all functions to one image.

use crate::analysis::Analysis;
use crate::ast::ItemKind;
use crate::check::{AttributePlace, BodyId};
use crate::contract_numbers::{Constants, input_hints, numbers};
use crate::diagnostic::Diagnostic;
use crate::foreign::{self, path_in_module};
use crate::hir::{Body, LocalId};
use crate::image::{Export, Exports, Header, Hooks, Image, Methods};
use crate::ir::{Callee, Direct, Function, FunctionId, Native, Op};
use crate::llvm::{self, Origin};
use crate::lower::{Context, add_opened, lower};
use crate::machine::{Code, Target, emit, native_wrapper};
use crate::parts;
use crate::program::{ModuleId, Program, TEST_SUFFIX, map_parallel};
use crate::resolve::{ItemId, Meaning};
use crate::reuse::keys;
use crate::signature::{FunctionSignature, Signature, TypeBody, TypeSignature, VariantFields};
use crate::standard::{PRELUDE, is_standard};
use crate::trace::{Trace, body_of, function_name, source_maps};
use crate::types::Type;
use foldhash::HashMap;
use osso_runtime::code::Constant;
use osso_runtime::contract::{Input, can_generate};
use osso_runtime::effect::Effect;
use osso_runtime::foreign::Declaration;
use osso_runtime::native::OPENED;
use osso_runtime::operations::{Hook, TypeInfo, VariantInfo};
use osso_runtime::reflect::{self, Shape};
use osso_runtime::value::{TypeId, Value};
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// How to make the code of a program.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// The fast backend.
    Dev,
    /// LLVM. Functions check their contracts only on request.
    Release { contracts: bool },
}

impl Mode {
    fn context<'a>(self, program: &'a Program, analysis: &'a Analysis) -> Context<'a> {
        let mut context = Context::new(program, analysis);
        context.contracts = self != Mode::Release { contracts: false };
        context.show_variables = self == Mode::Dev;
        context
    }
}

/// Compiles a program that starts with `main` of the module `name`.
pub fn build(
    program: &Program,
    analysis: &Analysis,
    name: &str,
    mode: Mode,
) -> Result<Image, String> {
    let main = FunctionId::Body(find_main(program, analysis, name)?);
    let (mut image, offsets) = Linker::new(program, analysis).link_entries(
        mode,
        &mode.context(program, analysis),
        &[main],
    )?;
    image.header.main = offsets[0];
    Ok(image)
}

/// Compiles the public functions of the module `name` as a library.
pub fn build_library(
    program: &Program,
    analysis: &Analysis,
    name: &str,
    mode: Mode,
) -> Result<Image, LibraryError> {
    let module = program.find(name).expect("a project has its main module");
    let exports = foreign::exports(program, &analysis.signatures, module)
        .map_err(|errors| LibraryError::Program(module, errors))?;
    if exports.functions.is_empty() {
        let message = format!("the module `{name}` has no `pub fn`, so the library would be empty");
        return Err(LibraryError::Other(message));
    }
    let linker = Linker::new(program, analysis);
    let entry = |item: &ItemId| FunctionId::Body(BodyId { item: *item, method: None });
    let entries: Vec<_> = exports.functions.iter().map(entry).collect();
    let mut offered: Vec<_> = exports.functions.iter().map(|item| linker.export(*item)).collect();
    let (mut image, offsets) = linker
        .link_entries(mode, &mode.context(program, analysis), &entries)
        .map_err(LibraryError::Other)?;
    for (function, code) in offered.iter_mut().zip(offsets) {
        function.code = code;
    }
    image.header.exports =
        Some(Exports { interface: exports.interface.show(), functions: offered });
    Ok(image)
}

pub enum LibraryError {
    Program(ModuleId, Vec<Diagnostic>),
    Other(String),
}

/// A test in an image.
pub struct Test {
    /// The module, without the end of the name of a file with tests.
    pub module: String,
    pub name: String,
    /// File and line.
    pub place: String,
    pub uses: Vec<Effect>,
    /// Where its code starts.
    pub offset: usize,
    /// The parameters of a function whose contract is checked. A written test has none.
    pub inputs: Option<Vec<Input>>,
    /// The numbers that its `requires` names.
    pub numbers: Vec<i64>,
    /// Arguments from `prove` to try instead of generated ones.
    pub example: Option<Vec<String>>,
    /// The body of the test or function.
    pub body: BodyId,
    /// Changes with the code that the test can reach. A pass of a test without `uses` stays valid
    /// while this is the same.
    pub key: u64,
}

/// A function with `requires` or `ensures`.
#[derive(Clone)]
pub struct Contract {
    pub module: String,
    pub name: String,
    /// File and line of the first condition.
    pub place: String,
    /// The parameters, or why the contract cannot be checked.
    pub inputs: Result<Vec<Input>, &'static str>,
    pub body: BodyId,
}

/// All contracts of the project.
pub fn contracts(program: &Program, analysis: &Analysis) -> Vec<Contract> {
    Linker::new(program, analysis).contracts().collect()
}

impl Contract {
    pub fn into_test(self) -> Option<Test> {
        Some(Test {
            module: self.module,
            name: format!("contract of {}", self.name),
            place: self.place,
            uses: Vec::new(),
            offset: 0,
            inputs: Some(self.inputs.ok()?),
            numbers: Vec::new(),
            example: None,
            body: self.body,
            key: 0,
        })
    }
}

/// Only selected generated checks need candidate values. Prepare them before pass lookup.
fn prepare_generation(
    program: &Program,
    analysis: &Analysis,
    context: &Context<'_>,
    tests: &mut [Test],
) {
    let mut constants = Constants::new(analysis, &context.literals);
    for test in tests {
        let Some(inputs) = &mut test.inputs else { continue };
        if inputs.is_empty() || test.example.is_some() {
            continue;
        }
        let body = analysis.body(test.body).expect("checked contract body");
        let mut hints = input_hints(&mut constants, body, program, test.body.item.module);
        for (id, input) in body.params.iter().zip(inputs) {
            input.hints = hints.remove(id).unwrap_or_default();
        }
        test.numbers = numbers(&mut constants, body);
    }
}

/// `prove` runs only the examples and generated checks that need a runtime result.
pub fn build_contracts(
    program: &Program,
    analysis: &Analysis,
    context: &Context<'_>,
    tests: &mut [Test],
) -> Result<Image, String> {
    prepare_generation(program, analysis, context, tests);
    let linker = Linker::new(program, analysis);
    let entries: Vec<_> = tests.iter().map(|test| FunctionId::Body(test.body)).collect();
    let (image, offsets) = linker.link_entries(Mode::Dev, context, &entries)?;
    for (test, offset) in tests.iter_mut().zip(offsets) {
        test.offset = offset;
    }
    Ok(image)
}

pub struct TestBuild {
    pub tests: Vec<Test>,
    /// The image and indexes of the tests that need to run.
    pub pending: Option<(Image, Vec<usize>)>,
}

/// Compute keys before linking so a cached run does not need LLVM.
pub fn build_tests(
    program: &Program,
    analysis: &Analysis,
    mode: Mode,
    select: impl FnMut(&Test) -> bool,
    reuse: impl Fn(&Test) -> bool,
) -> Result<TestBuild, String> {
    let context = mode.context(program, analysis);
    let mut tests = find_tests(program);
    let mut linker = Linker::new(program, analysis);
    if context.contracts {
        tests.extend(linker.contracts().filter_map(Contract::into_test));
    }
    tests.retain(select);
    prepare_generation(program, analysis, &context, &mut tests);
    if tests.is_empty() {
        return Ok(TestBuild { tests, pending: None });
    }
    let entries: Vec<_> = tests.iter().map(|test| FunctionId::Body(test.body)).collect();
    let (mut functions, implementations) = linker.lower_reachable(&context, &entries);
    // The keys come from dev code in both modes.
    let codes = emit_all(&functions);
    let keys = keys(program, analysis, &codes, &implementations, &entries);
    let open = pending_tests(&mut tests, keys, reuse);
    if open.is_empty() {
        return Ok(TestBuild { tests, pending: None });
    }
    let pending: Vec<_> = open.iter().map(|&index| entries[index]).collect();
    let (image, offsets) = match mode {
        Mode::Dev => linker.link(codes, &implementations, &pending),
        Mode::Release { .. } => {
            drop(codes);
            if pending.len() != entries.len() {
                let roots = linker.entry_table(&pending, &implementations);
                linker.retain_reachable(&mut functions, roots);
            }
            linker.link_release(functions, &context, &implementations, &pending)?
        }
    };
    for (&index, offset) in open.iter().zip(offsets) {
        tests[index].offset = offset;
    }
    Ok(TestBuild { tests, pending: Some((image, open)) })
}

fn pending_tests(tests: &mut [Test], keys: Vec<u64>, reuse: impl Fn(&Test) -> bool) -> Vec<usize> {
    let mut open = Vec::new();
    for (index, (test, key)) in tests.iter_mut().zip(keys).enumerate() {
        test.key = key;
        if !reuse(test) {
            open.push(index);
        }
    }
    open
}

fn emit_all(functions: &[Function]) -> Vec<Code> {
    map_parallel(functions, emit)
}

fn test_place(program: &Program, module: ModuleId, offset: u32) -> String {
    let line = program.line_number(module, offset);
    format!("{}:{line}", program.module(module).source.file.display())
}

fn find_tests(program: &Program) -> Vec<Test> {
    let mut tests = Vec::new();
    for module in program.ids() {
        let source = &program.module(module).source;
        for (index, item) in program.module(module).tree.items.iter().enumerate() {
            let ItemKind::Test(test) = &item.kind else { continue };
            let item = ItemId { module, index: index as u32 };
            let quoted = test.name.text(&source.text);
            let test = Test {
                module: source.name.trim_end_matches(TEST_SUFFIX).to_string(),
                name: quoted[1..quoted.len() - 1].to_string(),
                place: test_place(program, module, test.name.start),
                uses: test.uses.iter().filter_map(|name| Effect::named(&name.text)).collect(),
                offset: 0,
                inputs: None,
                numbers: Vec::new(),
                example: None,
                body: BodyId { item, method: None },
                key: 0,
            };
            tests.push(test);
        }
    }
    tests
}

/// The error of a function `main` that cannot start a program. A library has no `main`.
pub fn wrong_main(
    program: &Program,
    analysis: &Analysis,
    name: &str,
) -> Option<(ModuleId, Diagnostic)> {
    let module = program.find(name)?;
    let items = &program.module(module).tree.items;
    let (index, function) =
        items.iter().enumerate().find_map(|(index, item)| match &item.kind {
            ItemKind::Function(function) if &*function.name.text == "main" => {
                Some((index, function))
            }
            _ => None,
        })?;
    let item = ItemId { module, index: index as u32 };
    let Signature::Function(signature) = analysis.signatures.get(item) else { return None };
    let value = match &signature.result {
        Type::Fallible { value, .. } => value,
        value => value,
    };
    let (message, help) = if !signature.params.is_empty() || !signature.generics.is_empty() {
        ("`main` takes no parameters", "read the arguments with `args()` of `std::env`")
    } else if *value != Type::unit() {
        (
            "`main` gives no value",
            "leave the result out, or write `() ! IoError`; `exit(code)` of `std::process` gives an exit code",
        )
    } else {
        return None;
    };
    Some((module, Diagnostic::new("E0314", function.name.span, message).help(help)))
}

pub(crate) fn find_main(
    program: &Program,
    analysis: &Analysis,
    name: &str,
) -> Result<BodyId, String> {
    let module = program.find(name).ok_or_else(|| format!("there is no module `{name}`"))?;
    let item = match analysis.resolved.scopes[module.0 as usize].get("main") {
        Some(Meaning::Item(item)) if item.module == module => item,
        _ => return Err(format!("the module `{name}` has no function `main`")),
    };
    if !matches!(analysis.signatures.get(item), Signature::Function(_)) {
        return Err("`main` is not a function".into());
    }
    Ok(BodyId { item, method: None })
}

type Attributes = HashMap<AttributePlace, Vec<reflect::Attribute>>;

/// The code of a trait method for a type.
pub type Implementation = (ItemId, u32, Type, Callee);

struct Linker<'a> {
    program: &'a Program,
    analysis: &'a Analysis,
    types: HashMap<ItemId, TypeId>,
    /// The declared types, in the order of their numbers.
    declared: Vec<TypeInfo>,
    /// The numbers of trait methods, constants and runtime functions, in the order of first use.
    methods: Numbers<(ItemId, u32)>,
    constants: Numbers<Constant>,
    natives: Numbers<Native>,
    /// Where the code of each function starts in the image.
    offsets: HashMap<FunctionId, usize>,
}

pub(crate) struct Numbers<T> {
    known: HashMap<T, u32>,
}

impl<T: std::hash::Hash + Eq> Numbers<T> {
    pub(crate) fn new() -> Self {
        Self { known: HashMap::default() }
    }

    pub(crate) fn number(&mut self, value: T) -> u32 {
        let next = self.known.len() as u32;
        *self.known.entry(value).or_insert(next)
    }

    pub(crate) fn into_list(self) -> Vec<T> {
        let mut values: Vec<_> = self.known.into_iter().collect();
        values.sort_unstable_by_key(|(_, number)| *number);
        values.into_iter().map(|(value, _)| value).collect()
    }
}

impl<'a> Linker<'a> {
    fn new(program: &'a Program, analysis: &'a Analysis) -> Self {
        let mut linker = Self {
            program,
            analysis,
            types: HashMap::default(),
            declared: Vec::new(),
            methods: Numbers::new(),
            constants: Numbers::new(),
            natives: Numbers::new(),
            offsets: HashMap::default(),
        };
        linker.declared = linker.number_types();
        linker
    }

    /// The functions of the project with a contract.
    fn contracts(&self) -> impl Iterator<Item = Contract> {
        self.analysis.bodies.iter().filter_map(move |(id, body)| {
            let condition = body.requires.first().or(body.ensures.first())?;
            let source = &self.program.module(id.item.module).source;
            (!is_standard(&source.name)).then(|| Contract {
                module: source.name.clone(),
                name: function_name(FunctionId::Body(*id), *id, &self.analysis.signatures),
                place: test_place(self.program, id.item.module, condition.span.start),
                inputs: self.inputs(*id, body),
                body: *id,
            })
        })
    }

    /// The parameters of a function, or why no input for it can be generated.
    fn inputs(&self, id: BodyId, body: &Body) -> Result<Vec<Input>, &'static str> {
        let signature = self.signature(id);
        if !signature.pure {
            return Err("it is not a `pure fn`");
        }
        // The outer parameter of a trait is the type that implements it.
        let items = &self.program.module(id.item.module).tree.items;
        if matches!(items[id.item.index as usize].kind, ItemKind::Trait(_)) {
            return Err("it is a method of a trait, for every type that implements it");
        }
        if signature.outer_generics + signature.generics.len() > 0 {
            return Err("it has type parameters");
        }
        if signature.receiver == Some(true) || signature.params.iter().any(|param| param.mutable) {
            return Err("it has a `mut` parameter");
        }
        let input = |id: &LocalId| {
            let local = &body.locals[id.0 as usize];
            Input {
                name: local.name.to_string(),
                shape: self.shape(&local.ty),
                hints: Default::default(),
            }
        };
        let inputs: Vec<_> = body.params.iter().map(input).collect();
        if inputs.iter().all(|input| can_generate(&input.shape, &|ty| self.shapes_in(ty))) {
            Ok(inputs)
        } else {
            Err(
                "it has a parameter that is not plain data, such as a function, a trait value or a union of errors",
            )
        }
    }

    fn signature(&self, id: BodyId) -> &FunctionSignature {
        let method = id.method.unwrap_or(0) as usize;
        match self.analysis.signatures.get(id.item) {
            Signature::Function(signature) => signature,
            Signature::Type(signature) => &signature.methods[method],
            Signature::Impl { methods, .. } => &methods[method],
            _ => unreachable!("only a function has a contract"),
        }
    }

    /// The types of the data in a declared type.
    fn shapes_in(&self, ty: TypeId) -> Vec<&Shape> {
        let info = &self.declared[(ty.0 - TypeId::FIRST_DECLARED.0) as usize];
        info.variants.iter().flat_map(|variant| &variant.shapes).collect()
    }

    /// Gives each struct and enum a number and returns what the runtime needs to know about them.
    fn number_types(&mut self) -> Vec<TypeInfo> {
        let mut declared = Vec::new();
        for module in self.program.ids() {
            let is_prelude = self.program.module(module).source.name == PRELUDE;
            for index in 0..self.program.module(module).tree.items.len() as u32 {
                let item = ItemId { module, index };
                let Some(signature) = self.analysis.signatures.of_type(item) else { continue };
                let builtin = if is_prelude { builtin_type(&signature.name) } else { None };
                if let Some(ty) = builtin {
                    self.types.insert(item, ty);
                } else if signature.body != TypeBody::Trait {
                    let number = TypeId::FIRST_DECLARED.0 + declared.len() as u32;
                    self.types.insert(item, TypeId(number));
                    declared.push((item, signature));
                }
            }
        }
        let mut attributes: Attributes = HashMap::default();
        for (place, attribute) in &self.analysis.attributes {
            let ty = self.types[&attribute.item];
            let attribute = reflect::Attribute { ty, fields: attribute.fields.clone() };
            attributes.entry(*place).or_default().push(attribute);
        }
        let info = |(item, signature)| self.type_info(item, signature, &mut attributes);
        declared.into_iter().map(info).collect()
    }

    fn type_info(
        &self,
        item: ItemId,
        signature: &TypeSignature,
        attributes: &mut Attributes,
    ) -> TypeInfo {
        let mut take = |variant: usize, field: Option<usize>| {
            let field = field.map(|field| field as u32);
            let place = AttributePlace { item, variant: variant as u32, field };
            attributes.remove(&place).unwrap_or_default()
        };
        let mut variant = |index: usize, name: &str, fields: &VariantFields| {
            let mut info = VariantInfo {
                name: name.to_string(),
                attributes: take(index, None),
                ..VariantInfo::default()
            };
            match fields {
                VariantFields::Unit => {}
                VariantFields::Tuple(types) => {
                    info.shapes = types.iter().map(|ty| self.shape(ty)).collect();
                }
                VariantFields::Record(fields) => {
                    info.fields = Some(fields.iter().map(|field| field.name.to_string()).collect());
                    info.shapes = fields.iter().map(|field| self.shape(&field.ty)).collect();
                    info.field_attributes =
                        (0..fields.len()).map(|field| take(index, Some(field))).collect();
                }
            }
            info
        };
        let (is_enum, variants) = match &signature.body {
            TypeBody::Struct(fields) => {
                let fields = VariantFields::Record(fields.clone());
                (false, vec![variant(0, &signature.name, &fields)])
            }
            TypeBody::Enum(variants) => {
                let variants = variants.iter().enumerate();
                (true, variants.map(|(index, (name, data))| variant(index, name, data)).collect())
            }
            TypeBody::Trait => unreachable!("a trait has no number"),
        };
        let module = self.program.module(item.module).source.name.clone();
        TypeInfo { module, name: signature.name.to_string(), is_enum, variants }
    }

    /// A function of the library. Its code has no place yet.
    fn export(&self, item: ItemId) -> Export {
        let Signature::Function(signature) = self.analysis.signatures.get(item) else {
            unreachable!("a library offers only functions")
        };
        Export {
            code: 0,
            params: signature.params.iter().map(|param| self.shape(&param.ty)).collect(),
        }
    }

    fn shape(&self, ty: &Type) -> Shape {
        let all = |types: &[Type]| types.iter().map(|ty| self.shape(ty)).collect::<Vec<_>>();
        let named = match ty {
            Type::Param(index) => return Shape::Param(*index),
            Type::Tuple(items) => return Shape::Tuple(all(items)),
            Type::Named(named) => named,
            _ => return Shape::Opaque,
        };
        let inner = |index: usize| Box::new(self.shape(&named.args[index]));
        match self.types[&named.item] {
            TypeId::BOOL => Shape::Bool,
            TypeId::INT => Shape::Int,
            TypeId::RATIO => Shape::Num,
            TypeId::FLOAT => Shape::Float,
            TypeId::STR => Shape::Str,
            TypeId::BYTES => Shape::Bytes,
            TypeId::OPTION => Shape::Option(inner(0)),
            TypeId::LIST => Shape::List(inner(0)),
            TypeId::SET => Shape::Set(inner(0)),
            TypeId::MAP => {
                Shape::Map(Box::new((self.shape(&named.args[0]), self.shape(&named.args[1]))))
            }
            ty if ty >= TypeId::FIRST_DECLARED => Shape::Declared(ty, all(&named.args)),
            _ => Shape::Opaque,
        }
    }

    /// A program starts at `main`. A library can start at any exported function.
    fn link_entries(
        mut self,
        mode: Mode,
        context: &Context<'_>,
        entries: &[FunctionId],
    ) -> Result<(Image, Vec<usize>), String> {
        let (functions, implementations) = self.lower_reachable(context, entries);
        match mode {
            Mode::Dev => Ok(self.link(emit_all(&functions), &implementations, entries)),
            Mode::Release { .. } => {
                self.link_release(functions, context, &implementations, entries)
            }
        }
    }

    fn lower_reachable(
        &mut self,
        context: &Context,
        entries: &[FunctionId],
    ) -> (Vec<Function>, Vec<Implementation>) {
        let groups = map_parallel(&self.analysis.bodies, |(id, body)| lower(context, *id, body));
        let mut functions = Vec::with_capacity(groups.iter().map(Vec::len).sum());
        for group in groups {
            functions.extend(group);
        }
        add_opened(context, self.analysis, &mut functions);
        let implementations = context.implementations();
        let roots = self.entry_table(entries, &implementations);
        self.retain_reachable(&mut functions, roots);
        (functions, implementations)
    }

    /// Entry points that can be called without a direct reference from another function.
    fn entry_table(
        &self,
        entries: &[FunctionId],
        implementations: &[Implementation],
    ) -> Vec<FunctionId> {
        let mut table = entries.to_vec();
        table.extend(implementations.iter().map(|(_, _, _, callee)| implementing_function(callee)));
        table.extend(self.field_defaults().into_iter().map(|(_, _, function)| function));
        table
    }

    /// Omit unreachable bodies before machine code emission or LLVM optimization.
    /// Native references still opt the program into runtime behavior such as raw arguments.
    fn retain_reachable(&mut self, functions: &mut Vec<Function>, mut pending: Vec<FunctionId>) {
        let mut unseen: HashMap<_, _> =
            functions.iter().enumerate().map(|(i, f)| (f.id, i)).collect();
        while let Some(id) = pending.pop() {
            // Native wrappers are added later. Other missing entries were already visited.
            let Some(index) = unseen.remove(&id) else { continue };
            for op in &functions[index].code {
                match op {
                    Op::Call { callee: Callee::Function(id), .. }
                    | Op::Computed { function: id, .. }
                    | Op::PeekComputed { function: id, .. }
                    | Op::Closure { function: id, .. } => pending.push(*id),
                    _ => {}
                }
            }
        }
        functions.retain(|function| {
            let dead = unseen.contains_key(&function.id);
            if dead {
                self.register_natives(function);
            }
            !dead
        });
    }

    fn register_natives(&mut self, function: &Function) {
        for op in &function.code {
            if let Op::Call { callee: Callee::Native(native), .. } = op {
                self.natives.number(*native);
            }
        }
    }

    /// The image starts with one word for each runtime function, and then has the code. Also gives
    /// the offsets of the entries.
    fn link(
        mut self,
        mut codes: Vec<Code>,
        implementations: &[Implementation],
        entries: &[FunctionId],
    ) -> (Image, Vec<usize>) {
        codes.extend(self.native_wrappers(implementations).iter().map(emit));
        for fixup in codes.iter().flat_map(|code| &code.fixups) {
            if let Target::Native(native) = fixup.target {
                self.natives.number(native);
            }
        }
        let mut end = 8 * self.natives.known.len();
        for code in &codes {
            let start = end.next_multiple_of(16);
            self.offsets.insert(code.id, start);
            end = start + code.bytes.len();
        }
        let located = codes.iter_mut().map(|code| {
            let start = self.offsets[&code.id];
            (code, start)
        });
        let trace = Trace::new(self.program, &self.analysis.signatures, located);
        let mut bytes = vec![0; end];
        for code in codes {
            let start = self.offsets[&code.id];
            bytes[start..start + code.bytes.len()].copy_from_slice(&code.bytes);
            for fixup in code.fixups {
                self.fill(&mut bytes, start + fixup.at, fixup.target);
            }
        }
        let entries = entries.iter().map(|entry| self.offsets[entry]).collect();
        (self.image(implementations, bytes, trace, false), entries)
    }

    /// As `link`, but LLVM makes the code: a shared object, whose table `llvm::CODE` has the
    /// addresses that the header needs. So an offset in the header is an index of this table.
    fn link_release(
        mut self,
        mut functions: Vec<Function>,
        context: &Context,
        implementations: &[Implementation],
        entries: &[FunctionId],
    ) -> Result<(Image, Vec<usize>), String> {
        parts::split(&mut functions, context);
        functions.extend(self.native_wrappers(implementations));
        for function in &functions {
            self.register_natives(function);
        }
        let mut table = self.entry_table(entries, implementations);
        for op in functions.iter().flat_map(|function| &function.code) {
            if let Op::Computed { function, .. } | Op::PeekComputed { function, .. } = op {
                table.push(*function);
            }
        }
        self.offsets = table.iter().copied().zip(0..).collect();
        let origin = |function: &Function| {
            let body = body_of(function.id)?;
            let name = function_name(function.id, body, &self.analysis.signatures);
            Some(Origin { file: body.item.module.0 as usize, name })
        };
        let natives = self.natives.known.keys();
        let direct = natives.filter_map(|native| {
            let (module, name) = native_name(self.program, self.analysis, *native);
            let operation = Direct::from_name(&name).filter(|_| module == PRELUDE)?;
            Some((*native, operation))
        });
        let program = llvm::Program {
            direct: direct.collect(),
            origins: functions.iter().map(origin).collect(),
            files: source_maps(self.program),
            functions: &functions,
            entries: table,
            natives: self.natives.known.len(),
        };
        let texts = llvm::generate(&program, &mut |target| self.word(target));
        let code = compile_object(&texts, &std::env::temp_dir())?;
        let trace = Trace::default();
        Ok((self.image(implementations, code, trace, true), (0..entries.len()).collect()))
    }

    fn image(
        mut self,
        implementations: &[Implementation],
        code: Vec<u8>,
        trace: Trace,
        is_object: bool,
    ) -> Image {
        let (methods, hooks) = self.method_tables(implementations);
        let natives = self.natives.into_list().into_iter();
        let header = Header {
            is_object,
            main: 0,
            exports: None,
            natives: natives.map(|n| native_name(self.program, self.analysis, n)).collect(),
            types: self.declared,
            constants: self.constants.into_list(),
            methods,
            hooks,
        };
        Image { header, code, trace }
    }

    /// Trait methods that the runtime implements need code with the compiled convention.
    fn native_wrappers(&self, implementations: &[Implementation]) -> Vec<Function> {
        let mut natives = Vec::new();
        for (_, _, _, callee) in implementations {
            if let Callee::Native(native) = callee
                && !natives.contains(native)
            {
                natives.push(*native);
            }
        }
        let wrap = |native| native_wrapper(native, self.native_params(native));
        natives.into_iter().map(wrap).collect()
    }

    fn fill(&mut self, bytes: &mut [u8], at: usize, target: Target) {
        let number = match target {
            Target::Tag(..) => {
                bytes[at..at + 8].copy_from_slice(&self.word(target).to_le_bytes());
                return;
            }
            Target::Function(id) => distance(at, self.offsets[&id]),
            Target::Native(native) => distance(at, 8 * self.natives.number(native) as usize),
            _ => self.word(target) as u32,
        };
        bytes[at..at + 4].copy_from_slice(&number.to_le_bytes());
    }

    /// The word of a tag, or the number of another target.
    fn word(&mut self, target: Target) -> u64 {
        let number = match target {
            Target::Tag(item, variant) => {
                return Value::tag(self.types[&item], variant).into_word();
            }
            Target::Function(_) => unreachable!("a function has an address and no number"),
            Target::Native(native) => self.natives.number(native),
            Target::Type(item) => self.types[&item].0,
            Target::Constant(constant) => self.constants.number(constant),
            Target::Computed(function) => {
                self.constants.number(Constant::Computed(self.offsets[&function]))
            }
            Target::Foreign(native) => {
                let declaration = self.declaration(native);
                self.constants.number(Constant::Foreign(declaration))
            }
            Target::Shape(ty) => {
                let shape = self.shape(&ty);
                self.constants.number(Constant::Shape(shape))
            }
            Target::Method(item, method) => self.methods.number((item, method)),
        };
        number.into()
    }

    fn declaration(&self, native: Native) -> Declaration {
        let Type::Fallible { value, .. } = &self.native_signature(native).result else {
            unreachable!("the check of foreign functions requires this")
        };
        let (module, name) = native_name(self.program, self.analysis, native);
        Declaration { module, name, result: self.shape(value) }
    }

    fn native_params(&self, native: Native) -> u32 {
        let signature = self.native_signature(native);
        u32::from(signature.receiver.is_some()) + signature.params.len() as u32
    }

    fn native_signature(&self, native: Native) -> &'a FunctionSignature {
        match (self.analysis.signatures.get(native.item), native.method) {
            (Signature::Function(signature), _) => signature,
            (Signature::Type(signature), Some(method)) => &signature.methods[method as usize],
            _ => unreachable!("a runtime function is a function or a method"),
        }
    }

    /// The code of the trait methods for each type, and of the methods that the runtime calls.
    fn method_tables(&mut self, implementations: &[Implementation]) -> (Methods, Hooks) {
        let mut methods = Methods::default();
        let mut hooks = Hooks::default();
        for (item, method, implementer, callee) in implementations {
            let Type::Named(named) = implementer else { continue };
            let ty = self.types[&named.item];
            let number = self.methods.number((*item, *method));
            let code = self.offsets[&implementing_function(callee)];
            methods.insert((ty, number), code);
            // An integral num looks like an int.
            if ty == TypeId::RATIO {
                methods.entry((TypeId::INT, number)).or_insert(code);
            }
            if let Callee::Function(_) = callee
                && let Some(hook) = self.hook(*item)
            {
                hooks.insert((ty, hook), code);
            }
        }
        for (ty, hook, function) in self.field_defaults() {
            hooks.insert((ty, hook), self.offsets[&function]);
        }
        (methods, hooks)
    }

    /// The defaults of the fields, which decoders of the runtime use.
    fn field_defaults(&self) -> Vec<(TypeId, Hook, FunctionId)> {
        let mut found = Vec::new();
        for (item, ty) in &self.types {
            let signature = self.analysis.signatures.of_type(*item).expect("it has a number");
            let records = signature.body.records().into_iter().enumerate();
            let fields = records.flat_map(|(variant, fields)| {
                fields.iter().enumerate().map(move |(field, signature)| (variant, field, signature))
            });
            for (index, (variant, field, signature)) in fields.enumerate() {
                if signature.has_default {
                    let hook = Hook::Default { variant: variant as u32, field: field as u32 };
                    let body = BodyId { item: *item, method: None };
                    found.push((*ty, hook, FunctionId::Default(body, index as u32)));
                }
            }
        }
        // LLVM assigns table slots in this order, independent of hash iteration.
        found.sort_by_key(|(ty, _, _)| *ty);
        found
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

fn implementing_function(callee: &Callee) -> FunctionId {
    match callee {
        Callee::Function(id) => *id,
        Callee::Native(native) => FunctionId::Native(*native),
        _ => unreachable!("an implementation is a known function"),
    }
}

/// Compiles the units of a program for LLVM, all at the same time, and gives the shared object.
fn compile_object(units: &[String], base: &Path) -> Result<Vec<u8>, String> {
    let directory = osso_runtime::system::create_temp_dir_in(base)
        .map_err(|error| format!("{}: {error}", base.display()))?;
    let result = compile_units(units, &directory);
    if let Err(error) = std::fs::remove_dir_all(&directory) {
        osso_runtime::native::report_error(format_args!(
            "cannot remove release files in {}: {error}",
            directory.display()
        ));
    }
    result
}

fn compile_units(units: &[String], directory: &Path) -> Result<Vec<u8>, String> {
    let output = directory.join("program.so");
    let shared = ["-shared", "-nostdlib"];
    // Put the unwinder after the code so --as-needed sees the cleanup references.
    let unwind = "-lgcc_s";
    if let [unit] = units {
        clang(&[&shared[..], &LLVM_INPUT, &[unwind]].concat(), &output, unit)?;
    } else {
        let objects: Vec<_> =
            (0..units.len()).map(|index| directory.join(format!("{index}.o"))).collect();
        std::thread::scope(|scope| {
            let units = units.iter().zip(&objects);
            let running: Vec<_> = units
                .map(|(unit, object)| {
                    scope.spawn(move || clang(&[&["-c"], &LLVM_INPUT[..]].concat(), object, unit))
                })
                .collect();
            running.into_iter().try_for_each(|unit| unit.join().expect("it does not panic"))
        })?;
        let mut args = shared.map(OsStr::new).to_vec();
        args.extend(objects.iter().map(|object| object.as_os_str()));
        args.push(OsStr::new(unwind));
        clang(&args, &output, "")?;
    }
    std::fs::read(&output).map_err(|error| format!("{}: {error}", output.display()))
}

/// The usual inline limit is 225. The code for ints over 63 bits, which almost never runs, counts
/// too, so with that limit a function such as the distance of two ints stays a call.
const LLVM_INPUT: [&str; 9] = [
    "-O2",
    "-fPIC",
    "-mllvm",
    "-inline-threshold=325",
    "-mllvm",
    "-inlinehint-threshold=700",
    "-x",
    "ir",
    "-",
];

fn clang(args: &[impl AsRef<OsStr>], output: &Path, input: &str) -> Result<(), String> {
    let fail = |error: std::io::Error| format!("a release build needs `clang` 23: {error}");
    let mut clang = Command::new("clang")
        .args(args)
        .arg("-o")
        .arg(output)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(fail)?;
    // `clang` can stop before it reads everything. Its errors say why.
    let _ = clang.stdin.take().expect("it is a pipe").write_all(input.as_bytes());
    let result = clang.wait_with_output().map_err(fail)?;
    if result.status.success() {
        return Ok(());
    }
    Err(format!("`clang` failed:\n{}", String::from_utf8_lossy(&result.stderr)))
}

/// The operand of an instruction that ends 4 bytes after `at`.
fn distance(at: usize, to: usize) -> u32 {
    let distance = i32::try_from(to as i64 - (at as i64 + 4));
    distance.expect("the code of a program is smaller than 2 GiB").cast_unsigned()
}

/// The module and the path in it, such as `List::push`.
fn native_name(program: &Program, analysis: &Analysis, native: Native) -> (String, String) {
    let module = program.module(native.item.module).source.name.clone();
    let mut name = path_in_module(&analysis.signatures, native.item, native.method);
    if native.is_opened {
        name.push(OPENED);
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use crate::bindings::Bindings;
    use crate::standard;
    use osso_runtime::native;

    #[test]
    fn release_leaves_an_existing_directory_alone() {
        use std::fs;

        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
        fs::create_dir_all(&target).unwrap();
        let base = osso_runtime::system::create_temp_dir_in(&target).unwrap();
        let path = base.join(format!("osso-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let sentinel = path.join("sentinel");
        let bytes = b"existing user data";
        fs::write(&sentinel, bytes).unwrap();

        let object =
            compile_object(&["define i32 @answer() { ret i32 42 }".into()], &base).unwrap();
        assert!(object.starts_with(b"\x7fELF"));
        assert_eq!(fs::read(&sentinel).unwrap(), bytes);
        assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn release_test_image_omits_literals_of_cached_tests() {
        let source = crate::program::Source {
            name: "app.test".into(),
            file: "app.test.osl".into(),
            text: r#"test "cached" { print("only in the cached test"); }
                     test "pending" { print("only in the pending test"); }"#
                .into(),
        };
        let program = Program::parse(standard::sources().chain([source]).collect());
        let analysis = analyze(&program, &Bindings::standard().interfaces())
            .unwrap_or_else(|_| panic!("the two tests must type-check"));
        let mode = Mode::Release { contracts: false };
        let build =
            build_tests(&program, &analysis, mode, |_| true, |test| test.name == "cached").unwrap();
        let (image, _) = build.pending.unwrap();
        let constants = image.header.constants;
        assert!(constants.contains(&Constant::Str("only in the pending test".into())));
        assert!(!constants.contains(&Constant::Str("only in the cached test".into())));
    }

    #[test]
    fn the_runtime_has_every_function_of_the_prelude() {
        let program = Program::parse(standard::sources().collect());
        let analysis = analyze(&program, &Bindings::standard().interfaces())
            .unwrap_or_else(|_| panic!("std has no errors"));
        let mut missing = Vec::new();
        // The check of foreign functions finds missing ones in the other modules.
        let module = program.find(PRELUDE).unwrap();
        for index in 0..program.module(module).tree.items.len() as u32 {
            let item = ItemId { module, index };
            let mut check = |method: Option<u32>| {
                let (module, name) =
                    native_name(&program, &analysis, Native { item, method, is_opened: false });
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
        // The checker replaces `include_text` and `include_bytes`, and the lowering `assert`.
        assert_eq!(missing, ["include_text", "include_bytes", "assert"]);
    }
}
