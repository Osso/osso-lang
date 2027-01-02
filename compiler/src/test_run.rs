//! Runs tests, each in its own process. The processes are copies of this one, which has the code in
//! its memory, so a test needs no file and no start of a program.

use crate::link::Test;
use crate::load::{Address, Outcome, in_main_thread, run_function};
use crate::prove::read_value;
use osso_runtime::contract::{self, Checked, Input};
use osso_runtime::effect::allow_only;
use osso_runtime::system::create_temp_dir;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

/// The limit when the user gives none.
pub const LIMIT: Duration = Duration::from_secs(60);

pub struct Failure {
    /// Index of the test.
    pub test: usize,
    pub reason: String,
    pub kind: FailureKind,
    /// What the test wrote to standard output and standard error.
    pub output: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum FailureKind {
    Broken,
    /// The process did not end in time, or ended without a report.
    Stopped,
    /// The check had too few inputs that meet `requires`.
    Undecided,
}

enum Ending {
    Reported(Checked),
    Stopped(String),
}

#[derive(Default)]
pub struct Report {
    pub failures: Vec<Failure>,
    /// Test index and number of generated inputs that met the preconditions.
    pub counts: Vec<(usize, usize)>,
}

impl Report {
    fn record(&mut self, run: Running, ending: Ending) -> io::Result<()> {
        let outcome = match ending {
            Ending::Reported(outcome) => outcome,
            Ending::Stopped(reason) => return self.fail(run, reason, FailureKind::Stopped),
        };
        let (reason, kind) = match outcome {
            Checked::Holds => return Ok(()),
            Checked::Generated(count) => {
                self.counts.push((run.test, count));
                return Ok(());
            }
            Checked::Broken(reason) => (reason, FailureKind::Broken),
            Checked::NoValidCall => (
                "generated inputs that met `requires`: 0; the function has no parameters and its only call did not meet `requires`.".into(),
                FailureKind::Undecided,
            ),
            Checked::TooFew(count) => (
                format!(
                    "generated inputs that met `requires`: {count}; a pass needs at least {}. Add a test that calls the function with a valid input.",
                    contract::MIN_INPUTS
                ),
                FailureKind::Undecided,
            ),
        };
        self.fail(run, reason, kind)
    }

    fn fail(&mut self, mut run: Running, reason: String, kind: FailureKind) -> io::Result<()> {
        let output = read_all(&mut run.output)?;
        self.failures.push(Failure { test: run.test, reason, kind, output });
        Ok(())
    }
}

struct Running {
    test: usize,
    process: libc::pid_t,
    /// Becomes readable when the process ends.
    end: OwnedFd,
    /// A test that still runs at this time has failed.
    started: Instant,
    limit: Duration,
    /// The serialized outcome. Empty when the process ended early.
    report: File,
    output: File,
}

/// Runs the tests with these indexes. `address` finds their code. A test
/// that runs longer than `limit` has failed. This process must have
/// only one thread, because a new process has only the thread that made it.
///
/// The temporary files of the tests are in one directory, which goes away after the last test. So a
/// test that fails before it removes its files leaves nothing.
pub fn run(
    tests: &[Test],
    indexes: &[usize],
    address: &Address,
    limit: Duration,
) -> io::Result<Report> {
    let directory = create_temp_dir()?;
    // SAFETY: this process has only one thread.
    unsafe { std::env::set_var("TMPDIR", &directory) };
    let report = run_all(tests, indexes, address, limit);
    if let Err(error) = std::fs::remove_dir_all(&directory) {
        osso_runtime::native::report_error(format_args!(
            "cannot remove the files of the tests in {directory}: {error}"
        ));
    }
    report
}

fn run_all(
    tests: &[Test],
    indexes: &[usize],
    address: &Address,
    limit: Duration,
) -> io::Result<Report> {
    let parallel = std::thread::available_parallelism().map_or(1, |count| count.get());
    let mut waiting = indexes.iter();
    let mut running: Vec<Running> = Vec::new();
    let mut report = Report::default();
    loop {
        while running.len() < parallel
            && let Some(&test) = waiting.next()
        {
            running.push(start(test, &tests[test], address, limit)?);
        }
        if running.is_empty() {
            break;
        }
        wait_for_any(&running)?;
        let mut index = 0;
        while index < running.len() {
            match running[index].finish()? {
                Some(outcome) => report.record(running.swap_remove(index), outcome)?,
                None => index += 1,
            }
        }
    }
    report.failures.sort_by_key(|failure| failure.test);
    report.counts.sort_unstable();
    Ok(report)
}

fn start(index: usize, test: &Test, address: &Address, limit: Duration) -> io::Result<Running> {
    let (report, output) = (memory_file()?, memory_file()?);
    // SAFETY: this process has one thread, so the copy has no locks that another thread holds.
    let process = unsafe { libc::fork() };
    match process {
        -1 => Err(io::Error::last_os_error()),
        0 => run_in_child(test, address, report, &output),
        _ => Ok(Running {
            test: index,
            process,
            end: process_end(process)?,
            started: Instant::now(),
            limit,
            report,
            output,
        }),
    }
}

fn run_in_child(test: &Test, address: &Address, report: File, output: &File) -> ! {
    // SAFETY: the calls have valid arguments. The group makes it possible to end all processes that
    // the test starts.
    unsafe {
        libc::setpgid(0, 0);
        libc::dup2(output.as_raw_fd(), 1);
        libc::dup2(output.as_raw_fd(), 2);
    }
    allow_only(test.uses.clone());
    let code = address(test.offset);
    let outcome = match &test.inputs {
        Some(inputs) => check_contract(code, inputs, test),
        None => match run_function(code) {
            Outcome::Done => Checked::Holds,
            Outcome::Failed(error) => Checked::Broken(format!("error: {error}")),
            Outcome::Panicked(panic) => {
                Checked::Broken(format!("{}\n{}", panic.message, panic.trace))
            }
        },
    };
    // Without a report the parent sees a failure, so this error is not lost.
    let written = serde_json::to_writer(report, &outcome);
    // SAFETY: this ends the copy without the work that the parent still has to do at its end.
    unsafe { libc::_exit(i32::from(written.is_err())) }
}

fn check_contract(code: usize, inputs: &[Input], test: &Test) -> Checked {
    let check = || {
        let Some(example) = &test.example else {
            return contract::check(code, inputs, &test.numbers);
        };
        let args = inputs.iter().zip(example).map(|(input, text)| read_value(&input.shape, text));
        let Some(args) = args.collect() else { return Checked::TooFew(0) };
        contract::check_input(code, inputs, args).map_or(Checked::Holds, Checked::Broken)
    };
    in_main_thread(check).unwrap_or_else(|panic| Checked::Broken(panic.message))
}

fn memory_file() -> io::Result<File> {
    // SAFETY: the name is a C string.
    let descriptor = unsafe { libc::memfd_create(c"test".as_ptr(), libc::MFD_CLOEXEC) };
    owned(descriptor.into()).map(File::from)
}

fn process_end(process: libc::pid_t) -> io::Result<OwnedFd> {
    // SAFETY: the process is a child that nobody has waited for, so its number is valid.
    owned(unsafe { libc::syscall(libc::SYS_pidfd_open, process, 0) })
}

fn owned(descriptor: libc::c_long) -> io::Result<OwnedFd> {
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the system just made this descriptor for the caller.
    Ok(unsafe { OwnedFd::from_raw_fd(descriptor as i32) })
}

/// Waits until a process ends or reaches its time limit.
fn wait_for_any(running: &[Running]) -> io::Result<()> {
    let watch = |test: &Running| libc::pollfd {
        fd: test.end.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let mut watched: Vec<_> = running.iter().map(watch).collect();
    let left = running.iter().map(Running::remaining).min().unwrap_or_default();
    let milliseconds = i32::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX);
    // SAFETY: the pointer and the length are those of the list.
    let result =
        unsafe { libc::poll(watched.as_mut_ptr(), watched.len() as libc::nfds_t, milliseconds) };
    let error = io::Error::last_os_error();
    if result < 0 && error.kind() != io::ErrorKind::Interrupted { Err(error) } else { Ok(()) }
}

impl Running {
    fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.started.elapsed())
    }

    /// The result, when the process ended.
    fn finish(&mut self) -> io::Result<Option<Ending>> {
        let is_late = self.remaining().is_zero();
        if is_late {
            self.end_group();
        }
        let mut status = 0;
        let options = if is_late { 0 } else { libc::WNOHANG };
        // SAFETY: the process is a child of this one, and the pointer is valid.
        match unsafe { libc::waitpid(self.process, &raw mut status, options) } {
            -1 => return Err(io::Error::last_os_error()),
            0 => return Ok(None),
            _ => {}
        }
        // The test can leave other processes behind.
        self.end_group();
        if is_late {
            let seconds = self.limit.as_secs();
            let unit = if seconds == 1 { "second" } else { "seconds" };
            return Ok(Some(Ending::Stopped(format!("the test did not end in {seconds} {unit}"))));
        }
        let report = read_all(&mut self.report)?;
        if !report.is_empty() {
            return Ok(Some(Ending::Reported(serde_json::from_str(&report)?)));
        }
        let reason = if libc::WIFSIGNALED(status) {
            format!("signal {} ended the test", libc::WTERMSIG(status))
        } else {
            format!("the test ended the program with exit code {}", libc::WEXITSTATUS(status))
        };
        Ok(Some(Ending::Stopped(reason)))
    }

    fn end_group(&self) {
        // SAFETY: only the test and the processes that it started are in this group. An error means
        // that the group has no process any more.
        unsafe { libc::kill(-self.process, libc::SIGKILL) };
    }
}

fn read_all(file: &mut File) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
