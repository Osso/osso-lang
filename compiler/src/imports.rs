//! Fixes source files for `osso fmt`: removes imports that nothing uses, adds those that have only one
//! possible meaning, sorts them, removes `mut` from variables that never change, and corrects
//! the syntax errors with one certain meaning.

use crate::analysis::{Analysis, analyze_without_libraries};
use crate::ast::{ItemKind, Module, Name, Use};
use crate::diagnostic::Diagnostic;
use crate::parser::{CERTAIN, Parsed, parse};
use crate::program::{ModuleId, Program, Source, TEST_SUFFIX};
use crate::resolve::declared_name;
use crate::span::Span;
use crate::standard;
use foldhash::HashSet;
use std::collections::BTreeSet;

/// The code of `full_path_error`.
const FULL_PATH: &str = "E0205";

/// Changes the sources of one program. Sources with syntax errors stay as they are, and `mut` stays
/// in a program with any error, because the code that changes the variable can be the wrong part.
pub fn fix_sources(sources: &mut [Source]) {
    for source in sources.iter_mut() {
        source.text = without_unused(&with_certain_fixes(&source.text));
    }
    // An error in a declaration hides those in bodies, and an import can reveal more names.
    while add_missing(sources) {}
    let library = standard::sources().map(|source| source.name);
    let modules: HashSet<_> =
        sources.iter().map(|source| source.name.clone()).chain(library).collect();
    for source in sources {
        source.text = with_sorted(&source.text, &modules);
    }
}

/// Applies the fixes of the syntax errors with one certain meaning: an assignment in the place of a value
/// goes in a block, and `use a::{self, b};` becomes two lines.
pub fn with_certain_fixes(source: &str) -> String {
    let mut text = source.to_string();
    // One at a time, because an assignment can stand inside another one.
    while let Some(fix) = parse(&text)
        .errors
        .into_iter()
        .find_map(|error| if CERTAIN.contains(&error.code) { error.fix } else { None })
    {
        text.replace_range(fix.span.start as usize..fix.span.end as usize, &fix.replacement);
    }
    text
}

/// Writes the imports in order, with one line for each module and one for the items of a module.
fn with_sorted(text: &str, modules: &HashSet<String>) -> String {
    let parsed = parse(text);
    let uses = &parsed.module.uses;
    let (Some(first), Some(last)) = (uses.first(), uses.last()) else { return text.to_string() };
    let block = first.span.start as usize..last.span.end as usize;
    // A comment belongs to its line, so such a block stays.
    let line_end = text[block.end..].find('\n').map_or(text.len(), |length| block.end + length);
    if !parsed.errors.is_empty() || text[block.start..line_end].contains("//") {
        return text.to_string();
    }
    // The items of each module; without items, the module itself.
    let mut imports: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    for import in uses {
        let path = path_text(import);
        match (&import.names, path.rsplit_once("::")) {
            (Some(names), _) => {
                imports
                    .extend(names.iter().map(|name| (path.clone(), Some(name.text.to_string()))));
            }
            (None, Some((module, item))) if !modules.contains(&path) => {
                imports.insert((module.to_string(), Some(item.to_string())));
            }
            _ => {
                imports.insert((path, None));
            }
        }
    }
    let imports: Vec<_> = imports.into_iter().collect();
    let same_line = |a: &(String, Option<String>), b: &(String, Option<String>)| {
        a.0 == b.0 && a.1.is_some() == b.1.is_some()
    };
    let lines = imports.chunk_by(same_line).map(|line| {
        let names: Vec<_> = line.iter().filter_map(|(_, item)| item.as_deref()).collect();
        match &names[..] {
            [] => format!("use {};", line[0].0),
            [name] => format!("use {}::{name};", line[0].0),
            names => format!("use {}::{{{}}};", line[0].0, names.join(", ")),
        }
    });
    let mut result = text.to_string();
    result.replace_range(block, &lines.collect::<Vec<_>>().join("\n"));
    result
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The words of a source outside its imports and comments. Words in strings count, because a string
/// can contain code.
fn words<'a>(text: &'a str, parsed: &Parsed) -> HashSet<&'a str> {
    let uses = parsed.module.uses.iter().map(|import| import.span);
    let mut skipped: Vec<_> = uses.chain(parsed.comments.iter().copied()).collect();
    skipped.sort_by_key(|span| span.start);
    let mut words = HashSet::default();
    let mut start = 0;
    for span in skipped {
        words.extend(text[start..(span.start as usize).max(start)].split(|c| !is_word(c)));
        start = start.max(span.end as usize);
    }
    words.extend(text[start..].split(|c| !is_word(c)));
    words
}

fn path_text(import: &Use) -> String {
    import.path.segments.iter().map(|segment| &*segment.text).collect::<Vec<_>>().join("::")
}

fn without_unused(text: &str) -> String {
    let parsed = parse(text);
    if !parsed.errors.is_empty() {
        return text.to_string();
    }
    let words = words(text, &parsed);
    let mut result = text.to_string();
    // From the end, so the earlier positions stay valid.
    for import in parsed.module.uses.iter().rev() {
        let span = import.span.start as usize..import.span.end as usize;
        if text[span.clone()].contains("//") {
            continue;
        }
        let is_used = |name: &str| words.contains(name);
        let last = import.path.segments.last().expect("a path has a segment");
        let kept: Vec<&str> = match &import.names {
            None if is_used(&last.text) => continue,
            None => Vec::new(),
            Some(names) => names.iter().map(|name| &*name.text).filter(|n| is_used(n)).collect(),
        };
        if kept.is_empty() {
            let line = result[span.end..].starts_with('\n');
            result.replace_range(span.start..span.end + usize::from(line), "");
        } else if import.names.as_ref().is_some_and(|names| names.len() != kept.len()) {
            let names = match &kept[..] {
                [name] => name.to_string(),
                names => format!("{{{}}}", names.join(", ")),
            };
            let new = format!("use {}::{names};", path_text(import));
            result.replace_range(span, &new);
        }
    }
    result
}

fn remove_needless_mut(sources: &mut [Source], program: &Program, analysis: &Analysis) {
    const MUT: &str = "mut ";
    let mut places = Vec::new();
    for (id, body) in &analysis.bodies {
        let unchanged = body.locals.iter().filter(|local| local.mutable && !local.changed);
        places.extend(unchanged.map(|local| (id.item.module, local.span.start as usize)));
    }
    // From the end, so the earlier positions stay valid.
    places.sort_by_key(|(_, start)| std::cmp::Reverse(*start));
    for (module, start) in places {
        let name = &program.module(module).source.name;
        let Some(source) = sources.iter_mut().find(|source| source.name == *name) else { continue };
        // A `mut` parameter is part of the signature, and a pattern has one `mut` for all names.
        if source.text[..start].ends_with("let mut ") {
            source.text.replace_range(start - MUT.len()..start, "");
        }
    }
}

/// Adds the first unknown name of each source that has only one meaning.
fn add_missing(sources: &mut [Source]) -> bool {
    let mut all = sources.to_vec();
    standard::add_needed(&mut all);
    let program = Program::parse(all);
    let errors = match analyze_without_libraries(&program) {
        Ok(analysis) => {
            remove_needless_mut(sources, &program, &analysis);
            return false;
        }
        Err(errors) => errors,
    };
    let library = Program::parse(standard::sources().collect());
    let mut changed = HashSet::default();
    for (module, error) in errors {
        let name = &program.module(module).source.name;
        let Some(source) = sources.iter_mut().find(|source| source.name == *name) else { continue };
        if changed.contains(name) {
            continue;
        }
        if error.code == FULL_PATH {
            let short = with_short_path(&source.text, &program.module(module).tree, error.span);
            if let Some(short) = short {
                source.text = short;
                changed.insert(name.clone());
            }
            continue;
        }
        if !matches!(error.code, "E0300" | "E0400") {
            continue;
        }
        let word = error.span.text(&source.text);
        let is_module = source.text[error.span.end as usize..].starts_with("::");
        if word.is_empty() || !word.chars().all(is_word) {
            continue;
        }
        let mut found = declaring_modules(&program, Some(module), word, is_module);
        found.extend(declaring_modules(&library, None, word, is_module));
        found.sort();
        found.dedup();
        // In a test file, a name first means the item of the module that it tests.
        let tested = name.strip_suffix(TEST_SUFFIX);
        if found.iter().any(|import| import.is_item_of(tested)) {
            found.retain(|import| import.is_item_of(tested));
        }
        // Then the item that the tested module imports.
        if let Some(tested) = tested.and_then(|tested| program.find(tested)) {
            let uses = &program.module(tested).tree.uses;
            if found.iter().any(|import| import.is_in(uses)) {
                found.retain(|import| import.is_in(uses));
            }
        }
        if let [import] = &found[..]
            && !leads_to(&program, import.module(), name)
        {
            source.text = with_import(&source.text, &program.module(module).tree, import);
            changed.insert(name.clone());
        }
    }
    !changed.is_empty()
}

/// The error for the full name of a module outside `use`, such as `std::time::now()`.
pub(crate) fn full_path_error(
    program: &Program,
    from: ModuleId,
    path: &[Name],
) -> Option<Diagnostic> {
    let texts: Vec<&str> = path.iter().map(|name| &*name.text).collect();
    let count =
        (2..=path.len()).rev().find(|count| program.find(&texts[..*count].join("::")).is_some())?;
    let (module, last) = (texts[..count].join("::"), texts[count - 1]);
    let import = Import::Module(module.clone());
    let write = format!("write `{last}` here");
    let help = if import.is_in(&program.module(from).tree.uses) {
        write
    } else {
        format!("add `{}` and {write}", import.line())
    };
    let span = path[0].span.to(path[count - 1].span);
    let message = format!("the full name `{module}` is only for `use`");
    Some(Diagnostic::new(FULL_PATH, span, message).help(help))
}

/// Writes the last name of a module in place of its full name, and imports it. Gives `None` if that
/// name already means something else.
fn with_short_path(text: &str, tree: &Module, span: Span) -> Option<String> {
    let module = span.text(text);
    let (_, last) = module.rsplit_once("::")?;
    let import = Import::Module(module.to_string());
    let mut short = text.to_string();
    short.replace_range(span.start as usize..span.end as usize, last);
    if import.is_in(&tree.uses) {
        return Some(short);
    }
    let is_taken = tree.uses.iter().any(|import| match &import.names {
        None => import.path.segments.last().is_some_and(|name| &*name.text == last),
        Some(names) => names.iter().any(|name| &*name.text == last),
    });
    (!is_taken).then(|| with_import(&short, tree, &import))
}

/// The help for a name that no name in scope is like.
pub(crate) fn import_help(
    program: &Program,
    from: ModuleId,
    word: &str,
    is_module: bool,
) -> String {
    possible_imports(program, from, word, is_module)
        .unwrap_or_else(|| "declare it, or import it with `use`".to_string())
}

/// The imports that give a meaning to exactly this name, as a help.
pub(crate) fn possible_imports(
    program: &Program,
    from: ModuleId,
    word: &str,
    is_module: bool,
) -> Option<String> {
    let library = Program::parse(standard::sources().collect());
    let mut found = declaring_modules(program, Some(from), word, is_module);
    found.extend(declaring_modules(&library, None, word, is_module));
    found.sort();
    found.dedup();
    let own = &program.module(from).source.name;
    let (cyclic, possible): (Vec<_>, Vec<_>) =
        found.iter().partition(|import| leads_to(program, import.module(), own));
    let lines: Vec<String> = possible.iter().map(|import| format!("`{}`", import.line())).collect();
    match &lines[..] {
        [] => {}
        [line] => return Some(format!("add {line}, or run `osso fmt`")),
        lines => return Some(format!("add {}", lines.join(" or "))),
    }
    let module = cyclic.first()?.module();
    Some(format!(
        "it is in `{module}`, which imports `{own}`; move it into a module that both can import"
    ))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Import {
    Module(String),
    Item(String, String),
}

impl Import {
    fn module(&self) -> &str {
        let (Import::Module(module) | Import::Item(module, _)) = self;
        module
    }

    fn is_item_of(&self, tested: Option<&str>) -> bool {
        matches!(self, Import::Item(module, _) if Some(module.as_str()) == tested)
    }

    fn is_in(&self, uses: &[Use]) -> bool {
        uses.iter().any(|import| {
            let path = path_text(import);
            match (self, &import.names) {
                (Import::Module(module), None) => path == *module,
                (Import::Item(module, item), None) => path == format!("{module}::{item}"),
                (Import::Item(module, item), Some(names)) => {
                    path == *module && names.iter().any(|name| *name.text == **item)
                }
                (Import::Module(_), Some(_)) => false,
            }
        })
    }

    fn line(&self) -> String {
        match self {
            Import::Module(module) => format!("use {module};"),
            Import::Item(module, item) => format!("use {module}::{item};"),
        }
    }
}

/// The items with this name that the module `from` can import, and also the modules if the program
/// uses the name as one.
fn declaring_modules(
    program: &Program,
    from: Option<ModuleId>,
    word: &str,
    is_module: bool,
) -> Vec<Import> {
    let mut found = Vec::new();
    for id in program.ids() {
        let module = program.module(id);
        let name = &module.source.name;
        if name == standard::PRELUDE || name.ends_with(TEST_SUFFIX) {
            continue;
        }
        let private = from.is_some_and(|from| from != id && program.sees_private(from, id));
        // Only a type can stand before `::`.
        let is_wanted = |kind: &ItemKind| {
            !is_module || !matches!(kind, ItemKind::Function(_) | ItemKind::Const(_))
        };
        let is_item = module.tree.items.iter().any(|item| {
            (item.public || private)
                && is_wanted(&item.kind)
                && declared_name(&item.kind).is_some_and(|name| &*name.text == word)
        });
        if is_item {
            found.push(Import::Item(name.clone(), word.to_string()));
        }
        if is_module && name.rsplit_once("::").is_some_and(|(_, last)| last == word) {
            found.push(Import::Module(name.clone()));
        }
    }
    found
}

/// Whether `from` imports `to`, directly or through other modules. An import in the other direction
/// would then make a cycle.
fn leads_to(program: &Program, from: &str, to: &str) -> bool {
    let mut open = vec![from.to_string()];
    let mut seen = HashSet::default();
    while let Some(name) = open.pop() {
        if name == to {
            return true;
        }
        let Some(id) = program.find(&name) else { continue };
        if seen.insert(name) {
            for import in &program.module(id).tree.uses {
                let path = path_text(import);
                let is_item = program.find(&path).is_none();
                match path.rsplit_once("::") {
                    Some((module, _)) if is_item => open.push(module.to_string()),
                    _ => open.push(path),
                }
            }
        }
    }
    false
}

/// The tree is that of the text.
fn with_import(text: &str, tree: &Module, import: &Import) -> String {
    let mut result = text.to_string();
    let line = import.line();
    match tree.uses.last() {
        Some(last) => result.insert_str(last.span.end as usize, &format!("\n{line}")),
        None => result.insert_str(header_length(text), &format!("{line}\n\n")),
    }
    result
}

/// The length of the comments at the start that a blank line separates from the code.
fn header_length(text: &str) -> usize {
    let mut length = 0;
    let mut header = 0;
    for line in text.split_inclusive('\n') {
        length += line.len();
        if line.trim().is_empty() {
            header = length;
        } else if !line.starts_with("//") {
            break;
        }
    }
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(sources: &[(&str, &str)]) -> String {
        let source = |(name, text): &(&str, &str)| Source {
            name: name.to_string(),
            file: format!("{name}.osl"),
            text: text.to_string(),
        };
        let mut sources: Vec<_> = sources.iter().map(source).collect();
        fix_sources(&mut sources);
        sources.remove(0).text
    }

    #[test]
    fn unused_imports_go() {
        let text = "use std::env;
use std::fs;
use std::time::{now, sleep};
use std::json::to_json; // stays: a comment is not a use

// env
fn main() { fs::remove(\"{to_json(1)}\"); sleep(1); }
";
        let expected = "use std::fs;
use std::time::sleep;
use std::json::to_json; // stays: a comment is not a use

// env
fn main() { fs::remove(\"{to_json(1)}\"); sleep(1); }
";
        assert_eq!(fixed(&[("app", text)]), expected);
    }

    #[test]
    fn mut_goes_from_variables_that_never_change() {
        let text = "fn add(mut items: List<int>, mut other: int) { items.push(1); }
fn main() {
    let mut never = [1];
    let mut given = [2];
    let mut other = 1;
    add(mut given, mut other);
    let mut field = (1, 2);
    field.0 = 3;
    let mut (a, b) = (1, 2);
    let closure = () => { let mut own = 1; let mut kept = own; kept += 1; kept };
    print(\"{never} {given} {field} {a} {b} {closure()}\");
}
";
        let expected = text.replace("let mut never", "let never").replace("let mut own", "let own");
        assert_eq!(fixed(&[("app", text)]), expected);
        let wrong = "fn main() { let mut a = 1; a.unknown(); }\n";
        assert_eq!(fixed(&[("app", wrong)]), wrong);
    }

    #[test]
    fn an_assignment_as_a_value_gets_a_block() {
        let start = "use std::fs;\nfn main() { let mut a = 1; a = 2; fs::exists(\"\"); ";
        let text =
            format!("{start}match a {{ 1 => a += 1, _ => f(b => b.x = (c => c = 2)), }} }}\n");
        let expected = format!(
            "{start}match a {{ 1 => {{ a += 1; }}, _ => f(b => {{ b.x = (c => {{ c = 2; }}); }}), }} }}\n"
        );
        assert_eq!(fixed(&[("app", &text)]), expected);
        let broken = "fn main() { match a { 1 => a = , _ => 1, } }\n";
        assert_eq!(fixed(&[("app", broken)]), broken);
    }

    #[test]
    fn missing_imports_come() {
        let store =
            "pub struct User { name: str }\npub fn load() -> User { User { name: \"a\" } }\n";
        let main = "// The program.\n\nfn show(user: User) { print(fs::exists(user.name)); }
fn main() { show(load()); }\n";
        let expected = "// The program.\n\nuse app::store::{User, load};\nuse std::fs;\n
fn show(user: User) { print(fs::exists(user.name)); }
fn main() { show(load()); }\n";
        assert_eq!(fixed(&[("app", main), ("app::store", store)]), expected);
        let main =
            "use app::store::{User};\nfn main() { let user: User = load(); print(user.name); }\n";
        let expected = "use app::store::{User, load};\nfn main() { let user: User = load(); print(user.name); }\n";
        assert_eq!(fixed(&[("app", main), ("app::store", store)]), expected);
    }

    #[test]
    fn an_imported_self_becomes_a_line() {
        let store = "pub fn load() -> int { 1 }\npub fn save() {}\n";
        let body = "fn main() { store::save(); print(load()); }\n";
        let expected = format!("use app::store;\nuse app::store::load;\n{body}");
        for names in ["self, load", "load, self,"] {
            let main = format!("use app::store::{{{names}}};\n{body}");
            assert_eq!(fixed(&[("app", &main), ("app::store", store)]), expected);
        }
    }

    #[test]
    fn full_module_names_become_short() {
        let main =
            "fn f(at: std::time::DateTime) -> str { std::time::utc(1).date() + at.date() }\n";
        let short = "fn f(at: time::DateTime) -> str { time::utc(1).date() + at.date() }\n";
        assert_eq!(fixed(&[("app", main)]), format!("use std::time;\n\n{short}"));
        // `time` is another module here.
        let other = format!("use app::time;\n\nfn g() {{ time::g(); }}\n{main}");
        assert_eq!(fixed(&[("app", &other), ("app::time", "pub fn g() {}\n")]), other);
    }

    #[test]
    fn the_main_module_imports_modules_that_import_each_other() {
        let main = "fn main() { a::load(); }\n";
        let a = "use app::b;\n\npub fn load() { b::load() }\n";
        let b = "pub fn load() {}\n";
        let expected = format!("use app::a;\n\n{main}");
        assert_eq!(fixed(&[("app", main), ("app::a", a), ("app::b", b)]), expected);
        // Here the import would make a cycle.
        let a = "use app::start;\n\npub fn load() { start() }\n";
        let main = format!("{main}pub fn start() {{}}\n");
        assert_eq!(fixed(&[("app", &main), ("app::a", a)]), main);
    }

    #[test]
    fn a_doubtful_import_is_not_added() {
        let main = "fn main() { print(load()); }\n";
        let load = "pub fn load() -> int { 1 }\n";
        assert_eq!(fixed(&[("app", main), ("app::a", load), ("app::b", load)]), main);
        assert_eq!(fixed(&[("app", main), ("app::a", "fn load() -> int { 1 }\n")]), main);
        // Only the tests of a module can use its private items.
        let (test, tested) = ("test \"a\" { load(); }\n", "fn load() -> int { 1 }\n");
        let with_import = format!("use app::a::load;\n\n{test}");
        assert_eq!(fixed(&[("app::a.test", test), ("app::a", tested)]), with_import);
        assert_eq!(fixed(&[("app::b.test", test), ("app::a", tested)]), test);
        // `std` also has a `read`.
        let (test, tested) = ("test \"a\" { read(); }\n", "fn read() -> int { 1 }\n");
        let with_import = format!("use app::a::read;\n\n{test}");
        assert_eq!(fixed(&[("app::a.test", test), ("app::a", tested)]), with_import);
        // `std` also has a `Task`, but the tested module imports this one.
        let test = "fn run(task: Task) {}\n";
        let tested = "use app::b::Task;\nfn f(task: Task) {}\n";
        let sources =
            [("app::a.test", test), ("app::a", tested), ("app::b", "pub struct Task { n: int }\n")];
        assert_eq!(fixed(&sources), format!("use app::b::Task;\n\n{test}"));
        // The other module imports this one.
        let other = "use app::size;\npub fn load() -> int { size() }\n";
        let main = "pub fn size() -> int { 1 }\nfn main() { print(load()); }\n";
        assert_eq!(fixed(&[("app", main), ("app::a", other)]), main);
    }
}
