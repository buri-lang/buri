//! The unwinder's entry points, answered without an unwinder, so a program
//! links none.
//!
//! The runtime is built with `panic = "abort"`, so nothing unwinds. `std` still
//! names the unwinder: its default panic hook walks the stack for a backtrace
//! when `RUST_BACKTRACE` asks for one, and its personality routine reads the
//! unwinder's context. The hook is chosen at run time, so a link kept both,
//! with the hook's symbol demangler. On Linux that also pulled in the static
//! `libunwind.a`, which brought musl's `printf` and its long-double arithmetic
//! for its own diagnostics. Together they were about 50 KiB of every program
//! on macOS and 60 KiB more on Linux.
//!
//! These answer as an unwinder with no frames would: a backtrace ends at once,
//! and every query finds nothing. Link-time optimization sees that, so the
//! demangler goes too. The default hook only runs before `buri_rt_argv_init`
//! replaces it, so no program prints a backtrace either way.
//!
//! Only with `std` built from source, where `cli/build.rs` and
//! `build/runtime_cross.rs` set `buri_rt_no_unwinder`. The prebuilt `std` (a
//! toolchain without `rust-src`) unwinds through its own code, so it links the
//! real unwinder. A release program exports none of these, so the system's own
//! unwinder on macOS is untouched.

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
