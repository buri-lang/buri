//! The host capabilities: one native entry per `$host_*` in `backend/js/runtime.js`.
//!
//! `core/host` exports one zero-sized implementation per effect a platform can
//! grant, and `platform/effect` declares what each of them grants. Every method of
//! every one a *native* platform grants has a counterpart here, named by the
//! rule in `lib.rs` §1: `host.HostFileSystem.readFile` is `buri_rt_host_file_system_read_file`.
//!
//! Five of the implementations have no counterpart *here*, and not one of them
//! is an omission. `HostUi` and `HostWatch` drive a document, and a native
//! binary has none, so those two have no native counterpart anywhere. The other
//! three are implemented natively and elsewhere in this crate, divided by what
//! they need rather than by what they are: `HostTasks` is in `rt.rs`, beside
//! the thread pool `parallel` fans out onto, and `HostListen` and
//! `HostSockets` are in `net.rs` because they are the networking half — a bound
//! listener, an accepted connection, a deadline on every read and every write —
//! so they live with the reactor and the TLS stack, behind feature `net`, where
//! a toolchain built without one refuses the key with a sentence instead of
//! leaving a missing symbol for `cc`. This file is the synchronous world: a
//! syscall, a buffer, and a return.
//!
//! ## Buffering, and why it matches JavaScript
//!
//! Standard output and standard error are both buffered, and both are flushed
//! together, which is precisely what `$host` does (`runtime.js:1224-1234`). It
//! is not only a speed decision: the interleaving a program observes between
//! the two streams is part of what a golden test captures, and two backends
//! that buffered differently would need two sets of expected output.
//!
//! `writeBytes` flushes the text buffer before writing octets, for the same
//! reason `$host_HostStdout_writeBytes` does — "the two orderings a program can
//! see are the one it wrote".
//!
//! **A buffer is not a delay.** What it batches is a *run of consecutive
//! prints*: the moment the program waits for anything outside itself — an
//! `accept`, a sleep, a mailbox with no room, a read of standard input — what
//! it has printed is already on the descriptor, whether that descriptor is a
//! terminal or a pipe. [`about_to_block`] is the rule and the three places it
//! is kept, and a server's "listening on …" line is what it is for.
//!
//! ## Errors
//!
//! `IoError`'s variants, in declaration order in `platform/effect`, are the
//! integers this file returns: `NotFound` 0, `PermissionDenied` 1, `ReadOnly` 2,
//! `AlreadyExists` 3, `NotADirectory` 4, `CrossDevice` 5, `Other(Str)` 6.
//! `NetError`'s are in `http.rs`. [`crate::BURI_OK`] is the success arm.
//!
//! The one place the two backends' *text* differs is `Other(Str)`: node spells
//! a stray errno `"ENOENT: no such file or directory, open 'x'"` and Rust
//! spells it `"No such file or directory (os error 2)"`. The five named
//! variants — which is every error a Buri program can match on — agree exactly,
//! and a program that matches `Other` and compares its string is reading an
//! operating system's diagnostic, not a language's.

use crate::BURI_OK;
use crate::rng;
use crate::sync::{Condvar, Mutex};
use crate::value::{BuriList, BuriStr, list_of_bytes, list_of_headers, list_of_strs, str_of};
use std::io::{BufRead, Read, Seek, Write};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicPtr, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

unsafe extern "C" {
    fn malloc(size: usize) -> *mut core::ffi::c_void;
    fn free(ptr: *mut core::ffi::c_void);
    fn write(fd: i32, buf: *const core::ffi::c_void, len: usize) -> isize;
    #[cfg(target_os = "macos")]
    fn __error() -> *mut i32;
    #[cfg(target_os = "linux")]
    fn __errno_location() -> *mut i32;
}

fn last_errno() -> i32 {
    #[cfg(target_os = "macos")]
    // SAFETY: `__error` returns a valid pointer to this thread's `errno`.
    unsafe {
        *__error()
    }
    #[cfg(target_os = "linux")]
    // SAFETY: `__errno_location` returns a valid pointer to this thread's `errno`.
    unsafe {
        *__errno_location()
    }
}

/// Write `bytes` to `fd`, retrying `EINTR`. Returns `0` on success or raw `errno`.
fn write_fd(fd: i32, bytes: &[u8]) -> i32 {
    const EINTR: i32 = 4;
    let mut off = 0usize;
    while off < bytes.len() {
        // SAFETY: `off < bytes.len()`, so `bytes.as_ptr().add(off)` is valid for `bytes.len() - off`.
        let n = unsafe {
            write(
                fd,
                bytes.as_ptr().add(off).cast::<core::ffi::c_void>(),
                bytes.len().wrapping_sub(off),
            )
        };
        if n > 0 {
            off = off.wrapping_add(n as usize);
        } else if n == 0 {
            return 32; // EPIPE
        } else {
            let err = last_errno();
            if err == EINTR {
                continue;
            }
            return if err == 0 { 5 } else { err };
        }
    }
    0
}

fn io_error_from_errno(errno: i32) -> i32 {
    match errno {
        2 => 0,      // ENOENT -> NotFound
        1 | 13 => 1, // EPERM | EACCES -> PermissionDenied
        30 => 2,     // EROFS -> ReadOnlyFilesystem
        17 => 3,     // EEXIST -> AlreadyExists
        20 => 4,     // ENOTDIR -> NotADirectory
        18 => 5,     // EXDEV -> CrossesDevices
        _ => 6,      // Other
    }
}

/// Minimal malloc-backed byte buffer so stdout/stderr buffering never pulls
/// `alloc::raw_vec::handle_error` -> `rust_oom` -> `std::backtrace_rs`.
struct RawBuf {
    ptr: *mut u8,
    len: usize,
    cap: usize,
}

// SAFETY: `RawBuf` uniquely owns its malloc allocation.
unsafe impl Send for RawBuf {}

impl RawBuf {
    const fn new() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    fn as_slice(&self) -> &[u8] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            // SAFETY: `self.ptr` owns `self.len <= self.cap` initialized bytes.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn capacity(&self) -> usize {
        self.cap
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn with_capacity(cap: usize) -> Self {
        if cap == 0 {
            return Self::new();
        }
        // SAFETY: `malloc` returns a valid allocation of `cap` bytes or null.
        let ptr = unsafe { malloc(cap) }.cast::<u8>();
        if ptr.is_null() {
            crate::abort::buri_rt_abort_oom(cap as u64);
        }
        if crate::allocator::valgrind::freshening() {
            crate::allocator::valgrind::fresh(ptr, cap);
        }
        Self { ptr, len: 0, cap }
    }

    fn extend_from_slice(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        debug_assert!(self.cap.wrapping_sub(self.len) >= bytes.len());
        // SAFETY: caller ensured capacity for `self.len + bytes.len()`.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.ptr.add(self.len), bytes.len());
        }
        self.len = self.len.wrapping_add(bytes.len());
    }

    fn push(&mut self, byte: u8) {
        debug_assert!(self.len < self.cap);
        // SAFETY: caller ensured capacity for at least one more byte.
        unsafe {
            *self.ptr.add(self.len) = byte;
        }
        self.len = self.len.wrapping_add(1);
    }
}

impl Drop for RawBuf {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` came from `malloc`.
            unsafe { free(self.ptr.cast()) };
            self.ptr = std::ptr::null_mut();
            self.len = 0;
            self.cap = 0;
        }
    }
}

/// Bytes buffered before a flush happens on its own. `$host` flushes after 64
/// pushed strings; a byte count is the same idea against a runtime that has
/// bytes rather than strings.
const FLUSH_AT: usize = 8 * 1024;

static OUT: Stream = Stream::new();
static ERR: Stream = Stream::new();

/// A stream's buffered bytes, and the turns its flushes write in.
///
/// A flush takes the bytes and a turn, then writes holding no lock: an exit
/// waits for a thread holding one (`sync::close`), and a write to a pipe
/// nobody reads never ends. Turns keep two flushes' bytes in order, and the
/// lock taken after each write orders the next one's for helgrind.
struct Stream {
    queued: Mutex<Queued>,
    turn: Condvar,
    /// The thread holding `queued`, or zero. A fault inside a critical
    /// section reads the bytes through `shown` instead (`flush_in_handler`).
    holder: AtomicUsize,
    /// `queued.bytes` as of its last change, which never names freed memory.
    shown: AtomicPtr<u8>,
    shown_len: AtomicUsize,
}

struct Queued {
    bytes: RawBuf,
    /// Turns handed out.
    taken: u64,
    /// Turns whose write is done.
    written: u64,
}

impl Stream {
    const fn new() -> Stream {
        Stream {
            queued: Mutex::new(Queued {
                bytes: RawBuf::new(),
                taken: 0,
                written: 0,
            }),
            turn: Condvar::new(),
            holder: AtomicUsize::new(0),
            shown: AtomicPtr::new(std::ptr::null_mut()),
            shown_len: AtomicUsize::new(0),
        }
    }

    /// Lock `queued`, noting this thread as its holder.
    fn hold(&self) -> crate::sync::MutexGuard<'_, Queued> {
        let queued = lock(&self.queued);
        self.holder.store(crate::overflow::thread_id(), Relaxed);
        queued
    }

    /// Unlock what [`Stream::hold`] locked.
    fn release(&self, queued: crate::sync::MutexGuard<'_, Queued>) {
        self.holder.store(0, Relaxed);
        drop(queued);
    }

    /// Note `bytes` as what `queued` holds now.
    fn publish(&self, bytes: &[u8]) {
        self.shown.store(bytes.as_ptr().cast_mut(), Relaxed);
        self.shown_len.store(bytes.len(), Relaxed);
    }
}
static RAW_ARGC: AtomicI32 = AtomicI32::new(0);
static RAW_ARGV: AtomicPtr<*const u8> = AtomicPtr::new(std::ptr::null_mut());
static ARGS_SET: AtomicBool = AtomicBool::new(false);

/// The first stream failure nobody has been told about yet, as a raw `errno`
/// (`0` means no failure).
///
/// Output is buffered, so the write a program *calls* and the write the
/// platform *performs* are two different moments: `println` fills a buffer, and
/// only a full buffer — or the exit path — reaches the descriptor. A failure
/// discovered then belongs to some earlier print, and the honest thing a
/// buffered stream can promise is that it reaches the next caller rather than
/// being dropped. So the failure is held here and answered by the next write,
/// which is what makes `Result<(), IoError>` a claim the runtime can keep.
///
/// First rather than last: a closed pipe fails every write after the first, and
/// the one worth reporting is the one that says what went wrong before the
/// program was writing into nothing.
static PENDING: AtomicI32 = AtomicI32::new(0);

/// Lock, recovering from poisoning.
///
/// The language has no threads, so a poisoned lock means a panic already
/// happened inside this runtime. Recovering the buffer is strictly better than
/// failing a second time on top of the first — in particular it is what lets an
/// abort still flush what the program had printed.
fn lock<T>(m: &Mutex<T>) -> crate::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

// ---------------------------------------------------------------------------
// Startup
// ---------------------------------------------------------------------------

/// Record `argc`/`argv`, install the panic hook, and ignore `SIGPIPE`. `lib.rs` §6.
///
/// The generated `main` calls this as its first statement. It is not required —
/// `env.arguments(ctx)` falls back to `std::env` — but it is preferred, because
/// `std::env::args` in a **staticlib** reaches the argument vector through a
/// platform startup hook (`.init_array` on Linux, `_NSGetArgv` on macOS) whose
/// survival across a `--gc-sections` link is not something this runtime should
/// have an opinion about. Being handed the vector removes the question.
///
/// # Safety
/// `argv` must be an array of `argc` NUL-terminated pointers, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_argv_init(argc: i32, argv: *const *const u8) {
    no_pointer_prefetch();
    // `main`'s thread is a place Buri code runs, which an actor wait has to
    // count to know when nothing else can answer it (`rt.rs`).
    #[cfg(feature = "net")]
    crate::rt::enrol();
    ignore_sigpipe();
    crate::overflow::arm();

    if !argv.is_null() && argc > 0 {
        RAW_ARGC.store(argc, Relaxed);
        RAW_ARGV.store(argv.cast_mut(), Relaxed);
        ARGS_SET.store(true, Release);
    }
}

/// Sets `PSTATE.DIT` on the calling thread. On an M3 or later Mac that also
/// turns off the prefetcher that follows pointers it finds in loaded data,
/// which cost the string programs up to 19%.
///
/// A new thread starts with the bit clear, so every thread that runs Buri code
/// calls this: the main thread here, and each scheduler thread in `rt.rs`.
pub(crate) fn no_pointer_prefetch() {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if has_dit() {
        // SAFETY: the CPU has FEAT_DIT, and the bit changes timing, not results.
        unsafe { std::arch::asm!("msr dit, #1", options(nomem, nostack, preserves_flags)) };
    }
}

/// Whether the CPU has FEAT_DIT; without it `msr dit` is an illegal instruction.
/// Asked of `sysctl` once. Zero means not asked yet, so the static is `__bss`.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn has_dit() -> bool {
    use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
    const NO: u8 = 1;
    const YES: u8 = 2;
    static ANSWER: AtomicU8 = AtomicU8::new(0);
    match ANSWER.load(Relaxed) {
        NO => false,
        YES => true,
        _ => {
            unsafe extern "C" {
                fn sysctlbyname(
                    name: *const std::ffi::c_char,
                    oldp: *mut std::ffi::c_void,
                    oldlenp: *mut usize,
                    newp: *mut std::ffi::c_void,
                    newlen: usize,
                ) -> i32;
            }
            let mut value: i32 = 0;
            let mut len = size_of::<i32>();
            // SAFETY: a NUL-terminated name, and `value` holds the `len` bytes asked for.
            let rc = unsafe {
                sysctlbyname(
                    c"hw.optional.arm.FEAT_DIT".as_ptr(),
                    (&raw mut value).cast(),
                    &raw mut len,
                    std::ptr::null_mut(),
                    0,
                )
            };
            let yes = rc == 0 && value == 1;
            ANSWER.store(if yes { YES } else { NO }, Relaxed);
            yes
        }
    }
}

/// Whether the calling thread has `PSTATE.DIT` set. Only asked when [`has_dit`].
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn dit_is_set() -> bool {
    let dit: u64;
    // SAFETY: a read of the calling thread's own state, on a CPU with FEAT_DIT.
    unsafe {
        std::arch::asm!("mrs {}, dit", out(reg) dit, options(nomem, nostack, preserves_flags))
    };
    dit != 0
}

/// A write to a closed pipe or socket fails with `EPIPE` rather than ending the
/// process, so `io.println` answers `.Err(.Other(""))` and the program decides,
/// as it does on JavaScript.
///
/// A child still starts with the default: `std::process::Command` restores it
/// between fork and exec, as every Unix tool expects.
fn ignore_sigpipe() {
    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    // The same numbers on Linux and macOS.
    const SIGPIPE: i32 = 13;
    const SIG_IGN: usize = 1;
    // SAFETY: setting a disposition, with no handler of ours to run.
    unsafe { signal(SIGPIPE, SIG_IGN) };
}

// ---------------------------------------------------------------------------
// Output
// ---------------------------------------------------------------------------

/// Write both buffers through, output first. `lib.rs` §6: the generated entry
/// point calls this before every return path, and the abort paths call it for
/// themselves.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_flush() {
    write_out(&OUT, 1);
    write_out(&ERR, 2);
}

/// Write `stream`'s bytes through, after every flush before this one.
fn write_out(stream: &Stream, fd: i32) {
    let mut queued = stream.hold();
    if queued.bytes.is_empty() && queued.taken == queued.written {
        stream.release(queued);
        return;
    }
    stream.publish(&[]);
    let mut bytes = std::mem::replace(&mut queued.bytes, RawBuf::new());
    let turn = queued.taken;
    queued.taken = turn.wrapping_add(1);
    stream.holder.store(0, Relaxed);
    while queued.written != turn {
        queued = match stream.turn.wait(queued) {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
    }
    drop(queued);
    if !bytes.is_empty() {
        #[cfg(all(test, feature = "valgrind"))]
        crate::sync::BLOCKING.store(true, std::sync::atomic::Ordering::SeqCst);
        note_errno(write_fd(fd, bytes.as_slice()));
        bytes.clear();
    }
    let mut queued = stream.hold();
    queued.written = turn.wrapping_add(1);
    // Hands the allocation back, unless a print has since made another.
    if queued.bytes.is_empty() {
        queued.bytes = bytes;
        stream.publish(queued.bytes.as_slice());
    }
    stream.release(queued);
    stream.turn.notify_all();
}

/// Write what both streams hold, from the stack-exhaustion handler.
///
/// It must not wait on a lock the faulting thread holds, so it takes each
/// lock without blocking. When the faulting thread is its holder, it writes
/// the published bytes. When another thread holds it briefly, it waits up to
/// a second for it, then gives up on that stream.
pub(crate) fn flush_in_handler() {
    shown_in_handler(&OUT, 1);
    shown_in_handler(&ERR, 2);
}

fn shown_in_handler(stream: &Stream, fd: i32) {
    use std::sync::TryLockError;
    for _ in 0..1000 {
        let queued = match stream.queued.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                if stream.holder.load(Relaxed) == crate::overflow::thread_id() {
                    let at = stream.shown.load(Relaxed);
                    let len = stream.shown_len.load(Relaxed);
                    if !at.is_null() {
                        // SAFETY: `publish` names live bytes at every call this
                        // thread can have faulted in.
                        crate::overflow::write_all(fd, unsafe {
                            std::slice::from_raw_parts(at, len)
                        });
                    }
                    return;
                }
                crate::overflow::nap();
                continue;
            }
        };
        crate::overflow::write_all(fd, queued.bytes.as_slice());
        // The process ends: nothing else may print now.
        crate::sync::keep_to_the_exit(queued);
        return;
    }
}

/// `main` answered `.Ok(())`, or answered nothing: the timers it left pending
/// fire as they come due, and then what was printed goes out. The entry point
/// calls this on its success arm in place of [`buri_rt_flush`], so a `main`
/// that answered `.Err` ends without waiting for them (`rt.rs`'s timers).
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_main_returned() {
    #[cfg(feature = "net")]
    crate::rt::settle();
    buri_rt_flush();
}

/// Deliver what has been printed, because the caller is about to wait.
///
/// **The rule**: a line a program printed has reached the descriptor before
/// that program blocks — an `accept`, a sleep, a mailbox with no room, a read
/// of standard input, a child it is waiting for — and it has reached it whether
/// standard output is a terminal or a pipe. So [`FLUSH_AT`] batches a *run of
/// consecutive prints* and nothing else, which is what makes a server's
/// "listening on …" line readable in a redirected log while the server is
/// still listening rather than only once it has stopped.
///
/// It is deliberately not a flush per line. A print still only fills a buffer;
/// the syscall happens at the edge of a wait, where one more syscall costs
/// nothing against the wait it precedes, so a program that prints in bulk
/// writes the same few large blocks it always did.
///
/// The waits themselves are in three places: [`crate::rt::park_on`], which is
/// the door every suspension in this runtime goes through, is where most of
/// them call this; the entries below that block on a descriptor rather than on
/// the reactor call it for themselves; and a runtime built without `net` has no
/// reactor, so `Clock::sleepMilliseconds` calls it on that arm too.
pub fn about_to_block() {
    buri_rt_flush();
    // And the blocks left to the process's end go back before the wait.
    crate::memory::late_resume_here();
    // So do the cache's, if it holds more than a loop needs.
    crate::memory::cache_trim_here();
    // A wait is also where pages the program stopped using go back, however
    // recently they went into the pool: no allocation ticks the pool's clock
    // while the program waits. Not in a test build, where the pool isn't the
    // global allocator's.
    #[cfg(not(test))]
    crate::allocator::trim();
}

/// Remember a stream failure for the next writer to answer with. The first one
/// wins; see [`PENDING`].
fn note_errno(errno: i32) {
    if errno == 0 {
        return;
    }
    let _ = PENDING.compare_exchange(0, errno, Relaxed, Relaxed);
}

/// The `Result` arm this write answers, and the point at which a held failure
/// stops being held.
///
/// **The variant and not the sentence**, which is `lib.rs` §2.1's message shape
/// declined for exactly these five entries. The pointer it would take is an
/// address *into the caller's destination*, so a function that prints would
/// stop being able to keep its `Result` in registers — `native/llvm.rs`'s
/// `a_hot_function_has_no_allocas` is what measures that, and printing is the
/// path it is measuring. What is given up is the text on an unclassified stream
/// failure: an `EPIPE` is `.Other("")` here and `.Other("EPIPE: …")` on the
/// JavaScript backend, while `PermissionDenied`, `ReadOnly` and the rest are the
/// variant they always were. A print's actionable half is which failure it was;
/// `FileSystem` keeps its message because `ENOTEMPTY` and `EISDIR` have no variant at
/// all, and `backend/runtime_table.rs`'s `Ret::ResMsg` is where the two are
/// told apart.
fn reported() -> i32 {
    let taken = PENDING.swap(0, Relaxed);
    if taken == 0 {
        BURI_OK
    } else {
        io_error_from_errno(taken)
    }
}

fn push(stream: &Stream, bytes: &[u8], newline: bool) {
    let mut queued = stream.hold();
    let buf = &mut queued.bytes;
    let need = bytes.len().saturating_add(usize::from(newline));
    // Grown by hand, so the published bytes stay valid until the copy is.
    if buf.capacity().wrapping_sub(buf.len()) < need {
        let wanted = buf.len().saturating_add(need);
        let mut grown = RawBuf::with_capacity(wanted.max(buf.capacity().saturating_mul(2)));
        grown.extend_from_slice(buf.as_slice());
        stream.publish(grown.as_slice());
        drop(std::mem::replace(buf, grown));
    }
    buf.extend_from_slice(bytes);
    if newline {
        buf.push(b'\n');
    }
    let full = buf.len() >= FLUSH_AT;
    stream.publish(buf.as_slice());
    stream.release(queued);
    if full {
        buri_rt_flush();
    }
}

/// Borrow a `Str` argument's bytes. `lib.rs` §2 rule 1 flattens it to three
/// parameters, and `base` is unused because §3 says a parameter is borrowed —
/// the caller's reference keeps the bytes alive for the whole call.
///
/// # Safety
/// `ptr` must be readable for the byte length in `len`, or null with a zero
/// length.
pub(crate) unsafe fn view<'a>(ptr: *const u8, len: u64) -> &'a [u8] {
    let n = (len & crate::value::BURI_RT_STR_LEN_MASK) as usize;
    if ptr.is_null() || n == 0 {
        return &[];
    }
    // SAFETY: the caller promises `n` readable bytes at `ptr`.
    unsafe { std::slice::from_raw_parts(ptr, n) }
}

/// # Safety
/// `ptr`/`len` must describe a live `Str` view.
pub unsafe fn text(ptr: *const u8, len: u64) -> String {
    // SAFETY: forwarded.
    String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned()
}

/// The four buffered text writers, which differ only in stream and newline.
///
/// Each answers `Result<(), IoError>` — `Ret::Res` with **both** out-pointers
/// omitted: `()` occupies no bytes, and these five are the entries
/// `backend/runtime_table.rs` deliberately does not give the message shape to
/// ([`reported`] says why). So the C signature is the `Str` view and an `i32`
/// discriminant, and nothing else. The value it answers is whatever [`PENDING`]
/// holds: a write that only filled a buffer has nothing to report, and one that
/// triggered a flush reports what the flush found.
macro_rules! writer {
    ($name:ident, $buffer:ident, $newline:expr) => {
        /// # Safety
        /// The three view parameters must describe a live `Str`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(_base: *mut u8, ptr: *const u8, len: u64) -> i32 {
            // SAFETY: forwarded to the caller.
            push(&$buffer, unsafe { view(ptr, len) }, $newline);
            reported()
        }
    };
}

writer!(buri_rt_host_stdout_print, OUT, false);
writer!(buri_rt_host_stdout_println, OUT, true);
writer!(buri_rt_host_stderr_eprint, ERR, false);
writer!(buri_rt_host_stderr_eprintln, ERR, true);

/// `Stdout::writeBytes` — octets, written through unchanged.
///
/// The buffered text stream is flushed first, so the two orderings a program
/// can see are the one it wrote.
///
/// Unbuffered, so unlike the four above this one answers its *own* failure
/// rather than a held one — and reports a held one first, because that failure
/// is older.
///
/// # Safety
/// `ptr` must be readable for `len` bytes, or null with `len == 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_stdout_write_bytes(ptr: *const u8, len: u64) -> i32 {
    buri_rt_flush();
    if !ptr.is_null() && len != 0 {
        // SAFETY: the caller promises `len` readable bytes.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        note_errno(write_fd(1, bytes));
    }
    reported()
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// `Stdin::readLine` — `.Some(line)` or `.None` at end of input.
///
/// One line is read, up to its newline, and no further, so a program answers
/// each line of a conversation before the other side has finished speaking,
/// as `$host_HostStdin_readLine` does on JavaScript. What is left when the
/// input ends is a last line without a newline, and nothing left is `.None`.
/// The line goes through the same buffer `readBytes` reads, so the two can be
/// mixed.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_stdin_read_line(out: *mut BuriStr) -> i32 {
    // [`about_to_block`]'s rule: a prompt is printed before the answer to it is
    // waited for, which is the whole of what a prompt is.
    about_to_block();
    let mut raw = Vec::new();
    #[cfg(all(test, feature = "valgrind"))]
    crate::sync::BLOCKING.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = std::io::stdin().lock().read_until(b'\n', &mut raw);
    if raw.is_empty() {
        return 0;
    }
    if raw.last() == Some(&b'\n') {
        raw.pop();
    }
    let value = str_of(&String::from_utf8_lossy(&raw));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) };
    BURI_OK
}

/// `Stdin::readBytes` — exactly `n` octets, or fewer at end of input, and
/// `.None` when there were none at all.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_stdin_read_bytes(n: i64, out: *mut BuriList) -> i32 {
    if n <= 0 {
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out.write(list_of_bytes(&[])) };
        return BURI_OK;
    }
    // [`about_to_block`]'s rule, for `read_line`'s reason: this is the
    // operation a request/response protocol over a pipe waits in.
    about_to_block();
    let mut buf = vec![0_u8; n as usize];
    let mut got = 0_usize;
    let stream = std::io::stdin();
    let mut stream = stream.lock();
    while got < buf.len() {
        // `read` on a pipe returns what is available rather than what was
        // asked for, so this loops.
        match stream.read(buf.get_mut(got..).unwrap_or(&mut [])) {
            Ok(0) => break,
            Ok(k) => got = got.saturating_add(k),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if got == 0 {
        return 0;
    }
    let value = list_of_bytes(buf.get(..got).unwrap_or(&[]));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) };
    BURI_OK
}

// ---------------------------------------------------------------------------
// Filesystem
// ---------------------------------------------------------------------------

/// `IoError`'s variant index, and the `Other(Str)` payload where there is one.
fn io_error(e: &std::io::Error) -> (i32, String) {
    match e.kind() {
        std::io::ErrorKind::NotFound => (0, String::new()),
        std::io::ErrorKind::PermissionDenied => (1, String::new()),
        std::io::ErrorKind::ReadOnlyFilesystem => (2, String::new()),
        std::io::ErrorKind::AlreadyExists => (3, String::new()),
        std::io::ErrorKind::NotADirectory => (4, String::new()),
        std::io::ErrorKind::CrossesDevices => (5, String::new()),
        _ => (6, e.to_string()),
    }
}

/// Write the error arm and return its tag.
///
/// This is `lib.rs` §2.1's **message** shape, and it is the whole of the
/// runtime's side of it: the tag names a variant of `IoError`, and the `Str` is
/// what `.Other` carries — empty for the six variants that carry nothing, which
/// is what the shape asks of an entry whose discriminant names a payload-less
/// one. The caller has zeroed those bytes already
/// (`backend/runtime_native.rs`'s `error_message_offset`), so the empty write
/// is a restatement rather than a requirement; what matters is that a
/// classified failure never leaves a message from a previous call behind.
///
/// # Safety
/// `out_err` must be writable and aligned for a [`BuriStr`].
pub(crate) unsafe fn fail(e: &std::io::Error, out_err: *mut BuriStr) -> i32 {
    let (tag, message) = io_error(e);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out_err.write(str_of(&message)) };
    tag
}

/// `FileSystem::readFile` — `Result<Str, IoError>`.
///
/// Invalid UTF-8 becomes U+FFFD rather than an error, because
/// `readFileSync(p, "utf8")` does the same and a `Str` that could hold invalid
/// UTF-8 would make `chars()` fallible on both backends.
///
/// # Safety
/// The path must be a live `Str` view; both out-pointers writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_read_file(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_ok: *mut BuriStr,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    match std::fs::read(&path) {
        Ok(bytes) => {
            let value = str_of(&String::from_utf8_lossy(&bytes));
            // SAFETY: the caller promises a writable destination.
            unsafe { out_ok.write(value) };
            BURI_OK
        }
        // SAFETY: as above.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::writeFile` — `Result<(), IoError>`.
///
/// # Safety
/// Both `Str` views must be live; `out_err` writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_write_file(
    _pbase: *mut u8,
    pptr: *const u8,
    plen: u64,
    _bbase: *mut u8,
    bptr: *const u8,
    blen: u64,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(pptr, plen) };
    // SAFETY: forwarded.
    let body = unsafe { view(bptr, blen) };
    match std::fs::write(&path, body) {
        Ok(()) => BURI_OK,
        // SAFETY: the caller promises a writable destination.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::fileExists` — `Bool`, and never an error: an unreadable parent
/// directory answers `false`, as `existsSync` does.
///
/// # Safety
/// The path must be a live `Str` view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_file_exists(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
) -> u8 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    u8::from(std::path::Path::new(&path).exists())
}

/// `FileSystem::readDir` — `Result<[Str], IoError>`, of entry *names*.
///
/// Names rather than paths, and in the order the operating system reports them,
/// because that is what `readdirSync` returns. Sorting here would be a
/// divergence from the JavaScript backend rather than a determinism win: both
/// backends call the same `readdir` on the same filesystem.
///
/// # Safety
/// The path must be a live `Str` view; both out-pointers writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_read_dir(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_ok: *mut BuriList,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    let entries = match std::fs::read_dir(&path) {
        Ok(entries) => entries,
        // SAFETY: the caller promises a writable destination.
        Err(e) => return unsafe { fail(&e, out_err) },
    };
    let mut names = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => names.push(entry.file_name().to_string_lossy().into_owned()),
            // SAFETY: as above.
            Err(e) => return unsafe { fail(&e, out_err) },
        }
    }
    let value = list_of_strs(&names);
    // SAFETY: the caller promises a writable destination.
    unsafe { out_ok.write(value) };
    BURI_OK
}

/// `FileSystem::readFileBytes` — `Result<[U8], IoError>`, the octets unchanged.
///
/// The difference from [`buri_rt_host_file_system_read_file`] is the decoding step it
/// does not do: a file that is not text comes back as it is on disk.
///
/// # Safety
/// The path must be a live `Str` view; both out-pointers writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_read_file_bytes(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_ok: *mut BuriList,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    match std::fs::read(&path) {
        Ok(bytes) => {
            let value = list_of_bytes(&bytes);
            // SAFETY: the caller promises a writable destination.
            unsafe { out_ok.write(value) };
            BURI_OK
        }
        // SAFETY: as above.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::writeFileBytes` — `Result<(), IoError>`. Truncates, or creates.
///
/// # Safety
/// The path must be a live `Str` view and `bptr`/`blen` a readable range;
/// `out_err` writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_write_file_bytes(
    _pbase: *mut u8,
    pptr: *const u8,
    plen: u64,
    bptr: *const u8,
    blen: u64,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(pptr, plen) };
    // SAFETY: forwarded.
    let body = unsafe { view(bptr, blen) };
    match std::fs::write(&path, body) {
        Ok(()) => BURI_OK,
        // SAFETY: the caller promises a writable destination.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::appendFile` — `Result<(), IoError>`. Creates the file when it is absent.
///
/// `O_APPEND`, so the position is taken and the octets written as one
/// operation: two writers appending to one log interleave records rather than
/// overwriting each other's. `appendFileSync` opens with the same flag.
///
/// # Safety
/// As [`buri_rt_host_file_system_write_file_bytes`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_append_file(
    _pbase: *mut u8,
    pptr: *const u8,
    plen: u64,
    bptr: *const u8,
    blen: u64,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(pptr, plen) };
    // SAFETY: forwarded.
    let body = unsafe { view(bptr, blen) };
    let opened = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path);
    let mut file = match opened {
        Ok(file) => file,
        // SAFETY: the caller promises a writable destination.
        Err(e) => return unsafe { fail(&e, out_err) },
    };
    match file.write_all(body) {
        Ok(()) => BURI_OK,
        // SAFETY: as above.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::renameFile` — `Result<(), IoError>`, replacing `to` atomically.
///
/// `rename(2)`, whose atomicity is the whole reason "write a temporary, then
/// rename it over the real one" is a crash-safe checkpoint. Across two
/// filesystems there is no such operation and the kernel says `EXDEV`, which
/// [`io_error`] names `CrossDevice` rather than folding into `Other`.
///
/// # Safety
/// Both paths must be live `Str` views; `out_err` writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_rename_file(
    _fbase: *mut u8,
    fptr: *const u8,
    flen: u64,
    _tbase: *mut u8,
    tptr: *const u8,
    tlen: u64,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let (from, to) = unsafe { (text(fptr, flen), text(tptr, tlen)) };
    match std::fs::rename(&from, &to) {
        Ok(()) => BURI_OK,
        // SAFETY: the caller promises a writable destination.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::removeFile` — `Result<(), IoError>`. `.Err(.NotFound)` where the path
/// names nothing, which is what `unlink(2)` and `unlinkSync` both answer.
///
/// # Safety
/// The path must be a live `Str` view; `out_err` writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_remove_file(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    match std::fs::remove_file(&path) {
        Ok(()) => BURI_OK,
        // SAFETY: the caller promises a writable destination.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::removeDir` — `Result<(), IoError>`, and the directory must be **empty**.
///
/// `rmdir(2)`, which is what `core/fs`'s `removeDir` promises and the whole of
/// what it promises: a directory that still holds something is `ENOTEMPTY`,
/// which [`io_error`] has no classified variant for and so reports as
/// `.Other(message)` carrying the platform's own sentence. A path naming a file
/// is `ENOTDIR`, which it does name — `.NotADirectory` — and a path naming
/// nothing is `.NotFound`.
///
/// Not `remove_dir_all`, deliberately: there is no recursive form on either
/// backend, and `core/fs` carries the argument.
///
/// # Safety
/// The path must be a live `Str` view; `out_err` writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_remove_dir(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    match std::fs::remove_dir(&path) {
        Ok(()) => BURI_OK,
        // SAFETY: the caller promises a writable destination.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::makeDir` — `Result<(), IoError>`, parents included.
///
/// An existing directory is `.Ok`, and a path already naming a file is
/// `.Err(.AlreadyExists)` — the same three answers `mkdirSync(p, {recursive:
/// true})` gives.
///
/// # Safety
/// The path must be a live `Str` view; `out_err` writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_make_dir(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    match std::fs::create_dir_all(&path) {
        Ok(()) => BURI_OK,
        // SAFETY: the caller promises a writable destination.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::syncFile` — `Result<(), IoError>`, the commit point.
///
/// `File::sync_all`, which is `fsync(2)` on Linux and **`fcntl(F_FULLFSYNC)`**
/// on macOS — so the native backend waits for the drive's own cache there,
/// which node's `fsyncSync` does not. `core/fs`'s module header is where that
/// difference is stated for a program that has to choose.
///
/// Opened read-only: `fsync(2)` needs no write access, and a directory — whose
/// entry is what makes a preceding rename durable — cannot be opened for
/// writing at all.
///
/// # Safety
/// The path must be a live `Str` view; `out_err` writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_sync_file(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        // SAFETY: the caller promises a writable destination.
        Err(e) => return unsafe { fail(&e, out_err) },
    };
    match file.sync_all() {
        Ok(()) => BURI_OK,
        // SAFETY: as above.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `Metadata` — `struct { kind: EntryKind, size: Int, modified: Instant }`.
///
/// `EntryKind` is four variants with no payload, which `middle/layout.rs` gives
/// a bare `i8` tag: the value *is* the index. `Instant` is a one-field struct
/// over an `I64`, so it is the eight bytes and no wrapper. `size` therefore
/// starts at offset 8, which is `#[repr(C)]`'s padding rule and the value
/// model's alignment rule agreeing — the same arrangement `net.rs`'s
/// `BuriRequest` has.
#[repr(C)]
pub struct BuriMetadata {
    kind: i8,
    /// Zeros: Buri code reads every byte of a list element, padding too
    /// (`stencil/glue.rs`'s `unless_spare`).
    pad: [u8; 7],
    size: i64,
    modified: i64,
}

/// A `Metadata` for a filesystem with no clock behind it — `testing.rs`'s.
///
/// Here rather than there so the layout has one definition: two transcriptions
/// of one struct is one of them being wrong.
pub(crate) fn metadata_of(kind: i8, size: i64) -> BuriMetadata {
    BuriMetadata {
        kind,
        pad: [0; 7],
        size,
        modified: 0,
    }
}

/// What a `std::fs::Metadata` is, as `EntryKind`'s variant index.
///
/// A link is asked about first, because a link to a directory answers `true` to
/// both — and this is `symlink_metadata`, so a link is a link and never what it
/// points at.
fn entry_kind(m: &std::fs::Metadata) -> i8 {
    if m.file_type().is_symlink() {
        2
    } else if m.is_dir() {
        1
    } else if m.is_file() {
        0
    } else {
        3
    }
}

/// Milliseconds since the epoch, saturating at both ends.
///
/// A file whose timestamp is before 1970 — a restored archive, a clock that was
/// wrong — answers a negative number rather than failing, and one the platform
/// will not report answers 0. Neither is worth an `IoError` a caller would have
/// to match on to read a directory.
fn modified_millis(m: &std::fs::Metadata) -> i64 {
    let Ok(at) = m.modified() else { return 0 };
    match at.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_millis())
            .unwrap_or(i64::MAX)
            .saturating_neg(),
    }
}

/// `FileSystem::metadata` — `Result<Metadata, IoError>`.
///
/// `symlink_metadata` and not `metadata`: a link is `.Symlink` rather than
/// whatever it points at, which is what makes `EntryKind` worth having and what
/// keeps `core/fs`'s `walk` out of a loop.
///
/// # Safety
/// The path must be a live `Str` view; both out-pointers writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_metadata(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_ok: *mut BuriMetadata,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    match std::fs::symlink_metadata(&path) {
        Ok(m) => {
            let value = BuriMetadata {
                kind: entry_kind(&m),
                pad: [0; 7],
                size: i64::try_from(m.len()).unwrap_or(i64::MAX),
                modified: modified_millis(&m),
            };
            // SAFETY: the caller promises a writable destination.
            unsafe { out_ok.write(value) };
            BURI_OK
        }
        // SAFETY: as above.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::readRange` — `Result<[U8], IoError>`, a window of the file.
///
/// One `pread` rather than a read of the whole file, so the head of a large
/// file costs the head. An offset past the end is the empty list, which is what
/// a read at end of file is; a negative offset or count is the one failure this
/// produces that the platform would not.
///
/// # Safety
/// The path must be a live `Str` view; both out-pointers writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_read_range(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    at: i64,
    count: i64,
    out_ok: *mut BuriList,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    if at < 0 || count < 0 {
        // SAFETY: the caller promises a writable destination.
        unsafe { out_err.write(str_of("a negative offset or count")) };
        return 6;
    }
    let mut file = match std::fs::File::open(&path) {
        Ok(file) => file,
        // SAFETY: as above.
        Err(e) => return unsafe { fail(&e, out_err) },
    };
    if let Err(e) = file.seek(std::io::SeekFrom::Start(at as u64)) {
        // SAFETY: as above.
        return unsafe { fail(&e, out_err) };
    }
    let mut body = Vec::new();
    if let Err(e) = file.take(count as u64).read_to_end(&mut body) {
        // SAFETY: as above.
        return unsafe { fail(&e, out_err) };
    }
    let value = list_of_bytes(&body);
    // SAFETY: the caller promises a writable destination.
    unsafe { out_ok.write(value) };
    BURI_OK
}

/// `FileSystem::realPath` — `Result<Str, IoError>`, every link and every `..` resolved.
///
/// Every component has to exist, which is `realpath(3)`'s own rule and the
/// reason `core/path` cannot answer this: `a/../b` and `b` are two files where
/// `a` is a link, and only the filesystem knows.
///
/// # Safety
/// The path must be a live `Str` view; both out-pointers writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_real_path(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_ok: *mut BuriStr,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let path = unsafe { text(ptr, len) };
    match std::fs::canonicalize(&path) {
        Ok(resolved) => {
            let value = str_of(&resolved.to_string_lossy());
            // SAFETY: the caller promises a writable destination.
            unsafe { out_ok.write(value) };
            BURI_OK
        }
        // SAFETY: as above.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

/// `FileSystem::copyFile` — `Result<(), IoError>`, contents over `to`.
///
/// **Not atomic**, which is the difference from [`buri_rt_host_file_system_rename_file`]:
/// a reader of the destination can see half of it. Contents only — permissions,
/// ownership and timestamps are not carried over, so the two backends promise
/// the same thing, and `std::fs::copy`'s permission copy is the one place they
/// would otherwise differ from node's.
///
/// # Safety
/// Both paths must be live `Str` views; `out_err` writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_file_system_copy_file(
    _fbase: *mut u8,
    fptr: *const u8,
    flen: u64,
    _tbase: *mut u8,
    tptr: *const u8,
    tlen: u64,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let (from, to) = unsafe { (text(fptr, flen), text(tptr, tlen)) };
    let body = match std::fs::read(&from) {
        Ok(body) => body,
        // SAFETY: the caller promises a writable destination.
        Err(e) => return unsafe { fail(&e, out_err) },
    };
    match std::fs::write(&to, body) {
        Ok(()) => BURI_OK,
        // SAFETY: as above.
        Err(e) => unsafe { fail(&e, out_err) },
    }
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

/// One `[Header]` element, as it is laid out in the spine.
///
/// `Header` is `struct { name: Str, value: Str }`, and the value model lays a
/// struct out as its fields back to back — so an element of a `[Header]` is two
/// `BuriStr`s and the stride is 48. Declared here rather than inferred at the
/// cast site so the shape has a name a reader can check against the Buri
/// declaration.
#[repr(C)]
struct BuriHeader {
    name: BuriStr,
    value: BuriStr,
}

/// The name/value pairs of a `[Header]` argument.
///
/// # Safety
/// `ptr` must be the payload of a live `[Header]` of `len` elements, or null
/// with `len == 0`.
pub unsafe fn headers(ptr: *const u8, len: u64) -> Vec<(String, String)> {
    if ptr.is_null() || len == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len as usize {
        // SAFETY: the caller promises `len` elements at `ptr`, and the stride
        // is the one the layout gives `Header`.
        let element = unsafe { &*ptr.cast::<BuriHeader>().add(i) };
        // SAFETY: an element of a live list holds live `Str` views.
        out.push(unsafe {
            (
                element.name.as_str().into_owned(),
                element.value.as_str().into_owned(),
            )
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Clock, randomness, environment, process
// ---------------------------------------------------------------------------

/// `Clock::nowMilliseconds` — milliseconds since the Unix epoch, as `Date.now()` is.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_clock_now_milliseconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `Clock::sleepMilliseconds`. A negative or zero duration returns immediately.
///
/// **A suspension point** (`rt.rs` §2): with the `net` feature the wait is the
/// reactor's timer wheel rather than the thread, so the thread is idle and
/// the processor is free. Without the feature there is no reactor and this is
/// `thread::sleep`, which is what it has always been.
///
/// The two are distinguishable, and `Tasks.parallel` is what distinguishes
/// them: two steps that each sleep here finish in one sleep's time rather than
/// two. Until G3 that was because the sleeping thread gave the *run baton* to
/// the other one; there is no baton now, and the answer is simpler — they are
/// two threads, and both of them are asleep. Outside a fan-out the sleeping
/// thread is still the only one there is, and the two answer the same nothing
/// after the same wait.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_clock_sleep_milliseconds(millis: i64) {
    if millis > 0 {
        let duration = std::time::Duration::from_millis(millis as u64);
        // [`about_to_block`]'s rule. With `net` this is `park_on`'s call and
        // this one is redundant; without it there is no `park_on` to make it.
        about_to_block();
        // The sleep is built *inside* the future, not handed to `park_on`
        // ready-made: `tokio::time::sleep` registers with the timer driver
        // where it is constructed, and this thread is in no runtime context
        // until `park_on` enters one.
        #[cfg(feature = "net")]
        crate::rt::park_on(async move { tokio::time::sleep(duration).await });
        #[cfg(not(feature = "net"))]
        std::thread::sleep(duration);
    }
}

/// `Clock::monotonicNanoseconds` — nanoseconds off a clock that only goes
/// forward.
///
/// The zero is this process's first reading of it, which is the whole of what
/// the effect promises: the number means nothing on its own and only a
/// difference of two of them does. `std::time::Instant` has no epoch to hand
/// out, so the baseline is taken once here and every reading is measured from
/// it.
///
/// It saturates at `i64::MAX`, which is 292 years of nanoseconds. Nothing is
/// going to reach it, and a wrap would make a later reading smaller than an
/// earlier one — the one thing this must never do.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_clock_monotonic_nanoseconds() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    i64::try_from(start.elapsed().as_nanos()).unwrap_or(i64::MAX)
}

/// `Random::nextInt` — uniform in `lo ..< hi`.
///
/// An empty range aborts with `random range is empty`, byte for byte what
/// `runtime.js:1418` says, and pinned by `cli/tests/crash/random_range_empty`
/// and `random_range_inverted`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_random_next_int(lo: i64, hi: i64) -> i64 {
    if hi <= lo {
        crate::buri_rt_abort_random_range();
    }
    rng::int_in(lo, hi)
}

/// `Random::nextFloat` — uniform in `[0, 1)`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_random_next_float() -> f64 {
    rng::float()
}

/// `Environment::variable` — `.Some(value)` or `.None`.
///
/// # Safety
/// The name must be a live `Str` view; `out` writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_environment_variable(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let name = unsafe { text(ptr, len) };
    let Some(value) = std::env::var_os(&name) else {
        return 0;
    };
    let value = str_of(&value.to_string_lossy());
    // SAFETY: the caller promises a writable destination.
    unsafe { out.write(value) };
    BURI_OK
}

/// `Environment::arguments` — the program's own arguments, without its name.
///
/// From [`buri_rt_argv_init`] where the entry point supplied them, and from
/// `std::env` where it did not.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
/// Encode raw OS bytes as a [`BuriStr`], substituting U+FFFD for invalid UTF-8
/// without going through `String::from_utf8_lossy` (`RawVec`).
fn str_from_lossy_bytes(bytes: &[u8]) -> BuriStr {
    if bytes.is_empty() {
        return BuriStr::empty();
    }
    if std::str::from_utf8(bytes).is_ok() {
        return BuriStr::copy_from(bytes);
    }
    let mut total = 0usize;
    for chunk in bytes.utf8_chunks() {
        total = total.saturating_add(chunk.valid().len());
        if !chunk.invalid().is_empty() {
            total = total.saturating_add(3);
        }
    }
    let block = crate::memory::buri_rt_alloc(total as u64);
    let mut at = 0usize;
    for chunk in bytes.utf8_chunks() {
        let v = chunk.valid().as_bytes();
        if !v.is_empty() {
            // SAFETY: `at + v.len() <= total`, freshly allocated `block`.
            unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), block.add(at), v.len()) };
            at = at.saturating_add(v.len());
        }
        if !chunk.invalid().is_empty() {
            const FFFD: [u8; 3] = [0xEF, 0xBF, 0xBD];
            // SAFETY: `at + 3 <= total`, freshly allocated `block`.
            unsafe { std::ptr::copy_nonoverlapping(FFFD.as_ptr(), block.add(at), 3) };
            at = at.saturating_add(3);
        }
    }
    BuriStr {
        base: block,
        ptr: block,
        len: total as u64,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_environment_arguments(out: *mut BuriList) {
    let value = if ARGS_SET.load(Acquire) {
        let argc = RAW_ARGC.load(Relaxed);
        let argv = RAW_ARGV.load(Relaxed).cast_const();
        let mut count = 0usize;
        if !argv.is_null() && argc > 0 {
            let mut skipped_program = false;
            for i in 0..argc as isize {
                // SAFETY: `buri_rt_argv_init` received `argc` readable pointers at `argv`.
                let p = unsafe { *argv.offset(i) };
                if p.is_null() {
                    continue;
                }
                if !skipped_program {
                    skipped_program = true;
                    continue;
                }
                count = count.saturating_add(1);
            }
        }
        if count == 0 {
            BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            }
        } else {
            let stride = size_of::<BuriStr>();
            let block = crate::memory::buri_rt_alloc((count.saturating_mul(stride)) as u64);
            let mut at = 0usize;
            let mut skipped_program = false;
            for i in 0..argc as isize {
                // SAFETY: `buri_rt_argv_init` received `argc` readable pointers at `argv`.
                let p = unsafe { *argv.offset(i) };
                if p.is_null() {
                    continue;
                }
                if !skipped_program {
                    skipped_program = true;
                    continue;
                }
                // SAFETY: each non-null entry in `argv` is a NUL-terminated C string.
                let bytes = unsafe { std::ffi::CStr::from_ptr(p.cast()) }.to_bytes();
                let item = str_from_lossy_bytes(bytes);
                // SAFETY: `at < count`, inside `block`, 16-byte aligned.
                unsafe {
                    block
                        .add(at.saturating_mul(stride))
                        .cast::<BuriStr>()
                        .write(item)
                };
                at = at.saturating_add(1);
            }
            BuriList {
                ptr: block,
                len: count as u64,
            }
        }
    } else {
        #[cfg(test)]
        {
            let args: Vec<String> = std::env::args_os()
                .skip(1)
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            list_of_strs(&args)
        }
        #[cfg(not(test))]
        {
            BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            }
        }
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `Environment::currentDirectory` — where the process is, as text.
///
/// A directory that has been removed under the process answers the empty
/// string rather than failing: `core/env` promises a `Path`, `path.of` turns
/// the empty string into `.`, and a program that cannot read its own directory
/// has a `.` that means the same thing.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_environment_current_directory(out: *mut BuriStr) {
    let at = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let value = str_of(&at);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `Environment::allVariables` — every variable, as `(name, value)` pairs.
///
/// `[(Str, Str)]` is `[Header]`'s layout — two `Str`s back to back — so
/// [`list_of_headers`] builds it, and the name says `Header` because that is
/// the shape rather than the type.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_environment_all_variables(out: *mut BuriList) {
    let pairs: Vec<(String, String)> = std::env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let value = list_of_headers(&pairs);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `Environment::operatingSystemName` — the lower-case short name.
///
/// `std::env::consts::OS`'s words, with the one that differs from node's
/// mapped: rust says `macos` and node says `darwin`, and `core/env` documents
/// `macos`. The other two this toolchain builds for already agree.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_environment_operating_system_name(out: *mut BuriStr) {
    let value = str_of(std::env::consts::OS);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `Output` — `struct { code: Int, stdout: [U8], stderr: [U8] }`.
///
/// `BuriMetadata`'s arrangement: a struct is its fields back to back, so this
/// is an `i64` and two 16-byte lists.
#[repr(C)]
pub struct BuriOutput {
    code: i64,
    stdout: BuriList,
    stderr: BuriList,
}

/// `Spawn::spawnProcess` — `Result<Output, IoError>`.
///
/// Four flat arguments rather than a `Command`, which `core/proc`'s
/// `effect Spawn` argues: `plan` is the program, then the working directory —
/// empty for this process's own — then the arguments, and `environment` is name
/// and value alternating, used only when `replaces` says so.
///
/// **Both streams are drained while the child runs.** `std::process::Child`'s
/// `wait_with_output` does exactly that, which is what keeps a child writing
/// more than a pipe holds from deadlocking — the same promise the JavaScript
/// half keeps by listening on both `data` events.
///
/// A child killed by a signal reports `128 + signal`, which is the number a
/// shell reports and the number node's half computes from the signal's name.
///
/// # Safety
/// Every view must be live: the two `[Str]` lists as `(ptr, len)`, and the
/// `[U8]` input. Both out-pointers writable and aligned.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn buri_rt_host_spawn_process(
    pptr: *const u8,
    plen: u64,
    eptr: *const u8,
    elen: u64,
    replaces: u8,
    iptr: *const u8,
    ilen: u64,
    out_ok: *mut BuriOutput,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded.
    let plan = unsafe { strs(pptr, plen) };
    // SAFETY: forwarded.
    let variables = unsafe { strs(eptr, elen) };
    // SAFETY: forwarded.
    let input = unsafe { view(iptr, ilen) }.to_vec();

    let mut command = match command_of(&plan, &variables, replaces != 0, true) {
        Ok(command) => command,
        // SAFETY: the caller promises a writable destination.
        Err(e) => return unsafe { fail(&e, out_err) },
    };
    command.stdin(std::process::Stdio::piped());

    // [`about_to_block`]'s rule: `run` does not answer until the child has, so
    // whatever this program said about the child is said before it waits.
    about_to_block();
    let mut child = match command.spawn() {
        Ok(child) => child,
        // SAFETY: the caller promises a writable destination.
        Err(e) => return unsafe { fail(&e, out_err) },
    };
    // **The input goes down its own thread.** `wait_with_output` is what drains
    // the child's two streams, and a pipe holds about 64 kilobytes: a program
    // that wrote the whole input first would stop as soon as the child had
    // written that much back, with each side waiting for the other to read.
    // `core/process`'s `run` promises both streams are read while the child
    // runs, and this is what keeps the promise.
    //
    // A child that never reads its input closes the pipe, and writing into a
    // closed pipe is that child's choice rather than a failure of the run — so
    // the write is dropped and the exit code is the answer.
    let feeding = child.stdin.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let _ = pipe.write_all(&input);
            // Dropping the pipe closes it, which is the child's end of input.
        })
    });
    let done = match child.wait_with_output() {
        Ok(done) => done,
        // SAFETY: as above.
        Err(e) => {
            if let Some(handle) = feeding {
                let _ = handle.join();
            }
            return unsafe { fail(&e, out_err) };
        }
    };
    if let Some(handle) = feeding {
        // The child has gone, so the writer is finished or holding a pipe
        // nobody reads: either way the join is immediate.
        let _ = handle.join();
    }
    let value = BuriOutput {
        code: exit_code(&done.status),
        stdout: list_of_bytes(&done.stdout),
        stderr: list_of_bytes(&done.stderr),
    };
    // SAFETY: the caller promises a writable destination.
    unsafe { out_ok.write(value) };
    BURI_OK
}

/// A `Command` out of `effect Spawn`'s encoding: `plan` is the program, the
/// working directory, the standard output file and the standard error file,
/// each empty for none, then the arguments.
///
/// A stream with no file is piped where `capture` says so, for `run`, and
/// inherited otherwise, for `start`. A file is created or truncated here, so a
/// file that cannot be opened is the error, before anything runs. Standard
/// input is the caller's.
pub(crate) fn command_of(
    plan: &[String],
    variables: &[String],
    replaces: bool,
    capture: bool,
) -> std::io::Result<std::process::Command> {
    let field = |i: usize| plan.get(i).map_or("", String::as_str);
    let mut command = std::process::Command::new(field(0));
    command.args(plan.iter().skip(4));
    if !field(1).is_empty() {
        command.current_dir(field(1));
    }
    if replaces {
        command.env_clear();
        for pair in variables.as_chunks::<2>().0 {
            command.env(&pair[0], &pair[1]);
        }
    }
    let stream = |at: &str| -> std::io::Result<std::process::Stdio> {
        Ok(if !at.is_empty() {
            std::fs::File::create(at)?.into()
        } else if capture {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::inherit()
        })
    };
    // One file for both is opened once, so the two streams share an offset
    // rather than writing over each other.
    if !field(2).is_empty() && field(2) == field(3) {
        let file = std::fs::File::create(field(2))?;
        command.stderr(file.try_clone()?).stdout(file);
    } else {
        command.stdout(stream(field(2))?).stderr(stream(field(3))?);
    }
    Ok(command)
}

/// The status a shell would report: the code, or `128 + signal`.
fn exit_code(status: &std::process::ExitStatus) -> i64 {
    if let Some(code) = status.code() {
        return i64::from(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        i64::from(status.signal().unwrap_or(0)).saturating_add(128)
    }
    #[cfg(not(unix))]
    {
        128
    }
}

/// The strings of a `[Str]` argument.
///
/// # Safety
/// `ptr` must be the payload of a live `[Str]` of `len` elements, or null with
/// `len == 0`.
pub(crate) unsafe fn strs(ptr: *const u8, len: u64) -> Vec<String> {
    if ptr.is_null() || len == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len as usize {
        // SAFETY: the caller promises `len` elements at `ptr`, and the stride
        // is the one the layout gives a `Str`.
        let element = unsafe { &*ptr.cast::<BuriStr>().add(i) };
        // SAFETY: an element of a live list holds a live `Str` view.
        out.push(unsafe { element.as_str().into_owned() });
    }
    out
}

/// `Process::exitWith`. Flushes first, and does not return.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_process_exit_with(code: i64) -> ! {
    // A program that chose where to stop is entitled to be holding values, so
    // the test-mode exit audit stays quiet (`memory.rs`'s heap-check section).
    crate::memory::quiet_heap_audit();
    buri_rt_flush();
    crate::sync::close();
    std::process::exit(code as i32)
}
