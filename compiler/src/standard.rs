//! The sources of the standard library. They are part of the compiler.

use crate::program::Source;

pub const PRELUDE: &str = "std::prelude";

const SOURCES: &[(&str, &str)] = &[
    (PRELUDE, include_str!("../../std/prelude.osl")),
    ("std::ascii", include_str!("../../std/ascii.osl")),
    ("std::binary", include_str!("../../std/binary.osl")),
    ("std::cli", include_str!("../../std/cli.osl")),
    ("std::csv", include_str!("../../std/csv.osl")),
    ("std::deflate", include_str!("../../std/deflate.osl")),
    ("std::env", include_str!("../../std/env.osl")),
    ("std::fs", include_str!("../../std/fs.osl")),
    ("std::hash", include_str!("../../std/hash.osl")),
    ("std::heap", include_str!("../../std/heap.osl")),
    ("std::http", include_str!("../../std/http.osl")),
    ("std::io", include_str!("../../std/io.osl")),
    ("std::json", include_str!("../../std/json.osl")),
    ("std::process", include_str!("../../std/process.osl")),
    ("std::random", include_str!("../../std/random.osl")),
    ("std::reflect", include_str!("../../std/reflect.osl")),
    ("std::regex", include_str!("../../std/regex.osl")),
    ("std::socket", include_str!("../../std/socket.osl")),
    ("std::sqlite", include_str!("../../std/sqlite.osl")),
    ("std::task", include_str!("../../std/task.osl")),
    ("std::terminal", include_str!("../../std/terminal.osl")),
    ("std::time", include_str!("../../std/time.osl")),
    ("std::toml", include_str!("../../std/toml.osl")),
    ("std::url", include_str!("../../std/url.osl")),
    ("std::utf8", include_str!("../../std/utf8.osl")),
    ("std::zone", include_str!("../../std/zone.osl")),
];

pub fn sources() -> impl Iterator<Item = Source> {
    SOURCES.iter().copied().map(source)
}

fn source((name, text): (&str, &str)) -> Source {
    Source { name: name.into(), file: format!("<{name}>").into(), text: text.into() }
}

/// Adds the prelude and the modules that the sources name, directly or through other modules.
pub fn add_needed(sources: &mut Vec<Source>) {
    let mut waiting = SOURCES.to_vec();
    let mut next = 0;
    sources.extend(waiting.extract_if(.., |(name, _)| *name == PRELUDE).map(source));
    while let Some(module) = sources.get(next) {
        let mut named = Vec::new();
        for tail in crate::lexer::path_tails(&module.text, "std") {
            named
                .extend(waiting.extract_if(.., |(name, _)| {
                    tail.starts_with(name.trim_start_matches("std::"))
                }));
        }
        sources.extend(named.into_iter().map(source));
        next += 1;
    }
}

pub fn names<'a>() -> impl Iterator<Item = &'a str> {
    SOURCES.iter().map(|(name, _)| *name)
}

/// Only these modules can declare functions without a body.
pub fn is_standard(module: &str) -> bool {
    module.starts_with("std::")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::Program;
    use crate::resolve::resolve;

    #[test]
    fn the_standard_library_parses_resolves_and_is_formatted() {
        let program = Program::parse(sources().collect());
        for id in program.ids() {
            let module = program.module(id);
            let source = &module.source;
            let report = |e: &crate::diagnostic::Diagnostic| {
                e.render(&source.file.to_string_lossy(), &source.text)
            };
            assert!(module.errors.is_empty(), "{}", report(&module.errors[0]));
            assert_eq!(crate::format::format(&source.text).unwrap(), source.text);
        }
        assert_eq!(resolve(&program).errors, []);
        assert_eq!(program.ids().count(), SOURCES.len());
    }
}
