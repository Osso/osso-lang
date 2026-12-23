//! Runs all checks on a program, in the order in which later checks need earlier ones.

use crate::check::{Attribute, AttributePlace, BodyId, check};
use crate::diagnostic::Diagnostic;
use crate::foreign;
use crate::hir::Body;
use crate::program::{ModuleId, Program};
use crate::resolve::{Resolved, resolve};
use crate::signature::{Signatures, collect};
use osso_binding::Interface;

/// A program without errors.
pub struct Analysis {
    pub resolved: Resolved,
    pub signatures: Signatures,
    pub bodies: Vec<(BodyId, Body)>,
    pub attributes: Vec<(AttributePlace, Attribute)>,
}

/// Returns the errors of the first stage that has any, because they cause errors in later stages.
/// `interfaces` has the Rust functions that the program can declare.
pub fn analyze(
    program: &Program,
    interfaces: &[Interface],
) -> Result<Analysis, Vec<(ModuleId, Diagnostic)>> {
    let syntax = program
        .ids()
        .flat_map(|id| program.module(id).errors.iter().map(move |error| (id, error.clone())));
    fail_on(syntax.collect())?;
    let mut resolved = resolve(program);
    fail_on(std::mem::take(&mut resolved.errors))?;
    let mut signatures = collect(program, &resolved);
    fail_on(std::mem::take(&mut signatures.errors))?;
    fail_on(foreign::check(program, &signatures, interfaces))?;
    let checked = check(program, &resolved, &signatures);
    fail_on(checked.errors)?;
    Ok(Analysis { resolved, signatures, bodies: checked.bodies, attributes: checked.attributes })
}

fn fail_on(errors: Vec<(ModuleId, Diagnostic)>) -> Result<(), Vec<(ModuleId, Diagnostic)>> {
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}
