//! Time of each stage up to machine code on a generated project of about 50,000 lines.

use osso::analysis::Analysis;
use osso::check::check;
use osso::lower::{Context, lower};
use osso::machine::emit;
use osso::program::{Program, Source, map_parallel};
use osso::resolve::resolve;
use osso::signature::collect;
use osso::standard;
use std::time::Instant;

const MODULES: usize = 250;
const GROUPS: usize = 10;

/// Each module uses the one before it, so the import graph is one long chain.
fn module(index: usize) -> String {
    let mut text = String::new();
    if index > 0 {
        text += &format!("use bench::m{};\n\n", index - 1);
    }
    for group in 0..GROUPS {
        let previous = match index {
            0 => "value".to_string(),
            _ => format!("m{}::step{group}(value)", index - 1),
        };
        text += &format!(
            "pub struct Item{group} {{
    pub id: int,
    pub name: str,
    pub tags: List<str>,
}}

pub enum Error{group} {{
    Missing(str),
    Range {{ low: int, high: int }},
}}

pub fn step{group}(value: int) -> int {{
    if value > 1000 {{ value.div(2) }} else {{ value + {group} }}
}}

pub fn find{group}(items: List<Item{group}>, name: str) -> Item{group} ! Error{group} {{
    for item in items {{
        if item.name == name && item.id > {previous_id} {{
            return Ok(item);
        }}
    }}
    return Err(Error{group}::Missing(name));
}}

pub fn describe{group}(items: List<Item{group}>) -> str {{
    let names = items.filter(i => i.id > 2).map(i => \"{{i.name}}-{{i.id}}\");
    match find{group}(items, \"first\") {{
        Ok(item) => \"found {{item.name}} in {{names.len()}}\",
        Err(Error{group}::Missing(name)) => \"no {{name}}\",
        Err(Error{group}::Range {{ low, high }}) => \"{{low}} to {{high}}\",
    }}
}}

pub fn next{group}(value: int) -> int {{
    {previous}
}}

",
            previous_id = group
        );
    }
    text
}

fn main() {
    let mut sources: Vec<Source> = (0..MODULES)
        .map(|index| Source {
            name: format!("bench::m{index}"),
            file: format!("m{index}.osl"),
            text: module(index),
        })
        .collect();
    let lines: usize = sources.iter().map(|source| source.text.lines().count()).sum();
    sources.extend(standard::sources());
    println!("{lines} lines, {MODULES} modules");
    for round in 1..=3 {
        let start = Instant::now();
        let program = Program::parse(sources.clone());
        let parsed = start.elapsed();
        let resolved = resolve(&program);
        let signatures = collect(&program, &resolved);
        let declared = start.elapsed();
        let checked = check(&program, &resolved, &signatures);
        let total = start.elapsed();
        let mut resolved = resolved;
        let mut signatures = signatures;
        let errors = std::mem::take(&mut resolved.errors);
        let signature_errors = std::mem::take(&mut signatures.errors);
        let analysis = Analysis {
            resolved,
            signatures,
            bodies: checked.bodies,
            attributes: checked.attributes,
        };
        let context = Context::new(&program, &analysis);
        let sizes = map_parallel(&analysis.bodies, |(id, body)| {
            lower(&context, *id, body).iter().map(|f| emit(f).bytes.len()).sum::<usize>()
        });
        let compiled = start.elapsed();
        for id in program.ids() {
            assert_eq!(program.module(id).errors, []);
        }
        assert_eq!((errors, signature_errors, checked.errors), (vec![], vec![], vec![]));
        println!(
            "round {round}: parse {parsed:.1?}, declarations {:.1?}, bodies {:.1?}, \
             code {:.1?} ({} KiB), total {compiled:.1?}",
            declared - parsed,
            total - declared,
            compiled - total,
            sizes.iter().sum::<usize>() / 1024
        );
    }
}
