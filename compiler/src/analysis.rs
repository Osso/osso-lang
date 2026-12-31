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
    pub included: std::collections::BTreeSet<std::path::PathBuf>,
    pub resolved: Resolved,
    pub signatures: Signatures,
    /// Keep these entries in strictly increasing `BodyId` order for `Self::body`.
    /// `check` emits this order: module, item, then field defaults before methods.
    pub bodies: Vec<(BodyId, Body)>,
    pub attributes: Vec<(AttributePlace, Attribute)>,
}

impl Analysis {
    pub fn body(&self, id: BodyId) -> Option<&Body> {
        let index = self.bodies.binary_search_by_key(&id, |(key, _)| *key).ok()?;
        Some(&self.bodies[index].1)
    }
}

/// Returns the errors of the first stage that has any, because they cause errors in later stages.
/// `interfaces` has the Rust functions that the program can declare.
pub fn analyze(
    program: &Program,
    interfaces: &[Interface],
) -> Result<Analysis, Vec<(ModuleId, Diagnostic)>> {
    run_stages(program, |signatures| foreign::check(program, signatures, interfaces))
}

/// As `analyze`, but does not compare the declarations of Rust functions with the libraries.
pub fn analyze_without_libraries(
    program: &Program,
) -> Result<Analysis, Vec<(ModuleId, Diagnostic)>> {
    run_stages(program, |_| Vec::new())
}

fn run_stages(
    program: &Program,
    check_foreign: impl FnOnce(&Signatures) -> Vec<(ModuleId, Diagnostic)>,
) -> Result<Analysis, Vec<(ModuleId, Diagnostic)>> {
    let syntax = program
        .ids()
        .flat_map(|id| program.module(id).errors.iter().map(move |error| (id, error.clone())));
    fail_on(syntax.collect())?;
    let mut resolved = resolve(program);
    fail_on(std::mem::take(&mut resolved.errors))?;
    let mut signatures = collect(program, &resolved);
    fail_on(std::mem::take(&mut signatures.errors))?;
    fail_on(check_foreign(&signatures))?;
    let checked = check(program, &resolved, &signatures);
    fail_on(checked.errors)?;
    Ok(Analysis {
        resolved,
        signatures,
        bodies: checked.bodies,
        attributes: checked.attributes,
        included: checked.included,
    })
}

fn fail_on(errors: Vec<(ModuleId, Diagnostic)>) -> Result<(), Vec<(ModuleId, Diagnostic)>> {
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}
