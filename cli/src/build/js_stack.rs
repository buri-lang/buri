//! A JavaScript program's stack: as deep as a native `main`'s 64 MiB
//! (`cli/runtime/memory.rs`'s `BURI_RT_STACK_USABLE`), where engines default to
//! about 1 MiB. An engine runs on its main thread, which the OS sizes from the
//! soft `RLIMIT_STACK`, so each start raises that and tells the engine to use it.

use std::process::Command;
use std::sync::OnceLock;

/// The stack a native `main` gets.
const USABLE: u64 = 64 << 20;

/// The headroom left below the engine's limit, as a native stack's guard.
const GUARD: u64 = 1 << 20;

/// The stack `bun` gets out of `usable`. Its executable fixes its main
/// thread's stack on macOS at 18 MiB, whatever the soft limit, so there it
/// gets no more than that less its guard.
#[cfg(target_os = "macos")]
fn bun(usable: u64) -> u64 {
    usable.min(17 << 20)
}
#[cfg(not(target_os = "macos"))]
fn bun(usable: u64) -> u64 {
    usable
}

/// `command`, which starts the engine `program`, told to use the stack.
pub fn engine<'c>(command: &'c mut Command, program: &str) -> &'c mut Command {
    let usable = raise().min(USABLE + GUARD).saturating_sub(GUARD);
    let name = std::path::Path::new(program)
        .file_name()
        .map_or_else(Default::default, |n| n.to_string_lossy());
    if name.starts_with("node") {
        command.arg(format!("--stack-size={}", usable >> 10));
    }
    if name.starts_with("bun") {
        command.env("BUN_JSC_maxPerThreadStackUsage", bun(usable).to_string());
    }
    command
}

/// Raises this process's soft stack limit to the native stack and its guard,
/// once, for every process it starts from now on; answers the soft limit.
pub fn raise() -> u64 {
    static RAISED: OnceLock<u64> = OnceLock::new();
    *RAISED.get_or_init(|| {
        let mut limit = Limit {
            soft: u64::MAX,
            hard: u64::MAX,
        };
        // SAFETY: both write or read the one `Limit` they are handed.
        unsafe {
            getrlimit(STACK, &raw mut limit);
            limit.soft = limit.soft.max((USABLE + GUARD).min(limit.hard));
            setrlimit(STACK, &raw const limit);
            getrlimit(STACK, &raw mut limit);
        }
        limit.soft
    })
}

/// `struct rlimit`: `rlim_t` is 64 bits on every host `buri` runs on.
#[repr(C)]
struct Limit {
    soft: u64,
    hard: u64,
}

/// `RLIMIT_STACK`, the same number on macOS and Linux.
const STACK: i32 = 3;

unsafe extern "C" {
    fn getrlimit(resource: i32, limit: *mut Limit) -> i32;
    fn setrlimit(resource: i32, limit: *const Limit) -> i32;
}
