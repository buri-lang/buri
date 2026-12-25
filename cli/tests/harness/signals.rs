//! Gives every process a test starts the default disposition for each signal
//! it was started ignoring, before `main` runs.
//!
//! A shell starts a background job, `cargo test ... &`, with `SIGINT` and
//! `SIGQUIT` ignored, `nohup` starts one with `SIGHUP` ignored, and an ignored
//! signal stays ignored across `exec`. The test process, every `buri` it runs,
//! and every program and child those start would then shrug the signal off, so
//! a test that sends one waits for an exit that never comes. A result must not
//! depend on how the suite was started.
//!
//! This is the harness's job and not `buri`'s: a person who runs `buri run`
//! from a background job has asked for a program that ignores `SIGINT`, and
//! that is passed through to it.

#![allow(dead_code)]

unsafe extern "C" {
    pub(crate) fn signal(sig: i32, handler: usize) -> usize;
    pub(crate) fn kill(pid: i32, sig: i32) -> i32;
}

pub(crate) const SIGHUP: i32 = 1;
pub(crate) const SIGINT: i32 = 2;
pub(crate) const SIGQUIT: i32 = 3;
const SIGKILL: i32 = 9;
#[cfg(target_os = "macos")]
const SIGSTOP: i32 = 17;
#[cfg(not(target_os = "macos"))]
const SIGSTOP: i32 = 19;
const SIG_DFL: usize = 0;
pub(crate) const SIG_IGN: usize = 1;

#[used]
#[cfg_attr(target_os = "macos", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(target_os = "linux", link_section = ".init_array")]
static AT_START: extern "C" fn() = default_dispositions;

/// Every standard signal: those numbered 1 to 31 on both platforms.
extern "C" fn default_dispositions() {
    for sig in (1..32).filter(|sig| ![SIGKILL, SIGSTOP].contains(sig)) {
        // SAFETY: `signal` before any thread exists. Only an ignored signal
        // changes: anything else gets its own disposition back at once.
        unsafe {
            let was = signal(sig, SIG_DFL);
            if was != SIG_IGN {
                signal(sig, was);
            }
        }
    }
}
