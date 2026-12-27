//! Describes the calls of a panic: source positions and the values of variables.

use crate::check::BodyId;
use crate::ir::{FunctionId, Original};
use crate::lower::UNIT;
use crate::machine::{Code, Owned, Place};
use crate::program::Program;
use crate::signature::{Signature, Signatures};
use crate::span::line_column;
use osso_runtime::code::Frame;
use osso_runtime::operations::describe;
use osso_runtime::value::Value;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::mem::ManuallyDrop;

/// The calls that a report shows.
pub const MAX_CALLS: usize = 10;
/// The characters of a value that a report shows.
const MAX_VALUE: usize = 200;

/// The code of one function, as offsets in the image.
#[derive(Serialize, Deserialize)]
struct Region {
    start: usize,
    end: usize,
    name: String,
    /// Index into `files`.
    file: usize,
    places: Vec<Place>,
    owned: Owned,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Trace {
    /// In the order of the code.
    regions: Vec<Region>,
    /// Name and text of each source file.
    files: Vec<(String, String)>,
}

impl Trace {
    pub fn new(program: &Program) -> Self {
        let source = |id| &program.module(id).source;
        let files = program.ids().map(|id| (source(id).file.clone(), source(id).text.clone()));
        Self { regions: Vec::new(), files: files.collect() }
    }

    /// Adds the code of a function, which comes after the code of the others.
    pub fn add(&mut self, code: &mut Code, start: usize, signatures: &Signatures) {
        let Some(body) = body_of(code.id) else { return };
        self.regions.push(Region {
            start,
            end: start + code.bytes.len(),
            name: function_name(code.id, body, signatures),
            file: body.item.module.0 as usize,
            places: std::mem::take(&mut code.places),
            owned: std::mem::take(&mut code.owned),
        });
    }

    /// The compiled frames, the newest first, with the image at address `base`. Only the newest one shows its variables.
    pub fn describe(&self, base: usize, frames: &[Frame]) -> String {
        let mut out = String::new();
        let calls = frames
            .iter()
            .filter_map(|frame| Some((frame, self.place(frame.address.checked_sub(base)?)?)));
        for (index, (frame, (region, place))) in calls.enumerate() {
            if index == MAX_CALLS {
                out.push_str("  ...\n");
                break;
            }
            let (file, text) = &self.files[region.file];
            let (line, column) = line_column(text, place.span.start);
            writeln!(out, "  at {file}:{line}:{column} in {}", region.name).unwrap();
            if index == 0 {
                show_variables(frame, place, &mut out);
            }
        }
        out
    }

    /// The name of each function, with the start and end of its code.
    pub fn functions(&self) -> impl Iterator<Item = (usize, usize, &str)> {
        self.regions.iter().map(|region| (region.start, region.end, &*region.name))
    }

    /// The slots of a frame that own a value, as offsets from its `rbp`.
    pub fn owned(&self, offset: usize) -> &[i32] {
        let Some((region, at)) = self.region(offset) else { return &[] };
        region.owned.during(at)
    }

    /// The function at an offset of the image, and the offset in it.
    fn region(&self, offset: usize) -> Option<(&Region, u32)> {
        let next = self.regions.partition_point(|region| region.start < offset);
        let region = self.regions[..next].last().filter(|region| offset <= region.end)?;
        Some((region, (offset - region.start) as u32))
    }

    /// `offset` is after the call, so a position that is equal belongs to the next operation.
    fn place(&self, offset: usize) -> Option<(&Region, &Place)> {
        let (region, at) = self.region(offset)?;
        let next = region.places.partition_point(|place| place.at < at);
        Some((region, region.places[..next].last()?))
    }
}

fn show_variables(frame: &Frame, place: &Place, out: &mut String) {
    for (name, offset) in &place.variables {
        let address = frame.base.wrapping_add_signed(*offset as isize) as *const u64;
        // SAFETY: the compiler lists only variables that have a value at this position, and the
        // frame still exists. The frame keeps the ownership of the value.
        let word = unsafe { address.read() };
        // It can also mean that the variable gave its value away at its last use.
        if word == UNIT {
            continue;
        }
        // SAFETY: as above.
        let value = ManuallyDrop::new(unsafe { Value::from_word(word) });
        // A character has at most four bytes, so a longer text always reaches the limit.
        let text = describe(&value, 4 * MAX_VALUE + 1);
        let shown: String = text.chars().take(MAX_VALUE).collect();
        let more = if shown.len() < text.len() { "..." } else { "" };
        writeln!(out, "       {name} = {shown}{more}").unwrap();
    }
}

/// The body that the function comes from. A runtime function has none.
pub fn body_of(id: FunctionId) -> Option<BodyId> {
    match id {
        FunctionId::Body(body)
        | FunctionId::Opened(body)
        | FunctionId::Version { body, .. }
        | FunctionId::Closure(body, _)
        | FunctionId::Default(body, _) => Some(body),
        FunctionId::Native(_) => None,
    }
}

pub fn function_name(id: FunctionId, body: BodyId, signatures: &Signatures) -> String {
    let method = body.method.unwrap_or(0) as usize;
    let name = match signatures.get(body.item) {
        Signature::Function(signature) => signature.name.to_string(),
        Signature::Type(signature) if body.method.is_none() => {
            format!("the default of a field of {}", signature.name)
        }
        Signature::Type(signature) => {
            format!("{}::{}", signature.name, signature.methods[method].name)
        }
        Signature::Impl { methods, .. } => methods[method].name.to_string(),
        Signature::Const(_) => "a constant".into(),
        _ => "a test".into(),
    };
    match id {
        FunctionId::Closure(..) | FunctionId::Version { of: Original::Closure(_), .. } => {
            format!("a closure in {name}")
        }
        _ => name,
    }
}
