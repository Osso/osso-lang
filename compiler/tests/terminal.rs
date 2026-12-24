//! `std::terminal` on a pseudo-terminal.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::ptr::null_mut;

const OPEN: &str = "\x1b[?1049h";
const CLOSE: &str = "\x1b[?1049l";

struct Terminal {
    /// The side of the user.
    user: File,
    /// The side of the program. It stays open here, so that the settings can be read after the end.
    program: File,
    child: Child,
    shown: String,
}

impl Terminal {
    fn run(name: &str, body: &str) -> Self {
        let source = format!(
            "use std::fs::IoError; use std::process; use std::terminal; use std::terminal::Key;
             struct Failed {{}}
             {body}"
        );
        let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name).with_extension("osl");
        std::fs::write(&file, source).unwrap();
        let (mut user, mut program) = (0, 0);
        let size = libc::winsize { ws_row: 24, ws_col: 80, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: the pointers are valid, and null means that an argument is not used.
        let status =
            unsafe { libc::openpty(&mut user, &mut program, null_mut(), null_mut(), &size) };
        assert_eq!(status, 0);
        // The program must not have the side of the user: it would never see that the user has gone,
        // and it would stay for ever after a stopped test.
        for side in [user, program] {
            // SAFETY: the descriptor is open.
            assert_eq!(unsafe { libc::fcntl(side, libc::F_SETFD, libc::FD_CLOEXEC) }, 0);
        }
        // SAFETY: the system just made both descriptors.
        let (user, program) = unsafe { (File::from_raw_fd(user), File::from_raw_fd(program)) };
        let mut command = Command::new(env!("CARGO_BIN_EXE_osso"));
        command.arg("run").arg(file);
        let side = || program.try_clone().unwrap();
        command.stdin(side()).stdout(side()).stderr(side());
        // SAFETY: both calls are allowed between `fork` and `exec`.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY, 0);
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        Self { user, program, child, shown: String::new() }
    }

    /// Reads what the program shows, up to this text.
    fn wait_for(&mut self, text: &str) {
        while !self.shown.contains(text) {
            let mut poll =
                libc::pollfd { fd: self.user.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: the pointer is valid for one descriptor.
            let ready = unsafe { libc::poll(&mut poll, 1, 20_000) };
            assert_eq!(ready, 1, "no {text:?} in {:?}", self.shown);
            let mut part = [0; 4096];
            let count = self.user.read(&mut part).unwrap();
            self.shown.push_str(std::str::from_utf8(&part[..count]).unwrap());
        }
    }

    /// Presses a key and waits for the text that the program shows for it.
    fn press(&mut self, key: &[u8], text: &str) {
        self.shown.clear();
        self.user.write_all(key).unwrap();
        self.wait_for(text);
    }

    fn settings(&self) -> (u32, u32, u32) {
        // SAFETY: a zeroed `termios` is a valid place for the answer.
        let settings = unsafe {
            let mut settings: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(self.program.as_raw_fd(), &mut settings), 0);
            settings
        };
        (settings.c_iflag, settings.c_oflag, settings.c_lflag)
    }

    fn end(&mut self) -> Option<i32> {
        self.child.wait().unwrap().code()
    }
}

#[test]
fn keys_have_names() {
    let mut terminal = Terminal::run(
        "keys",
        "fn main() -> () ! IoError {
            terminal::full_screen(() => {
                print(\"ready\");
                while let Some(key) = terminal::read_key()? {
                    if key == Key::Char(\"q\") { break; }
                    print(\"<{key} {terminal::size()}>\");
                }
            })?;
            print(\"after\");
        }",
    );
    let before = terminal.settings();
    terminal.wait_for("ready");
    assert_ne!(terminal.settings(), before);
    let keys: [(&[u8], &str); 14] = [
        (b"a", "<Key::Char(\"a\") "),
        ("é".as_bytes(), "<Key::Char(\"é\") "),
        ("😀".as_bytes(), "<Key::Char(\"😀\") "),
        (b"\r", "<Key::Enter "),
        (b"\t", "<Key::Tab "),
        (b"\x7f", "<Key::Backspace "),
        (b"\x03", "<Key::Control(\"c\") "),
        (b"\x1a", "<Key::Control(\"z\") "),
        (b"\x1b", "<Key::Escape "),
        (b"\x1b[A", "<Key::Up "),
        (b"\x1bOD", "<Key::Left "),
        (b"\x1b[3~", "<Key::Delete "),
        (b"\x1b[6~", "<Key::PageDown "),
        (b"\x1b[15~", "<Key::Other("),
    ];
    for (key, name) in keys {
        terminal.press(key, name);
    }
    terminal.press(b"xy", "<Key::Char(\"y\") ");
    assert!(terminal.shown.contains("<Key::Char(\"x\") "));

    terminal.shown.clear();
    let size = libc::winsize { ws_row: 10, ws_col: 33, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: the pointer is valid.
    assert_eq!(unsafe { libc::ioctl(terminal.user.as_raw_fd(), libc::TIOCSWINSZ, &size) }, 0);
    terminal.wait_for("<Key::Resized Some(Size { rows: 10, columns: 33 })>");

    terminal.press(b"q", "after");
    assert!(terminal.shown.find(CLOSE) < terminal.shown.find("after"));
    assert_eq!((terminal.end(), terminal.settings()), (Some(0), before));
}

#[test]
fn each_end_gives_the_terminal_back() {
    let ends = [
        ("error", "return Err(Failed {});", 1, "error: Failed"),
        ("panic", "panic(\"broken\");", 101, "panic: broken"),
        ("exit", "process::exit(7);", 7, CLOSE),
        (
            "nested",
            "terminal::full_screen(() => { print(1); })?;",
            1,
            "already uses the full screen",
        ),
    ];
    for (name, end, code, text) in ends {
        let body = format!(
            "fn main() -> () ! IoError | Failed {{
                terminal::full_screen(() => {{
                    if terminal::read_key()? == Some(Key::Char(\"x\")) {{ {end} }}
                    if false {{ return Err(Failed {{}}); }}
                }})?;
            }}"
        );
        let mut terminal = Terminal::run(&format!("end_{name}"), &body);
        let before = terminal.settings();
        terminal.wait_for(OPEN);
        // The settings change before the screen does, so this key is not lost.
        terminal.press(b"x", text);
        // The report must be on the screen that stays.
        let (closed, reported) = (terminal.shown.find(CLOSE), terminal.shown.rfind(text));
        assert!(closed.is_some() && closed <= reported, "{name}: {:?}", terminal.shown);
        assert_eq!(terminal.shown.matches(CLOSE).count(), 1);
        assert_eq!((terminal.end(), terminal.settings()), (Some(code), before), "{name}");
    }
}
