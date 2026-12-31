//! Describes the calls of a panic: source positions and the values of variables.

use crate::check::BodyId;
use crate::ir::{FunctionId, Original};
use crate::lower::UNIT;
use crate::machine::{Code, Owned, Place as MachinePlace};
use crate::program::Program;
use crate::signature::{Signature, Signatures};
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

type Place = MachinePlace<(usize, u32)>;

/// The code of one function, as offsets in the image.
#[derive(Serialize, Deserialize)]
struct Region {
    start: usize,
    end: usize,
    name: String,
    /// Index into `files`.
    file: usize,
    #[serde(with = "positions")]
    places: Vec<Place>,
    variables: Vec<(Box<str>, i32)>,
    owned: Owned,
}

/// Calls are close in machine code and often in the source. Source positions can go
/// backwards, for example at the stack overflow handler at the end of a function.
mod positions {
    use super::Place;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::ops::Range;

    #[derive(Serialize, Deserialize)]
    struct Gap<L> {
        code: u32,
        line: i64,
        column: i64,
        live: L,
    }

    pub fn serialize<S: Serializer>(places: &[Place], out: S) -> Result<S::Ok, S::Error> {
        let mut previous = (0, 0, 0);
        out.collect_seq(places.iter().map(|place| {
            let (line, column) = (place.source.0 as i64, i64::from(place.source.1));
            let (at, row, col) = std::mem::replace(&mut previous, (place.at, line, column));
            Gap { code: place.at - at, line: line - row, column: column - col, live: &place.live }
        }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<Place>, D::Error> {
        let gaps = Vec::<Gap<Vec<Range<u32>>>>::deserialize(input)?;
        let (mut at, mut line, mut column) = (0u32, 0usize, 0u32);
        gaps.into_iter()
            .map(|gap| {
                let overflow = || serde::de::Error::custom("panic position overflow");
                at = at.checked_add(gap.code).ok_or_else(overflow)?;
                line = line.checked_add_signed(gap.line as isize).ok_or_else(overflow)?;
                column =
                    u32::try_from(i64::from(column).checked_add(gap.column).ok_or_else(overflow)?)
                        .map_err(|_| overflow())?;
                Ok(Place { at, source: (line, column), live: gap.live })
            })
            .collect()
    }
}

/// Temporary indexes for dev panic reports and release debug information.
pub struct SourceMap {
    pub file: String,
    starts: Vec<u32>,
    continuations: Vec<u32>,
}

impl SourceMap {
    fn resolve(&self, place: MachinePlace) -> Place {
        Place { at: place.at, source: self.line_column(place.source), live: place.live }
    }

    /// One-based line and Unicode scalar column at a character boundary.
    pub fn line_column(&self, offset: u32) -> (usize, u32) {
        crate::span::indexed_position(&self.starts, &self.continuations, offset)
    }
}

pub fn source_maps(program: &Program) -> Vec<SourceMap> {
    program
        .ids()
        .map(|id| {
            let source = &program.module(id).source;
            let text = &source.text;
            let starts = crate::span::line_starts(text).collect();
            let continuations = crate::span::continuation_bytes(text);
            SourceMap { file: source.file.display().to_string(), starts, continuations }
        })
        .collect()
}

#[derive(Default, Serialize, Deserialize)]
pub struct Trace {
    /// In the order of the code.
    regions: Vec<Region>,
    files: Vec<String>,
}

impl Trace {
    pub fn new<'a>(
        program: &Program,
        signatures: &Signatures,
        codes: impl Iterator<Item = (&'a mut Code, usize)>,
    ) -> Self {
        let maps = source_maps(program);
        let mut regions = Vec::new();
        for (code, start) in codes {
            let Some(body) = body_of(code.id) else { continue };
            let file = body.item.module.0 as usize;
            let places = std::mem::take(&mut code.places)
                .into_iter()
                .map(|place| maps[file].resolve(place))
                .collect();
            regions.push(Region {
                start,
                end: start + code.bytes.len(),
                name: function_name(code.id, body, signatures),
                file,
                places,
                variables: std::mem::take(&mut code.variables),
                owned: std::mem::take(&mut code.owned),
            });
        }
        Self { regions, files: maps.into_iter().map(|map| map.file).collect() }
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
            let file = &self.files[region.file];
            let (line, column) = place.source;
            writeln!(out, "  at {file}:{line}:{column} in {}", region.name).unwrap();
            if index == 0 {
                show_variables(frame, region, place, &mut out);
            }
        }
        out
    }

    /// The name of each function, with the start and end of its code.
    pub fn functions(&self) -> impl Iterator<Item = (usize, usize, &str)> {
        self.regions.iter().map(|region| (region.start, region.end, &*region.name))
    }

    /// The slots of a frame that own a value, as offsets from its `rbp`.
    pub fn owned(&self, offset: usize, visit: &mut dyn FnMut(i32)) {
        if let Some((region, at)) = self.region(offset) {
            region.owned.during(at, visit);
        }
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

fn show_variables(frame: &Frame, region: &Region, place: &Place, out: &mut String) {
    for index in place.live.iter().cloned().flatten() {
        let (name, offset) = &region.variables[index as usize];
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

#[test]
fn stored_positions_count_characters_even_in_dense_unicode() {
    use crate::program::Source;
    let prefix = format!("//{}", "🙂".repeat(6000));
    let text = format!("{prefix}\r\n//aé\t界e\u{301}\n//{}\n", "x".repeat(256));
    let source = Source { name: "app".into(), file: "app.osl".into(), text: text.clone() };
    let maps = source_maps(&Program::parse(vec![source]));
    let lines = crate::span::Lines::new(&text);
    for offset in (prefix.len()..=text.len()).filter(|&at| text.is_char_boundary(at)) {
        let place =
            maps[0].resolve(MachinePlace { at: 0, source: offset as u32, live: Vec::new() });
        let bytes = postcard::to_stdvec(&place).unwrap();
        let stored: Place = postcard::from_bytes(&bytes).unwrap();
        let (line, column) = stored.source;
        let expected = crate::span::line_column(&text, offset as u32);
        assert_eq!((line, column as usize), expected);
        assert_eq!(lines.line_column(offset as u32), expected);
    }
}
