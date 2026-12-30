//! `std::process`. One loop with `poll` waits for a program and its pipes, so it needs no other
//! threads, and a deadline ends every wait.

use crate::code::panic;
use crate::effect::Effect;
use crate::native::{Native, native};
use crate::number::to_float;
use crate::operations::{show, type_named};
use crate::system::{data, from_bytes, io_error, result};
use crate::task::{lock, shared};
use crate::value::{Data, Shared, TypeId, Value};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Process {
    program: String,
    number: libc::pid_t,
    timeout: Option<Duration>,
    /// False when the system can give the number to another process.
    is_alive: Mutex<bool>,
    streams: Mutex<Streams>,
}

/// What a wait for the program changes. A task holds the lock for the whole wait.
struct Streams {
    child: Child,
    /// Readable when the program has ended.
    end: OwnedFd,
    input: Option<Input>,
    /// The output and the errors.
    pipes: [Pipe; 2],
    started: Instant,
    is_late: bool,
    code: Option<i32>,
}

struct Input {
    pipe: ChildStdin,
    bytes: Vec<u8>,
    written: usize,
}

#[derive(Default)]
struct Pipe {
    /// `None` after its end.
    source: Option<Box<dyn Source>>,
    bytes: Vec<u8>,
    /// Where the next line starts.
    start: usize,
    /// No line ends between `start` and this position.
    searched: usize,
}

trait Source: Read + AsRawFd + Send {}
impl<T: Read + AsRawFd + Send> Source for T {}

impl Shared for Process {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "process"
    }

    fn type_id(&self) -> TypeId {
        type_named("std::process", "Process")
    }
}

impl Pipe {
    fn new(source: impl Source + 'static) -> Self {
        Self { source: Some(Box::new(source)), ..Self::default() }
    }

    fn read(&mut self) -> io::Result<()> {
        let Some(source) = &mut self.source else { return Ok(()) };
        self.bytes.drain(..self.start);
        self.searched -= self.start;
        self.start = 0;
        let mut part = [0; 1 << 16];
        let count = source.read(&mut part)?;
        self.bytes.extend_from_slice(&part[..count]);
        if count == 0 {
            self.source = None;
        }
        Ok(())
    }

    /// The next line, or the rest after the end of the pipe.
    fn line(&mut self) -> Option<String> {
        let found = self.bytes[self.searched..].iter().position(|byte| *byte == b'\n');
        let (end, next) = match found {
            Some(length) => (self.searched + length, self.searched + length + 1),
            None if self.source.is_none() && self.start < self.bytes.len() => {
                (self.bytes.len(), self.bytes.len())
            }
            None => {
                self.searched = self.bytes.len();
                return None;
            }
        };
        let line = &self.bytes[self.start..end];
        let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line)).into_owned();
        (self.start, self.searched) = (next, next);
        Some(line)
    }
}

impl Input {
    /// Whether there is more to write. A program can end before it reads everything, which is not an
    /// error.
    fn write(&mut self) -> bool {
        match self.pipe.write(&self.bytes[self.written..]) {
            Ok(count) => self.written += count,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(_) => return false,
        }
        self.written < self.bytes.len()
    }
}

/// An event of a pipe that is open; the system ignores the others.
fn watch(pipe: Option<i32>, events: i16) -> libc::pollfd {
    libc::pollfd { fd: pipe.unwrap_or(-1), events, revents: 0 }
}

impl Process {
    /// Waits for one event and handles it.
    fn turn(&self, streams: &mut Streams) -> io::Result<()> {
        let is_open = streams.is_open();
        let mut watched = [
            watch(streams.input.as_ref().map(|input| input.pipe.as_raw_fd()), libc::POLLOUT),
            watch(streams.pipes[0].source.as_ref().map(|pipe| pipe.as_raw_fd()), libc::POLLIN),
            watch(streams.pipes[1].source.as_ref().map(|pipe| pipe.as_raw_fd()), libc::POLLIN),
            watch((!is_open).then(|| streams.end.as_raw_fd()), libc::POLLIN),
        ];
        let timeout = self.timeout.filter(|_| !streams.is_late);
        let left = timeout.map(|limit| limit.saturating_sub(streams.started.elapsed()));
        let milliseconds = left
            .map_or(-1, |left| i32::try_from(left.as_micros().div_ceil(1000)).unwrap_or(i32::MAX));
        // SAFETY: the array lives during the call, and each descriptor in it is open.
        let count = unsafe { libc::poll(watched.as_mut_ptr(), watched.len() as _, milliseconds) };
        if count < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == ErrorKind::Interrupted { Ok(()) } else { Err(error) };
        }
        let [input, output, errors, end] = watched.map(|watched| watched.revents != 0);
        if !end && timeout.is_some_and(|limit| streams.started.elapsed() >= limit) {
            self.stop();
            streams.is_late = true;
            // A process that left the tree of the program can keep the pipes open.
            streams.input = None;
            streams.pipes.iter_mut().for_each(|pipe| pipe.source = None);
            return Ok(());
        }
        streams.transfer(input, [output, errors])?;
        if end {
            let mut is_alive = lock(&self.is_alive);
            let status = streams.child.wait()?;
            *is_alive = false;
            let signal = || 128 + status.signal().unwrap_or(0);
            streams.code = Some(status.code().unwrap_or_else(signal));
        }
        Ok(())
    }

    fn next(&self) -> io::Result<Option<Value>> {
        let mut streams = lock(&self.streams);
        loop {
            for (pipe, is_error) in streams.pipes.iter_mut().zip([false, true]) {
                if let Some(text) = pipe.line() {
                    let fields = vec![Value::str(text), Value::bool(is_error)];
                    return Ok(Some(Value::record(type_named("std::process", "Line"), 0, fields)));
                }
            }
            if !streams.is_open() {
                return Ok(None);
            }
            self.turn(&mut streams)?;
        }
    }

    /// Waits for the end and gives the exit code. The bytes in the pipes stay only for `keep`.
    fn wait(&self, streams: &mut Streams, keep: bool) -> io::Result<i32> {
        loop {
            if let Some(code) = streams.code {
                return if streams.is_late { Err(self.too_late()) } else { Ok(code) };
            }
            self.turn(streams)?;
            if !keep {
                for pipe in &mut streams.pipes {
                    (pipe.start, pipe.searched) = (pipe.bytes.len(), pipe.bytes.len());
                }
            }
        }
    }

    fn too_late(&self) -> io::Error {
        let seconds = self.timeout.unwrap_or_default().as_secs_f64();
        let unit = if seconds == 1.0 { "second" } else { "seconds" };
        let message = format!("it did not end in {seconds} {unit}");
        io::Error::new(ErrorKind::TimedOut, message)
    }

    fn stop(&self) {
        if *lock(&self.is_alive) {
            stop_tree(self.number);
        }
    }
}

impl Streams {
    fn is_open(&self) -> bool {
        self.pipes.iter().any(|pipe| pipe.source.is_some())
    }
}

/// Stops a process and the processes that it started. Each one is paused first, so it cannot start
/// another one meanwhile.
fn stop_tree(process: libc::pid_t) {
    // SAFETY: a signal to a process has no effect on the memory of this one.
    let signal = |signal| unsafe { libc::kill(process, signal) };
    signal(libc::SIGSTOP);
    let threads =
        std::fs::read_dir(format!("/proc/{process}/task")).into_iter().flatten().flatten();
    // A process that ended meanwhile has no such file.
    let children =
        threads.filter_map(|thread| std::fs::read_to_string(thread.path().join("children")).ok());
    let children: Vec<_> = children
        .flat_map(|text| text.split_whitespace().map(str::parse).collect::<Vec<_>>())
        .collect();
    children.into_iter().flatten().for_each(stop_tree);
    signal(libc::SIGKILL);
}

/// How a program gets its streams.
#[derive(PartialEq)]
enum Form {
    /// Those of this program.
    Inherited,
    Piped,
}

/// Starts a `std::process::Command`. An error has the path that is wrong.
fn start(command: &Value, form: &Form) -> Result<Process, (String, io::Error)> {
    let [program, args, env, directory, input, timeout] = command.fields() else {
        unreachable!("a `Command` has six fields")
    };
    let timeout = match timeout.fields() {
        [seconds] => match Duration::try_from_secs_f64(to_float(seconds)) {
            Ok(timeout) => Some(timeout),
            Err(_) => panic(format!("a program cannot have {} seconds", show(seconds))),
        },
        _ => None,
    };
    let mut process = Command::new(program.as_str());
    process.args(args.as_list().iter().map(Value::as_str));
    process.envs(env.as_list().iter().map(|pair| {
        let [name, value] = pair.fields() else { unreachable!("it is a pair") };
        (name.as_str(), value.as_str())
    }));
    let directory = directory.fields().first().map(Value::as_str);
    if let Some(directory) = directory {
        process.current_dir(directory);
    }
    let is_piped = *form == Form::Piped;
    if is_piped {
        process.stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    let input = data(input);
    if !input.is_empty() {
        process.stdin(Stdio::piped());
    } else if is_piped {
        process.stdin(Stdio::null());
    }
    let child = process.spawn().map_err(|error| {
        // The system does not say which of the two is missing.
        match directory.map(|path| (path, std::fs::read_dir(path))) {
            Some((path, Err(error))) => (path.to_string(), error),
            _ => (program.as_str().to_string(), error),
        }
    })?;
    let streams = Streams::new(child, input);
    let streams = streams.map_err(|error| (program.as_str().to_string(), error))?;
    Ok(Process {
        program: program.as_str().to_string(),
        number: streams.child.id().cast_signed(),
        timeout,
        is_alive: Mutex::new(true),
        streams: Mutex::new(streams),
    })
}

impl Streams {
    fn transfer(&mut self, writable: bool, readable: [bool; 2]) -> io::Result<()> {
        if writable {
            self.input.take_if(|input| !input.write());
        }
        for (pipe, ready) in self.pipes.iter_mut().zip(readable) {
            if ready {
                pipe.read()?;
            }
        }
        Ok(())
    }

    fn new(mut child: Child, input: &[u8]) -> io::Result<Self> {
        // SAFETY: the call has no pointers. The new descriptor has no other owner.
        let end = unsafe {
            let end = libc::syscall(libc::SYS_pidfd_open, child.id(), 0);
            if end < 0 {
                return Err(io::Error::last_os_error());
            }
            OwnedFd::from_raw_fd(end as i32)
        };
        let input = match child.stdin.take() {
            Some(pipe) => {
                // SAFETY: the descriptor is open, and this end of the pipe belongs only to us.
                let set = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
                if set < 0 {
                    return Err(io::Error::last_os_error());
                }
                Some(Input { pipe, bytes: input.to_vec(), written: 0 })
            }
            None => None,
        };
        let output = child.stdout.take().map(Pipe::new).unwrap_or_default();
        let errors = child.stderr.take().map(Pipe::new).unwrap_or_default();
        Ok(Self {
            child,
            end,
            input,
            pipes: [output, errors],
            started: Instant::now(),
            is_late: false,
            code: None,
        })
    }
}

/// Runs a program to its end and gives an `Output`.
fn run(command: &Value, form: &Form) -> Result<Value, (String, io::Error)> {
    let process = start(command, form)?;
    let mut streams = lock(&process.streams);
    let code = process.wait(&mut streams, true);
    let code = code.map_err(|error| (process.program.clone(), error))?;
    let [output, errors] = streams.pipes.each_mut().map(|pipe| std::mem::take(&mut pipe.bytes));
    let fields = vec![Value::int(code.into()), from_bytes(output), from_bytes(errors)];
    Ok(Value::record(type_named("std::process", "Output"), 0, fields))
}

fn or_error(result: Result<Value, (String, io::Error)>) -> Value {
    result.unwrap_or_else(|(path, error)| io_error(&path, &error))
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "run" => native!(Effect::Processes, |a| {
            let (command, is_piped) = (a.value(0), a.value(1));
            let form = if is_piped.is_true() { Form::Piped } else { Form::Inherited };
            or_error(run(&command, &form))
        }),
        "Command::start" => native!(Effect::Processes, |a| {
            let process = start(&a.value(0), &Form::Piped);
            or_error(process.map(|process| Value::object(Data::Shared(Arc::new(process)))))
        }),
        "Process::next" => native!(|a| {
            match shared::<Process>(a.place(0)).next() {
                Ok(line) => Value::option(line),
                Err(error) => panic(format!("cannot read from the program: {error}")),
            }
        }),
        "Process::wait" => native!(|a| {
            let process = a.value(0);
            let process: &Process = shared(&process);
            let code = process.wait(&mut lock(&process.streams), false);
            result(&process.program, code, |code| Value::int(code.into()))
        }),
        "Process::stop" => native!(|a| {
            shared::<Process>(&a.value(0)).stop();
            Value::UNIT
        }),
        "exit" => native!(Effect::Processes, |a| {
            let code = a.value(0);
            match code.as_small().and_then(|code| u8::try_from(code).ok()) {
                Some(code) => std::process::exit(code.into()),
                None => panic(format!("{} is not an exit code from 0 to 255", show(&code))),
            }
        }),
        _ => return None,
    })
}
