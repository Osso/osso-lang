//! The modules of a program and their parsed sources.

use crate::ast::Module;
use crate::diagnostic::Diagnostic;
use crate::parser::parse;
use foldhash::HashMap;
use osso_runtime::task::STACK;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModuleId(pub u32);

/// The end of the name of a module with tests. No path can name it, so no module can import it.
pub const TEST_SUFFIX: &str = ".test";

/// One source file. `name` is its absolute module path, such as `app::store`.
#[derive(Clone, Debug)]
pub struct Source {
    pub name: String,
    /// Keep the native path for relative includes and source identity.
    pub file: std::path::PathBuf,
    pub text: String,
}

#[derive(Debug)]
pub struct ParsedModule {
    pub source: Source,
    pub tree: Module,
    pub errors: Vec<Diagnostic>,
}

#[derive(Debug)]
pub struct Program {
    /// Sorted by name, so ids do not depend on the order of the files.
    modules: Vec<ParsedModule>,
    by_name: HashMap<String, ModuleId>,
    /// Parallel body checks can ask for locations in the same source file.
    lines: Vec<OnceLock<Vec<u32>>>,
}

impl Program {
    /// Parses all sources in parallel. Module names must be unique.
    pub fn parse(mut sources: Vec<Source>) -> Self {
        sources.sort_by(|a, b| a.name.cmp(&b.name));
        let parsed = map_parallel(&sources, |source| {
            let parsed = parse(&source.text);
            (parsed.module, parsed.errors)
        });
        let modules: Vec<_> = sources
            .into_iter()
            .zip(parsed)
            .map(|(source, (tree, errors))| ParsedModule { source, tree, errors })
            .collect();
        let ids = (0..).map(ModuleId);
        let by_name = modules.iter().map(|module| module.source.name.clone()).zip(ids).collect();
        let lines = modules.iter().map(|_| OnceLock::new()).collect();
        Self { modules, by_name, lines }
    }

    pub fn module(&self, id: ModuleId) -> &ParsedModule {
        &self.modules[id.0 as usize]
    }

    pub(crate) fn line_number(&self, id: ModuleId, offset: u32) -> usize {
        let starts = self.lines[id.0 as usize]
            .get_or_init(|| crate::span::line_starts(&self.module(id).source.text).collect());
        starts.partition_point(|&start| start <= offset)
    }

    pub fn find(&self, name: &str) -> Option<ModuleId> {
        self.by_name.get(name).copied()
    }

    pub fn ids(&self) -> impl Iterator<Item = ModuleId> + use<> {
        (0..self.modules.len() as u32).map(ModuleId)
    }

    /// Whether `from` can use the private items of `module`: the module itself and its tests.
    pub fn sees_private(&self, from: ModuleId, module: ModuleId) -> bool {
        let name = |id| &self.module(id).source.name;
        from == module || name(from).strip_suffix(TEST_SUFFIX) == Some(name(module))
    }

    pub fn importable_modules(&self) -> impl Iterator<Item = ModuleId> {
        self.ids().filter(|&id| !self.module(id).source.name.ends_with(TEST_SUFFIX))
    }

    pub fn importable_names(&self) -> impl Iterator<Item = &str> {
        self.importable_modules().map(|id| self.module(id).source.name.as_str())
    }
}

/// Keep compiler stacks below half the address space, counting the caller.
fn parallelism() -> usize {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: limit is writable and RLIMIT_AS is a valid resource on Linux.
    if unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut limit) } != 0 {
        panic!("cannot read the address space limit: {}", std::io::Error::last_os_error());
    }
    let stacks = limit.rlim_cur as usize / 2 / STACK;
    let cpus = std::thread::available_parallelism().map_or(1, |count| count.get());
    cpus.min(stacks.saturating_sub(1).max(1))
}

/// Applies `work` to every item in parallel and keeps the order.
///
/// The threads have ended when this returns. `osso test` needs that: it copies the process, and a
/// thread that is ending can hold a lock, which nobody would release in the copy.
pub fn map_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = parallelism().min(items.len());
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let run = || {
        let mut local = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else { break local };
            local.push((index, work(item)));
        }
    };
    let mut results = Vec::with_capacity(items.len());
    std::thread::scope(|scope| {
        let start = |_| {
            // Deep code needs deep recursion: a sum of 1000 terms is 1000 levels.
            let thread = std::thread::Builder::new().stack_size(STACK);
            thread.spawn_scoped(scope, run).ok()
        };
        // Under a memory limit, the system refuses some threads. The others do their work.
        let running: Vec<_> = (1..threads).map_while(start).collect();
        results.extend(run());
        // The end of the scope waits only for the closures, `join` for the threads.
        for thread in running {
            let local = thread.join();
            results.extend(local.unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
    });
    results.sort_unstable_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    static ENDED: AtomicUsize = AtomicUsize::new(0);

    /// Its end is a part of the end of a thread, after the closure.
    struct SlowEnd;

    impl Drop for SlowEnd {
        fn drop(&mut self) {
            std::thread::sleep(Duration::from_millis(50));
            ENDED.fetch_add(1, Ordering::SeqCst);
        }
    }

    thread_local!(static END: SlowEnd = const { SlowEnd });

    #[test]
    fn parallel_work_leaves_no_thread_behind() {
        let threads = parallelism().min(4);
        // Each thread waits for the others, so each one gets an item.
        let all = std::sync::Barrier::new(threads);
        let items: Vec<usize> = (0..threads).collect();
        let caller = std::thread::current().id();
        let results = map_parallel(&items, |item| {
            END.with(|_| all.wait());
            (item * 2, std::thread::current().id())
        });
        assert!(results.iter().any(|(_, thread)| *thread == caller));
        assert!(results.iter().map(|(value, _)| *value).eq(items.iter().map(|item| item * 2)));
        assert_eq!(ENDED.load(Ordering::SeqCst), threads - 1);
    }
}
