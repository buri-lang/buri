//! Taking back the scratch root from runs that are over.
//!
//! Most scratch is a [`super::Scratch`], which removes itself when it drops.
//! The exception is the native suites' per-process trees — `native-stencil-<pid>`,
//! `backend-agreement-<pid>`, `float-parity-<pid>` and their siblings — which
//! hold a runtime archive and a hundred-odd linked executables, are named for the
//! process so that two overlapping `cargo test` runs cannot share one, and are
//! deleted by nothing. There is no hook to delete them from: a test binary has no
//! teardown, and the reason the trees exist is that a *live* run needs them.
//!
//! So they are collected by the next run instead, which is the one thing that can
//! see them. About 180 MB per full `--test native` run accumulated to 14 GB during
//! two heavy sessions and filled a disk, and a benchmark taken on a full disk is a
//! benchmark of the disk.
//!
//! Two rules keep this from deleting evidence:
//!
//! * **`BURI_KEEP` skips the sweep entirely.** It is the flag that means "leave
//!   the scratch trees behind", and a sweep in the same process would be the
//!   toolchain's own tests arguing with it.
//! * **Age, not ownership.** A tree is taken only when nothing has written to it
//!   for [`STALE`], which no live run can manage. A directory a panicking test
//!   kept therefore survives that run and every run for hours after it, which is
//!   when somebody is reading it — `cli/tests/README.md` states the contract and
//!   this is the bound on it.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

#[path = "kept.rs"]
pub mod kept;

#[path = "js_syntax.rs"]
pub mod js_syntax;

/// How long a scratch tree must have been untouched to be nobody's.
///
/// A full `cargo test -p buri --features backend-llvm` is minutes, and the
/// longest single test is a soaked `BURI_FUZZ_SECONDS` run. Two hours is past
/// every one of those and short enough that a day of repeated native runs does
/// not accumulate a disk's worth.
const STALE: Duration = Duration::from_secs(2 * 60 * 60);

/// A name every process of one test run shares, for what the run shares.
///
/// `cargo nextest` starts a process per test and hands each the same
/// `NEXTEST_RUN_ID`. Under `cargo test` a binary is one process, so its id is
/// the run's.
pub fn run_name() -> String {
    std::env::var("NEXTEST_RUN_ID").unwrap_or_else(|_| std::process::id().to_string())
}

/// What `compute` answers, computed once per test run however many processes
/// ask, in `<name>-<run>` under the scratch root.
///
/// The first process to take the directory's lock computes and leaves the
/// answer beside it; every later one waits for the lock and reads it. A
/// `compute` that panics leaves no answer, so the next process to ask
/// computes again and panics the same way.
pub fn once_per_run(name: &str, compute: impl FnOnce() -> String) -> String {
    once();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", run_name()));
    std::fs::create_dir_all(&dir).unwrap();
    let lock = std::fs::File::options()
        .create(true)
        .append(true)
        .open(dir.join("lock"))
        .unwrap();
    lock.lock().unwrap();
    let answer = dir.join("answer");
    if let Ok(said) = std::fs::read_to_string(&answer) {
        return said;
    }
    let said = compute();
    // Renamed into place, so a process killed while writing leaves no half
    // of an answer for the next one to read.
    let partial = dir.join("answer.partial");
    std::fs::write(&partial, &said).unwrap();
    std::fs::rename(&partial, &answer).unwrap();
    said
}

/// Sweeps once per test binary, whenever it is called.
///
/// Best effort throughout: a tree another process is deleting at the same
/// moment, a permission error, an unreadable root — none of them is this
/// binary's problem, and none of them may fail a test. Idempotent, so a caller
/// can put it in front of every directory it creates without counting.
pub fn once() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(sweep);
}

/// Claims `<tree>/<name>` in this process for the test running on this
/// thread.
///
/// Two tests of one process that build into one directory race: one's
/// `remove_dir_all` takes the other's files mid-link, which showed only
/// under Valgrind's slower runs. The claim makes it fail every time: the
/// first test to ask owns the name, and any other test asking panics. The
/// directories are per process, so tests in two processes never share one.
pub fn claim(tree: &str, name: &str) {
    static CLAIMS: Mutex<BTreeMap<(String, String), String>> = Mutex::new(BTreeMap::new());
    let me = std::thread::current();
    let owner = me
        .name()
        .map_or_else(|| format!("{:?}", me.id()), str::to_owned);
    let other = CLAIMS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry((tree.to_string(), name.to_string()))
        .or_insert_with(|| owner.clone())
        .clone();
    assert!(
        other == owner,
        "`{other}` and `{owner}` both build in `{tree}/{name}`; give each test its own name"
    );
}

/// One test's directory, `<tree>-<pid>/<name>` under the scratch root.
///
/// It goes when the test passes, so a run holds only the running tests' trees.
/// Like a `Scratch`, it stays when the test fails or `BURI_KEEP` is set.
pub struct Owned(PathBuf);

/// A fresh, empty [`Owned`] directory.
pub fn owned(tree: &str, name: &str) -> Owned {
    once();
    claim(tree, name);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("{tree}-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Owned(dir)
}

impl std::ops::Deref for Owned {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Owned {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !std::thread::panicking() && std::env::var_os("BURI_KEEP").is_none() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn sweep() {
    if std::env::var_os("BURI_KEEP").is_some() {
        return;
    }
    sweep_dir(Path::new(env!("CARGO_TARGET_TMPDIR")), STALE);
}

/// [`sweep`] with the root and the bound named, so the rule can be asserted
/// rather than waited out — the shape `actions::claim_runner_after` uses for
/// the same reason.
///
/// Four trees are kept across runs (`kept.rs`), so they are not taken whole.
/// The store of linked programs, the cross-build homes and the kept builds are
/// swept entry by entry, and this binary's runtime archive is left alone,
/// however old it is.
pub(crate) fn sweep_dir(root: &Path, stale: Duration) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let archive = kept::archive_dir_name();
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name == kept::PROGRAMS || name == kept::CROSS_HOMES || name == kept::BUILDS {
            kept::sweep_store(&entry.path(), stale);
            continue;
        }
        if name.to_str() == Some(archive.as_str()) {
            continue;
        }
        // A directory's mtime moves whenever an entry is added to or removed
        // from it, so a run that is still creating cases keeps its own tree
        // fresh. It stops moving when the run ends.
        let abandoned = meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > stale);
        if abandoned {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
