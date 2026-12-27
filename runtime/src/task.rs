//! Tasks and channels. A task is a thread with its own values; a message is a copy.

use crate::code::{self, Panic, call_value, panic};
use crate::effect::Effect;
use crate::native::{Native, native};
use crate::operations::type_named;
use crate::system::duration;
use crate::value::{Data, Portable, Shared, TypeId, Value};
use std::any::Any;
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// The stack of each thread of a program, also the main thread, so a recursion that works in `main`
/// works in a task. The system gives memory only for used pages.
pub const STACK: usize = 256 << 20;

#[derive(Default)]
struct Channel {
    queue: Mutex<Queue>,
    changed: Condvar,
}

#[derive(Default)]
struct Queue {
    values: VecDeque<Portable>,
    is_closed: bool,
}

impl Shared for Channel {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn name(&self) -> &'static str {
        "channel"
    }

    fn type_id(&self) -> TypeId {
        type_named("std::task", "Channel")
    }
}

struct Task {
    /// `None` after `join`.
    thread: Mutex<Option<JoinHandle<Portable>>>,
}

impl Shared for Task {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn name(&self) -> &'static str {
        "task"
    }

    fn type_id(&self) -> TypeId {
        type_named("std::task", "Task")
    }
}

pub(crate) fn shared<T: 'static>(value: &Value) -> &T {
    match value.data() {
        Some(Data::Shared(shared)) => shared.as_any().downcast_ref(),
        _ => None,
    }
    .expect("the type checker allows only this type here")
}

/// No code panics while it holds a lock, so a lock is never poisoned.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("the lock is not poisoned")
}

fn send(channel: &Channel, value: &Value) {
    let copy = value.deep_copy();
    let mut queue = lock(&channel.queue);
    if queue.is_closed {
        drop(queue);
        panic("the channel is closed, so `send` cannot add a value");
    }
    queue.values.push_back(copy);
    channel.changed.notify_one();
}

fn receive(channel: &Channel) -> Option<Value> {
    let mut queue = lock(&channel.queue);
    loop {
        if let Some(value) = queue.values.pop_front() {
            return Some(value.into_value());
        }
        if queue.is_closed {
            return None;
        }
        queue = channel.changed.wait(queue).expect("the lock is not poisoned");
    }
}

/// Waits at most this time. The outer `Option` is `None` when the time is over.
fn receive_within(channel: &Channel, time: Duration) -> Option<Option<Value>> {
    let is_waiting = |queue: &mut Queue| queue.values.is_empty() && !queue.is_closed;
    let queue = channel.changed.wait_timeout_while(lock(&channel.queue), time, is_waiting);
    let (mut queue, _) = queue.expect("the lock is not poisoned");
    if is_waiting(&mut queue) {
        return None;
    }
    Some(queue.values.pop_front().map(Portable::into_value))
}

fn close(channel: &Channel) {
    lock(&channel.queue).is_closed = true;
    channel.changed.notify_all();
}

fn spawn(work: &Value) -> Value {
    let work = work.deep_copy();
    let run = move || {
        let work = || {
            code::run(STACK - (64 << 10), || {
                let work = work.into_value();
                call_value(&work, []).deep_copy()
            })
        };
        std::panic::catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|payload| {
            // Another task can wait for a message of this one, so `join` can be too late.
            if let Some(panic) = payload.downcast_ref::<Panic>() {
                panic.print();
            }
            std::panic::resume_unwind(payload)
        })
    };
    let builder = std::thread::Builder::new().name("task".into()).stack_size(STACK);
    match builder.spawn(run) {
        Ok(thread) => {
            Value::object(Data::Shared(Arc::new(Task { thread: Mutex::new(Some(thread)) })))
        }
        Err(error) => panic(format!("the system cannot start a task: {error}")),
    }
}

fn join(task: &Task) -> Value {
    let Some(thread) = lock(&task.thread).take() else { panic("the task is already joined") };
    match thread.join() {
        Ok(result) => result.into_value(),
        Err(payload) => match payload.downcast::<Panic>() {
            Ok(panic) => {
                let ty = type_named("std::task", "TaskPanicked");
                let error = Value::record(ty, 0, vec![Value::str(panic.message)]);
                Value::err(error)
            }
            // A bug of the runtime itself is not an error of the program.
            Err(other) => std::panic::resume_unwind(other),
        },
    }
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "spawn" => native!(|a| spawn(&a.value(0))),
        "processor_count" => native!(Effect::Environment, |_| {
            let count = std::thread::available_parallelism().map_or(1, usize::from);
            Value::int(count as i64)
        }),
        "Task::join" => native!(|a| join(shared(&a.value(0)))),
        "Channel::new" => {
            native!(|_| Value::object(Data::Shared(Arc::new(Channel::default()))))
        }
        "Channel::send" => native!(|a| {
            send(shared(&a.value(0)), &a.value(1));
            Value::UNIT
        }),
        "Channel::recv" => native!(|a| Value::option(receive(shared(&a.value(0))))),
        "receive_within" => native!(|a| {
            let time = duration(&a.value(1), "wait");
            Value::option(receive_within(shared(&a.value(0)), time).map(Value::option))
        }),
        "Channel::close" => native!(|a| {
            close(shared(&a.value(0)));
            Value::UNIT
        }),
        _ => return None,
    })
}
