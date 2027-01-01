pub mod analysis;
pub mod ast;
pub mod bindings;
mod borrow;
pub mod check;
mod closures;
mod contract_numbers;
pub mod diagnostic;
mod early_drop;
mod effect;
pub mod exhaustive;
pub mod foreign;
pub mod format;
mod habits;
pub mod hir;
pub mod image;
pub mod imports;
pub mod ir;
mod last_use;
pub mod lexer;
pub mod link;
pub mod literal;
pub mod llvm;
pub mod load;
pub mod lower;
pub mod machine;
pub mod parser;
mod parts;
pub mod program;
pub mod project;
pub mod prove;
pub mod resolve;
pub mod reuse;
pub mod same_place;
pub mod signature;
pub mod span;
pub mod standard;
pub mod test_run;
pub mod trace;
pub mod types;

fn with_build_directory<T>(
    base: &std::path::Path,
    build: impl FnOnce(&std::path::Path) -> Result<T, String>,
) -> Result<T, String> {
    let directory = osso_runtime::system::create_temp_dir_in(base)
        .map_err(|error| format!("{}: {error}", base.display()))?;
    let result = build(&directory);
    if let Err(error) = std::fs::remove_dir_all(&directory) {
        osso_runtime::native::report_error(format_args!(
            "cannot remove build files in {}: {error}",
            directory.display()
        ));
    }
    result
}
