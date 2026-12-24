//! What a function of the runtime uses besides its arguments. A test declares its uses, because its
//! result can change without a change of the program.

use crate::code::panic;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Files,
    Network,
    Clock,
    Processes,
    Environment,
    Input,
    Random,
    /// Functions of the project's Rust libraries, which can do anything.
    Libraries,
}

impl Effect {
    pub const ALL: [Effect; 8] = [
        Effect::Files,
        Effect::Network,
        Effect::Clock,
        Effect::Processes,
        Effect::Environment,
        Effect::Input,
        Effect::Random,
        Effect::Libraries,
    ];

    /// The name in `test "..." uses files`.
    pub fn name(self) -> &'static str {
        match self {
            Effect::Files => "files",
            Effect::Network => "network",
            Effect::Clock => "clock",
            Effect::Processes => "processes",
            Effect::Environment => "environment",
            Effect::Input => "input",
            Effect::Random => "random",
            Effect::Libraries => "libraries",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|effect| effect.name() == name)
    }

    /// Panics in a test that does not declare this use.
    pub(crate) fn require(self) {
        if let Some(allowed) = ALLOWED.get()
            && !allowed.contains(&self)
        {
            let uses: Vec<_> = allowed.iter().chain([&self]).map(|effect| effect.name()).collect();
            panic(format!(
                "the test uses {} and does not declare it; write `test \"...\" uses {} {{ ... }}`",
                self.name(),
                uses.join(", ")
            ));
        }
    }
}

/// Only a test sets this.
static ALLOWED: OnceLock<Vec<Effect>> = OnceLock::new();

/// Forbids all other effects in this process.
pub fn allow_only(effects: Vec<Effect>) {
    assert!(ALLOWED.set(effects).is_ok(), "the effects are already set");
}
