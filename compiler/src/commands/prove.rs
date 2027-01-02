use super::{analyze_project, fail, one_path, wrong_use};
use foldhash::HashMap;
use osso::check::BodyId;
use osso::link::{Contract, Test, build_contracts, contracts};
use osso::load;
use osso::lower::Context;
use osso::project::load as load_project;
use osso::prove::{Instance, Proof, Verdict, prove, read_value};
use osso::test_run::{self, FailureKind};
use osso_runtime::contract::Input;
use osso_runtime::operations::describe;
use std::collections::hash_map::Entry;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

/// The exit code when no contract is disproved, but some are not proved.
const UNKNOWN: u8 = 3;
/// For replay or generated inputs, which can be too large to finish.
const REPLAY_LIMIT: Duration = Duration::from_secs(10);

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
    let contracts = contracts(&program, &analysis);
    let selected = select_contracts(function, &contracts)?;
    let mut wanted = Vec::new();
    let mut unknown = Vec::new();
    for contract in selected {
        match contract.inputs {
            Ok(_) => wanted.push(contract),
            Err(reason) => unknown.push((contract, reason)),
        }
    }

    let context = Context::new(&program, &analysis);
    let mut proofs = HashMap::default();
    let mut dependencies = HashMap::default();
    for contract in &wanted {
        let used = prove_dependencies(&program, &analysis, &context, contract.body, &mut proofs)
            .map_err(fail)?;
        dependencies.insert(contract.body, used);
    }
    let mut tests = replay_tests(&contracts, &proofs);
    let disproved = if tests.is_empty() {
        HashMap::default()
    } else {
        let image = build_contracts(&program, &analysis, &context, &mut tests).map_err(fail)?;
        check_examples(image, &bindings.libraries, &tests, &mut proofs).map_err(fail)?
    };

    let report = Report {
        contracts: &contracts,
        dependencies: &dependencies,
        proofs: &proofs,
        disproved: &disproved,
    };
    let broken = wanted.iter().filter(|c| disproved.contains_key(&c.body)).count();
    // Every function gets its lines, also after one that is not proved.
    let failed = wanted
        .into_iter()
        .map(|contract| report.show(contract))
        .filter(|is_proved| !is_proved)
        .count();
    for (contract, reason) in &unknown {
        report_line!("unknown: {} \"{}\" at {}", contract.module, contract.name, contract.place);
        report_line!("  {reason}");
    }
    Ok(Outcome { disproved: broken, unknown: failed - broken + unknown.len() })
}

fn select_contracts<'a>(
    function: &str,
    contracts: &'a [Contract],
) -> Result<Vec<&'a Contract>, ExitCode> {
    let matches = |c: &&Contract| {
        function == "--all" || c.name == function || format!("{}::{}", c.module, c.name) == function
    };
    let selected: Vec<_> = contracts.iter().filter(matches).collect();
    if selected.is_empty() {
        if function != "--all" {
            return Err(fail(format!(
                "there is no function `{function}` with `requires` or `ensures`"
            )));
        }
        report_line!("no function has `requires` or `ensures`, so there is nothing to prove");
    }
    Ok(selected)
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
    context: &Context<'_>,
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
                let proof = prove(program, analysis, context, entry.key())?;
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

/// A dependency can also need replay, even when it was not named on the command line.
fn replay_tests(contracts: &[Contract], proofs: &HashMap<Instance, Proof>) -> Vec<Test> {
    contracts
        .iter()
        .filter_map(|contract| {
            let proof = proofs.get(&Instance::plain(contract.body))?;
            let example = match &proof.verdict {
                Verdict::Example(values) => Some(values.clone()),
                Verdict::Unknown(_) => None,
                Verdict::Holds => return None,
            };
            let mut test = contract.clone().into_test()?;
            test.example = example;
            Some(test)
        })
        .collect()
}

/// Without an answer from the solver, run generated inputs as in `osso test`.
fn check_examples(
    image: osso::image::Image,
    libraries: &[&'static osso_binding::Library],
    tests: &[Test],
    proofs: &mut HashMap<Instance, Proof>,
) -> Result<HashMap<BodyId, String>, String> {
    let not_proved: Vec<_> = (0..tests.len()).collect();
    let mut disproved = HashMap::default();
    let address = load::load(image, libraries)?;
    let report = test_run::run(tests, &not_proved, &address, REPLAY_LIMIT)
        .map_err(|error| error.to_string())?;
    for failure in report.failures {
        let test = &tests[failure.test];
        let reason = match failure.kind {
            FailureKind::Broken => {
                disproved.insert(test.body, failure.reason);
                continue;
            }
            FailureKind::Stopped => {
                format!(
                    "the solver found a possible failure, but its replay stopped: {}",
                    failure.reason
                )
            }
            FailureKind::Undecided => {
                "the solver's example cannot be represented as an Osso input".into()
            }
        };
        if test.example.is_some() {
            proofs.get_mut(&Instance::plain(test.body)).expect("a solver example").verdict =
                Verdict::Unknown(reason);
        }
    }
    Ok(disproved)
}

struct Report<'a> {
    contracts: &'a [Contract],
    dependencies: &'a HashMap<BodyId, Dependencies>,
    proofs: &'a HashMap<Instance, Proof>,
    /// How the function fails with the example from the solver or with a generated input.
    disproved: &'a HashMap<BodyId, String>,
}

impl Report<'_> {
    /// Prints the result for a function and gives whether it is proved.
    fn show(&self, contract: &Contract) -> bool {
        let title = |result: &str| {
            report_line!(
                "{result}: {} \"{}\" at {}",
                contract.module,
                contract.name,
                contract.place
            );
        };
        if let Some(reason) = self.disproved.get(&contract.body) {
            title("disproved");
            reason.trim_end().lines().for_each(|line| report_line!("  {line}"));
            return false;
        }
        let root = Instance::plain(contract.body);
        let used = match &self.dependencies[&contract.body] {
            Dependencies::Checked(used) => used,
            Dependencies::TooMany(body) => {
                title("unknown");
                report_line!(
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
                    report_line!("  {reason}");
                } else {
                    report_line!(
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
            report_line!("  with the contracts of: {}", names.join(", "));
            report_line!("  assumes: every call ends, and the stack is large enough");
        }
        if std::iter::once(root).chain(used).any(|body| self.proofs[body].assumes_end) {
            report_line!("  assumes: every loop ends");
        }
        let mut trusts: Vec<_> = std::iter::once(root)
            .chain(used)
            .flat_map(|body| &self.proofs[body].trusts)
            .map(String::as_str)
            .collect();
        trusts.sort_unstable();
        trusts.dedup();
        if !trusts.is_empty() {
            report_line!("  trusts the models of: {}", trusts.join(", "));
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
            Verdict::Example(values) => {
                let example = if values.is_empty() {
                    "a possible failure in a call without arguments".into()
                } else {
                    format!("the input `{}`", self.example(body, values))
                };
                let loops = if self.proofs[instance].generalizes {
                    "`prove` knows too little about a loop, "
                } else {
                    ""
                };
                Some(format!(
                    "the solver found {example}, but replay did not confirm a failure; {loops}a \
                     contract that it uses says too little, or `prove` knows a runtime function that \
                     it uses only in part"
                ))
            }
        }
    }

    /// The arguments that the solver found, as `a = -1, b = 2`. A function that cannot run alone,
    /// because no value of a parameter can be made, has only the text of the solver.
    fn example(&self, body: BodyId, values: &[String]) -> String {
        let contract = self.contracts.iter().find(|contract| contract.body == body);
        let Some(inputs) = contract.and_then(|c| c.inputs.as_ref().ok()) else {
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
