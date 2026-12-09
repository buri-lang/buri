//! Why a run took the slower of two ways to a program: a dev build on macOS
//! arm64 that lld linked rather than `buri` writing it (`build/direct.rs`), or
//! debug suites that linked runners rather than loading into the test host
//! (`build/test_host.rs`). `buri build --verbose`, and `buri test --verbose`
//! or `--explain`, print it.

use std::sync::{Mutex, PoisonError};

/// The slower way a run took.
pub enum Way {
    /// A link to be written directly that went to lld.
    Linked,
    /// Debug suites that linked runners.
    Runners,
}

/// The first reason of each [`Way`].
static SAID: Mutex<Said> = Mutex::new(Said {
    linked: None,
    runners: None,
});

struct Said {
    linked: Option<String>,
    runners: Option<String>,
}

/// Notes that a run took `way`, and why. Only the first reason of each is
/// kept.
pub fn note(way: Way, why: &str) {
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    let (slot, line) = match way {
        Way::Linked => (&mut said.linked, format!("not linked directly: {why}")),
        Way::Runners => (
            &mut said.runners,
            format!("test runners were linked rather than loaded into the test host: {why}"),
        ),
    };
    slot.get_or_insert(line);
}

/// A line for each way this run took, with why.
pub fn said() -> Vec<String> {
    let said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    [&said.linked, &said.runners]
        .into_iter()
        .flatten()
        .cloned()
        .collect()
}
