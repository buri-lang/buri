//! Aborts: the messages, and the exit status.
//!
//! SPEC 6.9 — an abort is a write to standard error and an exit, never an
//! unwind. There is nothing to unwind: the language has no exceptions, which is
//! also why the native backends emit no `.eh_frame` (CODEGEN-STENCIL.md §11).
//!
//! ## Parity with JavaScript
//!
//! VALUE-MODEL.md §12 row 14 says the abort message and the exit status must
//! agree between backends, and `cli/tests/crash/` is where that is pinned: each
//! file's `// CRASH:` line is a substring the process's standard error must
//! contain. Four messages are pinned today and all four are byte-identical
//! here to `runtime.js`:
//!
//! | Message | JavaScript | Corpus |
//! |---|---|---|
//! | `division by zero` | `runtime.js:45` | `{int,i8,u8}_*_by_zero`, four files |
//! | `integer overflow` | `runtime.js`'s `$overflow` | `int_add_overflow`, `i8_negate_overflow` |
//! | `shift out of range` | `runtime.js:925` | `shift_*`, six files |
//! | `random range is empty` | `runtime.js:1418` | `random_range_empty`, `random_range_inverted` |
//!
//! A program that runs out of stack says `stack exhausted`, from the fault
//! handler in `overflow.rs`; the JavaScript backend says the same in place of
//! the engine's own wording. The agreement tests in
//! `cli/tests/native/agreement.rs` pin it.
//!
//! The others below are *not* pinned by the corpus, because the JavaScript
//! backend has no counterpart: a list index out of bounds is unrepresentable
//! there (`list.get` answers `Option`), and an unreachable default arm exists
//! only under `Profile::defensive_aborts`. Their wording is settled here so
//! that it is settled in one place when it does become observable.
//!
//! Every abort writes `abort: `, the message and a single newline, and exits
//! [`ABORT_STATUS`], as `runtime.js`'s `$failed` does. An overflow or a
//! division by zero in the program's own source adds `  at <file>:<line>:<col>`
//! on the next line ([`die_at`]). LLVM code passes the place, and a stencil's
//! is looked up by the address it stopped at (`sites.rs`). Both set an abort
//! apart
//! from `main` answering `.Err(msg)`, which writes the bare message and exits
//! 1: a script can tell a bug from a failure the program handled.
//!
//! ## Inside a test binary
//!
//! An abort is also how a `test` block fails, and it is *every* way one can
//! fail: a failed assertion, a division by zero, an allocation past a budget.
//! So [`die`] is the one place that can attribute a failure to the block it
//! happened in, and it calls [`crate::testing::note_failure`] to do it — one
//! line naming the block, the message, and the values where the assertion had
//! them, which is what `buri test` turns into the same report a JavaScript run
//! prints. Outside a test binary nothing is driving the process and that call
//! is a load and a branch.
//!
//! ## What is missing
//!
//! CODEGEN-STENCIL.md §11 wants an abort to print a stack trace by walking the
//! frame-pointer chain and resolving each return address against a
//! `.buri_symbols` section. No native backend emits that section yet — §9 of
//! that document lists it as a gap — so the walk cannot be written before the
//! thing it reads exists. It is
//! additive when it arrives: it hangs off [`buri_rt_abort`] without changing
//! the message or the status, so nothing pinned above moves.

use crate::host::buri_rt_flush;
use std::io::Write;

/// The status every abort exits with: `EX_SOFTWARE`, which `.Err` never uses.
pub(crate) const ABORT_STATUS: i32 = 70;

/// What an abort's line starts with.
pub(crate) const ABORT_PREFIX: &[u8] = b"abort: ";

/// Write `abort: `, `msg` and a newline to standard error, then exit
/// [`ABORT_STATUS`]. Never returns.
///
/// Buffered standard output is flushed first, so that the last thing a program
/// printed is on the terminal above the reason it stopped — the ordering
/// `$host.flush()` gives on JavaScript (`generate.rs:337`).
///
/// # Safety
/// `msg` must point at `len` readable bytes, or be null with `len == 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_abort(msg: *const u8, len: u64) -> ! {
    let text = if msg.is_null() {
        &[][..]
    } else {
        // SAFETY: the caller promises `len` readable bytes at `msg`.
        unsafe { std::slice::from_raw_parts(msg, len as usize) }
    };
    die(&[text])
}

/// The whole of an abort that is not the message: flush, write, exit.
///
/// One place, which is what lets a native test binary attribute *every* way a
/// `test` block can end other than by returning — a failed assertion, a
/// division by zero, an allocation past a budget — to the block it happened in
/// ([`crate::testing::note_failure`]). Outside a test binary that call is a
/// load and a branch: nothing is driving the process, so there is no record to
/// write.
pub fn die(parts: &[&[u8]]) -> ! {
    // A program that stopped on its own terms is holding whatever it was
    // holding, and the test-mode heap audit has nothing useful to say on top
    // of the reason it stopped (`memory.rs`'s heap-check section).
    crate::memory::quiet_heap_audit();
    buri_rt_flush();
    crate::testing::note_failure(parts);
    let err = std::io::stderr();
    let mut err = err.lock();
    let _ = err.write_all(ABORT_PREFIX);
    for part in parts {
        let _ = err.write_all(part);
    }
    let _ = err.write_all(b"\n");
    let _ = err.flush();
    // Free for a thread finishing a critical section to write to.
    drop(err);
    crate::sync::close();
    std::process::exit(ABORT_STATUS)
}

/// Decimal digits of `n`, into a caller-owned buffer, no allocation.
///
/// An abort must work when the reason for it is that allocation failed, so the
/// message assembly cannot allocate. Twenty digits holds `u64::MAX`.
struct Digits {
    buf: [u8; 20],
    at: usize,
}

impl Digits {
    fn of(mut n: u64) -> Digits {
        let mut d = Digits {
            buf: [b'0'; 20],
            at: 20,
        };
        for (at, slot) in d.buf.iter_mut().enumerate().rev() {
            // `b'0'` is 0x30, so or-ing in a digit is adding it.
            *slot = b'0' | (n % 10) as u8;
            n /= 10;
            d.at = at;
            if n == 0 {
                break;
            }
        }
        d
    }

    fn as_bytes(&self) -> &[u8] {
        self.buf.get(self.at..).unwrap_or(&[])
    }
}

/// `division by zero` — SPEC 6.2, and `$divz` in `runtime.js`.
///
/// It hands its return address to [`div_zero_from`], which names the place a
/// stencil's division was written at: a stencil calls this from inside the
/// division's own code.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_abort_div_zero() -> ! {
    #[cfg(target_arch = "aarch64")]
    core::arch::naked_asm!("mov x0, x30", "b {from}", from = sym div_zero_from);
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "endbr64",
        "mov rdi, [rsp]",
        "jmp {from}",
        from = sym div_zero_from,
    );
}

/// [`buri_rt_abort_div_zero`], called from just before `ret`.
extern "C" fn div_zero_from(ret: usize) -> ! {
    // The call's own last byte, which is inside the division's code even
    // where the call is the last instruction of it.
    match crate::sites::place_of(ret.wrapping_sub(1)) {
        Some(place) => die_at(b"division by zero", place),
        None => die(&[b"division by zero"]),
    }
}

/// An integer overflow a stencil trapped on at `pc`, with the place its
/// operation was written at where the program names one.
pub(crate) fn overflow_at(pc: usize) -> ! {
    match crate::sites::place_of(pc) {
        Some(place) => die_at(b"integer overflow", place),
        None => buri_rt_abort_overflow(),
    }
}

/// `integer overflow` — SPEC 6.2, and `$overflow` in `runtime.js`.
///
/// An integer `+`, `-`, `*`, negation, `abs` or division whose answer is
/// outside its type. The `wrapping*` methods never reach it. LLVM code calls
/// it, and a stencil traps instead (`overflow.rs`'s `on_trap`).
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_abort_overflow() -> ! {
    die(&[b"integer overflow"])
}

/// [`buri_rt_abort_div_zero`], with the place the division was written at.
///
/// # Safety
/// `place` must point at `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_abort_div_zero_at(place: *const u8, len: u64) -> ! {
    // SAFETY: the caller's promise.
    die_at(b"division by zero", unsafe { bytes(place, len) })
}

/// [`buri_rt_abort_overflow`], with the place the operation was written at.
///
/// # Safety
/// `place` must point at `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_abort_overflow_at(place: *const u8, len: u64) -> ! {
    // SAFETY: the caller's promise.
    die_at(b"integer overflow", unsafe { bytes(place, len) })
}

/// `abort: <message>`, then `  at <place>` on the next line: where in the
/// program's own source the abort was raised, as `runtime.js`'s `$failed`
/// writes it.
pub fn die_at(message: &[u8], place: &[u8]) -> ! {
    die(&[message, b"\n  at ", place])
}

/// `len` bytes at `at`, or none for a null `at`.
///
/// # Safety
/// `at` must point at `len` readable bytes, or be null.
unsafe fn bytes<'a>(at: *const u8, len: u64) -> &'a [u8] {
    if at.is_null() {
        &[]
    } else {
        // SAFETY: the caller's promise.
        unsafe { std::slice::from_raw_parts(at, len as usize) }
    }
}

/// `shift out of range` — `runtime.js:925`.
///
/// A shift count that is negative, or at or beyond the operand's width.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_abort_shift() -> ! {
    die(&[b"shift out of range"])
}

/// `random range is empty` — `runtime.js:1418`, for `hi <= lo`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_abort_random_range() -> ! {
    die(&[b"random range is empty"])
}

/// `entropy count is negative` — `Entropy.bytes` asked for fewer than none.
///
/// The same message `$host_HostEntropy_bytes` writes, because the two backends
/// owe a program the same sentence for the same mistake.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_abort_entropy_count() -> ! {
    die(&[b"entropy count is negative"])
}

/// `this platform grants no cryptographic randomness` — the operating system's
/// generator refused.
///
/// **An abort rather than a weaker answer**, which is the whole of the reason
/// this exists as its own exit: every other source of octets in this archive is
/// merely uniform, and substituting one here would be undetectable by anything
/// except an attacker. Two ends of one design — `getrandom` failing on a
/// stripped-down host, and a JavaScript runtime with no `crypto` global —
/// arrive at this same sentence.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_abort_entropy_unavailable() -> ! {
    die(&[b"this platform grants no cryptographic randomness"])
}

/// An arm `exhaustiveness.rs` proved unreachable, reached.
///
/// Emitted only under `Profile::defensive_aborts` (on in debug, off in
/// release), which is the backend's own belt to the checker's braces. Reaching
/// it is a compiler bug and the message says so, because a user cannot act on
/// it.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_abort_unreachable() -> ! {
    die(&[b"internal compiler error: a case the checker proved unreachable was reached"])
}

/// A failed assertion whose values could not be rendered.
///
/// The message is the same sentence `$testing_assert_report` throws, and it is
/// the whole of the report where the two values are missing — which happens
/// only where `middle::derives` declined to generate a `Show` at the type, an
/// opaque one. Every other failed assertion arrives through
/// [`crate::testing::buri_rt_test_fail_compared`] with both values already
/// rendered, and `die`'s record carries them to `buri test`.
///
/// # Safety
/// `kind` must point at `len` readable bytes, or be null with `len == 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_abort_assert(kind: *const u8, len: u64) -> ! {
    let text = if kind.is_null() {
        &[][..]
    } else {
        // SAFETY: the caller promises `len` readable bytes at `kind`.
        unsafe { std::slice::from_raw_parts(kind, len as usize) }
    };
    die(&[b"assert.", text, b" failed"])
}

/// The allocator could not satisfy a request.
///
/// SPEC 10.5 says `Allocator` can fail; `effect.buri:19` gives `allocate` no value to
/// report a failure with; SPEC 6.9 says that combination is an abort.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_abort_oom(bytes: u64) -> ! {
    let n = Digits::of(bytes);
    die(&[
        b"out of memory: could not allocate ",
        n.as_bytes(),
        b" bytes",
    ])
}
