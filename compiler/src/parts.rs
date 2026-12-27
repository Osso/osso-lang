//! Records that live in slots instead of in an object, for release code.
//!
//! Most records live only until the next few operations take them apart. When the code of a function
//! shows each place that makes and that reads such a value, every field gets a slot of its own, and
//! there is no object. A function can also get its arguments and give its result in this form: it then
//! has one version for each combination that its callers use.

use crate::closures::call_directly;
use crate::ir::{Callee, Function, FunctionId, InParts, Label, Native, Op, Position, Slot, verify};
use crate::lower::{Context, UNIT};
use crate::resolve::ItemId;
use foldhash::{HashMap, HashSet};
use osso_runtime::value::{NONE, SOME};

/// The number of words up to which a value is in parts.
const MOST_WORDS: u32 = 8;

/// The variant that the tag of a failure has. No type has so many.
const ERR_VARIANT: u32 = (1 << 29) - 1;
const ERR_TAG: u64 = ((ERR_VARIANT as u64) << 3) | 0b010;

/// What a value can be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Record {
        item: Option<ItemId>,
        variant: u32,
    },
    Closure(FunctionId),
    Err,
    /// `None`, which is the word 0.
    Nothing,
}

impl Kind {
    /// It also fills a slot whose value nobody reads.
    const EMPTY_TUPLE: Self = Self::Record { item: None, variant: 0 };
}

fn some(option: ItemId) -> Kind {
    Kind::Record { item: Some(option), variant: SOME }
}

fn none(option: ItemId) -> Kind {
    Kind::Record { item: Some(option), variant: NONE }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Form {
    kind: Kind,
    fields: u32,
}

/// What a test found about a value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fact {
    Variant(u32),
    Ok,
    Err,
}

impl Form {
    fn agrees(self, fact: Option<Fact>) -> bool {
        match (fact, self.kind) {
            (None, _) => true,
            (Some(Fact::Variant(wanted)), Kind::Record { variant, .. }) => variant == wanted,
            (Some(Fact::Variant(_)), _) => false,
            (Some(Fact::Err), kind) => kind == Kind::Err,
            (Some(Fact::Ok), kind) => kind != Kind::Err,
        }
    }
}

/// Slots that hold the same values, because the code moves a value from one to the other.
#[derive(Clone, Default, Debug)]
struct Web {
    forms: Vec<Form>,
    /// Something needs the object.
    is_whole: bool,
}

impl Web {
    fn add(&mut self, form: Form) -> bool {
        let is_new = !self.is_whole && !self.forms.contains(&form);
        if is_new {
            self.forms.push(form);
            self.is_whole = self.words() > MOST_WORDS;
        }
        is_new
    }

    fn has_tag(&self) -> bool {
        self.forms.len() > 1
    }

    fn words(&self) -> u32 {
        u32::from(self.has_tag()) + self.forms.iter().map(|form| form.fields).sum::<u32>()
    }

    /// The position of the first field of a form.
    fn start(&self, form: Form) -> u32 {
        let before = self.forms.iter().take_while(|other| **other != form);
        u32::from(self.has_tag()) + before.map(|form| form.fields).sum::<u32>()
    }

    /// The position in `other`, which has all these forms, of each word.
    fn words_in(&self, other: &Web) -> Vec<u32> {
        let mut words: Vec<u32> = (0..u32::from(self.has_tag())).collect();
        for form in &self.forms {
            let start = other.start(*form);
            words.extend(start..start + form.fields);
        }
        words
    }

    fn with_field(&self, fact: Option<Fact>, index: u32) -> impl Iterator<Item = Form> {
        self.forms.iter().copied().filter(move |form| form.agrees(fact) && form.fields > index)
    }
}

/// A read of a field.
struct Read {
    web: usize,
    fact: Option<Fact>,
    index: u32,
}

/// A call of a function that can have versions.
struct Site {
    function: usize,
    /// The slots of the arguments, and then of the result.
    slots: Vec<Slot>,
}

struct Analysis {
    /// The web of each slot. The last one is for the result of the function.
    web_of: Vec<usize>,
    webs: Vec<Web>,
    /// The parameters and the result.
    interface: Vec<Slot>,
    sites: Vec<Site>,
    reads: Vec<Read>,
    /// What is known before each operation about the value that it reads.
    facts: Vec<Option<Fact>>,
}

impl Analysis {
    fn new(function: &Function, ids: &HashMap<FunctionId, usize>) -> Self {
        let facts = facts(function);
        let result = Slot(function.slots);
        let mut webs: Vec<usize> = (0..=function.slots as usize).collect();
        let mut sites = Vec::new();
        for (op, fact) in function.code.iter().zip(&facts) {
            match op {
                Op::Move { .. } | Op::Return { .. } if *fact == Some(Fact::Err) => {}
                Op::Move { to, from } | Op::Take { to, from } | Op::Copy { to, from } => {
                    join(&mut webs, *to, *from);
                }
                Op::Return { value } => {
                    join(&mut webs, result, *value);
                }
                Op::Call { to, callee: Callee::Function(id), args } if can_split(*id) => {
                    let slots = args.iter().chain([to]).copied().collect();
                    sites.push(Site { function: ids[id], slots });
                }
                _ => {}
            }
        }
        Self {
            web_of: webs,
            webs: vec![Web::default(); function.slots as usize + 1],
            interface: (0..function.params).map(Slot).chain([result]).collect(),
            sites,
            reads: Vec::new(),
            facts,
        }
    }

    /// Finds what the operations need, when all slots are in their webs.
    fn read_all(&mut self, function: &Function, context: &Context) {
        for slot in 0..self.web_of.len() {
            self.web_of[slot] = root(&mut self.web_of, slot);
        }
        function.address_params.iter().for_each(|slot| self.keep_whole(*slot));
        if !can_split(function.id) || self.interface.len() > InParts::MOST {
            self.interface.clone().into_iter().for_each(|slot| self.keep_whole(slot));
        }
        for (at, op) in function.code.iter().enumerate() {
            self.read(op, self.facts[at], Slot(function.slots), context);
        }
    }

    fn web(&self, slot: Slot) -> usize {
        self.web_of[slot.0 as usize]
    }

    fn keep_whole(&mut self, slot: Slot) {
        let web = self.web(slot);
        self.webs[web].is_whole = true;
    }

    fn add(&mut self, slot: Slot, kind: Kind, fields: usize) {
        let web = self.web(slot);
        self.webs[web].add(Form { kind, fields: fields as u32 });
    }

    fn read(&mut self, op: &Op, fact: Option<Fact>, result: Slot, context: &Context) {
        match op {
            Op::Move { to, .. } if fact == Some(Fact::Err) => self.add(*to, Kind::Err, 1),
            Op::Return { .. } if fact == Some(Fact::Err) => self.add(result, Kind::Err, 1),
            Op::Move { .. }
            | Op::Take { .. }
            | Op::Copy { .. }
            | Op::Return { .. }
            | Op::Drop { .. }
            | Op::IsVariant { .. }
            | Op::IsItem { .. }
            | Op::IsOk { .. } => {}
            Op::Record { to, item, variant, fields } => {
                self.add(*to, Kind::Record { item: *item, variant: *variant }, fields.len());
                fields.iter().for_each(|slot| self.keep_whole(*slot));
            }
            Op::Tag { to, item, variant } => {
                self.add(*to, Kind::Record { item: Some(*item), variant: *variant }, 0);
            }
            Op::Err { to, error } => {
                self.add(*to, Kind::Err, 1);
                self.keep_whole(*error);
            }
            Op::Word { to, word: 0 } => self.add(*to, Kind::Nothing, 0),
            Op::Word { to, word: UNIT } => self.add(*to, Kind::EMPTY_TUPLE, 0),
            Op::Closure { to, function, captures } => {
                self.add(*to, Kind::Closure(*function), captures.len());
                captures.iter().for_each(|slot| self.keep_whole(*slot));
            }
            Op::Call { to, callee: Callee::Native(native), args }
                if context.opened(*native).is_some() =>
            {
                self.add(*to, some(context.option), 1);
                self.add(*to, none(context.option), 0);
                args.iter().for_each(|slot| self.keep_whole(*slot));
            }
            // `solve` reads these.
            Op::Call { callee: Callee::Function(id), .. } if can_split(*id) => {}
            Op::Field { to, record, index }
            | Op::TakeField { to, record, index }
            | Op::PeekField { to, record, index } => {
                self.reads.push(Read { web: self.web(*record), fact, index: *index });
                self.keep_whole(*to);
            }
            _ => {
                op.visit_uses(|slot| self.keep_whole(slot));
                op.fills().into_iter().for_each(|slot| self.keep_whole(slot));
            }
        }
    }

    /// Marks the webs with a field that several forms can have. Returns whether one is new.
    fn mark_unclear(&mut self) -> bool {
        let mut is_changed = false;
        for read in &self.reads {
            let web = &mut self.webs[read.web];
            if !web.is_whole && web.with_field(read.fact, read.index).nth(1).is_some() {
                web.is_whole = true;
                is_changed = true;
            }
        }
        is_changed
    }

    /// Marks the webs that never have an object.
    fn mark_plain(&mut self) -> bool {
        let mut is_changed = false;
        for web in self.webs.iter_mut().filter(|web| !web.is_whole) {
            if web.forms.iter().all(|form| form.fields == 0) {
                web.is_whole = true;
                is_changed = true;
            }
        }
        is_changed
    }
}

/// Whether a function can have versions. The others are called through an address.
fn can_split(id: FunctionId) -> bool {
    matches!(id, FunctionId::Body(_) | FunctionId::Opened(_) | FunctionId::Closure(..))
}

pub fn root(union: &mut [usize], slot: usize) -> usize {
    let mut root = slot;
    while union[root] != root {
        union[root] = union[union[root]];
        root = union[root];
    }
    root
}

/// Returns whether the slots were in two webs.
pub fn join(union: &mut [usize], one: Slot, other: Slot) -> bool {
    let (one, other) = (root(union, one.0 as usize), root(union, other.0 as usize));
    union[one] = other;
    one != other
}

/// Adds a path to what is known at a label.
fn meet(
    at_label: &mut HashMap<u32, HashMap<Slot, Fact>>,
    label: Label,
    known: &HashMap<Slot, Fact>,
) {
    let there = at_label.entry(label.0).or_insert_with(|| known.clone());
    there.retain(|slot, fact| known.get(slot) == Some(fact));
}

/// What the tests before each operation found about the value that it reads.
fn facts(function: &Function) -> Vec<Option<Fact>> {
    let mut passed = HashSet::default();
    let mut from_later = HashSet::default();
    // Their values can change without an operation that names them.
    let mut addressed = HashSet::default();
    for op in &function.code {
        if let Op::Label(label) = op {
            passed.insert(label.0);
        }
        if let Op::AddressOf { slot, .. } = op {
            addressed.insert(*slot);
        }
        from_later.extend(op.target().filter(|label| passed.contains(&label.0)).map(|l| l.0));
    }
    let mut known: HashMap<Slot, Fact> = HashMap::default();
    let mut at_label: HashMap<u32, HashMap<Slot, Fact>> = HashMap::default();
    let mut is_reached = true;
    let mut facts = Vec::with_capacity(function.code.len());
    for op in &function.code {
        if let Op::Label(label) = op {
            if is_reached {
                meet(&mut at_label, *label, &known);
            }
            known = at_label.remove(&label.0).unwrap_or_default();
            if from_later.contains(&label.0) {
                known.clear();
            }
            is_reached = true;
        }
        let read = match op {
            Op::Move { from: slot, .. }
            | Op::Take { from: slot, .. }
            | Op::Copy { from: slot, .. }
            | Op::Return { value: slot }
            | Op::Field { record: slot, .. }
            | Op::TakeField { record: slot, .. }
            | Op::PeekField { record: slot, .. } => known.get(slot).copied(),
            _ => None,
        };
        facts.push(read);
        if let Some(to) = op.fills() {
            known.remove(&to);
        }
        match op {
            Op::Move { to, .. } | Op::Take { to, .. } | Op::Copy { to, .. } => {
                known.extend(read.map(|fact| (*to, fact)));
            }
            _ => {}
        }
        if let Op::Take { from, .. } = op {
            known.remove(from);
        }
        if let Some(label) = op.target() {
            if let Op::IsOk { value, .. } = op
                && !addressed.contains(value)
            {
                let mut failed = known.clone();
                failed.insert(*value, Fact::Err);
                meet(&mut at_label, label, &failed);
            } else {
                meet(&mut at_label, label, &known);
            }
        }
        match op {
            Op::IsOk { value, .. } if !addressed.contains(value) => {
                known.insert(*value, Fact::Ok);
            }
            Op::IsVariant { value, variant, .. } if !addressed.contains(value) => {
                known.insert(*value, Fact::Variant(*variant));
            }
            _ => {}
        }
        is_reached &= op.falls_through();
    }
    facts
}

/// Removes the records that no operation needs as an object, and adds the versions of functions that
/// this needs.
pub fn split(functions: &mut Vec<Function>, context: &Context) {
    functions.iter_mut().for_each(call_directly);
    let ids: HashMap<FunctionId, usize> =
        functions.iter().map(|function| function.id).zip(0..).collect();
    let mut analyses: Vec<_> =
        functions.iter().map(|function| Analysis::new(function, &ids)).collect();
    join_calls(&mut analyses);
    for (function, analysis) in functions.iter().zip(&mut analyses) {
        analysis.read_all(function, context);
    }
    solve(&mut analyses);
    let mut versions: Vec<_> = (0..functions.len()).map(|index| (index, InParts::NONE)).collect();
    let mut known: HashSet<_> = versions.iter().copied().collect();
    let mut done = Vec::new();
    while let Some((index, in_parts)) = versions.get(done.len()).copied() {
        let mut rewrite =
            Rewrite::new(&analyses, &functions[index], index, in_parts, context.option);
        rewrite.run();
        versions.extend(rewrite.called.iter().copied().filter(|version| known.insert(*version)));
        done.push(rewrite.end());
    }
    debug_assert_eq!(done.iter().try_for_each(verify), Ok(()));
    *functions = done;
}

/// Joins the webs of an argument and of a result when the called function joins them. So a version of
/// it has both in parts or none.
fn join_calls(analyses: &mut [Analysis]) {
    let mut is_changed = true;
    while std::mem::take(&mut is_changed) {
        for index in 0..analyses.len() {
            for at in 0..analyses[index].sites.len() {
                let callee = analyses[index].sites[at].function;
                let interface = analyses[callee].interface.clone();
                let webs = &mut analyses[callee].web_of;
                let roots: Vec<_> =
                    interface.iter().map(|slot| root(webs, slot.0 as usize)).collect();
                let Analysis { sites, web_of, .. } = &mut analyses[index];
                for (one, slot) in sites[at].slots.iter().enumerate() {
                    let first = roots.iter().position(|root| *root == roots[one]).unwrap_or(one);
                    is_changed |= join(web_of, *slot, sites[at].slots[first]);
                }
            }
        }
    }
}

/// Finds the forms of all webs. A web starts without forms, so functions that call each other agree.
fn solve(analyses: &mut [Analysis]) {
    let mut is_changed = true;
    while std::mem::take(&mut is_changed) {
        for index in 0..analyses.len() {
            for at in 0..analyses[index].sites.len() {
                let callee = analyses[index].sites[at].function;
                for position in 0..analyses[index].sites[at].slots.len() {
                    let outer = analyses[index].web(analyses[index].sites[at].slots[position]);
                    let inner = analyses[callee].web(analyses[callee].interface[position]);
                    if analyses[index].webs[outer].is_whole {
                        continue;
                    }
                    if analyses[callee].webs[inner].is_whole {
                        analyses[index].webs[outer].is_whole = true;
                        is_changed = true;
                        continue;
                    }
                    let is_result = position + 1 == analyses[callee].interface.len();
                    let (from, to) = if is_result {
                        ((callee, inner), (index, outer))
                    } else {
                        ((index, outer), (callee, inner))
                    };
                    for form in analyses[from.0].webs[from.1].forms.clone() {
                        is_changed |= analyses[to.0].webs[to.1].add(form);
                    }
                }
            }
            is_changed |= analyses[index].mark_unclear();
        }
        if !is_changed {
            // Only now are all forms known.
            for analysis in &mut *analyses {
                is_changed |= analysis.mark_plain();
            }
        }
    }
}

/// Writes one version of a function.
struct Rewrite<'a> {
    analyses: &'a [Analysis],
    function: &'a Function,
    analysis: &'a Analysis,
    in_parts: InParts,
    option: ItemId,
    /// Whether the slots of each web are in parts.
    is_split: Vec<bool>,
    /// The new slot of each slot, or the first of its words.
    places: Vec<u32>,
    slots: u32,
    labels: u32,
    code: Vec<Op>,
    positions: Vec<Position>,
    /// The versions that this one calls.
    called: Vec<(usize, InParts)>,
}

impl<'a> Rewrite<'a> {
    fn new(
        analyses: &'a [Analysis],
        function: &'a Function,
        index: usize,
        in_parts: InParts,
        option: ItemId,
    ) -> Self {
        let analysis = &analyses[index];
        let mut is_split: Vec<_> = analysis.webs.iter().map(|web| !web.is_whole).collect();
        for (position, slot) in analysis.interface.iter().enumerate() {
            if !in_parts.has(position) {
                is_split[analysis.web(*slot)] = false;
            }
        }
        let mut slots = 0;
        let mut place = |web: usize| {
            let first = slots;
            slots += if is_split[web] { analysis.webs[web].words() } else { 1 };
            first
        };
        let places = analysis.web_of.iter().map(|web| place(*web)).collect();
        Self {
            analyses,
            function,
            analysis,
            in_parts,
            option,
            is_split,
            places,
            slots,
            labels: function.labels,
            code: Vec::new(),
            positions: Vec::new(),
            called: Vec::new(),
        }
    }

    fn run(&mut self) {
        let result = Slot(self.function.slots);
        let mut positions = self.function.positions.iter().peekable();
        for (at, (op, fact)) in self.function.code.iter().zip(&self.analysis.facts).enumerate() {
            let operation = self.code.len() as u32;
            while let Some(position) = positions.next_if(|p| p.operation as usize == at) {
                // Release code does not show variables.
                self.positions.push(Position {
                    operation,
                    span: position.span,
                    variables: Vec::new(),
                });
            }
            self.operation(op, *fact, result);
        }
    }

    fn end(self) -> Function {
        let result = Slot(self.function.slots);
        let address_params = self.function.address_params.iter().map(|slot| self.place(*slot));
        Function {
            id: self.function.id.version(self.in_parts),
            // The slot after the parameters has the place after their words.
            params: self.places[self.function.params as usize],
            results: if self.is_in_parts(result) { self.web(result).words() } else { 1 },
            address_params: address_params.collect(),
            slots: self.slots,
            labels: self.labels,
            names: Vec::new(),
            positions: self.positions,
            code: self.code,
        }
    }

    fn web(&self, slot: Slot) -> &'a Web {
        &self.analysis.webs[self.analysis.web(slot)]
    }

    fn is_in_parts(&self, slot: Slot) -> bool {
        self.is_split[self.analysis.web(slot)]
    }

    fn place(&self, slot: Slot) -> Slot {
        Slot(self.places[slot.0 as usize])
    }

    fn words(&self, slot: Slot) -> impl Iterator<Item = Slot> + use<> {
        let first = self.place(slot).0;
        (first..first + self.web(slot).words()).map(Slot)
    }

    fn new_slots(&mut self, count: u32) -> Slot {
        self.slots += count;
        Slot(self.slots - count)
    }

    fn new_label(&mut self) -> Label {
        self.labels += 1;
        Label(self.labels - 1)
    }

    fn each(&mut self, to: Slot, from: Slot, op: impl Fn(Slot, Slot) -> Op) {
        let pairs = self.words(to).zip(self.words(from));
        self.code.extend(pairs.map(|(to, from)| op(to, from)));
    }

    fn drop_all(&mut self, words: impl Iterator<Item = Slot>) {
        self.code.extend(words.map(|slot| Op::Drop { slot }));
    }

    /// Fills the words, from `first`, that have no value yet. `kind` is for the tag.
    fn complete(&mut self, first: Slot, web: &Web, kind: Option<Kind>, filled: &[u32]) {
        if let Some(kind) = kind.filter(|_| web.has_tag()) {
            self.code.push(match kind {
                Kind::Record { item: Some(item), variant } => Op::Tag { to: first, item, variant },
                Kind::Record { item: None, .. } | Kind::Closure(_) => {
                    Op::Word { to: first, word: UNIT }
                }
                Kind::Err => Op::Word { to: first, word: ERR_TAG },
                Kind::Nothing => Op::Word { to: first, word: 0 },
            });
        }
        let others = (u32::from(web.has_tag())..web.words()).filter(|word| !filled.contains(word));
        self.code.extend(others.map(|word| Op::Word { to: Slot(first.0 + word), word: UNIT }));
    }

    /// `fields` are new slots.
    fn make(&mut self, to: Slot, kind: Kind, fields: &[Slot]) {
        let (first, web) = (self.place(to), self.web(to));
        let start = web.start(Form { kind, fields: fields.len() as u32 });
        let words: Vec<_> = (start..start + fields.len() as u32).collect();
        let pairs = words.iter().zip(fields);
        self.code
            .extend(pairs.map(|(word, from)| Op::Move { to: Slot(first.0 + word), from: *from }));
        self.complete(first, web, Some(kind), &words);
    }

    /// Takes the error out of a value that is a failure, to a new slot.
    fn take_error(&mut self, from: Slot) -> Slot {
        if !self.is_in_parts(from) {
            let (error, record) = (self.new_slots(1), self.place(from));
            self.code.push(Op::TakeField { to: error, record, index: 0 });
            self.code.push(Op::Drop { slot: record });
            return error;
        }
        let error = self.field(from, Some(Fact::Err), 0);
        self.drop_all(self.words(from).filter(|slot| *slot != error));
        error
    }

    /// The word with a field. When no form has it, the code is never reached.
    fn field(&self, record: Slot, fact: Option<Fact>, index: u32) -> Slot {
        let web = self.web(record);
        let form = web.with_field(fact, index).next();
        Slot(self.place(record).0 + form.map_or(0, |form| web.start(form) + index))
    }

    /// An operation on slots that are not in parts.
    fn keep(&mut self, op: &Op) {
        let mut op = op.clone();
        op.change_slots(|slot| *slot = self.place(*slot));
        self.code.push(op);
    }

    fn operation(&mut self, op: &Op, fact: Option<Fact>, result: Slot) {
        match op {
            Op::Move { to, from } if fact == Some(Fact::Err) => {
                if self.is_in_parts(*to) {
                    let error = self.take_error(*from);
                    self.make(*to, Kind::Err, &[error]);
                } else if self.is_in_parts(*from) {
                    let error = self.take_error(*from);
                    self.code.push(Op::Err { to: self.place(*to), error });
                } else {
                    self.keep(op);
                }
            }
            Op::Return { value } if fact == Some(Fact::Err) => {
                if self.is_in_parts(result) {
                    let error = self.take_error(*value);
                    self.make(result, Kind::Err, &[error]);
                    self.give(result);
                } else if self.is_in_parts(*value) {
                    let error = self.take_error(*value);
                    let to = self.new_slots(1);
                    self.code.push(Op::Err { to, error });
                    self.code.push(Op::Return { value: to });
                } else {
                    self.keep(op);
                }
            }
            Op::Return { value } if self.is_in_parts(*value) => self.give(*value),
            Op::Move { to, from } if self.is_in_parts(*to) => {
                self.each(*to, *from, |to, from| Op::Move { to, from });
            }
            Op::Take { to, from } if self.is_in_parts(*to) => {
                self.each(*to, *from, |to, from| Op::Take { to, from });
            }
            Op::Copy { to, from } if self.is_in_parts(*to) => {
                self.each(*to, *from, |to, from| Op::Copy { to, from });
            }
            Op::Drop { slot } if self.is_in_parts(*slot) => self.drop_all(self.words(*slot)),
            Op::Record { to, item, variant, fields } if self.is_in_parts(*to) => {
                let fields: Vec<_> = fields.iter().map(|slot| self.place(*slot)).collect();
                self.make(*to, Kind::Record { item: *item, variant: *variant }, &fields);
            }
            Op::Closure { to, function, captures } if self.is_in_parts(*to) => {
                let captures: Vec<_> = captures.iter().map(|slot| self.place(*slot)).collect();
                self.make(*to, Kind::Closure(*function), &captures);
            }
            Op::Tag { to, item, variant } if self.is_in_parts(*to) => {
                self.make(*to, Kind::Record { item: Some(*item), variant: *variant }, &[]);
            }
            Op::Err { to, error } if self.is_in_parts(*to) => {
                self.make(*to, Kind::Err, &[self.place(*error)]);
            }
            Op::Word { to, word } if self.is_in_parts(*to) => {
                let kind = if *word == UNIT { Kind::EMPTY_TUPLE } else { Kind::Nothing };
                self.make(*to, kind, &[]);
            }
            Op::Call { callee: Callee::Function(id), .. } if can_split(*id) => {
                let site = &self.analysis.sites[self.called.len()];
                self.call(*id, site);
            }
            Op::Call { to, callee: Callee::Native(native), args } if self.is_in_parts(*to) => {
                self.optional(*to, *native, args);
            }
            Op::Field { to, record, index } if self.is_in_parts(*record) => {
                let from = self.field(*record, fact, *index);
                self.code.push(Op::Copy { to: self.place(*to), from });
            }
            Op::TakeField { to, record, index } if self.is_in_parts(*record) => {
                let from = self.field(*record, fact, *index);
                self.code.push(Op::Take { to: self.place(*to), from });
            }
            Op::PeekField { to, record, index } if self.is_in_parts(*record) => {
                let from = self.field(*record, fact, *index);
                self.code.push(Op::CopyAddress { to: self.place(*to), from });
            }
            Op::IsVariant { value, variant, otherwise } if self.is_in_parts(*value) => {
                let is_it = |form: &Form| form.agrees(Some(Fact::Variant(*variant)));
                if self.is_tested(*value, *otherwise, is_it) {
                    let (value, variant, otherwise) = (self.place(*value), *variant, *otherwise);
                    self.code.push(Op::IsVariant { value, variant, otherwise });
                }
            }
            Op::IsItem { value, otherwise } if self.is_in_parts(*value) => {
                if self.is_tested(*value, *otherwise, |form| form.kind != Kind::Nothing) {
                    self.is_item(*value, *otherwise);
                }
            }
            Op::IsOk { value, otherwise } if self.is_in_parts(*value) => {
                if self.is_tested(*value, *otherwise, |form| form.kind != Kind::Err) {
                    let (value, ok) = (self.place(*value), self.new_label());
                    self.code.push(Op::IsVariant { value, variant: ERR_VARIANT, otherwise: ok });
                    self.code.push(Op::Jump(*otherwise));
                    self.code.push(Op::Label(ok));
                }
            }
            _ => self.keep(op),
        }
    }

    /// Whether the program has to test a value. If not, all its forms agree.
    fn is_tested(&mut self, value: Slot, otherwise: Label, is_it: impl Fn(&Form) -> bool) -> bool {
        let forms = &self.web(value).forms;
        if !forms.iter().any(&is_it) {
            self.code.push(Op::Jump(otherwise));
            return false;
        }
        !forms.iter().all(is_it)
    }

    /// At the label the slot has no value, so its words have none there.
    fn is_item(&mut self, value: Slot, otherwise: Label) {
        let (nothing, item) = (self.new_label(), self.new_label());
        self.code.push(Op::IsItem { value: self.place(value), otherwise: nothing });
        self.code.push(Op::Jump(item));
        self.code.push(Op::Label(nothing));
        self.drop_all(self.words(value).skip(1));
        self.code.push(Op::Jump(otherwise));
        self.code.push(Op::Label(item));
    }

    /// Calls a runtime function that gives an `Option`, in its opened form.
    fn optional(&mut self, to: Slot, native: Native, args: &[Slot]) {
        let (item, missing, end) = (self.new_slots(1), self.new_label(), self.new_label());
        let callee = Callee::Native(Native { is_opened: true, ..native });
        let args = args.iter().map(|slot| self.place(*slot)).collect();
        self.code.push(Op::Call { to: item, callee, args });
        self.code.push(Op::IsItem { value: item, otherwise: missing });
        self.make(to, some(self.option), &[item]);
        self.code.push(Op::Jump(end));
        self.code.push(Op::Label(missing));
        self.make(to, none(self.option), &[]);
        self.code.push(Op::Label(end));
    }

    /// Returns the words of a slot.
    fn give(&mut self, value: Slot) {
        let others = self.words(value).zip(0..).skip(1);
        self.code.extend(others.map(|(value, index)| Op::SetPart { index, value }));
        self.code.push(Op::Return { value: self.place(value) });
    }

    /// Calls the version for the slots that are in parts here.
    fn call(&mut self, id: FunctionId, site: &Site) {
        let callee = &self.analyses[site.function];
        let in_parts = InParts::from(site.slots.iter().map(|slot| self.is_in_parts(*slot)));
        self.called.push((site.function, in_parts));
        let (to, args) = site.slots.split_last().expect("a call has a result");
        let mut words = Vec::new();
        for (slot, param) in args.iter().zip(&callee.interface) {
            if self.is_in_parts(*slot) {
                let first = self.argument(*slot, &callee.webs[callee.web(*param)]);
                words.extend((first.0..).take(callee.webs[callee.web(*param)].words() as usize));
            } else {
                words.push(self.place(*slot).0);
            }
        }
        let (args, first) = (words.into_iter().map(Slot).collect(), self.place(*to).0);
        let callee_id = Callee::Function(id.version(in_parts));
        if !self.is_in_parts(*to) {
            self.code.push(Op::Call { to: Slot(first), callee: callee_id, args });
            return;
        }
        let result = &callee.webs[callee.web(*callee.interface.last().expect("it has a result"))];
        let web = self.web(*to);
        let words = result.words_in(web);
        self.code.push(Op::Call { to: Slot(first + words[0]), callee: callee_id, args });
        let others = words.iter().zip(0..).skip(1);
        self.code.extend(others.map(|(word, index)| Op::Part { to: Slot(first + word), index }));
        let kind = (!result.has_tag()).then_some(result.forms[0].kind);
        self.complete(Slot(first), web, kind, &words);
    }

    /// The first of the slots with the words that a parameter needs.
    fn argument(&mut self, slot: Slot, param: &Web) -> Slot {
        let web = self.web(slot);
        if web.forms == param.forms {
            return self.place(slot);
        }
        let first = self.new_slots(param.words());
        let words = web.words_in(param);
        let pairs = words.iter().zip(self.words(slot));
        self.code.extend(pairs.map(|(word, from)| Op::Move { to: Slot(first.0 + word), from }));
        let kind = (!web.has_tag()).then_some(web.forms[0].kind);
        self.complete(first, param, kind, &words);
        first
    }
}
