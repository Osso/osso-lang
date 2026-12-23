//! The sources of the standard library. They are part of the compiler.

use crate::program::Source;

pub const PRELUDE: &str = "std::prelude";

const SOURCES: &[(&str, &str)] = &[
    (PRELUDE, include_str!("../../std/prelude.osl")),
    ("std::http", include_str!("../../std/http.osl")),
    ("std::json", include_str!("../../std/json.osl")),
    ("std::reflect", include_str!("../../std/reflect.osl")),
    ("std::sqlite", include_str!("../../std/sqlite.osl")),
    ("std::task", include_str!("../../std/task.osl")),
];

pub fn sources() -> impl Iterator<Item = Source> {
    SOURCES.iter().map(|(name, text)| Source {
        name: name.to_string(),
        file: format!("<{name}>"),
        text: text.to_string(),
    })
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
            let report = |e: &crate::diagnostic::Diagnostic| e.render(&source.file, &source.text);
            assert!(module.errors.is_empty(), "{}", report(&module.errors[0]));
            assert_eq!(crate::format::format(&source.text).unwrap(), source.text);
        }
        assert_eq!(resolve(&program).errors, []);
        assert_eq!(program.ids().count(), SOURCES.len());
    }
}
