//! `std::random`.

use crate::code::panic;
use crate::effect::Effect;
use crate::native::{Native, native};
use crate::operations::show;
use crate::system::from_bytes;
use crate::value::Value;
use std::io::{Error, ErrorKind};

fn fill(mut buffer: &mut [u8]) {
    while !buffer.is_empty() {
        // SAFETY: the address and the length are those of the buffer.
        let count = unsafe { libc::getrandom(buffer.as_mut_ptr().cast(), buffer.len(), 0) };
        match usize::try_from(count) {
            Ok(count) => buffer = &mut buffer[count..],
            Err(_) => {
                let error = Error::last_os_error();
                if error.kind() != ErrorKind::Interrupted {
                    panic(format!("the system gives no random bytes: {error}"));
                }
            }
        }
    }
}

/// A number below `count`, which is not 0.
fn below(count: u64) -> u64 {
    // The numbers from here on would give the small results a better chance.
    let end = u64::MAX - u64::MAX % count;
    loop {
        let mut bytes = [0; 8];
        fill(&mut bytes);
        let number = u64::from_ne_bytes(bytes);
        if number < end {
            return number % count;
        }
    }
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "data" => native!(Effect::Random, |a| {
            let count = a.value(0);
            // An empty token would be a silent error.
            let Some(size) = count.as_small().and_then(|count| usize::try_from(count).ok()) else {
                panic(format!("{} is not a number of bytes", show(&count)));
            };
            let mut bytes = vec![0; size];
            fill(&mut bytes);
            from_bytes(bytes)
        }),
        "number" => native!(Effect::Random, |a| {
            let range = a.value(0);
            let (Some(start), Some(end)) =
                (range.fields()[0].as_small(), range.fields()[1].as_small())
            else {
                panic(format!("{} is too large for a random number", show(&range)));
            };
            if start >= end {
                panic(format!("{} has no number", show(&range)));
            }
            Value::int(start.wrapping_add(below(end.wrapping_sub(start) as u64) as i64))
        }),
        _ => return None,
    })
}
