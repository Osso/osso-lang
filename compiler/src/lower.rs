//! Lowers typed trees to the intermediate form.

mod counted;
mod cursor;
mod equality;
mod length;
mod live;
mod optional;
mod pairs;
mod pattern;
mod search;
mod slice;
#[cfg(test)]
mod tests;

use crate::analysis::Analysis;
use crate::ast::{self, BinaryOp};
use crate::check::{BodyId, literal_value};
use crate::early_drop::drop_after_last_use;
use crate::effect::Facts;
use crate::foreign::{is_foreign, path_in_module};
use crate::hir::{self, Body, Condition, ExprKind, Local, LocalId, Part, Statement};
use crate::ir::{
    Callee, Constant, Function, FunctionId, Helper, Items, Label, Native, Op, Operand, Operands,
    Position, Slot,
};
use crate::last_use::{Kept, take_at_last_use};
use crate::literal;
use crate::program::{ModuleId, Program};
use crate::resolve::{ItemId, Meaning};
use crate::same_place::reuse_addresses;
use crate::signature::{FunctionSignature, Signature, Signatures, TypeBody};
use crate::span::Span;
use crate::standard::PRELUDE;
use crate::types::{Named, Type};
use foldhash::{HashMap, HashSet};
use osso_runtime::native;
use osso_runtime::value::{TypeId, Value};
use std::ops::Range;

/// The types that contain a function value or a value of a trait. With `is_native_included`, also the
/// types without fields, because Rust code can keep something in them, and all types that contain them.
fn holders(
    program: &Program,
    signatures: &Signatures,
    prelude: ModuleId,
    is_native_included: bool,
) -> HashSet<ItemId> {
    let mut found = HashSet::default();
    let mut open = Vec::new();
    for module in program.ids().filter(|module| *module != prelude) {
        for index in 0..program.module(module).tree.items.len() as u32 {
            let item = ItemId { module, index };
            let Some(signature) = signatures.of_type(item) else { continue };
            let types = signature.body.types();
            if !types.is_empty() {
                open.push((item, types));
            } else if is_native_included && matches!(signature.body, TypeBody::Struct(_)) {
                found.insert(item);
            }
        }
    }
    loop {
        let before = open.len();
        open.retain(|(item, types)| {
            let holds = types.iter().any(|ty| can_hold(ty, &found));
            if holds {
                found.insert(*item);
            }
            !holds
        });
        if open.len() == before {
            return found;
        }
    }
}

/// A generic function cannot know it, but then its caller still has the value.
fn can_hold(ty: &Type, holders: &HashSet<ItemId>) -> bool {
    let any = |types: &[Type]| types.iter().any(|ty| can_hold(ty, holders));
    match ty {
        Type::Named(named) => holders.contains(&named.item) || any(&named.args),
        Type::Tuple(types) | Type::Union(types) => any(types),
        Type::Fallible { value, errors } => can_hold(value, holders) || any(errors),
        Type::Function { .. } | Type::Traits(_) => true,
        Type::Param(_) | Type::SelfType | Type::Variable(_) | Type::Unknown => false,
    }
}

/// Everything that lowering reads besides the body itself.
pub struct Context<'a> {
    /// Whether functions check their `requires` and `ensures`.
    pub contracts: bool,
    /// Only dev panic reports show the values of local variables.
    pub show_variables: bool,
    program: &'a Program,
    signatures: &'a Signatures,
    implementations: Vec<ItemId>,
    /// The constants whose value is a literal: each use is the literal itself.
    literals: HashMap<ItemId, Constant>,
    /// `assert` reports both sides of a comparison, so it is not an ordinary call.
    pub assert: ItemId,
    reflect: ItemId,
    int: ItemId,
    float: ItemId,
    list: ItemId,
    range: ItemId,
    map: ItemId,
    bytes: ItemId,
    str: ItemId,
    pub option: ItemId,
    fallible: ItemId,
    /// The types whose `+` joins two values.
    joined: [ItemId; 3],
    numbers: [ItemId; 4],
    /// The types whose values can hold something that closes, such as a socket.
    resources: HashSet<ItemId>,
    /// The types whose values can hold a function.
    function_holders: HashSet<ItemId>,
    /// The traits whose methods the runtime has for every type, `Show` and `Ord`. It finds the
    /// methods that a type has itself.
    automatic: [ItemId; 2],
}

impl<'a> Context<'a> {
    pub fn new(program: &'a Program, analysis: &'a Analysis) -> Self {
        let prelude = program.find(PRELUDE).expect("the prelude is part of every program");
        let scope = &analysis.resolved.scopes[prelude.0 as usize];
        let item = |name: &str| match scope.get(name) {
            Some(Meaning::Item(item)) => item,
            _ => panic!("the prelude declares `{name}`"),
        };
        let (assert, reflect, float) = (item("assert"), item("Reflect"), item("float"));
        let implementations = program
            .ids()
            .flat_map(|module| {
                let count = program.module(module).tree.items.len() as u32;
                (0..count).map(move |index| ItemId { module, index })
            })
            .filter(|item| matches!(analysis.signatures.get(*item), Signature::Impl { .. }))
            .collect();
        let is_constant = |id: &BodyId| {
            id.method.is_none() && matches!(analysis.signatures.get(id.item), Signature::Const(_))
        };
        let literals = analysis
            .bodies
            .iter()
            .filter(|(id, _)| is_constant(id))
            .filter_map(|(id, body)| {
                let source = &program.module(id.item.module).source.text;
                Some((id.item, literal_value(&body.value, source)?))
            })
            .collect();
        Self {
            contracts: true,
            show_variables: true,
            program,
            signatures: &analysis.signatures,
            implementations,
            literals,
            assert,
            reflect,
            int: item("int"),
            float,
            list: item("List"),
            range: item("Range"),
            map: item("Map"),
            bytes: item("bytes"),
            str: item("str"),
            option: item("Option"),
            fallible: item("Fallible"),
            joined: ["str", "bytes", "List"].map(item),
            numbers: ["int", "num", "float", "bool"].map(item),
            resources: holders(program, &analysis.signatures, prelude, true),
            function_holders: holders(program, &analysis.signatures, prelude, false),
            automatic: ["Show", "Ord"].map(item),
        }
    }

    /// Whether `+` joins two values of this type.
    fn joins(&self, ty: &Type) -> bool {
        matches!(ty, Type::Named(named) if self.joined.contains(&named.item))
    }

    /// Whether the callee is this method of the type that declares it.
    fn is_method(&self, callee: &hir::Callee, name: &str) -> bool {
        match (self.signatures.get(callee.item), callee.method) {
            (Signature::Type(signature), Some(method)) => {
                &*signature.methods[method as usize].name == name
            }
            _ => false,
        }
    }

    fn is_list(&self, ty: &Type) -> bool {
        matches!(ty, Type::Named(named) if named.item == self.list)
    }

    fn is_bytes(&self, ty: &Type) -> bool {
        matches!(ty, Type::Named(named) if named.item == self.bytes)
    }

    fn items(&self, ty: &Type) -> Items {
        if self.is_list(ty) {
            Items::List
        } else if self.is_bytes(ty) {
            Items::Bytes
        } else {
            Items::Other
        }
    }

    fn is_number(&self, ty: &Type) -> bool {
        matches!(ty, Type::Named(named) if self.numbers.contains(&named.item))
    }

    /// Whether a variable of this type keeps its value to the end of its scope.
    fn keeps(&self, ty: &Type) -> bool {
        self.is_number(ty) || self.can_hold_resource(ty)
    }

    fn can_hold_resource(&self, ty: &Type) -> bool {
        can_hold(ty, &self.resources)
    }

    fn methods(&self, item: ItemId) -> &'a [FunctionSignature] {
        match self.signatures.get(item) {
            Signature::Type(signature) => &signature.methods,
            Signature::Impl { methods, .. } => methods,
            _ => &[],
        }
    }

    /// The position of a method that the type certainly has.
    fn method(&self, item: ItemId, name: &str) -> u32 {
        let found = self.methods(item).iter().position(|method| &*method.name == name);
        found.expect("the prelude declares it") as u32
    }

    /// The code of every method of a trait for every type that implements it.
    pub fn implementations(&self) -> Vec<(ItemId, u32, Type, Callee)> {
        let mut found = Vec::new();
        let mut add = |implemented: &Named, implementer: &Type| {
            for index in 0..self.methods(implemented.item).len() as u32 {
                let callee = hir::Callee {
                    item: implemented.item,
                    method: Some(index),
                    type_args: Vec::new(),
                    implementer: Some(implementer.clone()),
                };
                let code = self.callee(&callee);
                found.push((implemented.item, index, implementer.clone(), code));
            }
        };
        for module in self.program.ids() {
            for index in 0..self.program.module(module).tree.items.len() as u32 {
                let item = ItemId { module, index };
                match self.signatures.get(item) {
                    Signature::Type(signature) if signature.body != TypeBody::Trait => {
                        let ty = Type::Named(Named { item, args: [].into() });
                        let traits = self.with_parents(&signature.traits);
                        traits.iter().for_each(|implemented| add(implemented, &ty));
                    }
                    Signature::Impl { implemented, target, .. } => {
                        let traits = self.with_parents(std::slice::from_ref(implemented));
                        traits.iter().for_each(|implemented| add(implemented, target));
                    }
                    _ => {}
                }
            }
        }
        found
    }

    fn with_parents(&self, traits: &[Named]) -> Vec<Named> {
        let mut all = traits.to_vec();
        let mut next = 0;
        while let Some(named) = all.get(next) {
            next += 1;
            let Some(signature) = self.signatures.of_type(named.item) else { continue };
            for parent in &signature.traits {
                if !all.iter().any(|known| known.item == parent.item) {
                    all.push(parent.clone());
                }
            }
        }
        all
    }

    /// Whether the body belongs to fields, or to a function that is declared without a body.
    fn has_only_defaults(&self, id: BodyId) -> bool {
        match (self.signatures.get(id.item), id.method) {
            (Signature::Function(signature), _) => !signature.has_body,
            (_, Some(method)) => !self.methods(id.item)[method as usize].has_body,
            (Signature::Type(_), None) => true,
            _ => false,
        }
    }

    fn code(&self, item: ItemId, method: Option<u32>) -> Callee {
        if !self.has_only_defaults(BodyId { item, method }) {
            Callee::Function(FunctionId::Body(BodyId { item, method }))
        } else {
            let native = Native { item, method, is_opened: false };
            let module = &self.program.module(item.module).source.name;
            let is_foreign = is_foreign(module, &path_in_module(self.signatures, item, method));
            if is_foreign { Callee::Foreign(native) } else { Callee::Native(native) }
        }
    }

    /// The form of a runtime function that gives the word of the value of its `Option`, or 0 for `None`.
    pub fn opened(&self, native: Native) -> Option<Native> {
        let module = &self.program.module(native.item.module).source.name;
        let name = path_in_module(self.signatures, native.item, native.method);
        native::find(module, &name)?.opened.map(|_| Native { is_opened: true, ..native })
    }

    /// The code of a call. A trait method of a known type is found now, others at run time.
    pub fn callee(&self, callee: &hir::Callee) -> Callee {
        let (Some(implementer), Some(method)) = (&callee.implementer, callee.method) else {
            return self.code(callee.item, callee.method);
        };
        let named = match implementer {
            Type::Named(named) => named,
            Type::Tuple(_) | Type::Function { .. } | Type::Union(_) => {
                return self.code(callee.item, callee.method);
            }
            _ if self.automatic.contains(&callee.item) => {
                return self.code(callee.item, callee.method);
            }
            _ => {
                let receiver = self.methods(callee.item)[method as usize].receiver;
                let by_address = receiver == Some(true);
                return Callee::Trait { item: callee.item, method, by_address };
            }
        };
        let name = &self.methods(callee.item)[method as usize].name;
        let position = |item: ItemId| {
            let found = self.methods(item).iter().position(|method| method.name == *name)?;
            Some(self.code(item, Some(found as u32)))
        };
        let implemented = |item: &&ItemId| match self.signatures.get(**item) {
            Signature::Impl { implemented, target, .. } => {
                // A trait has one implementation for all arguments of a type.
                implemented.item == callee.item
                    && matches!(target, Type::Named(target) if target.item == named.item)
            }
            _ => false,
        };
        let foreign = self.implementations.iter().find(implemented);
        // A method of the type itself with the same name is not the one of the trait.
        position(foreign.copied().unwrap_or(named.item))
            // The default method of the trait.
            .unwrap_or_else(|| self.code(callee.item, callee.method))
    }

    pub fn signature(&self, callee: &hir::Callee) -> &'a FunctionSignature {
        match (self.signatures.get(callee.item), callee.method) {
            (Signature::Function(signature), _) => signature,
            (_, Some(method)) => &self.methods(callee.item)[method as usize],
            _ => unreachable!("a callee is a function or a method"),
        }
    }
}

impl Facts for Context<'_> {
    fn signature(&self, callee: &hir::Callee) -> &FunctionSignature {
        Context::signature(self, callee)
    }

    fn can_hold_function(&self, ty: &Type) -> bool {
        let is_open = |ty: &Type| matches!(ty, Type::Param(_) | Type::SelfType);
        ty.any(&is_open) || can_hold(ty, &self.function_holders)
    }
}

/// Lowers one body, with its closures and default values.
pub fn lower(context: &Context, id: BodyId, body: &Body) -> Vec<Function> {
    let source = &context.program.module(id.item.module).source.text;
    let mut shared = Shared { context, id, body, source, done: Vec::new(), closures: 0 };
    for (index, default) in body.defaults.iter().enumerate() {
        if let Some(default) = default {
            let function = FunctionId::Default(id, index as u32);
            let mut builder = Builder::new(&mut shared, None);
            for (_, local) in &body.shapes {
                let slot = builder.variable(*local);
                builder.live.push(slot);
            }
            builder.finish(function, body.shapes.len() as u32, Vec::new(), default, false);
        }
    }
    if !context.has_only_defaults(id) {
        lower_body(&mut shared, FunctionId::Body(id));
    }
    shared.done
}

/// Adds the opened version of each function that a call wants opened.
pub fn add_opened(context: &Context, analysis: &Analysis, functions: &mut Vec<Function>) {
    let mut seen = HashSet::default();
    let mut next = 0;
    while next < functions.len() {
        let wanted: Vec<_> = functions[next].code.iter().filter_map(opened_callee).collect();
        next += 1;
        for id in wanted {
            if seen.insert(id) {
                let body = analysis.body(id).expect("a call names a body");
                functions.extend(lower_opened(context, id, body));
            }
        }
    }
}

fn opened_callee(op: &Op) -> Option<BodyId> {
    match op {
        Op::Call { callee: Callee::Function(FunctionId::Opened(id)), .. } => Some(*id),
        _ => None,
    }
}

fn lower_opened(context: &Context, id: BodyId, body: &Body) -> Vec<Function> {
    let source = &context.program.module(id.item.module).source.text;
    let closures = FIRST_OPENED_CLOSURE;
    let mut shared = Shared { context, id, body, source, done: Vec::new(), closures };
    lower_body(&mut shared, FunctionId::Opened(id));
    shared.done
}

/// Both versions of a body have its closures, and each closure needs its own number.
const FIRST_OPENED_CLOSURE: u32 = 1 << 31;

fn lower_body(shared: &mut Shared, id: FunctionId) {
    let (context, body) = (shared.context, shared.body);
    let mutable = parameter_modes(context, shared.id);
    let mut builder = Builder::new(shared, None);
    let mut address_params = Vec::new();
    // Tests, constants and defaults have no parameters.
    for (index, local) in body.params.iter().enumerate() {
        let slot = builder.variable(*local);
        if mutable.get(index) == Some(&true) {
            builder.by_address.push(*local);
            address_params.push(slot);
        } else {
            builder.live.push(slot);
        }
    }
    let params = body.params.len() as u32;
    builder.finish(id, params, address_params, &body.value, context.contracts);
}

/// For each parameter, the receiver first, whether the function changes the caller's variable.
fn parameter_modes(context: &Context, id: BodyId) -> Vec<bool> {
    let signature = match (context.signatures.get(id.item), id.method) {
        (Signature::Function(signature), _) => signature,
        (_, Some(method)) => &context.methods(id.item)[method as usize],
        _ => return Vec::new(),
    };
    signature.receiver.into_iter().chain(signature.params.iter().map(|p| p.mutable)).collect()
}

struct Shared<'a> {
    context: &'a Context<'a>,
    id: BodyId,
    body: &'a Body,
    source: &'a str,
    done: Vec<Function>,
    closures: u32,
}

struct Loop {
    next: Label,
    end: Label,
    /// Where `break` puts its value.
    result: Option<Slot>,
    /// The number of live slots outside the body.
    depth: usize,
}

/// Where a branch puts its value.
#[derive(Clone, Copy)]
enum Target<'t> {
    Whole(Slot),
    /// One slot for each item of a tuple.
    Parts(&'t [Slot]),
    /// The word of the value of an `Option`, or 0 for `None`.
    Opened(Slot),
}

/// Whether a branch of this value writes the items of a tuple.
fn has_items(value: &hir::Expr) -> bool {
    match &value.kind {
        ExprKind::Tuple(items) => !items.is_empty(),
        ExprKind::Block { value: Some(value), .. } => has_items(value),
        ExprKind::If { then, otherwise: Some(otherwise), .. } => {
            has_items(then) || has_items(otherwise)
        }
        ExprKind::Match { in_place: false, arms, .. } => {
            arms.iter().any(|arm| has_items(&arm.body))
        }
        _ => false,
    }
}

/// What a closure keeps: a variable, or only the field of it that the body uses. So a change of
/// another field needs no copy.
#[derive(Clone, PartialEq)]
struct Capture<'a> {
    local: LocalId,
    /// The way from the variable to the field, with the type of each step.
    fields: Vec<(u32, &'a Type)>,
}

/// A `?` exit drops a slot, then falls through to the preceding drop or jumps to an older chain.
struct FailureDrop {
    slot: Slot,
    entry: Option<Label>,
    jump: Option<Label>,
}

/// Builds one function.
struct Builder<'s, 'a> {
    shared: &'s mut Shared<'a>,
    /// For a closure: its captured values, in the order of the closure object.
    captures: Option<Vec<Capture<'a>>>,
    closure: Slot,
    /// Whether the last closure that was built can hold a resource.
    closure_keeps: bool,
    slots: u32,
    labels: u32,
    code: Vec<Op>,
    positions: Vec<Position>,
    /// The source position of the code that is lowered now.
    span: Span,
    names: Vec<(Slot, Box<str>)>,
    kept: Kept,
    variables: HashMap<LocalId, Slot>,
    /// The slots of the items of a tuple that is not built.
    parts: HashMap<Slot, Vec<Slot>>,
    /// For an `Option` in `parts`: the slot that says whether it is `Some`.
    present: HashMap<Slot, Slot>,
    /// Variables whose slot holds the address of the value.
    by_address: Vec<LocalId>,
    /// The slots that hold a value now, in the order in which they were filled.
    live: live::Live,
    loops: Vec<Loop>,
    result: Slot,
    /// Whether `result` gets an opened `Option`.
    opens: bool,
    exit: Label,
    /// The live slots that stay until the end of the function.
    exit_depth: usize,
    /// Index of the cleanup step for each local or temporary at the last `?`.
    failure_slots: Vec<usize>,
    failure_paths: Vec<FailureDrop>,
}

impl<'s, 'a> Builder<'s, 'a> {
    fn new(shared: &'s mut Shared<'a>, captures: Option<Vec<Capture<'a>>>) -> Self {
        Self {
            shared,
            captures,
            closure: Slot(0),
            closure_keeps: false,
            slots: 0,
            labels: 0,
            code: Vec::new(),
            positions: Vec::new(),
            span: Span::new(0, 0),
            names: Vec::new(),
            kept: Kept::default(),
            variables: HashMap::default(),
            parts: HashMap::default(),
            present: HashMap::default(),
            by_address: Vec::new(),
            live: live::Live::default(),
            loops: Vec::new(),
            result: Slot(0),
            opens: false,
            exit: Label(0),
            exit_depth: 0,
            failure_slots: Vec::new(),
            failure_paths: Vec::new(),
        }
    }

    /// Lowers the body between the parameters, which are already declared, and one common exit.
    fn finish(
        &mut self,
        id: FunctionId,
        params: u32,
        address_params: Vec<Slot>,
        value: &'a hir::Expr,
        contracts: bool,
    ) {
        self.result = self.slot();
        self.exit = self.label();
        self.exit_depth = self.live.len();
        let body = self.shared.body;
        if contracts {
            body.requires.iter().for_each(|condition| self.contract("requires", condition));
        }
        let is_opened = matches!(id, FunctionId::Opened(_));
        // `ensures` reads the whole result.
        let is_checked = contracts && body.result.is_some();
        self.opens = is_opened && !is_checked;
        self.leave(value);
        self.emit_failure_paths();
        self.op(Op::Label(self.exit));
        self.live.push(self.result);
        if contracts && let Some(result) = body.result {
            self.variables.insert(result, self.result);
            body.ensures.iter().for_each(|condition| self.contract("ensures", condition));
        }
        let mut result = self.result;
        if is_opened && is_checked {
            result = self.slot();
            self.open_whole(self.result, result);
            self.live.push(result);
        }
        self.take(result);
        self.drop_to(0);
        self.op(Op::Return { value: result });
        let mut function = Function {
            id,
            params,
            results: 1,
            address_params,
            slots: self.slots,
            labels: self.labels,
            code: std::mem::take(&mut self.code),
            positions: std::mem::take(&mut self.positions),
            names: std::mem::take(&mut self.names),
        };
        take_at_last_use(&mut function, &self.kept);
        drop_after_last_use(&mut function, &self.kept);
        reuse_addresses(&mut function);
        self.shared.done.push(function);
    }

    fn contract(&mut self, word: &str, condition: &'a hir::Expr) {
        self.at(condition.span);
        let start = self.code.len();
        let holds = self.value(condition);
        let (failed, end) = (self.label(), self.label());
        self.take(holds);
        self.op(Op::Branch { condition: holds, otherwise: failed });
        self.kept.conditions.push(start..self.code.len());
        self.op(Op::Jump(end));
        self.op(Op::Label(failed));
        let text = format!("{word} {}", condition.span.text(self.shared.source));
        let text = self.constant(Constant::Str(text.into()));
        self.call(Callee::Helper(Helper::ContractFailed), vec![text]);
        self.op(Op::Unreachable);
        self.forget_last();
        self.op(Op::Label(end));
    }

    // Slots and labels

    fn slot(&mut self) -> Slot {
        self.slots += 1;
        Slot(self.slots - 1)
    }

    fn label(&mut self) -> Label {
        self.labels += 1;
        Label(self.labels - 1)
    }

    fn op(&mut self, op: Op) {
        self.code.push(op);
    }

    /// Marks the source position of the next operation, which can panic.
    fn at(&mut self, span: Span) {
        self.span = span;
        let operation = self.code.len() as u32;
        let variables = self.live.snapshot();
        self.positions.push(Position { operation, span, variables });
    }

    /// Adds an operation that fills a new slot with a value.
    fn fill(&mut self, op: impl FnOnce(Slot) -> Op) -> Slot {
        let slot = self.slot();
        self.op(op(slot));
        self.live.push(slot);
        slot
    }

    /// The next operation takes the value of this slot.
    fn take(&mut self, slot: Slot) {
        self.take_if_live(slot).expect("only a live slot is taken");
    }

    fn take_if_live(&mut self, slot: Slot) -> Option<Slot> {
        let index = self.live.iter().rposition(|live| *live == slot)?;
        Some(self.live.remove(index))
    }

    /// The next operation reads a field of this type, and can take it when it is the last use.
    fn can_take_field(&mut self, ty: &Type) {
        if !self.shared.context.keeps(ty) {
            self.kept.fields.push(self.code.len());
        }
    }

    fn drop(&mut self, slot: Slot) {
        self.take(slot);
        self.op(Op::Drop { slot });
    }

    /// Code after a call that does not return has no result to drop.
    fn forget_last(&mut self) {
        self.live.pop();
    }

    /// Drops the values above `depth`, the newest first.
    fn drop_to(&mut self, depth: usize) {
        while self.live.len() > depth {
            let slot = self.live.pop().expect("the list is longer than depth");
            self.op(Op::Drop { slot });
        }
    }

    /// Drops the same values on a path that leaves. The code after it still has them.
    fn drop_for_exit(&mut self, depth: usize) {
        let live = self.live[depth..].iter().rev();
        self.code.extend(live.map(|slot| Op::Drop { slot: *slot }));
    }

    fn constant(&mut self, constant: Constant) -> Slot {
        self.fill(|to| Op::Constant { to, constant })
    }

    fn word(&mut self, word: u64) -> Slot {
        self.fill(|to| Op::Word { to, word })
    }

    fn unit(&mut self) -> Slot {
        self.word(UNIT)
    }

    fn call(&mut self, callee: Callee, args: Vec<Slot>) -> Slot {
        // Every call has a position, because the called code can panic.
        self.at(self.span);
        for slot in &args {
            // Addresses are not in the list of live values.
            self.take_if_live(*slot);
        }
        self.fill(|to| Op::Call { to, callee, args })
    }

    /// Moves a value to a slot that several paths fill. The caller adds it to the live slots.
    fn move_to(&mut self, to: Slot, from: Slot) {
        self.take(from);
        self.op(Op::Move { to, from });
    }

    // Variables

    fn variable(&mut self, local: LocalId) -> Slot {
        let slot = self.slot();
        self.variables.insert(local, slot);
        let Local { name, ty, .. } = &self.shared.body.locals[local.0 as usize];
        if self.shared.context.keeps(ty) {
            self.kept.variables.push(slot);
        }
        // `_` is the hidden variable of a pipe step.
        if &**name != "_" {
            if self.shared.context.show_variables {
                self.live.name(slot);
            }
            self.names.push((slot, name.clone()));
        }
        slot
    }

    fn read(&mut self, local: LocalId) -> Slot {
        if let Some(&slot) = self.variables.get(&local) {
            return if self.by_address.contains(&local) {
                self.fill(|to| Op::Load { to, address: slot })
            } else {
                self.fill(|to| Op::Copy { to, from: slot })
            };
        }
        self.read_captured(Capture { local, fields: Vec::new() })
    }

    fn read_captured(&mut self, capture: Capture<'a>) -> Slot {
        let captures = self.captures.as_mut().expect("only a closure uses outer variables");
        let index = captures.iter().position(|known| *known == capture).unwrap_or_else(|| {
            captures.push(capture);
            captures.len() - 1
        });
        let record = self.closure;
        self.fill(|to| Op::Field { to, record, index: index as u32 })
    }

    /// The field of an outer variable that the closure can capture alone. `None` when it is another
    /// expression, or when the closure already has more of the variable.
    fn captured_field(&self, expr: &'a hir::Expr) -> Option<Capture<'a>> {
        let captures = self.captures.as_ref()?;
        let mut fields = Vec::new();
        let mut place = expr;
        while let ExprKind::Field { value, index } = &place.kind {
            fields.push((*index, &place.ty));
            place = value;
        }
        let ExprKind::Local(local) = place.kind else { return None };
        if self.variables.contains_key(&local) {
            return None;
        }
        fields.reverse();
        let has_more = captures.iter().any(|known| {
            known.local == local
                && known.fields.len() < fields.len()
                && fields.starts_with(&known.fields)
        });
        (!has_more).then_some(Capture { local, fields })
    }

    /// The value that a new closure keeps.
    fn capture(&mut self, capture: Capture<'a>) -> Slot {
        let Some(((index, ty), way)) = capture.fields.split_last() else {
            return self.read(capture.local);
        };
        let Some(&slot) = self.variables.get(&capture.local) else {
            return self.read_captured(capture);
        };
        let mut record =
            if self.by_address.contains(&capture.local) { self.peek_at(slot) } else { slot };
        for (index, _) in way {
            let to = self.slot();
            self.op(Op::PeekField { to, record, index: *index });
            record = to;
        }
        self.can_take_field(ty);
        self.fill(|to| Op::Field { to, record, index: *index })
    }

    // Expressions

    /// Lowers an expression. The result is in a live slot, also when the expression never ends;
    /// the code after it cannot run then.
    /// Only the result is a new live slot. Another one would be dropped on paths that never fill it.
    fn value(&mut self, expr: &'a hir::Expr) -> Slot {
        let outer = std::mem::replace(&mut self.span, expr.span);
        let depth = self.live.len();
        let slot = self.value_at(expr);
        debug_assert_eq!(self.live.len(), depth + 1, "{:?}", expr.span.text(self.shared.source));
        self.span = outer;
        slot
    }

    fn indexed_value(&mut self, value: &'a hir::Expr, index: &'a hir::Expr) -> Slot {
        if let Some(text) = self.text_source(value, "to_bytes") {
            let text = self.value(text);
            let index = self.value(index);
            return self.call(Callee::Helper(Helper::TextByte), vec![text, index]);
        }
        let (items, collection, index) = if let Some(text) = self.chars_source(value) {
            if let ExprKind::Literal(Constant::Number(n)) = &index.kind
                && &**n == "0"
                && let Some(first) = self.direct_slice(text, Helper::FirstSliceChar)
            {
                return first;
            }
            // Take the text just as `chars` did, including for last-use panic reports.
            (Items::Other, self.value(text).into(), self.operand(index))
        } else {
            let (collection, index) = self.operands(value, index);
            (self.shared.context.items(&value.ty), collection, index)
        };
        self.at(self.span);
        self.take_operand(collection);
        self.take_operand(index);
        self.fill(|to| Op::Item { to, items, collection, index, is_peek: false })
    }

    fn value_at(&mut self, expr: &'a hir::Expr) -> Slot {
        match &expr.kind {
            ExprKind::Literal(value) => self.literal(value.clone()),
            ExprKind::String(parts) => self.string(parts),
            ExprKind::Local(local) => self.read(*local),
            ExprKind::Const(item) => {
                if let Some(value) = self.shared.context.literals.get(item) {
                    return self.literal(value.clone());
                }
                let function = FunctionId::Body(BodyId { item: *item, method: None });
                // The function can panic.
                self.at(self.span);
                self.fill(|to| Op::Computed { to, function })
            }
            ExprKind::Function(callee) => self.function_value(callee, &expr.ty),
            ExprKind::Default { item, index } => {
                let id = FunctionId::Default(BodyId { item: *item, method: None }, *index);
                self.call(Callee::Function(id), Vec::new())
            }
            ExprKind::Struct { item, spread, fields } => {
                self.structure(*item, spread.as_deref(), fields)
            }
            ExprKind::Variant { item, variant, fields } => {
                if fields.is_empty() {
                    return self.fill(|to| Op::Tag { to, item: *item, variant: *variant });
                }
                let slots = self.fields(fields);
                self.record(Some(*item), *variant, slots)
            }
            ExprKind::Tuple(items) if items.is_empty() => self.unit(),
            ExprKind::Tuple(items) => {
                if let Some(constant) = self.constant_of(expr) {
                    return self.constant(constant);
                }
                let slots = items.iter().map(|item| self.value(item)).collect();
                self.record(None, 0, slots)
            }
            ExprKind::List(items) => {
                if !items.is_empty()
                    && let Some(constant) = self.constant_of(expr)
                {
                    return self.constant(constant);
                }
                let slots = items.iter().map(|item| self.value(item)).collect();
                self.call(Callee::Helper(Helper::List), slots)
            }
            ExprKind::Map(entries) => {
                let mut slots = Vec::new();
                for (key, value) in entries {
                    slots.push(self.value(key));
                    slots.push(self.value(value));
                }
                self.call(Callee::Helper(Helper::Map), slots)
            }
            ExprKind::Range { start, end, inclusive } => {
                let start = self.value(start);
                let end = self.value(end);
                let inclusive = self.word(if *inclusive { TRUE } else { FALSE });
                self.call(Callee::Helper(Helper::Range), vec![start, end, inclusive])
            }
            // A success is the plain value, and the other conversions keep the value too.
            ExprKind::Ok(value) | ExprKind::Convert { value, .. } => self.value(value),
            ExprKind::Err(error) => {
                let error = self.value(error);
                self.take(error);
                self.fill(|to| Op::Err { to, error })
            }
            ExprKind::Not(value) => {
                let value = self.value(value);
                self.take(value);
                self.fill(|to| Op::Not { to, value })
            }
            ExprKind::Negate(value) => {
                if self.is_float(&value.ty) {
                    let value = self.value(value);
                    self.take(value);
                    return self.fill(|to| Op::Negate { to, value });
                }
                // A subtraction of small ints has a direct path. For a `float`, `0 - 0` has the wrong sign.
                let value = self.operand(value);
                let zero = self.word(ZERO);
                self.at(expr.span);
                let operands = self.known_operands(&expr.ty);
                self.typed_operation(BinaryOp::Sub, operands, zero, value)
            }
            ExprKind::Binary { operator, left, right } => {
                self.binary(*operator, left, right, expr.span)
            }
            ExprKind::Field { value, index } => {
                if let Some(capture) = self.captured_field(expr) {
                    return self.read_captured(capture);
                }
                let index = *index;
                let (record, owned) = match self.peek(value) {
                    Some(record) => (record, false),
                    None => (self.value(value), true),
                };
                if !owned {
                    self.can_take_field(&expr.ty);
                }
                let field = self.fill(|to| Op::Field { to, record, index });
                if owned {
                    self.drop(record);
                }
                field
            }
            ExprKind::Index { value, index } => self.indexed_value(value, index),
            ExprKind::Call { callee, receiver, args } => {
                let inline = self
                    .or_other(expr)
                    .or_else(|| self.whole_option(expr))
                    .or_else(|| self.predicate_test(expr))
                    .or_else(|| self.map_error(expr))
                    .or_else(|| self.same_or(expr))
                    .or_else(|| self.tested(expr))
                    .or_else(|| self.direct_slice(expr, Helper::Slice))
                    .or_else(|| self.slice_char_count(expr))
                    .or_else(|| self.character_part(expr))
                    .or_else(|| self.partition_point(expr))
                    .or_else(|| self.length(expr));
                if let Some(value) = inline {
                    return value;
                }
                self.function_call(callee, receiver.as_deref(), args, expr.span)
            }
            ExprKind::CallValue { callee, args } => {
                let mut slots = vec![self.value(callee)];
                slots.extend(args.iter().map(|arg| self.value(arg)).collect::<Vec<_>>());
                self.span = expr.span;
                self.call(Callee::Value, slots)
            }
            ExprKind::Try(value) => {
                let value = self.value(value);
                let (failed, end) = (self.label(), self.label());
                self.op(Op::IsOk { value, otherwise: failed });
                self.op(Op::Jump(end));
                self.op(Op::Label(failed));
                // The failure is already the result that the function returns.
                self.op(Op::Move { to: self.result, from: value });
                self.leave_failure(value);
                self.op(Op::Label(end));
                value
            }
            ExprKind::Closure { params, body } => self.closure(params, body),
            ExprKind::Block { statements, value } => self.block(statements, value.as_deref()),
            ExprKind::If { condition, then, otherwise } => {
                self.if_expr(condition, then, otherwise.as_deref())
            }
            ExprKind::Match { value, in_place: true, arms } => self.match_in_place(value, arms),
            ExprKind::Match { value, arms, .. } => self.match_expr(value, arms),
            ExprKind::Loop(body) => self.loop_expr(body),
            ExprKind::While { condition, body } => self.while_loop(condition, body),
            ExprKind::For { pattern, values, iterate, body } => {
                self.for_loop(pattern, values, iterate.is_some(), body)
            }
            ExprKind::Return(value) => {
                match value {
                    Some(value) => self.leave(value),
                    None => {
                        let unit = self.unit();
                        self.leave_with(unit);
                    }
                }
                self.after_exit()
            }
            ExprKind::Break(value) => {
                let value = value.as_ref().map(|value| self.value(value));
                let (end, result, depth) = {
                    let context = self.loops.last().expect("the checker found the loop");
                    (context.end, context.result, context.depth)
                };
                if let Some(result) = result {
                    let value = value.unwrap_or_else(|| self.unit());
                    self.move_to(result, value);
                }
                self.drop_for_exit(depth);
                self.op(Op::Jump(end));
                self.after_exit()
            }
            ExprKind::Continue => {
                let context = self.loops.last().expect("the checker found the loop");
                let (next, depth) = (context.next, context.depth);
                self.drop_for_exit(depth);
                self.op(Op::Jump(next));
                self.after_exit()
            }
            // Only the runtime function for `slice` gets it.
            ExprKind::Length => self.word(UNIT),
            ExprKind::Invalid => unreachable!("a program with errors is not lowered"),
        }
    }

    /// Ends the function with this value.
    fn leave(&mut self, value: &'a hir::Expr) {
        if !self.opens {
            let value = self.value(value);
            return self.leave_with(value);
        }
        self.open_into(value, self.result);
        self.jump_to_exit();
    }

    fn leave_with(&mut self, value: Slot) {
        self.move_to(self.result, value);
        self.jump_to_exit();
    }

    /// Only the failing path takes the expression result. The success path keeps it live.
    fn leave_failure(&mut self, value: Slot) {
        debug_assert_eq!(self.live.last(), Some(&value));
        let depth = self.live.len() - 1;
        let shared = self.live.shared_depth(depth).max(self.exit_depth);
        self.failure_slots.truncate(shared - self.exit_depth);
        let older = self.failure_slots.last().map_or(0, |index| index + 1);
        let mut jump =
            (older != self.failure_paths.len() && shared < depth).then(|| self.failure_target());
        for &slot in &self.live[shared..depth] {
            self.failure_slots.push(self.failure_paths.len());
            self.failure_paths.push(FailureDrop { slot, entry: None, jump: jump.take() });
        }
        let target = self.failure_target();
        self.op(Op::Jump(target));
    }

    fn failure_target(&mut self) -> Label {
        let Some(&index) = self.failure_slots.last() else { return self.exit };
        if let Some(label) = self.failure_paths[index].entry {
            return label;
        }
        let label = self.label();
        self.failure_paths[index].entry = Some(label);
        label
    }

    fn emit_failure_paths(&mut self) {
        for drop in self.failure_paths.drain(..).rev() {
            if let Some(entry) = drop.entry {
                self.code.push(Op::Label(entry));
            }
            self.code.push(Op::Drop { slot: drop.slot });
            if let Some(target) = drop.jump {
                self.code.push(Op::Jump(target));
            }
        }
    }

    fn jump_to_exit(&mut self) {
        self.drop_for_exit(self.exit_depth);
        self.op(Op::Jump(self.exit));
    }

    /// A slot for the result of code that never ends. The code after it cannot run.
    fn after_exit(&mut self) -> Slot {
        self.unit()
    }

    fn small_word(text: &str) -> Option<u64> {
        let number = text.parse::<i64>().ok()?;
        (i64::MIN >> 1..=i64::MAX >> 1).contains(&number).then_some(((number << 1) | 1) as u64)
    }

    fn literal(&mut self, constant: Constant) -> Slot {
        if let Constant::Bool(value) = constant {
            return self.word(if value { TRUE } else { FALSE });
        }
        if let Constant::Number(text) = &constant
            && let Some(word) = Self::small_word(text)
        {
            return self.word(word);
        }
        self.constant(constant)
    }

    /// A literal or a constant that is one, or a list or tuple of them: all uses share one value, which a change copies.
    fn constant_of(&self, expr: &hir::Expr) -> Option<Constant> {
        let all = |items: &[hir::Expr]| -> Option<Box<[Constant]>> {
            items.iter().map(|item| self.constant_of(item)).collect()
        };
        match &expr.kind {
            ExprKind::Literal(constant) => Some(constant.clone()),
            ExprKind::Const(item) => self.shared.context.literals.get(item).cloned(),
            ExprKind::String(parts) => match &parts[..] {
                [] => Some(Constant::Str("".into())),
                [Part::Text(span)] => Some(literal::string(span.text(self.shared.source))),
                _ => None,
            },
            ExprKind::List(items) => all(items).map(Constant::List),
            ExprKind::Tuple(items) if !items.is_empty() => all(items).map(Constant::Tuple),
            _ => None,
        }
    }

    fn string(&mut self, parts: &'a [Part]) -> Slot {
        let source = self.shared.source;
        let text = |span: &Span| literal::string(span.text(source));
        match parts {
            [] => self.constant(Constant::Str("".into())),
            [Part::Text(span)] => self.constant(text(span)),
            _ => {
                let mut slots = Vec::new();
                for part in parts {
                    slots.push(match part {
                        Part::Text(span) => self.constant(text(span)),
                        Part::Value(value) => self.value(value),
                    });
                }
                self.call(Callee::Helper(Helper::Interpolate), slots)
            }
        }
    }

    fn record(&mut self, item: Option<ItemId>, variant: u32, fields: Vec<Slot>) -> Slot {
        fields.iter().for_each(|slot| self.take(*slot));
        self.fill(|to| Op::Record { to, item, variant, fields })
    }

    /// Evaluates fields in the written order and returns their slots in the declared order.
    fn fields(&mut self, fields: &'a [(u32, hir::Expr)]) -> Vec<Slot> {
        let mut slots: Vec<_> =
            fields.iter().map(|(index, value)| (*index, self.value(value))).collect();
        slots.sort_by_key(|(index, _)| *index);
        slots.into_iter().map(|(_, slot)| slot).collect()
    }

    fn structure(
        &mut self,
        item: ItemId,
        spread: Option<&'a hir::Expr>,
        fields: &'a [(u32, hir::Expr)],
    ) -> Slot {
        let Some(spread) = spread else {
            if fields.is_empty() {
                return self.fill(|to| Op::Tag { to, item, variant: 0 });
            }
            let slots = self.fields(fields);
            return self.record(Some(item), 0, slots);
        };
        // The old record is changed in place when nothing else uses it.
        // When nobody can see the order, the new fields come first: they can then take values out of
        // the old record.
        let is_last = matches!(spread.kind, ExprKind::Local(local)
            if !self.shared.body.locals[local.0 as usize].changed
                || fields.iter().all(|(_, value)| self.changes_nothing(value)));
        let first = (!is_last).then(|| self.value(spread));
        let values: Vec<_> =
            fields.iter().map(|(index, value)| (*index, self.value(value))).collect();
        let record = first.unwrap_or_else(|| self.value(spread));
        let base = self.address_of(record);
        for (index, value) in values {
            let address = self.slot();
            self.op(Op::FieldAddress { to: address, record: base, index });
            self.take(value);
            self.op(Op::Store { address, value });
        }
        record
    }

    fn address_of(&mut self, slot: Slot) -> Slot {
        let to = self.slot();
        self.op(Op::AddressOf { to, slot });
        to
    }

    fn binary(
        &mut self,
        operator: BinaryOp,
        left: &'a hir::Expr,
        right: &'a hir::Expr,
        span: Span,
    ) -> Slot {
        if let BinaryOp::And | BinaryOp::Or = operator {
            return self.short_circuit(operator, left, right);
        }
        if let Some(compare) = self.own_order(operator, &left.ty) {
            let args = vec![self.value(left), self.value(right)];
            self.span = span;
            let order = self.call(compare, args);
            let zero = self.word(ZERO);
            return self.typed_operation(operator, Operands::Ints, order, zero);
        }
        if let BinaryOp::Eq | BinaryOp::NotEq = operator
            && equality::has_written_fields(right)
        {
            return self.equality_of_fields(operator, left, right);
        }
        let operands = self.known_operands(&left.ty);
        if operands == Operands::Ints
            && let Some(result) = self.compare_bound(operator, left, right, span)
        {
            return result;
        }
        let (left, right) = if operator == BinaryOp::Add && self.shared.context.joins(&left.ty) {
            // The left value can grow without a copy when this is its last use.
            (self.value(left).into(), self.value(right).into())
        } else {
            self.operands(left, right)
        };
        self.at(span);
        self.typed_operation(operator, operands, left, right)
    }

    fn large_bound(&self, expr: &hir::Expr) -> Option<Box<str>> {
        let (value, negate) = match &expr.kind {
            ExprKind::Negate(value) => (&**value, true),
            _ => (expr, false),
        };
        let Constant::Number(text) = self.constant_of(value)? else { return None };
        let signed = if negate { literal::negate_number(&text) } else { text };
        Self::small_word(&signed).is_none().then_some(signed)
    }

    /// Put the constant on the right. Only a boxed integer can reach or cross it.
    fn compare_bound(
        &mut self,
        operator: BinaryOp,
        left: &'a hir::Expr,
        right: &'a hir::Expr,
        span: Span,
    ) -> Option<Slot> {
        use BinaryOp::{Greater, GreaterEq, Less, LessEq};
        let reversed = match operator {
            Less => Greater,
            LessEq => GreaterEq,
            Greater => Less,
            GreaterEq => LessEq,
            _ => return None,
        };
        let (operator, value, bound) = match self.large_bound(right) {
            Some(bound) => (operator, left, bound),
            None => (reversed, right, self.large_bound(left)?),
        };
        let small_result = matches!(operator, Greater | GreaterEq) == bound.starts_with('-');
        let value = self.operand(value);
        self.take_operand(value);
        self.at(span);
        Some(self.fill(|to| Op::CompareBound { to, operator, value, bound, small_result }))
    }

    /// The `compare` function that `operator` calls, for a type that has one in Osso.
    fn own_order(&self, operator: BinaryOp, ty: &Type) -> Option<Callee> {
        let is_order = matches!(
            operator,
            BinaryOp::Less | BinaryOp::LessEq | BinaryOp::Greater | BinaryOp::GreaterEq
        );
        if !is_order
            || !matches!(ty, Type::Named(_))
            || self.known_operands(ty) != Operands::Unknown
        {
            return None;
        }
        let compare = self.prelude_method("Ord", ty);
        matches!(compare, Callee::Function(_)).then_some(compare)
    }

    /// Two values that one operation reads. The first can stay in its variable only when the second
    /// cannot change it.
    fn operands(&mut self, first: &'a hir::Expr, second: &'a hir::Expr) -> (Operand, Operand) {
        let kept = if self.changes_nothing(second) { self.peek(first) } else { None };
        let first = kept.map_or_else(|| self.value(first).into(), Operand::kept);
        (first, self.operand(second))
    }

    fn operand(&mut self, expr: &'a hir::Expr) -> Operand {
        self.peek(expr).map_or_else(|| self.value(expr).into(), Operand::kept)
    }

    /// A variable, constant, field, list item, text or byte literal without its own reference.
    fn peek(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        match &expr.kind {
            ExprKind::Literal(_) | ExprKind::String(_) => self.peek_literal(expr),
            ExprKind::Local(local) => {
                let slot = *self.variables.get(local)?;
                if !self.by_address.contains(local) {
                    return Some(slot);
                }
                Some(self.peek_at(slot))
            }
            ExprKind::Const(item) if self.shared.context.literals.contains_key(item) => {
                self.peek_literal(expr)
            }
            ExprKind::Const(item) if !self.is_float(&expr.ty) => {
                // The function can panic.
                self.at(expr.span);
                let function = FunctionId::Body(BodyId { item: *item, method: None });
                let to = self.slot();
                self.op(Op::PeekComputed { to, function });
                Some(to)
            }
            ExprKind::Field { value, index } => {
                let record = self.peek(value)?;
                let to = self.slot();
                self.op(Op::PeekField { to, record, index: *index });
                Some(to)
            }
            ExprKind::Index { value, index }
                if self.shared.context.is_list(&value.ty) && self.changes_nothing(index) =>
            {
                let collection = Operand::kept(self.peek(value)?);
                let index = match self.peek(index) {
                    Some(slot) => Operand::kept(slot),
                    None => self.value(index).into(),
                };
                self.at(expr.span);
                self.take_operand(index);
                let to = self.slot();
                self.op(Op::Item { to, items: Items::List, collection, index, is_peek: true });
                Some(to)
            }
            _ => None,
        }
    }

    fn peek_literal(&mut self, expr: &hir::Expr) -> Option<Slot> {
        match self.constant_of(expr)? {
            data @ (Constant::Str(_) | Constant::Bytes(_)) => Some(self.peek_constant(data)),
            _ => None,
        }
    }

    fn peek_constant(&mut self, constant: Constant) -> Slot {
        let to = self.slot();
        self.op(Op::PeekConstant { to, constant });
        to
    }

    fn peek_at(&mut self, address: Slot) -> Slot {
        let to = self.slot();
        self.op(Op::Peek { to, address });
        to
    }

    /// Whether this expression certainly changes no variable and does not leave the function.
    fn changes_nothing(&self, expr: &hir::Expr) -> bool {
        match &expr.kind {
            ExprKind::Literal(_)
            | ExprKind::Local(_)
            | ExprKind::Const(_)
            | ExprKind::Closure { .. }
            | ExprKind::Function(_) => true,
            ExprKind::Not(value) | ExprKind::Negate(value) | ExprKind::Field { value, .. } => {
                self.changes_nothing(value)
            }
            ExprKind::Variant { fields, .. } | ExprKind::Struct { spread: None, fields, .. } => {
                fields.iter().all(|(_, value)| self.changes_nothing(value))
            }
            ExprKind::Tuple(items) => items.iter().all(|item| self.changes_nothing(item)),
            ExprKind::Binary { left, right, .. }
            | ExprKind::Index { value: left, index: right } => {
                self.changes_nothing(left) && self.changes_nothing(right)
            }
            ExprKind::Call { callee, receiver, args } => {
                self.shared.context.signature(callee).receiver != Some(true)
                    && receiver.iter().all(|receiver| self.changes_nothing(receiver))
                    && args.iter().all(|arg| !arg.mutable && self.changes_nothing(&arg.value))
            }
            _ => false,
        }
    }

    fn take_operand(&mut self, operand: Operand) {
        if !operand.is_kept {
            self.take(operand.slot);
        }
    }

    fn is_float(&self, ty: &Type) -> bool {
        self.known_operands(ty) == Operands::Floats
    }

    fn known_operands(&self, ty: &Type) -> Operands {
        match ty {
            Type::Named(named) if named.item == self.shared.context.int => Operands::Ints,
            Type::Named(named) if named.item == self.shared.context.float => Operands::Floats,
            Type::Named(named)
                if [self.shared.context.str, self.shared.context.bytes].contains(&named.item) =>
            {
                Operands::ByteSequences
            }
            _ => Operands::Unknown,
        }
    }

    fn operation(
        &mut self,
        operator: BinaryOp,
        left: impl Into<Operand>,
        right: impl Into<Operand>,
    ) -> Slot {
        self.typed_operation(operator, Operands::Unknown, left, right)
    }

    fn typed_operation(
        &mut self,
        operator: BinaryOp,
        operands: Operands,
        left: impl Into<Operand>,
        right: impl Into<Operand>,
    ) -> Slot {
        let (left, right) = (left.into(), right.into());
        self.take_operand(left);
        self.take_operand(right);
        self.fill(|to| Op::Binary { operator, operands, to, left, right })
    }

    fn short_circuit(
        &mut self,
        operator: BinaryOp,
        left: &'a hir::Expr,
        right: &'a hir::Expr,
    ) -> Slot {
        let result = self.slot();
        let (is_false, end) = (self.label(), self.label());
        let left = self.value(left);
        self.take(left);
        self.op(Op::Branch { condition: left, otherwise: is_false });
        let decided = if operator == BinaryOp::And { None } else { Some(TRUE) };
        self.short_side(result, decided, right);
        self.op(Op::Jump(end));
        self.op(Op::Label(is_false));
        let decided = if operator == BinaryOp::And { Some(FALSE) } else { None };
        self.short_side(result, decided, right);
        self.op(Op::Label(end));
        self.live.push(result);
        result
    }

    /// The result that the left side decides, or the value of the right side.
    fn short_side(&mut self, result: Slot, decided: Option<u64>, right: &'a hir::Expr) {
        let value = match decided {
            Some(word) => self.word(word),
            None => self.value(right),
        };
        self.move_to(result, value);
    }

    // Calls

    fn function_call(
        &mut self,
        callee: &hir::Callee,
        receiver: Option<&'a hir::Expr>,
        args: &'a [hir::Arg],
        span: Span,
    ) -> Slot {
        if callee.item == self.shared.context.assert {
            let start = self.code.len();
            let result = self.assert(&args[0].value, span);
            self.kept.conditions.push(start..self.code.len());
            return result;
        }
        let args = self.arguments(callee, receiver, args, span);
        let code = self.shared.context.callee(callee);
        self.call(code, args)
    }

    fn arguments(
        &mut self,
        callee: &hir::Callee,
        receiver: Option<&'a hir::Expr>,
        args: &'a [hir::Arg],
        span: Span,
    ) -> Vec<Slot> {
        let signature = self.shared.context.signature(callee);
        // Values first, in the written order. The addresses follow when no other code can run.
        let first = usize::from(receiver.is_some());
        let mut slots = vec![None; first + signature.params.len()];
        let mut places = Vec::new();
        let mut argument = |index, mutable, value| {
            if mutable {
                places.push((index, self.place(value)));
            } else {
                slots[index] = Some(self.value(value));
            }
        };
        if let Some(receiver) = receiver {
            argument(0, signature.receiver == Some(true), receiver);
        }
        for arg in args {
            argument(first + arg.param as usize, arg.mutable, &arg.value);
        }
        if args.len() < signature.params.len() {
            self.fill_defaults(callee, &mut slots[first..]);
        }
        let shapes = self.shapes(callee);
        self.span = span;
        // Computing an address can panic before the call records its position.
        if !places.is_empty() {
            self.at(span);
        }
        for (index, place) in places {
            slots[index] = Some(self.address(place, false));
        }
        let mut values: Vec<_> =
            slots.into_iter().map(|slot| slot.expect("a checked argument")).collect();
        values.extend(shapes);
        values
    }

    /// The hidden arguments: the type for each `T: Reflect` of the function.
    fn shapes(&mut self, callee: &hir::Callee) -> Vec<Slot> {
        let context = self.shared.context;
        let signature = context.signature(callee);
        let mut shapes = Vec::new();
        for (index, generic) in signature.generics.iter().enumerate() {
            if generic.bounds.iter().any(|bound| bound.item == context.reflect) {
                shapes.push(self.shape(&callee.type_args[signature.outer_generics + index]));
            }
        }
        shapes
    }

    fn shape(&mut self, ty: &Type) -> Slot {
        let known = &self.shared.body.shapes;
        if let Type::Param(index) = ty {
            let found = known.iter().find(|(param, _)| param == index);
            return self.read(found.expect("the checker requires `Reflect`").1);
        }
        // The constant refers to the types of this function by their position in `known`.
        let count = known.iter().map(|(param, _)| param + 1).max().unwrap_or(0);
        let mut args = vec![Type::Unknown; count as usize];
        for (position, (param, _)) in known.iter().enumerate() {
            args[*param as usize] = Type::Param(position as u32);
        }
        let shape = self.fill(|to| Op::Shape { to, ty: ty.substitute(&args, None) });
        if known.is_empty() {
            return shape;
        }
        let mut slots = vec![shape];
        slots.extend(known.iter().map(|(_, local)| self.read(*local)).collect::<Vec<_>>());
        self.call(Callee::Helper(Helper::Shape), slots)
    }

    /// For a trait method the trait declares the defaults. Mutable arguments have no default.
    fn fill_defaults(&mut self, callee: &hir::Callee, slots: &mut [Option<Slot>]) {
        let owner = BodyId { item: callee.item, method: callee.method };
        let params = &self.shared.context.signature(callee).params;
        for (index, slot) in slots.iter_mut().enumerate() {
            if slot.is_none() && params[index].has_default {
                let id = FunctionId::Default(owner, index as u32);
                let shapes = self.shapes(callee);
                *slot = Some(self.call(Callee::Function(id), shapes));
            }
        }
    }

    /// Shows both sides when a comparison is false.
    fn assert(&mut self, condition: &'a hir::Expr, span: Span) -> Slot {
        let mut sides = Vec::new();
        let holds = match &condition.kind {
            ExprKind::Binary { operator, left, right }
                if !matches!(operator, BinaryOp::And | BinaryOp::Or) =>
            {
                let operands = self.known_operands(&left.ty);
                let left = self.value(left);
                let right = self.value(right);
                sides = vec![left, right];
                self.at(span);
                self.typed_operation(*operator, operands, Operand::kept(left), Operand::kept(right))
            }
            _ => self.value(condition),
        };
        let (failed, end) = (self.label(), self.label());
        self.take(holds);
        self.op(Op::Branch { condition: holds, otherwise: failed });
        sides.iter().rev().for_each(|slot| self.op(Op::Drop { slot: *slot }));
        self.op(Op::Jump(end));
        self.op(Op::Label(failed));
        self.at(span);
        let text = span.text(self.shared.source);
        let text = self.constant(Constant::Str(text.into()));
        let args = std::iter::once(text).chain(sides).collect();
        self.call(Callee::Helper(Helper::AssertFailed), args);
        self.op(Op::Unreachable);
        self.forget_last();
        self.op(Op::Label(end));
        self.unit()
    }

    /// A function as a value is a closure that calls it. It holds the hidden arguments.
    fn function_value(&mut self, callee: &hir::Callee, ty: &Type) -> Slot {
        let Type::Function { params, .. } = ty else { unreachable!("it is a function") };
        let count = params.len() as u32;
        let captures = self.shapes(callee);
        captures.iter().for_each(|slot| self.take(*slot));
        let id = self.next_closure();
        let closure = Slot(count);
        let result = Slot(count + 1 + captures.len() as u32);
        let mut code = Vec::new();
        for index in 0..captures.len() as u32 {
            code.push(Op::Field { to: Slot(count + 1 + index), record: closure, index });
        }
        let args = (0..result.0).map(Slot).filter(|slot| *slot != closure).collect();
        let callee = self.shared.context.callee(callee);
        code.push(Op::Drop { slot: closure });
        code.push(Op::Call { to: result, callee, args });
        code.push(Op::Return { value: result });
        self.shared.done.push(Function {
            id,
            params: count + 1,
            results: 1,
            address_params: Vec::new(),
            slots: result.0 + 1,
            labels: 0,
            code,
            positions: Vec::new(),
            names: Vec::new(),
        });
        self.fill(|to| Op::Closure { to, function: id, captures })
    }

    fn next_closure(&mut self) -> FunctionId {
        self.shared.closures += 1;
        FunctionId::Closure(self.shared.id, self.shared.closures - 1)
    }

    fn closure(&mut self, params: &'a [LocalId], body: &'a hir::Expr) -> Slot {
        let id = self.next_closure();
        let mut inner = Builder::new(self.shared, Some(Vec::new()));
        for param in params {
            let slot = inner.variable(*param);
            inner.live.push(slot);
        }
        inner.closure = inner.slot();
        let closure = inner.closure;
        inner.live.push(closure);
        inner.finish(id, params.len() as u32 + 1, Vec::new(), body, false);
        let captured = inner.captures.take().expect("a closure has captures");
        self.closure_keeps = captured.iter().any(|capture| {
            let ty = capture.fields.last().map_or_else(
                || &self.shared.body.locals[capture.local.0 as usize].ty,
                |(_, ty)| *ty,
            );
            can_hold(ty, &self.shared.context.resources)
        });
        let captures: Vec<_> = captured.into_iter().map(|capture| self.capture(capture)).collect();
        captures.iter().for_each(|slot| self.take(*slot));
        self.fill(|to| Op::Closure { to, function: id, captures })
    }

    // Places

    /// Evaluates the indexes of a place, but does not touch the place yet.
    fn place(&mut self, expr: &'a hir::Expr) -> Place {
        match &expr.kind {
            ExprKind::Local(local) => Place { local: *local, steps: Vec::new() },
            ExprKind::Field { value, index } => {
                let mut place = self.place(value);
                place.steps.push(Step::Field(*index));
                place
            }
            ExprKind::Index { value, index } => {
                let is_list = self.shared.context.is_list(&value.ty);
                let mut place = self.place(value);
                place.steps.push(Step::Index { index: self.value(index), is_list });
                place
            }
            _ => unreachable!("the checker allows only variables and their parts"),
        }
    }

    /// The slot of a variable, when the place is all of it.
    fn whole_variable(&self, place: &Place) -> Option<Slot> {
        let is_whole = place.steps.is_empty() && !self.by_address.contains(&place.local);
        is_whole.then(|| self.variables.get(&place.local).copied()).flatten()
    }

    /// The address of a place. With `create`, the last step can add a map key.
    fn address(&mut self, place: Place, create: bool) -> Slot {
        let slot =
            *self.variables.get(&place.local).expect("a closure changes only its own variables");
        let mut address =
            if self.by_address.contains(&place.local) { slot } else { self.address_of(slot) };
        let last = place.steps.len();
        for (position, step) in place.steps.into_iter().enumerate() {
            let to = self.slot();
            match step {
                Step::Field(index) => self.op(Op::FieldAddress { to, record: address, index }),
                Step::Index { index, is_list } => {
                    self.take(index);
                    let create = create && position + 1 == last;
                    self.op(Op::ItemAddress { to, is_list, collection: address, index, create });
                }
            }
            address = to;
        }
        address
    }

    // Statements

    fn block(&mut self, statements: &'a [Statement], value: Option<&'a hir::Expr>) -> Slot {
        let depth = self.live.len();
        statements.iter().for_each(|statement| self.statement(statement));
        let value = match value {
            Some(value) => self.value(value),
            None => self.unit(),
        };
        self.keep(value, depth)
    }

    /// Drops everything above `depth` except this value.
    fn keep(&mut self, value: Slot, depth: usize) -> Slot {
        self.take(value);
        self.drop_to(depth);
        self.live.push(value);
        value
    }

    fn statement(&mut self, statement: &'a Statement) {
        match statement {
            Statement::Let { pattern, value, otherwise } => {
                // A plain variable gets the value without a copy.
                if let hir::PatternKind::Binding(local) = pattern.kind {
                    let is_closure = matches!(value.kind, ExprKind::Closure { .. });
                    let value = self.value(value);
                    let slot = self.variable(local);
                    if is_closure && !self.closure_keeps {
                        self.kept.variables.retain(|kept| *kept != slot);
                    }
                    self.move_to(slot, value);
                    self.live.push(slot);
                    return;
                }
                let value = self.matched_value(value, pattern::binds_whole(pattern));
                if let Some(otherwise) = otherwise {
                    let (failed, end) = (self.label(), self.label());
                    self.test(pattern, value, failed);
                    self.op(Op::Jump(end));
                    self.op(Op::Label(failed));
                    let depth = self.live.len();
                    self.value(otherwise);
                    // The block never ends, so its result needs no drop.
                    self.live.truncate(depth);
                    self.op(Op::Unreachable);
                    self.op(Op::Label(end));
                }
                self.bind(pattern, value);
                self.drop_matched(value);
            }
            Statement::Assign {
                place: hir::Expr { kind: ExprKind::Index { value: data, index }, span, .. },
                operator,
                value,
            } if self.shared.context.is_bytes(&data.ty) => {
                self.set_byte(data, index, *operator, value, *span);
            }
            Statement::Assign { place, operator, value } => {
                let span = place.span;
                let context = self.shared.context;
                let joins = context.joins(&place.ty);
                let operands = self.known_operands(&place.ty);
                let place = self.place(place);
                let value = self.value(value);
                self.at(span);
                if (operator.is_none() || !joins)
                    && let Some(slot) = self.whole_variable(&place)
                {
                    let value = match operator {
                        None => value,
                        Some(operator) => {
                            self.typed_operation(*operator, operands, Operand::kept(slot), value)
                        }
                    };
                    self.take(value);
                    self.op(Op::Drop { slot });
                    self.op(Op::Move { to: slot, from: value });
                    return;
                }
                let address = self.address(place, operator.is_none());
                let value = match operator {
                    None => value,
                    // The place gives its value away, so the value can grow without a copy.
                    Some(operator) if joins => {
                        let old = self.fill(|to| Op::Load { to, address });
                        let empty = self.unit();
                        self.take(empty);
                        self.op(Op::Store { address, value: empty });
                        self.operation(*operator, old, value)
                    }
                    Some(operator) => {
                        let old = self.slot();
                        self.op(Op::Peek { to: old, address });
                        self.typed_operation(*operator, operands, Operand::kept(old), value)
                    }
                };
                self.take(value);
                self.op(Op::Store { address, value });
            }
            Statement::Expr(value) => {
                if !self.discard(value) {
                    let value = self.value(value);
                    self.drop(value);
                }
            }
        }
    }

    /// `data[index] = value`. A byte has no address that a value could be at.
    fn set_byte(
        &mut self,
        data: &'a hir::Expr,
        index: &'a hir::Expr,
        operator: Option<BinaryOp>,
        value: &'a hir::Expr,
        span: Span,
    ) {
        let place = self.place(data);
        let index = self.value(index);
        let mut value = self.value(value);
        self.at(span);
        let address = self.address(place, false);
        if let Some(operator) = operator {
            let collection = Operand::kept(self.peek_at(address));
            let index = Operand::kept(index);
            let old = self.fill(|to| Op::Item {
                to,
                items: Items::Bytes,
                collection,
                index,
                is_peek: false,
            });
            value = self.typed_operation(operator, Operands::Ints, old, value);
        }
        let done = self.call(Callee::Helper(Helper::SetByte), vec![address, index, value]);
        self.drop(done);
    }

    // Control flow

    /// Continues when the condition holds, with its variables declared. The slots above the old
    /// depth belong to the caller. Otherwise jumps to `failed` without new live slots.
    fn condition(&mut self, condition: &'a Condition, failed: Label) {
        match condition {
            Condition::Value(value) => {
                let holds = self.value(value);
                self.take(holds);
                self.op(Op::Branch { condition: holds, otherwise: failed });
            }
            Condition::Let { pattern, value, in_place: true } => {
                let place = self.place(value);
                let address = self.address(place, false);
                let value = self.peek_at(address);
                self.test(pattern, value, failed);
                self.bind_in_place(pattern, address);
            }
            Condition::Let { pattern, value, .. } => {
                let holds_resource = self.shared.context.can_hold_resource(&value.ty);
                let depth = self.live.len();
                let value = self.matched_value(value, pattern::binds_whole(pattern));
                let (no_match, matches) = (self.label(), self.label());
                self.test(pattern, value, no_match);
                self.op(Op::Jump(matches));
                self.op(Op::Label(no_match));
                self.drop_for_exit(depth);
                self.op(Op::Jump(failed));
                self.op(Op::Label(matches));
                self.bind(pattern, value);
                if holds_resource {
                    // It stays open to the end of the block, also when the pattern does not name it.
                    self.forget_matched(value);
                } else {
                    self.drop_matched(value);
                }
            }
            Condition::And(left, right) => {
                let depth = self.live.len();
                self.condition(left, failed);
                let variables = self.live[depth..].to_vec();
                let (no_match, matches) = (self.label(), self.label());
                self.condition(right, no_match);
                self.op(Op::Jump(matches));
                self.op(Op::Label(no_match));
                self.code.extend(variables.iter().rev().map(|slot| Op::Drop { slot: *slot }));
                self.op(Op::Jump(failed));
                self.op(Op::Label(matches));
            }
        }
    }

    /// Lowers a branch into `target`, with only the outer slots live after it.
    fn branch(&mut self, target: Target, value: &'a hir::Expr, depth: usize) {
        match target {
            Target::Whole(result) => {
                let value = self.value(value);
                let value = self.keep(value, depth);
                self.move_to(result, value);
            }
            Target::Parts(parts) => {
                self.fill_parts(value, parts);
                self.drop_to(depth);
            }
            Target::Opened(to) => {
                self.open_into(value, to);
                self.drop_to(depth);
            }
        }
    }

    /// Lowers a tuple into one slot for each item. A branch that has the items does not build it.
    fn fill_parts(&mut self, value: &'a hir::Expr, parts: &[Slot]) {
        match &value.kind {
            ExprKind::Tuple(items) => {
                let items: Vec<_> = items.iter().map(|item| self.value(item)).collect();
                parts.iter().zip(items).for_each(|(part, item)| self.move_to(*part, item));
            }
            ExprKind::Block { statements, value: Some(value) } => {
                let depth = self.live.len();
                statements.iter().for_each(|statement| self.statement(statement));
                self.fill_parts(value, parts);
                self.drop_to(depth);
            }
            ExprKind::If { condition, then, otherwise: Some(otherwise) } => {
                self.if_into(condition, then, Some(otherwise), Target::Parts(parts));
            }
            ExprKind::Match { value, in_place: false, arms } => {
                self.match_into(value, arms, Target::Parts(parts));
            }
            _ => {
                let record = self.value(value);
                for (index, part) in parts.iter().enumerate() {
                    self.op(Op::Field { to: *part, record, index: index as u32 });
                }
                self.drop(record);
            }
        }
    }

    fn if_expr(
        &mut self,
        condition: &'a Condition,
        then: &'a hir::Expr,
        otherwise: Option<&'a hir::Expr>,
    ) -> Slot {
        let result = self.slot();
        self.if_into(condition, then, otherwise, Target::Whole(result));
        self.live.push(result);
        result
    }

    /// The caller adds the slots of the target to the live slots.
    fn if_into(
        &mut self,
        condition: &'a Condition,
        then: &'a hir::Expr,
        otherwise: Option<&'a hir::Expr>,
        target: Target,
    ) {
        let (failed, end) = (self.label(), self.label());
        let depth = self.live.len();
        self.condition(condition, failed);
        self.branch(target, then, depth);
        self.op(Op::Jump(end));
        self.op(Op::Label(failed));
        match (otherwise, target) {
            (Some(otherwise), _) => self.branch(target, otherwise, depth),
            (None, Target::Whole(result)) => {
                let unit = self.unit();
                self.move_to(result, unit);
            }
            (None, _) => unreachable!("an `if` without `else` has no value"),
        }
        self.op(Op::Label(end));
    }

    fn match_expr(&mut self, value: &'a hir::Expr, arms: &'a [hir::Arm]) -> Slot {
        let result = self.slot();
        self.match_into(value, arms, Target::Whole(result));
        self.live.push(result);
        result
    }

    /// The caller adds the slots of the target to the live slots.
    fn match_into(&mut self, value: &'a hir::Expr, arms: &'a [hir::Arm], target: Target) {
        // Without variables, nothing uses the value after the tests, which come before each arm.
        let only_tests = arms.iter().all(|arm| {
            !pattern::has_variables(&arm.pattern)
                && arm.guard.as_ref().is_none_or(|guard| self.changes_nothing(guard))
        });
        if only_tests && let Some(value) = self.peek(value) {
            let depth = self.live.len();
            self.match_arms(value, arms, target, depth);
            return;
        }
        let whole = arms.iter().any(|arm| pattern::binds_whole(&arm.pattern));
        let holds_resource = self.shared.context.can_hold_resource(&value.ty);
        let depth = self.live.len();
        let value = self.matched_value(value, whole);
        if holds_resource {
            self.match_arms(value, arms, target, self.live.len());
            self.drop_matched(value);
        } else {
            self.match_arms(value, arms, target, depth);
            self.live.truncate(depth);
            self.forget_matched(value);
        }
    }

    /// The live slots from `depth` on belong to the matched value. Each arm drops them.
    fn match_arms(&mut self, value: Slot, arms: &'a [hir::Arm], target: Target, depth: usize) {
        let end = self.label();
        let matched = depth..self.live.len();
        for arm in arms {
            let next = self.label();
            self.test(&arm.pattern, value, next);
            self.bind(&arm.pattern, value);
            self.finish_arm(arm, target, matched.clone(), next, end);
        }
        // The arms cover every value.
        self.op(Op::Unreachable);
        self.op(Op::Label(end));
    }

    /// Lowers the guard and the body of an arm, whose variables are above the slots of the matched
    /// value. The body starts without that value, so a change of the place that it came from needs no
    /// copy.
    fn finish_arm(
        &mut self,
        arm: &'a hir::Arm,
        target: Target,
        matched: Range<usize>,
        next: Label,
        end: Label,
    ) {
        if let Some(guard) = &arm.guard {
            let holds = self.value(guard);
            self.take(holds);
            let (failed, passed) = (self.label(), self.label());
            self.op(Op::Branch { condition: holds, otherwise: failed });
            self.op(Op::Jump(passed));
            self.op(Op::Label(failed));
            self.drop_for_exit(matched.end);
            self.op(Op::Jump(next));
            self.op(Op::Label(passed));
        }
        let depth = matched.start;
        let slots = self.live.drain(matched);
        self.code.extend(slots.iter().rev().map(|slot| Op::Drop { slot: *slot }));
        self.branch(target, &arm.body, depth);
        self.live.extend(slots);
        self.op(Op::Jump(end));
        self.op(Op::Label(next));
    }

    /// A `match mut`. The checker makes sure that the place stays where it is while an arm has the
    /// addresses of its parts.
    fn match_in_place(&mut self, value: &'a hir::Expr, arms: &'a [hir::Arm]) -> Slot {
        let place = self.place(value);
        let address = self.address(place, false);
        let result = self.slot();
        let end = self.label();
        let depth = self.live.len();
        for arm in arms {
            let next = self.label();
            // The addresses of an earlier arm can have replaced a shared value with a copy.
            let value = self.peek_at(address);
            self.test(&arm.pattern, value, next);
            self.bind_in_place(&arm.pattern, address);
            self.finish_arm(arm, Target::Whole(result), depth..depth, next, end);
        }
        // The arms cover every value.
        self.op(Op::Unreachable);
        self.op(Op::Label(end));
        self.live.push(result);
        result
    }

    /// The value of a `match` or a `let`. A tuple that only the patterns take apart is not built: its
    /// slot stays empty, and `parts` has the slots of its items. `whole` says whether a pattern needs
    /// the tuple itself.
    fn matched_value(&mut self, value: &'a hir::Expr, whole: bool) -> Slot {
        if !whole && let Some(get) = self.get_of(value) {
            return self.matched_get(&get);
        }
        let count = match &value.ty {
            Type::Tuple(types) if !whole && has_items(value) => types.len(),
            _ => return self.value(value),
        };
        let parts = if let ExprKind::Tuple(items) = &value.kind {
            items.iter().map(|item| self.value(item)).collect()
        } else {
            let parts: Vec<_> = (0..count).map(|_| self.slot()).collect();
            self.fill_parts(value, &parts);
            self.live.extend(parts.iter().copied());
            parts
        };
        let slot = self.slot();
        self.parts.insert(slot, parts);
        slot
    }

    fn forget_matched(&mut self, value: Slot) {
        self.parts.remove(&value);
        self.present.remove(&value);
    }

    fn drop_matched(&mut self, value: Slot) {
        for slot in self.parts.remove(&value).unwrap_or_else(|| vec![value]).into_iter().rev() {
            self.drop(slot);
        }
        if let Some(present) = self.present.remove(&value) {
            self.drop(present);
        }
    }

    fn loop_body(&mut self, body: &'a hir::Expr, next: Label, end: Label, result: Option<Slot>) {
        let depth = self.live.len();
        self.loops.push(Loop { next, end, result, depth });
        let value = self.value(body);
        self.drop(value);
        self.loops.pop();
    }

    fn loop_expr(&mut self, body: &'a hir::Expr) -> Slot {
        let result = self.slot();
        let (next, end) = (self.label(), self.label());
        self.op(Op::Label(next));
        self.loop_body(body, next, end, Some(result));
        self.op(Op::Jump(next));
        self.op(Op::Label(end));
        self.live.push(result);
        result
    }

    fn while_loop(&mut self, condition: &'a Condition, body: &'a hir::Expr) -> Slot {
        let (next, end) = (self.label(), self.label());
        let depth = self.live.len();
        self.op(Op::Label(next));
        self.condition(condition, end);
        // `break` and `continue` also drop the variables of the condition.
        self.loops.push(Loop { next, end, result: None, depth });
        let value = self.value(body);
        self.drop(value);
        self.loops.pop();
        self.drop_to(depth);
        self.op(Op::Jump(next));
        self.op(Op::Label(end));
        self.unit()
    }

    fn for_loop(
        &mut self,
        pattern: &'a hir::Pattern,
        values: &'a hir::Expr,
        is_custom: bool,
        body: &'a hir::Expr,
    ) -> Slot {
        if let Some(unit) = self.for_ints(pattern, values, body) {
            return unit;
        }
        if let Some(unit) = self.for_pairs(pattern, values, body) {
            return unit;
        }
        if !is_custom {
            return self.for_items(pattern, values, body);
        }
        let iterator = self.value(values);
        let advance = self.prelude_method("Iterate", &values.ty);
        let (next, end, finished) = (self.label(), self.label(), self.label());
        let depth = self.live.len();
        self.op(Op::Label(next));
        let address = self.address_of(iterator);
        let item = self.call(advance, vec![address]);
        self.op(Op::IsVariant { value: item, variant: SOME, otherwise: finished });
        let value = self.fill(|to| Op::Field { to, record: item, index: 0 });
        self.drop(item);
        self.bind_owned(pattern, value);
        self.for_body(body, Loop { next, end, result: None, depth });
        self.op(Op::Label(finished));
        self.op(Op::Drop { slot: item });
        self.op(Op::Label(end));
        self.drop(iterator);
        self.unit()
    }

    /// The int in `position`, which then becomes the next int.
    fn count_on(&mut self, position: Slot) -> Slot {
        let value = self.fill(|to| Op::Copy { to, from: position });
        let one = self.word(ONE);
        self.move_by(position, BinaryOp::Add, one);
        value
    }

    /// Changes the int in `position`.
    fn move_by(&mut self, position: Slot, operator: BinaryOp, distance: Slot) {
        let after =
            self.typed_operation(operator, Operands::Ints, Operand::kept(position), distance);
        self.take(after);
        self.op(Op::Drop { slot: position });
        self.op(Op::Move { to: position, from: after });
    }

    /// Declares the variables of a pattern that always matches, and takes the value.
    fn bind_owned(&mut self, pattern: &'a hir::Pattern, value: Slot) {
        if let hir::PatternKind::Binding(local) = pattern.kind {
            let to = self.variable(local);
            self.move_to(to, value);
            self.live.push(to);
        } else {
            self.bind(pattern, value);
            self.drop(value);
        }
    }

    /// The body of a `for` loop after its variables have values, and the jump to the next step.
    fn for_body(&mut self, body: &'a hir::Expr, context: Loop) {
        let (next, depth) = (context.next, context.depth);
        self.loops.push(context);
        let result = self.value(body);
        self.drop(result);
        self.loops.pop();
        self.drop_to(depth);
        self.op(Op::Jump(next));
    }

    /// The method of `ty` for a trait of the prelude that has only this method.
    fn prelude_method(&self, trait_name: &str, ty: &Type) -> Callee {
        let context = self.shared.context;
        let prelude = context.program.find(PRELUDE).expect("the prelude is part of every program");
        let items = &context.program.module(prelude).tree.items;
        let is_wanted = |item: &ast::Item| matches!(&item.kind, ast::ItemKind::Trait(item) if &*item.name.text == trait_name);
        let index = items.iter().position(is_wanted).expect("the prelude declares the trait");
        let item = ItemId { module: prelude, index: index as u32 };
        context.callee(&hir::Callee {
            item,
            method: Some(0),
            type_args: Vec::new(),
            implementer: Some(ty.clone()),
        })
    }
}

struct Place {
    local: LocalId,
    steps: Vec<Step>,
}

enum Step {
    Field(u32),
    Index { index: Slot, is_list: bool },
}

pub const UNIT: u64 = Value::tag_word(TypeId::TUPLE, 0);
pub const FALSE: u64 = Value::tag_word(TypeId::BOOL, 0);
const TRUE: u64 = Value::tag_word(TypeId::BOOL, 1);
/// The only bit that differs between `true` and `false`.
pub const TRUTH: u64 = TRUE - FALSE;
const ZERO: u64 = 0b01;
const ONE: u64 = 0b11;
/// The positions of the variants of `Option`.
const NONE: u32 = 0;
const SOME: u32 = 1;
