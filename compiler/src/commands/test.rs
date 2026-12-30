use super::{analyze_project, fail, one_path, take_mode, wrong_use};
use crate::FAILURE;
use foldhash::HashSet;
use osso::link::{Mode, Test, TestBuild, build_tests};
use osso::load;
use osso::project::{ARTIFACTS, load as load_project};
use osso::test_run::{self, Failure};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

pub const USAGE: &str = "test [file or project] [--only <text in module or name>] [--limit <seconds>] \
    [--release [--contracts]]";

pub fn run(args: &[&str]) -> ExitCode {
    let (mode, mut args) = take_mode(args);
    let only = take_option(&mut args, "--only");
    let limit = match take_option(&mut args, "--limit").map(str::parse) {
        None => test_run::LIMIT,
        Some(Ok(seconds @ 1..)) => Duration::from_secs(seconds),
        Some(_) => return wrong_use("`--limit` needs a number of seconds above 0", USAGE),
    };
    if let Some(option) = args.iter().find(|arg| ["--only", "--limit"].contains(arg)) {
        return wrong_use(&format!("`{option}` needs a value"), USAGE);
    }
    let path = match one_path(&args, USAGE) {
        Ok(path) => path,
        Err(code) => return code,
    };
    match test(path, only.unwrap_or_default(), mode, limit) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(code) => code,
    }
}

/// Takes an option and its value out of the arguments.
fn take_option<'a>(args: &mut Vec<&'a str>, name: &str) -> Option<&'a str> {
    let position = args.iter().position(|arg| *arg == name)?;
    let value = *args.get(position + 1)?;
    args.drain(position..position + 2);
    Some(value)
}

/// Whether all tests passed.
fn test(path: &str, only: &str, mode: Mode, limit: Duration) -> Result<bool, ExitCode> {
    let started = Instant::now();
    let mut project = load_project(Path::new(path)).map_err(fail)?;
    let root = project.root.clone();
    project.include_tests();
    let (program, analysis, bindings) = analyze_project(project)?;
    let passes =
        Passes::load(root.as_deref(), bindings.object.as_deref(), mode, limit).map_err(fail)?;
    let reuse = |test: &Test| test.uses.is_empty() && passes.known.contains(&passes.key(test));
    let TestBuild { tests, pending } =
        build_tests(&program, &analysis, mode, only, reuse).map_err(fail)?;
    drop((program, analysis));
    if tests.is_empty() && !only.is_empty() {
        eprintln!(
            "error: no test and no checked contract has `{only}` in its module or name\nhelp: \
             `osso test` checks only contracts of `pure` functions whose parameters are plain data"
        );
        return Err(ExitCode::from(FAILURE));
    }
    let (ran, failures) = if let Some((image, open)) = pending {
        let address = load::load(image, &bindings.libraries).map_err(fail)?;
        (open.len(), test_run::run(&tests, &open, &address, limit).map_err(fail)?)
    } else {
        (0, Vec::new())
    };
    failures.iter().for_each(|failure| show(&tests[failure.test], failure));
    let passed = ran - failures.len();
    let failed = failures.iter().filter(|failure| !failure.is_undecided).count();
    let is_failed = |index: usize| failures.iter().any(|failure| failure.test == index);
    let good =
        tests.iter().enumerate().filter(|(index, _)| !is_failed(*index)).map(|(_, test)| test);
    passes.save(good, only.is_empty()).map_err(fail)?;
    println!(
        "{passed} passed, {failed} failed, {} unchanged since their last pass, in {} ms",
        tests.len() - ran,
        started.elapsed().as_millis()
    );
    Ok(failed == 0)
}

fn show(test: &Test, failure: &Failure) {
    let result = if failure.is_undecided { "too few inputs" } else { "failed" };
    println!("{result}: {} \"{}\" at {}", test.module, test.name, test.place);
    let lines = |text: &str| text.trim_end().lines().for_each(|line| println!("  {line}"));
    lines(&failure.reason);
    if !failure.output.is_empty() {
        println!("  output:");
        lines(&failure.output);
    }
    println!();
}

/// The keys of tests that passed, in a file of the project.
struct Passes {
    file: Option<PathBuf>,
    known: HashSet<u64>,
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
        (command.len(), command.mtime(), command.mtime_nsec(), object, limit).hash(&mut hasher);
        let name = match mode {
            Mode::Dev => "passes",
            Mode::Release { contracts: false } => "passes-release",
            Mode::Release { contracts: true } => "passes-release-contracts",
        };
        let file = root.map(|root| root.join(ARTIFACTS).join(name));
        let known = match file.as_ref().map(std::fs::read) {
            Some(Ok(bytes)) => {
                bytes.as_chunks().0.iter().map(|key| u64::from_le_bytes(*key)).collect()
            }
            Some(Err(error)) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => HashSet::default(),
        };
        Ok(Self { file, known, environment: hasher.finish() })
    }

    fn key(&self, test: &Test) -> u64 {
        let mut hasher = DefaultHasher::new();
        (self.environment, test.key).hash(&mut hasher);
        hasher.finish()
    }

    /// After a run of all tests, only their keys stay, so the file does not grow.
    fn save<'t>(&self, good: impl Iterator<Item = &'t Test>, is_all: bool) -> io::Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        let mut keys: HashSet<u64> = if is_all { HashSet::default() } else { self.known.clone() };
        keys.extend(good.filter(|test| test.uses.is_empty()).map(|test| self.key(test)));
        if keys == self.known {
            return Ok(());
        }
        std::fs::create_dir_all(file.parent().expect("the file is in a directory"))?;
        let bytes: Vec<u8> = keys.iter().flat_map(|key| key.to_le_bytes()).collect();
        // Another run at the same time never sees half of the file.
        let new = file.with_extension(std::process::id().to_string());
        std::fs::write(&new, bytes)?;
        std::fs::rename(new, file)
    }
}
