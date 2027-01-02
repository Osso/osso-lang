use super::{analyze_project, fail, one_path, take_mode, wrong_use};
use crate::FAILURE;
use foldhash::HashSet;
use osso::link::{Mode, Test, TestBuild, build_tests};
use osso::load;
use osso::project::{ARTIFACTS, load as load_project};
use osso::test_run::{self, Failure, FailureKind};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

pub const USAGE: &str = "test [file or project] [--only <text in module or name>] [--limit <seconds>] \
    [--counts] [--release [--contracts]]";

pub fn run(args: &[&str]) -> ExitCode {
    let mut words = args.iter().copied();
    let mut rest = Vec::new();
    let mut only = None;
    let mut limit = None;
    let mut counts = false;
    while let Some(word) = words.next() {
        match word {
            "--counts" => counts = true,
            "--only" if only.is_none() => {
                let Some(filter) = words.next() else {
                    return wrong_use("`--only` needs a value", USAGE);
                };
                only = Some(filter);
            }
            "--limit" if limit.is_none() => {
                let Some(value) = words.next() else {
                    return wrong_use("`--limit` needs a value", USAGE);
                };
                let Ok(seconds @ 1..) = value.parse() else {
                    return wrong_use("`--limit` needs a number of seconds above 0", USAGE);
                };
                limit = Some(Duration::from_secs(seconds));
            }
            "--only" | "--limit" => return wrong_use(&format!("repeated option `{word}`"), USAGE),
            _ => rest.push(word),
        }
    }
    let mode = take_mode(&mut rest);
    let path = match one_path(&rest, USAGE) {
        Ok(path) => path,
        Err(code) => return code,
    };
    match test(path, only.unwrap_or_default(), mode, limit.unwrap_or(test_run::LIMIT), counts) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(code) => code,
    }
}

/// Whether all tests passed.
fn test(
    path: &str,
    only: &str,
    mode: Mode,
    limit: Duration,
    counts: bool,
) -> Result<bool, ExitCode> {
    let started = Instant::now();
    let project =
        load_project(Path::new(path)).and_then(|project| project.with_tests()).map_err(fail)?;
    let root = project.root.clone();
    let mut inputs = project.inputs();
    let (program, mut analysis, bindings) = analyze_project(project)?;
    inputs.extend(std::mem::take(&mut analysis.included));
    inputs.extend(bindings.inputs);
    let passes =
        Passes::load(root.as_deref(), bindings.object.as_deref(), mode, limit).map_err(fail)?;
    let mut unselected = HashSet::default();
    let select = |test: &Test| select_test(test, only, &mut unselected);
    let reuse = |test: &Test| test.uses.is_empty() && passes.known.contains(&passes.key(test));
    let TestBuild { tests, pending } =
        build_tests(&program, &analysis, mode, select, reuse).map_err(fail)?;
    drop((program, analysis));
    if tests.is_empty() && !only.is_empty() {
        super::report_error(format_args!(
            "error: no test and no checked contract has `{only}` in its module or name\nhelp: \
             `osso test` checks only contracts of `pure` functions whose parameters are plain data"
        ));
        return Err(ExitCode::from(FAILURE));
    }
    let (ran, report) = if let Some((image, open)) = pending {
        let address = load::load(image, &bindings.libraries).map_err(fail)?;
        (open.len(), test_run::run(&tests, &open, &address, limit).map_err(fail)?)
    } else {
        (0, test_run::Report::default())
    };
    show_results(&tests, &report, counts);
    passes.save(&tests, &report.failures, &unselected, &inputs).map_err(fail)?;
    Ok(show_summary(&report.failures, ran, tests.len() - ran, started.elapsed()))
}

fn show_summary(failures: &[Failure], ran: usize, unchanged: usize, elapsed: Duration) -> bool {
    let passed = ran - failures.len();
    let failed = failures.iter().filter(|failure| failure.kind != FailureKind::Undecided).count();
    report_line!(
        "{passed} passed, {failed} failed, {unchanged} unchanged since their last pass, in {} ms",
        elapsed.as_millis()
    );
    failed == 0
}

fn select_test(test: &Test, only: &str, unselected: &mut HashSet<u64>) -> bool {
    let wanted = test.module.contains(only) || test.name.contains(only);
    if !wanted && test.uses.is_empty() {
        unselected.insert(test_name(test));
    }
    wanted
}

fn show_results(tests: &[Test], report: &test_run::Report, counts: bool) {
    if counts {
        for &(index, count) in &report.counts {
            let test = &tests[index];
            let unit = if count == 1 { "input" } else { "inputs" };
            report_line!("checked: {} \"{}\": {count} generated {unit}", test.module, test.name);
        }
    }
    for failure in &report.failures {
        show_failure(&tests[failure.test], failure);
    }
}

fn show_failure(test: &Test, failure: &Failure) {
    let result = if failure.kind == FailureKind::Undecided { "too few inputs" } else { "failed" };
    report_line!("{result}: {} \"{}\" at {}", test.module, test.name, test.place);
    let lines = |text: &str| text.trim_end().lines().for_each(|line| report_line!("  {line}"));
    lines(&failure.reason);
    if !failure.output.is_empty() {
        report_line!("  output:");
        lines(&failure.output);
    }
    report_line!("");
}

/// A filter selects all tests with this module and name together.
fn test_name(test: &Test) -> u64 {
    let mut hasher = DefaultHasher::new();
    (&test.module, &test.name).hash(&mut hasher);
    hasher.finish()
}

/// The saved pairs of test name and dependency key.
struct Passes {
    file: Option<PathBuf>,
    known: HashSet<[u64; 2]>,
    /// The command, Rust libraries and time limit are not part of the code of a test.
    environment: u64,
}

impl Passes {
    fn load(
        root: Option<&Path>,
        object: Option<&Path>,
        mode: Mode,
        limit: Duration,
    ) -> io::Result<Self> {
        let command = std::fs::metadata("/proc/self/exe")?;
        let mut hasher = DefaultHasher::new();
        // The object name contains the binding cache key. Its directory moves with the project.
        let binding = object.and_then(Path::file_name);
        (command.len(), command.mtime(), command.mtime_nsec(), binding, limit).hash(&mut hasher);
        let name = match mode {
            Mode::Dev => "passes",
            Mode::Release { contracts: false } => "passes-release",
            Mode::Release { contracts: true } => "passes-release-contracts",
        };
        let file = root.map(|root| root.join(ARTIFACTS).join(name));
        let known = match file.as_ref().map(std::fs::read) {
            Some(Ok(bytes)) => {
                let (words, _) = bytes.as_chunks::<8>();
                let (pairs, _) = words.as_chunks::<2>();
                pairs.iter().map(|pair| pair.map(u64::from_le_bytes)).collect()
            }
            Some(Err(error)) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => HashSet::default(),
        };
        Ok(Self { file, known, environment: hasher.finish() })
    }

    fn key(&self, test: &Test) -> [u64; 2] {
        let mut hasher = DefaultHasher::new();
        (self.environment, test.key).hash(&mut hasher);
        // Source expressions can give different generator hints but emit identical code.
        if let Some(inputs) = &test.inputs {
            test.numbers.hash(&mut hasher);
            for input in inputs {
                input.hints.hash(&mut hasher);
            }
        }
        [test_name(test), hasher.finish()]
    }

    /// Replace selected passes and forget removed tests even on a filtered run.
    fn save(
        &self,
        tests: &[Test],
        failures: &[Failure],
        unselected: &HashSet<u64>,
        inputs: &[PathBuf],
    ) -> io::Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        let mut keys: HashSet<_> =
            self.known.iter().copied().filter(|pair| unselected.contains(&pair[0])).collect();
        for (index, test) in tests.iter().enumerate() {
            if test.uses.is_empty() && failures.binary_search_by_key(&index, |f| f.test).is_err() {
                keys.insert(self.key(test));
            }
        }
        if keys == self.known {
            return Ok(());
        }
        std::fs::create_dir_all(file.parent().expect("the file is in a directory"))?;
        super::check_output(file, inputs, "keep test cache files separate from inputs")?;
        let bytes: Vec<u8> = keys.iter().flatten().flat_map(|word| word.to_le_bytes()).collect();
        osso_runtime::system::write_atomic(file, false, |output| output.write_all(&bytes))
    }
}
