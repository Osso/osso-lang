//! Module scopes: what each top-level name means, and the order of the modules.

use crate::ast::{ItemKind, Name, Path, Use};
use crate::diagnostic::Diagnostic;
use crate::program::{ModuleId, Program, TEST_SUFFIX};
use crate::span::{Span, line_column};
use crate::standard::{self, PRELUDE};
use foldhash::HashMap;

/// A top-level item: its module and its index in `Module::items`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ItemId {
    pub module: ModuleId,
    pub index: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Meaning {
    Module(ModuleId),
    Item(ItemId),
}

#[derive(Debug, Default)]
pub struct Scope {
    names: HashMap<Box<str>, (Meaning, Span)>,
}

impl Scope {
    pub fn get(&self, name: &str) -> Option<Meaning> {
        self.names.get(name).map(|(meaning, _)| *meaning)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.keys().map(|name| &**name)
    }
}

#[derive(Debug)]
pub struct Resolved {
    /// Indexed by module id.
    pub scopes: Vec<Scope>,
    /// Every module comes after the modules it imports. Modules in a cycle are left out.
    pub order: Vec<ModuleId>,
    pub errors: Vec<(ModuleId, Diagnostic)>,
}

pub fn resolve(program: &Program) -> Resolved {
    let mut resolver = Resolver {
        program,
        items: program.ids().map(|_| HashMap::default()).collect(),
        errors: Vec::new(),
    };
    for module in program.ids() {
        resolver.declare_items(module);
    }
    let mut scopes = Vec::new();
    let mut imports = Vec::new();
    for module in program.ids() {
        let (scope, targets) = resolver.scope(module);
        scopes.push(scope);
        imports.push(targets);
    }
    let order = resolver.order(&imports);
    Resolved { scopes, order, errors: resolver.errors }
}

/// The name that an item declares. `impl` and `test` declare none.
pub fn declared_name(kind: &ItemKind) -> Option<&Name> {
    match kind {
        ItemKind::Function(item) => Some(&item.name),
        ItemKind::Struct(item) => Some(&item.name),
        ItemKind::Enum(item) => Some(&item.name),
        ItemKind::Trait(item) => Some(&item.name),
        ItemKind::Const(item) => Some(&item.name),
        ItemKind::Alias(item) => Some(&item.name),
        ItemKind::Impl(_) | ItemKind::Test(_) => None,
    }
}

/// The error for a name that other modules cannot use from this module: it is private or missing.
pub fn not_in_module(program: &Program, module: ModuleId, name: &Name) -> Diagnostic {
    let declares = |module: ModuleId| {
        let items = program.module(module).tree.items.iter();
        items.filter_map(|item| Some((&*declared_name(&item.kind)?.text, item.public)))
    };
    let source = &program.module(module).source;
    // A program cannot change `std`, so a private name of it is a missing name.
    if !standard::is_standard(&source.name)
        && declares(module).any(|(declared, _)| declared == &*name.text)
    {
        let message = format!("`{}` is private in `{}`", name.text, source.name);
        let help = format!("write `pub` before its declaration in {}", source.file);
        return Diagnostic::new("E0202", name.span, message).help(help);
    }
    let message = format!("there is no `{}` in `{}`", name.text, source.name);
    let error = Diagnostic::new("E0201", name.span, message);
    if let Some(tests) = program.find(&format!("{}{TEST_SUFFIX}", source.name))
        && declares(tests).any(|(declared, _)| declared == &*name.text)
    {
        return error.help(format!(
            "`{}` is in {}, and no module can import from a test file; move it to a module",
            name.text,
            program.module(tests).source.file
        ));
    }
    let declares_publicly =
        |module: &ModuleId| declares(*module).any(|item| item == (&*name.text, true));
    let public: Vec<_> =
        declares(module).filter(|(_, public)| *public).map(|(name, _)| name).collect();
    let longer =
        |known: &&str| known.strip_prefix(&*name.text).is_some_and(|end| end.starts_with('_'));
    let longer: Vec<_> = public.iter().copied().filter(longer).collect();
    if !longer.is_empty() {
        return error.help(format!("it has `{}`", longer.join("`, `")));
    }
    if let Some(help) = in_a_type(program, module, name) {
        return error.help(help);
    }
    if let Some(other) = program.ids().find(declares_publicly) {
        let other = &program.module(other).source.name;
        return error.help(match &**other {
            PRELUDE => {
                let place = format!("every module has `{}` without an import", name.text);
                if (1..=MOST_NAMES).contains(&public.len()) {
                    format!("{place}; `{}` has `{}`", source.name, public.join("`, `"))
                } else {
                    place
                }
            }
            _ => {
                let place = format!("it is in another module: `use {other}::{};`", name.text);
                let similar: Vec<_> =
                    public.iter().copied().filter(|other| share_word(&name.text, other)).collect();
                if similar.is_empty() {
                    place
                } else {
                    format!("{place}; `{}` has `{}`", source.name, similar.join("`, `"))
                }
            }
        });
    }
    suggest(error, name, "public names in it", &public)
}

/// Names that other languages give to the function of a module that makes a value.
const MAKERS: [&str; 8] =
    ["new", "parse", "compile", "open", "connect", "create", "make", "from_string"];

/// The help for a name that is a function of a public type in the module, not of the module.
fn in_a_type(program: &Program, module: ModuleId, name: &Name) -> Option<String> {
    let items = &program.module(module).tree.items;
    let functions = || {
        let types = items.iter().filter(|item| item.public).filter_map(|item| match &item.kind {
            ItemKind::Struct(item) => Some((&item.name, &item.methods)),
            ItemKind::Enum(item) => Some((&item.name, &item.methods)),
            _ => None,
        });
        types.flat_map(|(owner, methods)| {
            let public = methods.iter().filter(|method| method.public);
            public.map(move |method| (&owner.text, &method.function))
        })
    };
    if let Some((owner, function)) =
        functions().find(|(_, function)| function.name.text == name.text)
    {
        return Some(match function.receiver {
            Some(_) => format!("it is a method of `{owner}`: write `value.{}(..)`", name.text),
            None => format!("it is in `{owner}`: write `{owner}::{}(..)`", name.text),
        });
    }
    if !MAKERS.contains(&&*name.text) {
        return None;
    }
    let makers: Vec<_> = functions()
        .filter(|(_, function)| {
            function.receiver.is_none() && MAKERS.contains(&&*function.name.text)
        })
        .map(|(owner, function)| format!("`{owner}::{}(..)`", function.name.text))
        .collect();
    (!makers.is_empty()).then(|| format!("a value is made with {}", makers.join(" or ")))
}

struct Resolver<'a> {
    program: &'a Program,
    /// The items that each module declares.
    items: Vec<HashMap<&'a str, u32>>,
    errors: Vec<(ModuleId, Diagnostic)>,
}

/// An imported module and the position of the import.
type Import = (ModuleId, Span);

impl<'a> Resolver<'a> {
    fn declare_items(&mut self, module: ModuleId) {
        for (index, item) in self.program.module(module).tree.items.iter().enumerate() {
            let Some(name) = declared_name(&item.kind) else { continue };
            let declared = &mut self.items[module.0 as usize];
            if let Some(other) = declared.get(&*name.text) {
                let other = &self.program.module(module).tree.items[*other as usize];
                let other = declared_name(&other.kind).expect("a declared item has a name").span;
                self.duplicate(module, name, other);
            } else {
                declared.insert(&name.text, index as u32);
            }
        }
    }

    fn duplicate(&mut self, module: ModuleId, name: &Name, other: Span) {
        let line = line_column(&self.program.module(module).source.text, other.start).0;
        let message = format!("`{}` is already defined in line {line} of this module", name.text);
        let help = "rename one of them";
        self.errors.push((module, Diagnostic::new("E0203", name.span, message).help(help)));
    }

    /// Reports a name of the prelude, which has the same meaning in each module.
    fn is_of_prelude(&mut self, module: ModuleId, name: &Name, help: &str) -> bool {
        let prelude = self.program.find(PRELUDE).filter(|prelude| *prelude != module);
        let Some(prelude) = prelude else { return false };
        let Some(index) = self.items[prelude.0 as usize].get(&*name.text) else { return false };
        let kind = match &self.program.module(prelude).tree.items[*index as usize].kind {
            ItemKind::Function(_) => "a function",
            ItemKind::Trait(_) => "a trait",
            ItemKind::Const(_) => "a constant",
            _ => "a type",
        };
        let message = format!("`{}` is {kind} of the prelude, which every module has", name.text);
        let error = Diagnostic::new("E0206", name.span, message);
        self.errors.push((module, error.help(help)));
        true
    }

    fn scope(&mut self, module: ModuleId) -> (Scope, Vec<Import>) {
        let mut scope = Scope::default();
        let program = self.program;
        for (index, item) in program.module(module).tree.items.iter().enumerate() {
            if let Some(name) = declared_name(&item.kind) {
                if self.is_of_prelude(module, name, "give this another name") {
                    continue;
                }
                let meaning = Meaning::Item(ItemId { module, index: index as u32 });
                scope.names.entry(name.text.clone()).or_insert((meaning, name.span));
            }
        }
        let mut imports = Vec::new();
        for import in &program.module(module).tree.uses {
            for (name, meaning) in self.import(module, import) {
                let target = match meaning {
                    Meaning::Module(target) => target,
                    Meaning::Item(item) => item.module,
                };
                imports.push((target, import.span));
                let help = match meaning {
                    Meaning::Module(_) => "a module has the name of its file, so rename the file",
                    Meaning::Item(_) => "give it another name in its module",
                };
                if self.is_of_prelude(module, name, help) {
                    continue;
                }
                if let Some((known, other)) = scope.names.get(&name.text) {
                    if *known == meaning {
                        let message = format!("`{}` is already imported", name.text);
                        let error = Diagnostic::new("E0203", name.span, message);
                        self.errors.push((module, error.help("remove this import")));
                    } else {
                        self.duplicate(module, name, *other);
                    }
                } else {
                    scope.names.insert(name.text.clone(), (meaning, name.span));
                }
            }
        }
        (scope, imports)
    }

    /// The names that one `use` adds. Unknown names are reported and left out.
    fn import(&mut self, module: ModuleId, import: &'a Use) -> Vec<(&'a Name, Meaning)> {
        let segments = &import.path.segments;
        let result = match &import.names {
            None => {
                let last = segments.last().expect("a path has a segment");
                self.path(&import.path, module).map(|meaning| vec![(last, meaning)])
            }
            Some(names) => self.module_named(&import.path, segments.len()).map(|target| {
                let mut found = Vec::new();
                for name in names {
                    match self.member(target, name, module) {
                        Ok(meaning) => found.push((name, meaning)),
                        Err(error) => self.errors.push((module, error)),
                    }
                }
                found
            }),
        };
        result.unwrap_or_else(|error| {
            self.errors.push((module, error));
            Vec::new()
        })
    }

    /// A full path is a module, or an item in a module.
    fn path(&self, path: &Path, from: ModuleId) -> Result<Meaning, Diagnostic> {
        let whole = self.module_named(path, path.segments.len());
        let (last, before) = path.segments.split_last().expect("a path has a segment");
        if whole.is_ok() || before.is_empty() {
            return whole.map(Meaning::Module);
        }
        match self.module_named(path, before.len()) {
            Ok(module) => self.member(module, last, from),
            // `std` is no module, so in `std::name` the name is the unknown one.
            Err(_)
                if whole.as_ref().is_err_and(|error| error.fix.is_some())
                    || &*before[0].text == "std" && before.len() == 1 =>
            {
                whole.map(Meaning::Module)
            }
            Err(error) => Err(error),
        }
    }

    /// The module that the first `length` segments name.
    fn module_named(&self, path: &Path, length: usize) -> Result<ModuleId, Diagnostic> {
        let segments = &path.segments[..length];
        let name = segments.iter().map(|segment| &*segment.text).collect::<Vec<_>>().join("::");
        self.program.find(&name).ok_or_else(|| {
            let span = segments[0].span.to(segments[length - 1].span);
            let error = Diagnostic::new("E0200", span, format!("there is no module `{name}`"));
            let full = self.full_names(&name);
            match closest(&name, self.program.names().chain(standard::names())) {
                _ if full.len() == 1 => error.fix(span, full[0]),
                _ if full.len() > 1 => {
                    error.help(format!("write the full path: `{}`", full.join("` or `")))
                }
                Some(near) => error.fix(span, near),
                None if name.starts_with("std::") => {
                    let all: Vec<_> = standard::names().filter(|name| *name != PRELUDE).collect();
                    error.help(format!("the modules are `{}`", all.join("`, `")))
                }
                None => error.help("paths are absolute and start with the project name or `std`"),
            }
        })
    }

    /// The modules that a path means which is relative, as in Rust: `shape`, `crate::shape`.
    fn full_names(&self, name: &str) -> Vec<&'a str> {
        let mut rest = name;
        while let Some(("crate" | "super", after)) = rest.split_once("::") {
            rest = after;
        }
        let own = self.program.names().filter(|known| !standard::is_standard(known));
        let ending = format!("::{rest}");
        let all: Vec<_> = own.chain(standard::names()).collect();
        let exact: Vec<_> = all.iter().copied().filter(|known| known.ends_with(&ending)).collect();
        if !exact.is_empty() {
            return exact;
        }
        if let Some((root, after)) = rest.split_once("::") {
            let ending = format!("::{after}");
            let is_own = |known: &&str| !standard::is_standard(known) && known.ends_with(&ending);
            return all.into_iter().filter(|known| root != "std" && is_own(known)).collect();
        }
        let last = |known: &&'a str| known.rsplit("::").next().unwrap_or(known);
        let near = closest(rest, all.iter().map(last));
        all.iter().copied().filter(|known| near == Some(last(known))).collect()
    }

    fn member(&self, module: ModuleId, name: &Name, from: ModuleId) -> Result<Meaning, Diagnostic> {
        let parsed = self.program.module(module);
        let module_name = &parsed.source.name;
        let items = &self.items[module.0 as usize];
        if let Some(&index) = items.get(&*name.text) {
            if parsed.tree.items[index as usize].public || self.program.sees_private(from, module) {
                return Ok(Meaning::Item(ItemId { module, index }));
            }
            return Err(not_in_module(self.program, module, name));
        }
        if let Some(child) = self.program.find(&format!("{module_name}::{}", name.text)) {
            return Ok(Meaning::Module(child));
        }
        Err(not_in_module(self.program, module, name))
    }

    /// Orders the modules by their imports, and reports cycles that share a module as one error.
    fn order(&mut self, imports: &[Vec<Import>]) -> Vec<ModuleId> {
        let mut visit = Visit {
            imports,
            states: vec![State::New; imports.len()],
            order: Vec::new(),
            cycles: Vec::new(),
        };
        for module in self.program.ids() {
            visit.module(module, &mut Vec::new());
        }
        let Visit { mut order, cycles, .. } = visit;
        order.retain(|module| !cycles.iter().any(|cycle| cycle.contains(module)));
        for group in connected(cycles) {
            let cycle = shared_import_last(&group);
            let last = *cycle.last().expect("a cycle has a module");
            let closing = imports[last.0 as usize].iter().find(|(target, _)| *target == cycle[0]);
            let (_, span) = *closing.expect("the last module imports the first");
            let names = cycle.iter().chain(&cycle[..1]);
            let names: Vec<_> =
                names.map(|id| self.program.module(*id).source.name.as_str()).collect();
            let message = format!("modules import each other: {}", names.join(" -> "));
            let help =
                "move the items that this line names into a new module, which both modules import";
            self.errors.push((last, Diagnostic::new("E0204", span, message).help(help)));
        }
        order
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    New,
    Open,
    Done,
}

struct Visit<'a> {
    imports: &'a [Vec<Import>],
    states: Vec<State>,
    order: Vec<ModuleId>,
    /// The modules of each cycle. The last one imports the first.
    cycles: Vec<Vec<ModuleId>>,
}

impl Visit<'_> {
    fn module(&mut self, module: ModuleId, path: &mut Vec<ModuleId>) {
        if self.states[module.0 as usize] != State::New {
            return;
        }
        self.states[module.0 as usize] = State::Open;
        path.push(module);
        for &(target, _) in &self.imports[module.0 as usize] {
            if self.states[target.0 as usize] == State::Open {
                let start = path.iter().position(|open| *open == target).expect("it is open");
                let cycle = &path[start..];
                // An import of several names closes the same cycle with each of them.
                if self.cycles.iter().all(|known| known != cycle) {
                    self.cycles.push(cycle.to_vec());
                }
            } else {
                self.module(target, path);
            }
        }
        path.pop();
        self.states[module.0 as usize] = State::Done;
        self.order.push(module);
    }
}

/// Puts cycles that share a module into one group, because one import often closes all of them.
fn connected(cycles: Vec<Vec<ModuleId>>) -> Vec<Vec<Vec<ModuleId>>> {
    let mut groups: Vec<Vec<Vec<ModuleId>>> = Vec::new();
    for cycle in cycles {
        let (touched, others): (Vec<_>, Vec<_>) = groups
            .into_iter()
            .partition(|group| group.iter().flatten().any(|module| cycle.contains(module)));
        groups = others;
        groups.push(touched.into_iter().flatten().chain([cycle]).collect());
    }
    groups
}

/// The shortest cycle, turned so that its last import is one that all the cycles have, if any.
fn shared_import_last(cycles: &[Vec<ModuleId>]) -> Vec<ModuleId> {
    let has = |cycle: &Vec<ModuleId>, from: ModuleId, to: ModuleId| {
        (0..cycle.len()).any(|at| cycle[at] == from && cycle[(at + 1) % cycle.len()] == to)
    };
    let mut cycle =
        cycles.iter().min_by_key(|cycle| cycle.len()).expect("a group has a cycle").clone();
    for _ in 0..cycle.len() {
        let (first, last) = (cycle[0], cycle[cycle.len() - 1]);
        if cycles.iter().all(|other| has(other, last, first)) {
            break;
        }
        cycle.rotate_right(1);
    }
    cycle
}

/// A list of names that is longer than this hides the useful ones.
const FEW_NAMES: usize = 12;
/// Nobody reads a list that is longer than this. The longest one of `std` is shorter.
const MOST_NAMES: usize = 60;

/// Completes the error for an unknown name with the fix, or with the names that it can be: all, or
/// of many only those that have a word in common with it.
pub fn suggest(error: Diagnostic, name: &Name, kind: &str, known: &[&str]) -> Diagnostic {
    match closest(&name.text, known.iter().copied()) {
        Some(near) => error.fix(name.span, near),
        None if known.is_empty() => error,
        None => {
            let similar: Vec<&str> =
                known.iter().copied().filter(|other| share_word(&name.text, other)).collect();
            if known.len() <= FEW_NAMES || similar.is_empty() && known.len() <= MOST_NAMES {
                return error.help(format!("the {kind} are `{}`", known.join("`, `")));
            }
            if similar.is_empty() {
                let count = known.len();
                return error
                    .help(format!("none of the {count} {kind} has a word of `{}`", name.text));
            }
            error.help(format!(
                "of the {} {kind}, these have a word of `{}`: `{}`",
                known.len(),
                name.text,
                similar.join("`, `")
            ))
        }
    }
}

/// Whether two names have a word in common. Short words such as `is` and `to` say little.
fn share_word(name: &str, other: &str) -> bool {
    name.split('_').any(|word| word.len() > 2 && other.split('_').any(|part| part == word))
}

/// The candidate that is most like `name`, if it is close enough to be a typing error.
pub fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let near = candidates.filter_map(|candidate| {
        let (own, other) = without_common_words(name, candidate);
        // Two names with one or two letters have nothing in common, but after a common word they do.
        let limit =
            (own.chars().count() / 3).max(usize::from(own.len() < name.len() && own.len() > 1));
        let distance = edit_distance(own, other);
        (distance <= limit).then_some((distance, candidate))
    });
    near.min().map(|(_, candidate)| candidate)
}

/// `to_text` and `to_hex` differ in a word, not in a letter, so equal words at the start do not count.
fn without_common_words<'a>(mut a: &'a str, mut b: &'a str) -> (&'a str, &'a str) {
    for separator in ["::", "_"] {
        while let (Some((word, rest)), Some((other, other_rest))) =
            (a.split_once(separator), b.split_once(separator))
            && word == other
        {
            (a, b) = (rest, other_rest);
        }
    }
    (a, b)
}

/// The number of insertions, deletions, replacements and swaps of neighbours between two names.
fn edit_distance(from: &str, to: &str) -> usize {
    let from: Vec<char> = from.chars().collect();
    let to: Vec<char> = to.chars().collect();
    let mut table = vec![vec![0; to.len() + 1]; from.len() + 1];
    table[0] = (0..=to.len()).collect();
    for i in 1..=from.len() {
        table[i][0] = i;
        for j in 1..=to.len() {
            let replace = table[i - 1][j - 1] + usize::from(from[i - 1] != to[j - 1]);
            let mut best = replace.min(table[i - 1][j] + 1).min(table[i][j - 1] + 1);
            if i > 1 && j > 1 && from[i - 1] == to[j - 2] && from[i - 2] == to[j - 1] {
                best = best.min(table[i - 2][j - 2] + 1);
            }
            table[i][j] = best;
        }
    }
    table[from.len()][to.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::Source;

    #[test]
    fn a_name_is_close_when_a_word_has_a_typing_error() {
        let near = |name| closest(name, ["to_hex", "read_all", "split_once"].into_iter());
        assert_eq!(near("read_al"), Some("read_all"));
        assert_eq!(near("splt_once"), Some("split_once"));
        assert_eq!(near("to_hxe"), Some("to_hex"));
        assert_eq!(near("to_text"), None);
        let module = |name| closest(name, ["std::hash", "std::regex", "app::shape"].into_iter());
        assert_eq!(module("std::path"), None);
        assert_eq!(module("std::regx"), Some("std::regex"));
        assert_eq!(module("app::shpae"), Some("app::shape"));
    }

    fn program(modules: &[(&str, &str)]) -> Program {
        let source = |(name, text): &(&str, &str)| Source {
            name: name.to_string(),
            file: format!("{name}.osl"),
            text: text.to_string(),
        };
        let program = Program::parse(modules.iter().map(source).collect());
        for id in program.ids() {
            assert_eq!(program.module(id).errors, []);
        }
        program
    }

    /// Each error as `module code message`.
    fn errors(modules: &[(&str, &str)]) -> Vec<String> {
        let program = program(modules);
        let describe = |(module, error): (ModuleId, Diagnostic)| {
            format!("{} {} {}", program.module(module).source.name, error.code, error.message)
        };
        resolve(&program).errors.into_iter().map(describe).collect()
    }

    #[test]
    fn imports_name_items_and_modules() {
        let program = program(&[
            ("app", "use app::store;\nuse app::store::{Item, load};\nfn main() {}"),
            ("app::store", "pub struct Item {}\npub fn load() {}\nfn hidden() {}"),
        ]);
        let resolved = resolve(&program);
        assert_eq!(resolved.errors, []);
        let store = program.find("app::store").unwrap();
        let scope = &resolved.scopes[program.find("app").unwrap().0 as usize];
        assert_eq!(scope.get("store"), Some(Meaning::Module(store)));
        assert_eq!(scope.get("load"), Some(Meaning::Item(ItemId { module: store, index: 1 })));
        assert_eq!(scope.get("hidden"), None);
        assert_eq!(resolved.order, [store, program.find("app").unwrap()]);
    }

    #[test]
    fn names_of_the_prelude_are_not_declared_again() {
        let prelude = (PRELUDE, "pub struct int {}\npub fn print() {}");
        let app = ("app", "use app::other::print;\nstruct int {}\nfn main() {}");
        assert_eq!(
            errors(&[prelude, app, ("app::other", "pub fn print() {}")]),
            [
                "app E0206 `int` is a type of the prelude, which every module has",
                "app E0206 `print` is a function of the prelude, which every module has",
                "app::other E0206 `print` is a function of the prelude, which every module has",
            ]
        );
    }

    #[test]
    fn a_module_with_a_name_of_the_prelude_needs_another_file_name() {
        let prelude = (PRELUDE, "pub fn print() {}");
        let app = ("app", "use app::print;\nfn main() {}");
        let program = program(&[prelude, app, ("app::print", "pub fn text() {}")]);
        let (_, error) = &resolve(&program).errors[0];
        let help = "a module has the name of its file, so rename the file";
        assert_eq!(error.help.as_deref(), Some(help));
    }

    #[test]
    fn a_name_of_another_module_gives_its_place() {
        let program = program(&[
            (PRELUDE, "pub struct int {}"),
            ("app", "use app::b::{int, load, hidden, oth, oth_text};\nfn main() {}"),
            ("app::a", "pub fn load() {}\npub fn oth_text() {}\nfn hidden() {}"),
            ("app::b", "pub fn other() {}\npub fn oth_er() {}"),
        ]);
        let errors = resolve(&program).errors;
        let helps: Vec<_> =
            errors.iter().map(|(_, error)| error.help.as_deref().unwrap()).collect();
        assert_eq!(
            helps,
            [
                "every module has `int` without an import; `app::b` has `other`, `oth_er`",
                "it is in another module: `use app::a::load;`",
                "the public names in it are `other`, `oth_er`",
                "it has `oth_er`",
                "it is in another module: `use app::a::oth_text;`; `app::b` has `oth_er`",
            ]
        );
    }

    #[test]
    fn an_unknown_module_of_std_gives_the_known_ones() {
        for import in ["std::path", "std::path::{join}", "std::path::join"] {
            let program = program(&[("app", &format!("use {import};"))]);
            let errors = resolve(&program).errors;
            let (_, error) = &errors[0];
            assert_eq!(error.message, "there is no module `std::path`");
            let help = error.help.as_deref().unwrap();
            assert!(help.contains("`std::env`, `std::fs`") && !help.contains("prelude"), "{help}");
        }
    }

    #[test]
    fn a_function_of_a_type_gives_the_type() {
        let program = program(&[
            ("app", "use app::b::{open, find, compile, hidden};\nfn main() {}"),
            ("app::a", "pub fn open() {}\npub fn compile() {}"),
            (
                "app::b",
                "pub struct Regex {\n    pub fn open() {}\n    pub fn find(self) {}\n    fn hidden() {}\n}",
            ),
        ]);
        let errors = resolve(&program).errors;
        let helps: Vec<_> =
            errors.iter().map(|(_, error)| error.help.as_deref().unwrap()).collect();
        assert_eq!(
            helps,
            [
                "it is in `Regex`: write `Regex::open(..)`",
                "it is a method of `Regex`: write `value.find(..)`",
                "a value is made with `Regex::open(..)`",
                "the public names in it are `Regex`",
            ]
        );
    }

    #[test]
    fn a_private_name_of_std_is_a_missing_name() {
        let modules = [
            ("app", "use std::sqlite::connect;"),
            ("std::sqlite", "fn connect() {}\npub fn open() {}"),
        ];
        assert_eq!(errors(&modules), ["app E0201 there is no `connect` in `std::sqlite`"]);
    }

    #[test]
    fn wrong_imports_are_reported() {
        let store = ("app::store", "pub fn load() {}\nfn hidden() {}");
        assert_eq!(
            errors(&[("app", "use app::stare;\nuse app::store::{hidden, laod, load};"), store]),
            [
                "app E0201 there is no `stare` in `app`",
                "app E0202 `hidden` is private in `app::store`",
                "app E0201 there is no `laod` in `app::store`",
            ]
        );
        assert_eq!(errors(&[("app", "use other::x;")]), ["app E0200 there is no module `other`"]);
        assert_eq!(
            errors(&[("app", "use app::store::load;\nfn load() {}\nfn a() {}\nfn a() {}"), store]),
            [
                "app E0203 `a` is already defined in line 3 of this module",
                "app E0203 `load` is already defined in line 2 of this module",
            ]
        );
    }

    #[test]
    fn a_wrong_project_name_leads_to_the_module_of_the_project() {
        let program = program(&[("site", "use app::http;"), ("site::http", "")]);
        let fix = resolve(&program).errors[0].1.fix.clone().unwrap();
        assert_eq!(fix.replacement, "site::http");
    }

    #[test]
    fn a_name_in_a_test_file_has_a_reason() {
        let program = program(&[("a", "use b::help;"), ("b", ""), ("b.test", "pub fn help() {}")]);
        let help = resolve(&program).errors[0].1.help.clone().unwrap();
        assert!(help.contains("no module can import from a test file"), "{help}");
    }

    #[test]
    fn a_misspelled_name_has_a_fix() {
        let program = program(&[("a", "use b::laod;"), ("b", "pub fn load() {}")]);
        let fix = resolve(&program).errors[0].1.fix.clone().unwrap();
        assert_eq!(fix.replacement, "load");
    }

    #[test]
    fn a_relative_path_has_the_full_name_as_its_fix() {
        let fix = |import: &str| {
            let text = format!("use {import};");
            let program = program(&[("app", &text), ("app::shape", "pub fn make() {}")]);
            let errors = resolve(&program).errors;
            let error = &errors[0].1;
            assert_eq!((errors.len(), error.code), (1, "E0200"), "{import}");
            error.fix.as_ref().map(|fix| fix.replacement.clone()).unwrap_or_default()
        };
        for import in
            ["shape", "shape::make", "crate::shape", "super::super::shape::make", "shapes"]
        {
            assert_eq!(fix(import), "app::shape", "{import}");
        }
        assert_eq!(fix("json"), "std::json");
        assert_eq!(fix("nothing_like_it"), "");
    }

    #[test]
    fn the_same_import_two_times_is_not_a_name_conflict() {
        let app = ("app", "use app::store;\nuse app::store;");
        assert_eq!(errors(&[app, ("app::store", "")]), ["app E0203 `store` is already imported"]);
    }

    #[test]
    fn import_cycles_are_reported_once() {
        let names = "use a::{one, two};";
        let modules = [
            ("a", "use b; pub fn one() {} pub fn two() {}"),
            ("b", "use c;"),
            ("c", names),
            ("d", "use a;"),
        ];
        assert_eq!(errors(&modules), ["c E0204 modules import each other: a -> b -> c -> a"]);
    }

    #[test]
    fn cycles_with_a_shared_import_are_one_error_at_this_import() {
        let modules = [
            ("vm", "use calls;"),
            ("calls", "use classes; use methods; use texts;"),
            ("classes", "use vm;"),
            ("methods", "use vm;"),
            ("texts", "use methods;"),
        ];
        let expected = "vm E0204 modules import each other: calls -> classes -> vm -> calls";
        assert_eq!(errors(&modules), [expected]);
        let separate = [("a", "use b;"), ("b", "use a;"), ("c", "use d; use a;"), ("d", "use c;")];
        assert_eq!(errors(&separate).len(), 2);
        let no_shared = [("a", "use b; use c;"), ("b", "use a;"), ("c", "use a;")];
        assert_eq!(errors(&no_shared), ["b E0204 modules import each other: a -> b -> a"]);
    }
}
