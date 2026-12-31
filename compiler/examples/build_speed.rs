//! Time of each stage through dev linking on the project used by `budgets`.

mod generated;

use osso::analysis::Analysis;
use osso::check::check;
use osso::link::{self, Mode};
use osso::program::Program;
use osso::resolve::resolve;
use osso::signature::collect;
use osso::standard;
use std::time::Instant;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let sources = generated::sources();
    let lines: usize = sources.iter().map(|source| source.text.lines().count()).sum();
    println!("{lines} lines, {} modules", sources.len());
    for round in 1..=3 {
        let mut sources = sources.clone();
        let start = Instant::now();
        standard::add_needed(&mut sources);
        let program = Program::parse(sources);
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
            included: checked.included,
        };
        let image = link::build(&program, &analysis, "bench", Mode::Dev).unwrap();
        let compiled = start.elapsed();
        for id in program.ids() {
            assert_eq!(program.module(id).errors, []);
        }
        assert_eq!((errors, signature_errors, checked.errors), (vec![], vec![], vec![]));
        println!(
            "round {round}: parse {parsed:.1?}, declarations {:.1?}, bodies {:.1?}, \
             code and link {:.1?} ({} code bytes), total {compiled:.1?}",
            declared - parsed,
            total - declared,
            compiled - total,
            image.code.len()
        );
    }
}
