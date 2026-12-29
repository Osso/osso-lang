//! `std::terminal`: single keys and a screen that disappears after the program.

use crate::code::panic;
use crate::effect::Effect;
use crate::native::{Native, char_of, count_of, native, optional};
use crate::operations::type_named;
use crate::system::{from_bytes, result};
use crate::value::Value;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::mem::zeroed;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, Once, PoisonError};
use unicode_width::UnicodeWidthChar;

const TERMINAL: &str = "/dev/tty";
/// The second screen, which has no history.
const OPEN: &[u8] = b"\x1b[?1049h\x1b[H\x1b[2J";
/// Visible cursor, no colors, first screen.
const CLOSE: &[u8] = b"\x1b[?25h\x1b[0m\x1b[?1049l";
/// The other bytes of a key follow its Escape at once. Without them, it is the Escape key.
const ESCAPE_MILLISECONDS: i32 = 30;

struct Session {
    /// Not standard input, which can have the data of the program.
    terminal: Arc<File>,
    before: libc::termios,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
/// The signal handler writes here when the window has a new size.
static RESIZED: AtomicI32 = AtomicI32::new(-1);

fn session() -> std::sync::MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

fn checked(status: libc::c_int) -> io::Result<libc::c_int> {
    if status < 0 { Err(io::Error::last_os_error()) } else { Ok(status) }
}

extern "C" fn on_resize(_: libc::c_int) {
    let one = 1u64;
    // SAFETY: `write` is allowed in a signal handler, and an event descriptor takes eight bytes.
    unsafe { libc::write(RESIZED.load(Ordering::Relaxed), (&raw const one).cast(), 8) };
}

extern "C" fn at_exit() {
    close();
}

fn watch_size() -> io::Result<()> {
    // SAFETY: the call has no pointers.
    let event = checked(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })?;
    RESIZED.store(event, Ordering::Relaxed);
    // SAFETY: a zeroed `sigaction` is valid, and the handler only calls `write`.
    unsafe {
        let mut action: libc::sigaction = zeroed();
        action.sa_sigaction = on_resize as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        checked(libc::sigaction(libc::SIGWINCH, &action, std::ptr::null_mut()))?;
        libc::atexit(at_exit);
    }
    Ok(())
}

fn open() -> io::Result<()> {
    static WATCH: Once = Once::new();
    let mut session = session();
    if session.is_some() {
        return Err(io::Error::other("the program already uses the full screen"));
    }
    if !io::stdout().is_terminal() {
        return Err(io::Error::other("standard output is not a terminal"));
    }
    let terminal = File::options().read(true).write(true).open(TERMINAL)?;
    let mut watched = Ok(());
    WATCH.call_once(|| watched = watch_size());
    watched?;
    // SAFETY: the descriptor is open, and a zeroed `termios` is a valid place for the answer.
    let before = unsafe {
        let mut before = zeroed();
        checked(libc::tcgetattr(terminal.as_raw_fd(), &mut before))?;
        before
    };
    let mut keys = before;
    // The output settings stay, so a line of `print` still starts at the left.
    keys.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
    keys.c_iflag &= !(libc::ICRNL | libc::INLCR | libc::IXON);
    // SAFETY: as above.
    checked(unsafe { libc::tcsetattr(terminal.as_raw_fd(), libc::TCSAFLUSH, &keys) })?;
    let terminal = Arc::new(terminal);
    let shown = (&*terminal).write_all(OPEN);
    *session = Some(Session { terminal, before });
    shown
}

/// Gives the terminal back as it was. Without a full screen it does nothing.
pub fn close() {
    let Some(Session { terminal, before }) = session().take() else { return };
    // A terminal that is gone needs no repair.
    let _ = (&*terminal).write_all(CLOSE);
    // SAFETY: the descriptor is open, and the settings are those that the system gave.
    unsafe { libc::tcsetattr(terminal.as_raw_fd(), libc::TCSAFLUSH, &before) };
}

/// Which of the descriptors have data. A negative limit has no end.
fn wait<const N: usize>(descriptors: [RawFd; N], milliseconds: i32) -> io::Result<[bool; N]> {
    let mut polled = descriptors.map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
    loop {
        // SAFETY: the pointer and the length are those of the array.
        match checked(unsafe { libc::poll(polled.as_mut_ptr(), N as libc::nfds_t, milliseconds) }) {
            Ok(_) => return Ok(polled.map(|one| one.revents != 0)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn next_byte(mut terminal: &File) -> io::Result<Option<u8>> {
    let mut byte = [0];
    match terminal.read(&mut byte) {
        Ok(0) => Ok(None),
        Ok(_) => Ok(Some(byte[0])),
        // The window was closed.
        Err(error) if error.raw_os_error() == Some(libc::EIO) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The bytes of one key, or no bytes after a new size.
fn next_input() -> io::Result<Option<Vec<u8>>> {
    // The lock is not held during the wait, because a panic in another task closes the session.
    let Some(terminal) = session().as_ref().map(|session| session.terminal.clone()) else {
        panic("`read_key` works only inside `full_screen`");
    };
    let resized = RESIZED.load(Ordering::Relaxed);
    let [is_resized, _] = wait([resized, terminal.as_raw_fd()], -1)?;
    if is_resized {
        let mut count = 0u64;
        // SAFETY: an event descriptor gives eight bytes.
        unsafe { libc::read(resized, (&raw mut count).cast(), 8) };
        return Ok(Some(Vec::new()));
    }
    let Some(first) = next_byte(&terminal)? else { return Ok(None) };
    let mut key = vec![first];
    let more = |key: &mut Vec<u8>| -> io::Result<Option<u8>> {
        let [has_more] = wait([terminal.as_raw_fd()], ESCAPE_MILLISECONDS)?;
        let byte = if has_more { next_byte(&terminal)? } else { None };
        key.extend(byte);
        Ok(byte)
    };
    if first == 0x1b {
        match more(&mut key)? {
            Some(b'[') => {
                while more(&mut key)?.is_some_and(|byte| !(0x40..0x7f).contains(&byte)) {}
            }
            Some(b'O') => {
                more(&mut key)?;
            }
            _ => {}
        }
    }
    // The first byte of a character in UTF-8 has a one for each of its bytes.
    for _ in 1..if first >= 0xc0 { first.leading_ones() } else { 1 } {
        more(&mut key)?;
    }
    Ok(Some(key))
}

fn size() -> Option<Value> {
    // SAFETY: the system writes a `winsize`, for which zeros are valid.
    let size = unsafe {
        let mut size: libc::winsize = zeroed();
        checked(libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size)).ok()?;
        size
    };
    let fields = [size.ws_row, size.ws_col].map(|count| Value::int(count.into()));
    let is_known = size.ws_row > 0 && size.ws_col > 0;
    is_known.then(|| Value::record(type_named("std::terminal", "Size"), 0, fields.into()))
}

/// The columns of a character. A character that controls the terminal has none.
fn columns(char: char) -> usize {
    char.width().unwrap_or(0)
}

fn fit(text: &str, limit: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find(|(_, char)| {
        used += columns(*char);
        used > limit
    });
    &text[..end.map_or(text.len(), |(index, _)| index)]
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "open" => native!(Effect::Input, |_| result("terminal", open(), |()| Value::UNIT)),
        "close" => native!(|_| {
            close();
            Value::UNIT
        }),
        "next_input" => native!(Effect::Input, |_| {
            result("terminal", next_input(), |key| Value::option(key.map(from_bytes)))
        }),
        "size" => native!(Effect::Input, |_| Value::option(size())),
        "width" => {
            native!(|a| Value::int(a.value(0).as_str().chars().map(columns).sum::<usize>() as i64))
        }
        "code_point_width" => {
            optional!(|a| { char_of(&a.value(0)).map(|ch| Value::int(columns(ch) as i64)) })
        }
        "fit" => native!(|a| {
            let (text, limit) = (a.value(0), a.value(1));
            Value::str(fit(text.as_str(), count_of(&limit)))
        }),
        _ => return None,
    })
}
