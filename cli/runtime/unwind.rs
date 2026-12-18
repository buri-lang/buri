//! The unwinder's entry points, answered without an unwinder, so a Linux
//! program links none.
//!
//! The runtime is built with `panic = "abort"`, so nothing unwinds. `std` still
//! names the unwinder: its default panic hook walks the stack for a backtrace
//! when `RUST_BACKTRACE` asks for one, and its personality routine reads the
//! unwinder's context. The hook is chosen at run time, so a link keeps both,
//! and on Linux that pulled in the static `libunwind.a`, which brought musl's
//! `printf` and its long-double arithmetic for its own diagnostics: about
//! 60 KiB of every program.
//!
//! These answer as an unwinder with no frames would: a backtrace ends at once,
//! and every query finds nothing. The default hook only runs before
//! `buri_rt_argv_init` replaces it, so no program prints a backtrace either
//! way.
//!
//! Only on Linux with `std` built from source, where `cli/build.rs` sets
//! `buri_rt_no_unwinder`. macOS keeps the system's unwinder, which `libSystem`
//! carries and no program copies. The prebuilt `std` (a toolchain without
//! `rust-src`, or a cross build) unwinds through its own code, so it links the
//! real unwinder.

use std::ffi::{c_int, c_void};

/// `_URC_END_OF_STACK`.
const END_OF_STACK: c_int = 5;

/// Walks no frames.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_Backtrace(
    _trace: Option<extern "C" fn(*mut c_void, *mut c_void) -> c_int>,
    _argument: *mut c_void,
) -> c_int {
    END_OF_STACK
}

/// No frame, so no instruction pointer.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_GetIP(_context: *mut c_void) -> usize {
    0
}

/// No frame, so no instruction pointer.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_GetIPInfo(_context: *mut c_void, _before: *mut c_int) -> usize {
    0
}

/// No frame, so no exception table.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_GetLanguageSpecificData(_context: *mut c_void) -> *mut c_void {
    std::ptr::null_mut()
}

/// No frame, so no function start.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_GetRegionStart(_context: *mut c_void) -> usize {
    0
}

/// No frame, so no data base.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_GetDataRelBase(_context: *mut c_void) -> usize {
    0
}

/// No frame, so no text base.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_GetTextRelBase(_context: *mut c_void) -> usize {
    0
}

/// No frame to set a register in.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_SetGR(_context: *mut c_void, _index: c_int, _value: usize) {}

/// No frame to resume.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_SetIP(_context: *mut c_void, _value: usize) {}
