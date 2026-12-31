//! Module scopes: what each top-level name means.

use crate::ast::{ItemKind, Name, Use};
use crate::diagnostic::Diagnostic;
use crate::program::{ModuleId, Program, TEST_SUFFIX};
use crate::span::Span;
use crate::standard::{self, PRELUDE};
use foldhash::HashMap;

/// A top-level item: its module and its index in `Module::items`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    Resolved { scopes, errors: resolver.errors }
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
pub fn not_in_module(
    program: &Program,
    from: ModuleId,
    module: ModuleId,
    name: &Name,
) -> Diagnostic {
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
    if let Some(help) = crate::habits::module_name(&source.name, &name.text) {
        return error.help(help);
    }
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
    if declares(from).any(|(declared, _)| declared == &*name.text) {
        return error
            .help(format!("this module already declares `{}`; no import is needed", name.text));
    }
    let declares_publicly =
        |module: &ModuleId| declares(*module).any(|item| item == (&*name.text, true));
    if let Some(other) = program.importable_modules().find(declares_publicly) {
        let other = &program.module(other).source.name;
        return error.help(declaration_help(&name.text, other, &source.name, &public));
    }
    suggest(error, name, "public names in it", &public)
}

fn declaration_help(name: &str, other: &str, module: &str, public: &[&str]) -> String {
    let list = |place: String, names: &[&str]| {
        if names.is_empty() {
            place
        } else {
            format!("{place}; `{module}` has `{}`", names.join("`, `"))
        }
    };
    if other == PRELUDE {
        let place = format!("every module has `{name}` without an import");
        return if public.len() <= MOST_NAMES { list(place, public) } else { place };
    }
    let similar: Vec<_> = public.iter().copied().filter(|item| share_word(name, item)).collect();
    list(format!("it is in another module: `use {other}::{name};`"), &similar)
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
        let line = self.program.line_number(module, other.start);
        let message = format!("`{}` is already defined in line {line} of this module", name.text);
        let help = "rename one of them";
        self.errors.push((module, Diagnostic::new("E0203", name.span, message).help(help)));
    }

    /// Reports a name of the prelude, which has the same meaning in each module.
    fn is_of_prelude(&mut self, module: ModuleId, name: &Name, help: &str) -> bool {
        let prelude = self.program.find(PRELUDE).filter(|prelude| *prelude != module);
        let Some(prelude) = prelude else { return false };
        let Some(index) = self.items[prelude.0 as usize].get(&*name.text) else { return false };
        let item = &self.program.module(prelude).tree.items[*index as usize];
        if !item.public {
            return false;
        }
        let kind = match &item.kind {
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
        let name = segments.iter().map(|segment| &*segment.text).collect::<Vec<_>>().join("::");
        let result = match &import.names {
            None => {
                let last = segments.last().expect("a path has a segment");
                self.path(segments, &name, module).map(|meaning| vec![(last, meaning)])
            }
            Some(names) => self
                .program
                .find(&name)
                .ok_or_else(|| self.missing_module(segments, &name))
                .map(|target| self.import_members(module, target, names)),
        };
        result.unwrap_or_else(|error| {
            self.errors.push((module, error));
            Vec::new()
        })
    }

    fn import_members(
        &mut self,
        module: ModuleId,
        target: ModuleId,
        names: &'a [Name],
    ) -> Vec<(&'a Name, Meaning)> {
        let mut found = Vec::with_capacity(names.len());
        for name in names {
            match self.member(target, name, module) {
                Ok(meaning) => found.push((name, meaning)),
                Err(error) => self.errors.push((module, error)),
            }
        }
        found
    }

    /// A full path is a module, or an item in a module.
    fn path(&self, segments: &[Name], name: &str, from: ModuleId) -> Result<Meaning, Diagnostic> {
        if let Some(module) = self.program.find(name) {
            return Ok(Meaning::Module(module));
        }
        let Some((prefix, _)) = name.rsplit_once("::") else {
            return Err(self.missing_module(segments, name));
        };
        let (last, before) = segments.split_last().expect("a path has a segment");
        if let Some(module) = self.program.find(prefix) {
            return self.member(module, last, from);
        }
        // `std` is no module, so in `std::name` the name is the unknown one.
        let whole = self.missing_module(segments, name);
        if whole.fix.is_some() || prefix == "std" {
            return Err(whole);
        }
        Err(self.missing_module(before, prefix))
    }

    fn missing_module(&self, segments: &[Name], name: &str) -> Diagnostic {
        let span = segments[0].span.to(segments.last().expect("a module path").span);
        let error = Diagnostic::new("E0200", span, format!("there is no module `{name}`"));
        let full = self.full_names(name);
        match &full[..] {
            [only] => return error.fix(span, *only),
            [] => {}
            _ => return error.help(format!("write the full path: `{}`", full.join("` or `"))),
        }
        match closest(name, self.program.importable_names().chain(standard::names())) {
            Some(near) => error.fix(span, near),
            None if name.starts_with("std::") => {
                let all: Vec<_> = standard::names().filter(|name| *name != PRELUDE).collect();
                error.help(format!("the modules are `{}`", all.join("`, `")))
            }
            None => error.help("paths are absolute and start with the project name or `std`"),
        }
    }

    /// The modules that a path means which is relative, as in Rust: `shape`, `crate::shape`.
    fn full_names(&self, name: &str) -> Vec<&'a str> {
        let mut rest = name;
        while let Some(("crate" | "super", after)) = rest.split_once("::") {
            rest = after;
        }
        let own = self.program.importable_names().filter(|known| !standard::is_standard(known));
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
            return Err(not_in_module(self.program, from, module, name));
        }
        if let Some(child) = self.program.find(&format!("{module_name}::{}", name.text)) {
            return Ok(Meaning::Module(child));
        }
        Err(not_in_module(self.program, from, module, name))
    }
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
        let length = own.chars().count();
        let limit = (length / 3).max(usize::from(own.len() < name.len() && own.len() > 1));
        if length.abs_diff(other.chars().count()) > limit {
            return None;
        }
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
    let prefix = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let (from, to) = (&from[prefix..], &to[prefix..]);
    let suffix = from.iter().rev().zip(to.iter().rev()).take_while(|(a, b)| a == b).count();
    let (from, to) = (&from[..from.len() - suffix], &to[..to.len() - suffix]);
    if from.is_empty() || to.is_empty() {
        return from.len() + to.len();
    }
    // Only a swap reaches back two rows.
    let mut older = vec![0; to.len() + 1];
    let mut previous: Vec<_> = (0..=to.len()).collect();
    let mut row = vec![0; to.len() + 1];
    for i in 1..=from.len() {
        row[0] = i;
        for j in 1..=to.len() {
            let replace = previous[j - 1] + usize::from(from[i - 1] != to[j - 1]);
            let mut best = replace.min(previous[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && from[i - 1] == to[j - 2] && from[i - 2] == to[j - 1] {
                best = best.min(older[j - 2] + 1);
            }
            row[j] = best;
        }
        std::mem::swap(&mut older, &mut previous);
        std::mem::swap(&mut previous, &mut row);
    }
    previous[to.len()]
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

    #[test]
    fn suggestions_count_scalars_and_break_distance_ties_by_name() {
        let near = |name| closest(name, ["méthode", "méthoda", "méthodique"].into_iter());
        assert_eq!(near("méthodx"), Some("méthoda"));
        assert_eq!(near("mtéhode"), Some("méthode"));
        assert_eq!(near("méthodique"), Some("méthodique"));
        assert_eq!(near("mé"), None);
        let prefix = "x".repeat(4096);
        let candidate = format!("{prefix}cost");
        assert_eq!(
            closest(&format!("{prefix}csot"), [candidate.as_str()].into_iter()),
            Some(candidate.as_str())
        );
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
    }

    #[test]
    fn a_full_module_path_wins_over_an_item_with_the_same_name() {
        let program = program(&[
            ("app", "use app::store::load; use app::store::save;"),
            ("app::store", "pub fn load() {} pub fn save() {}"),
            ("app::store::load", "pub fn read() {}"),
        ]);
        let resolved = resolve(&program);
        assert_eq!(resolved.errors, []);
        let scope = &resolved.scopes[program.find("app").unwrap().0 as usize];
        let store = program.find("app::store").unwrap();
        assert_eq!(
            scope.get("load"),
            Some(Meaning::Module(program.find("app::store::load").unwrap()))
        );
        assert_eq!(scope.get("save"), Some(Meaning::Item(ItemId { module: store, index: 1 })));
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
    fn private_prelude_names_are_local_to_the_prelude() {
        let program = program(&[
            (PRELUDE, "fn helper() {}"),
            ("app", "fn helper() {}"),
            ("app::other", "fn run() {}"),
        ]);
        let resolved = resolve(&program);
        assert!(resolved.errors.is_empty());
        let helper = |name| {
            crate::signature::look_up(&program, &resolved, program.find(name).unwrap(), "helper")
        };
        assert!(helper(PRELUDE).is_some());
        assert!(helper("app").is_some());
        assert_ne!(helper(PRELUDE), helper("app"));
        assert_eq!(helper("app::other"), None);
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
    fn a_missing_module_does_not_suggest_a_test_file() {
        for (source, missing) in
            [("use app::a_test::{read_cost};", "app::a_test"), ("use a_test;", "a_test")]
        {
            let program = program(&[("app", source), ("app::a", ""), ("app::a.test", "")]);
            let errors = resolve(&program).errors;
            assert_eq!(errors.len(), 1, "{source}");
            let (_, error) = &errors[0];
            assert_eq!(error.code, "E0200");
            assert_eq!(error.message, format!("there is no module `{missing}`"));
            let replacement = error.fix.as_ref().map_or("", |fix| fix.replacement.as_str());
            assert_ne!(replacement, "app::a.test", "{source}");
            assert!(!error.help.as_deref().unwrap_or_default().contains("app::a.test"), "{source}");
        }
    }

    #[test]
    fn a_missing_import_suggests_a_module_instead_of_a_test_file() {
        let program = program(&[
            ("app", "use app::store::read_cost;"),
            ("app::a", ""),
            ("app::a.test", "pub fn read_cost() {}"),
            ("app::store", ""),
            ("app::z", "pub fn read_cost() {}"),
        ]);
        let errors = resolve(&program).errors;
        assert_eq!(errors.len(), 1);
        let (_, error) = &errors[0];
        assert_eq!(error.code, "E0201");
        assert_eq!(
            error.help.as_deref(),
            Some("it is in another module: `use app::z::read_cost;`")
        );
    }

    #[test]
    fn a_missing_import_does_not_suggest_importing_from_itself() {
        let program = program(&[
            ("app", "use app::store::read_cost;\npub fn read_cost() {}"),
            ("app::store", ""),
        ]);
        let errors = resolve(&program).errors;
        assert_eq!(errors.len(), 1);
        let (_, error) = &errors[0];
        assert_eq!(error.code, "E0201");
        assert_eq!(
            error.help.as_deref(),
            Some("this module already declares `read_cost`; no import is needed")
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
    fn modules_can_import_each_other() {
        let modules = [("a", "use b::two; pub fn one() {}"), ("b", "use a; pub fn two() {}")];
        assert_eq!(errors(&modules), [""; 0]);
    }
}
