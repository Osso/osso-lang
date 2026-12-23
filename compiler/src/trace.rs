//! Describes the calls of a panic: source positions and the values of variables.

use crate::ir::FunctionId;
use crate::machine::{Code, Place};
use crate::program::Program;
use crate::signature::{Signature, Signatures};
use crate::span::line_column;
use osso_runtime::code::Frame;
use osso_runtime::operations::show_quoted_value;
use osso_runtime::value::Value;
use std::fmt::Write;
use std::mem::ManuallyDrop;

/// The calls that a report shows.
const MAX_CALLS: usize = 10;
/// The characters of a value that a report shows.
const MAX_VALUE: usize = 200;

struct Region {
    start: usize,
    end: usize,
    name: String,
    /// Index into `files`.
    file: usize,
    places: Vec<Place>,
}

pub struct Trace {
    /// In the order of the addresses.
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

    /// Adds the code of a function. The addresses must increase.
    pub fn add(&mut self, code: &mut Code, start: usize, signatures: &Signatures) {
        let (FunctionId::Body(body) | FunctionId::Closure(body, _) | FunctionId::Default(body, _)) =
            code.id;
        self.regions.push(Region {
            start,
            end: start + code.bytes.len(),
            name: function_name(code.id, signatures),
            file: body.item.module.0 as usize,
            places: std::mem::take(&mut code.places),
        });
    }

    /// The compiled frames, the newest first. Only the newest one shows its variables.
    pub fn describe(&self, frames: &[Frame]) -> String {
        let mut out = String::new();
        let calls = frames.iter().filter_map(|frame| Some((frame, self.place(frame)?)));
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

    fn place(&self, frame: &Frame) -> Option<(&Region, &Place)> {
        let next = self.regions.partition_point(|region| region.start < frame.address);
        let region = self.regions[..next].last().filter(|region| frame.address <= region.end)?;
        // The address is after the call, so an equal position belongs to the next operation.
        let offset = (frame.address - region.start) as u32;
        let next = region.places.partition_point(|place| place.at < offset);
        Some((region, region.places[..next].last()?))
    }
}

fn show_variables(frame: &Frame, place: &Place, out: &mut String) {
    for (name, offset) in &place.variables {
        let address = frame.base.wrapping_add_signed(*offset as isize) as *const u64;
        // SAFETY: the compiler lists only variables that have a value at this position, and the
        // frame still exists. The frame keeps the ownership of the value.
        let value = ManuallyDrop::new(unsafe { Value::from_word(address.read()) });
        let text = show_quoted_value(&value);
        let shown: String = text.chars().take(MAX_VALUE).collect();
        let more = if shown.len() < text.len() { "..." } else { "" };
        writeln!(out, "       {name} = {shown}{more}").unwrap();
    }
}

fn function_name(id: FunctionId, signatures: &Signatures) -> String {
    let (FunctionId::Body(body) | FunctionId::Closure(body, _) | FunctionId::Default(body, _)) = id;
    let method = body.method.unwrap_or(0) as usize;
    let name = match signatures.get(body.item) {
        Signature::Function(signature) => signature.name.to_string(),
        Signature::Type(signature) => {
            format!("{}::{}", signature.name, signature.methods[method].name)
        }
        Signature::Impl { methods, .. } => methods[method].name.to_string(),
        Signature::Const(_) => "a constant".into(),
        _ => "a test".into(),
    };
    match id {
        FunctionId::Closure(..) => format!("a closure in {name}"),
        _ => name,
    }
}
