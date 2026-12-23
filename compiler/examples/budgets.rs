//! Fails when `osso` needs more work or disk than `bench/budgets.toml` allows. Build the command
//! first: `cargo build --release`. It counts instructions with `perf`. A computer without that
//! counter, such as those of GitHub, needs `--without-instructions`.

mod generated;

use generated::MODULES;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

const EDITS: usize = 10;
const EVENT: &str = "instructions:u";

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let counts = !std::env::args().any(|argument| argument == "--without-instructions");
    let budgets: toml::Table = include_str!("../../bench/budgets.toml").parse()?;
    let budget = |name: &str| budgets[name].as_integer().expect("a budget is an integer") as u64;
    let target =
        std::env::current_exe()?.ancestors().nth(2).expect("it is in examples/").to_path_buf();
    let osso = target.join("osso");
    let project = Project::write(target.join("budgets"))?;

    let mut instructions = Vec::new();
    let mut times = Vec::new();
    for edit in 0..EDITS {
        project.edit(edit)?;
        let start = Instant::now();
        project.command(&osso, "run")?;
        times.push(start.elapsed());
        project.edit(EDITS + edit)?;
        if counts {
            instructions.push(project.count_instructions(&osso)?);
        } else {
            project.command(&osso, "run")?;
        }
        project.edit(2 * EDITS + edit)?;
        project.command(&osso, "build")?;
        project.command(&osso, "test")?;
    }
    times.sort();
    instructions.sort();
    println!("run after an edit: best {:.0?}, median {:.0?}", times[0], times[EDITS / 2]);
    let mut results = vec![("artifacts", size(&project.root.join(".osso"))? / 1024)];
    if counts {
        results.push(("run_instructions", instructions[EDITS / 2] / 1_000_000));
    } else {
        println!("instruction budget: not measured here");
    }
    std::fs::remove_dir_all(&project.root)?;
    let mut code = ExitCode::SUCCESS;
    for (name, value) in results {
        let limit = budget(name);
        let result = if value <= limit { "ok" } else { "over budget" };
        println!("{name}: {value} of {limit}, {result}");
        if value > limit {
            code = ExitCode::FAILURE;
        }
    }
    Ok(code)
}

struct Project {
    root: PathBuf,
    edited: PathBuf,
    text: String,
}

impl Project {
    fn write(root: PathBuf) -> Result<Self, Box<dyn Error>> {
        let directory = root.join("src");
        std::fs::create_dir_all(&directory)?;
        std::fs::write(root.join("osso.toml"), "name = \"bench\"\n")?;
        let last = MODULES - 1;
        let main = format!("use bench::m{last};\nfn main() {{ print(m{last}::next0(1)); }}\n");
        std::fs::write(directory.join("main.osl"), main)?;
        let test = "use bench::m0;\ntest \"step\" { assert(m0::step1(1) == 2); }\n";
        std::fs::write(directory.join("m0.test.osl"), test)?;
        let sources = generated::sources();
        for source in &sources {
            std::fs::write(directory.join(&source.file), &source.text)?;
        }
        let middle = &sources[MODULES / 2];
        Ok(Self { edited: directory.join(&middle.file), text: middle.text.clone(), root })
    }

    /// Changes one line in the middle of the project.
    fn edit(&self, number: usize) -> std::io::Result<()> {
        let line = format!("value > {}", 2000 + number);
        std::fs::write(&self.edited, self.text.replacen("value > 1000", &line, 1))
    }

    fn command(&self, osso: &Path, command: &str) -> Result<(), Box<dyn Error>> {
        succeed(Command::new(osso).arg(command).current_dir(&self.root))?;
        Ok(())
    }

    fn count_instructions(&self, osso: &Path) -> Result<u64, Box<dyn Error>> {
        let mut perf = Command::new("perf");
        perf.args(["stat", "-x", ",", "-e", EVENT]).arg(osso).arg("run");
        let report = succeed(perf.current_dir(&self.root))?;
        let count = report.lines().find(|line| line.contains(EVENT));
        let count = count.and_then(|line| line.split(',').next()?.parse().ok());
        count.ok_or_else(|| format!("`perf` gave no count: {report}").into())
    }
}

/// Runs a command and gives its standard error.
fn succeed(command: &mut Command) -> Result<String, Box<dyn Error>> {
    let output = command.output()?;
    let errors = String::from_utf8(output.stderr)?;
    if !output.status.success() {
        return Err(format!("{command:?} failed: {errors}").into());
    }
    Ok(errors)
}

fn size(path: &Path) -> std::io::Result<u64> {
    if !path.is_dir() {
        return Ok(path.metadata()?.len());
    }
    path.read_dir()?.map(|entry| size(&entry?.path())).sum()
}
