use super::{analyze_project, fail, one_path, wrong_use};
use foldhash::HashMap;
use osso::check::BodyId;
use osso::link::{Contract, Mode, Test, build_tests, contracts};
use osso::load;
use osso::project::load as load_project;
use osso::prove::{Instance, Proof, Verdict, prove, read_value};
use osso::test_run;
use osso_runtime::contract::Input;
use osso_runtime::operations::describe;
use std::collections::hash_map::Entry;
use std::path::Path;
use std::process::ExitCode;

/// The exit code when no contract is disproved, but some are not proved.
const UNKNOWN: u8 = 3;

/// The number of contracts that are not proved.
struct Outcome {
    disproved: usize,
    unknown: usize,
}

pub const USAGE: &str = "prove <function or --all> [file or project]";

pub fn run(args: &[&str]) -> ExitCode {
    let (function, path) = match args {
        // No name of a function has these characters.
        [path] if path.contains(['.', '/']) => {
            return fail(format!(
                "`prove` needs the name of a function before the path: `osso prove <function> {path}` or `osso prove --all {path}`"
            ));
        }
        [function, path @ ..] if *function == "--all" || !function.starts_with('-') => {
            (*function, one_path(path, USAGE))
        }
        [option, ..] => return wrong_use(&format!("there is no option `{option}`"), USAGE),
        [] => return wrong_use("`prove` needs the name of a function or `--all`", USAGE),
    };
    let path = match path {
        Ok(path) => path,
        Err(code) => return code,
    };
    match prove_functions(function, path) {
        Ok(Outcome { disproved: 0, unknown: 0 }) => ExitCode::SUCCESS,
        Ok(Outcome { disproved: 0, .. }) => ExitCode::from(UNKNOWN),
        Ok(_) => ExitCode::from(1),
        Err(code) => code,
    }
}

fn prove_functions(function: &str, path: &str) -> Result<Outcome, ExitCode> {
    let project = load_project(Path::new(path)).map_err(fail)?;
    let (program, analysis, bindings) = analyze_project(project)?;
    let (image, mut tests) = build_tests(&program, &analysis, Mode::Dev).map_err(fail)?;
    tests.retain(|test| test.inputs.is_some());
    let is_wanted = |module: &str, name: &str| {
        function == "--all" || name == function || format!("{module}::{name}") == function
    };
    let contracts = contracts(&program, &analysis);
    let all: Vec<_> = contracts.iter().filter(|c| is_wanted(&c.module, &c.name)).collect();
    if all.is_empty() && function == "--all" {
        println!("no function has `requires` or `ensures`, so there is nothing to prove");
    }
    if all.is_empty() && function != "--all" {
        return Err(fail(format!(
            "there is no function `{function}` with `requires` or `ensures`"
        )));
    }
    let wanted: Vec<BodyId> = all
        .iter()
        .filter(|contract| contract.inputs.is_ok())
        .map(|contract| contract.body)
        .collect();
    let unknown =
        all.into_iter().filter_map(|contract| Some((contract, *contract.inputs.as_ref().err()?)));
    let unknown: Vec<(&Contract, &str)> = unknown.collect();

    let mut proofs = HashMap::default();
    let mut dependencies = HashMap::default();
    for &body in &wanted {
        let used = prove_dependencies(&program, &analysis, body, &mut proofs).map_err(fail)?;
        dependencies.insert(body, used);
    }
    let disproved =
        check_examples(image, &bindings.libraries, &mut tests, &mut proofs).map_err(fail)?;

    let report = Report {
        tests: &tests,
        contracts: &contracts,
        dependencies: &dependencies,
        proofs: &proofs,
        disproved: &disproved,
    };
    let broken = wanted.iter().filter(|body| disproved.contains_key(body)).count();
    let wanted = tests.iter().filter(|test| wanted.contains(&test.body));
    // Every function gets its lines, also after one that is not proved.
    let failed = wanted.map(|test| report.show(test)).filter(|is_proved| !is_proved).count();
    for (contract, reason) in &unknown {
        println!("unknown: {} \"{}\" at {}", contract.module, contract.name, contract.place);
        println!("  {reason}");
    }
    Ok(Outcome { disproved: broken, unknown: failed - broken + unknown.len() })
}

const MAX_SPECIALIZATIONS: usize = 16;
enum Dependencies {
    Checked(Vec<Instance>),
    TooMany(BodyId),
}

/// Walk each root separately. Share proof results, not the budget for recursive calls.
fn prove_dependencies(
    program: &osso::program::Program,
    analysis: &osso::analysis::Analysis,
    root: BodyId,
    proofs: &mut HashMap<Instance, Proof>,
) -> Result<Dependencies, String> {
    let mut used = Vec::new();
    let mut seen = foldhash::HashSet::default();
    let mut index = 0;
    let mut counts = HashMap::default();
    let mut instance = Instance::plain(root);
    loop {
        if !instance.types.is_empty() {
            let count = counts.entry(instance.body).or_insert(0);
            *count += 1;
            if *count > MAX_SPECIALIZATIONS {
                return Ok(Dependencies::TooMany(instance.body));
            }
        }
        let proof = match proofs.entry(instance) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let proof = prove(program, analysis, entry.key())?;
                entry.insert(proof)
            }
        };
        for dep in &proof.uses {
            if seen.insert(dep.clone()) {
                used.push(dep.clone());
            }
        }
        let Some(next) = used.get(index) else { break };
        index += 1;
        instance = next.clone();
    }
    Ok(Dependencies::Checked(used))
}

/// Without an answer from the solver, run generated inputs as in `osso test`.
fn check_examples(
    image: osso::image::Image,
    libraries: &[&'static osso_binding::Library],
    tests: &mut [Test],
    proofs: &mut HashMap<Instance, Proof>,
) -> Result<HashMap<BodyId, String>, String> {
    let mut not_proved = Vec::new();
    for (index, test) in tests.iter_mut().enumerate() {
        match proofs.get(&Instance::plain(test.body)).map(|proof| &proof.verdict) {
            Some(Verdict::Example(values)) => test.example = Some(values.clone()),
            Some(Verdict::Unknown(_)) => {}
            Some(Verdict::Holds) | None => continue,
        }
        not_proved.push(index);
    }
    let mut disproved = HashMap::default();
    if not_proved.is_empty() {
        return Ok(disproved);
    }
    let address = load::load(image, libraries)?;
    for failure in test_run::run(tests, &not_proved, &address, test_run::LIMIT)
        .map_err(|error| error.to_string())?
    {
        let test = &tests[failure.test];
        if !failure.is_undecided {
            disproved.insert(test.body, failure.reason);
        } else if test.example.is_some() {
            proofs.get_mut(&Instance::plain(test.body)).expect("a solver example").verdict =
                Verdict::Unknown(
                    "the solver's example cannot be represented as an Osso input".into(),
                );
        }
    }
    Ok(disproved)
}

fn name(test: &Test) -> &str {
    test.name.trim_start_matches("contract of ")
}

struct Report<'a> {
    tests: &'a [Test],
    contracts: &'a [Contract],
    dependencies: &'a HashMap<BodyId, Dependencies>,
    proofs: &'a HashMap<Instance, Proof>,
    /// How the function fails with the example from the solver or with a generated input.
    disproved: &'a HashMap<BodyId, String>,
}

impl Report<'_> {
    /// Prints the result for a function and gives whether it is proved.
    fn show(&self, test: &Test) -> bool {
        let title = |result: &str| {
            println!("{result}: {} \"{}\" at {}", test.module, name(test), test.place);
        };
        if let Some(reason) = self.disproved.get(&test.body) {
            title("disproved");
            reason.trim_end().lines().for_each(|line| println!("  {line}"));
            return false;
        }
        let root = Instance::plain(test.body);
        let used = match &self.dependencies[&test.body] {
            Dependencies::Checked(used) => used,
            Dependencies::TooMany(body) => {
                title("unknown");
                println!(
                    "  it needs more than {MAX_SPECIALIZATIONS} specializations of `{}`",
                    self.name_of(*body)
                );
                return false;
            }
        };
        for instance in std::iter::once(&root).chain(used) {
            if let Some(reason) = self.problem(instance) {
                title("unknown");
                if *instance == root {
                    println!("  {reason}");
                } else {
                    println!(
                        "  it uses the contract of `{}`: {reason}",
                        self.name_of(instance.body)
                    );
                }
                return false;
            }
        }
        title("proved");
        self.show_assumptions(&root, used);
        true
    }

    fn show_assumptions(&self, root: &Instance, used: &[Instance]) {
        if !used.is_empty() {
            let mut seen = foldhash::HashSet::default();
            let names: Vec<_> =
                used.iter().filter(|i| seen.insert(i.body)).map(|i| self.name_of(i.body)).collect();
            println!("  with the contracts of: {}", names.join(", "));
            println!("  assumes: every call ends, and the stack is large enough");
        }
        let mut trusts: Vec<_> = std::iter::once(root)
            .chain(used)
            .flat_map(|body| &self.proofs[body].trusts)
            .map(String::as_str)
            .collect();
        trusts.sort_unstable();
        trusts.dedup();
        if !trusts.is_empty() {
            println!("  trusts the models of: {}", trusts.join(", "));
        }
    }

    /// Why the contract of a function is not proved by its own code.
    fn problem(&self, instance: &Instance) -> Option<String> {
        let body = instance.body;
        if self.disproved.contains_key(&body) {
            return Some("it is disproved".into());
        }
        match &self.proofs[instance].verdict {
            Verdict::Holds => None,
            Verdict::Unknown(reason) => Some(reason.clone()),
            Verdict::Example(_) if !instance.types.is_empty() => Some("the solver found a possible failure for this specialization, which cannot run as a standalone test".into()),
            Verdict::Example(values) => Some(format!(
                "the solver found the input `{}`, but replay did not confirm a failure; a contract that \
                 it uses says too little, or `prove` knows a runtime function that it uses only \
                 in part",
                self.example(body, values)
            )),
        }
    }

    /// The arguments that the solver found, as `a = -1, b = 2`. A function that cannot run alone,
    /// because no value of a parameter can be made, has only the text of the solver.
    fn example(&self, body: BodyId, values: &[String]) -> String {
        let test = self.tests.iter().find(|test| test.body == body);
        let Some(inputs) = test.and_then(|test| test.inputs.as_ref()) else {
            return values.join(", ");
        };
        let show = |(input, text): (&Input, &String)| {
            let value = read_value(&input.shape, text);
            let value = value.map_or_else(|| text.clone(), |value| describe(&value, usize::MAX));
            format!("{} = {value}", input.name)
        };
        inputs.iter().zip(values).map(show).collect::<Vec<_>>().join(", ")
    }

    fn name_of(&self, body: BodyId) -> &str {
        self.contracts
            .iter()
            .find(|contract| contract.body == body)
            .map_or("a function", |contract| &contract.name)
    }
}
