//! Time of each stage up to machine code on a generated project of about 50,000 lines.

mod generated;

use generated::MODULES;
use osso::analysis::Analysis;
use osso::check::check;
use osso::lower::{Context, lower};
use osso::machine::emit;
use osso::program::{Program, map_parallel};
use osso::resolve::resolve;
use osso::signature::collect;
use osso::standard;
use std::time::Instant;

fn main() {
    let mut sources = generated::sources();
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
