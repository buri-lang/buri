//! `platform/effect/testing` — the test runner's platform, natively — and the
//! runner's own protocol, at the bottom of this file.
//!
//! Two halves of one subject, and the second is the shorter: a native test
//! binary tells `buri test` which block it was in when it aborted, and with
//! what, so that the report a failing suite prints is the same report whichever
//! backend ran it. "The runner's side" below is that side.
//!
//! `host_testing.buri`'s header says why every double carries an `I64` handle
//! rather than its state: a captured stdout and a seeded generator accumulate
//! what a test does to them, Buri has no mutation, and so the state lives on
//! the runner's side and the value in the program names it. On JavaScript "the
//! runner's side" is `runtime.js`'s `$t.h` array (`$handle`/`$slot`); here it
//! is [`TABLE`], and the two are the same design written twice because the
//! *program* is what has to behave identically.
//!
//! ## Why this is in the archive at all
//!
//! `lib.rs` §0 divides the intrinsic surface into what a generated program
//! cannot do for itself and what it can. A handle table is squarely the first:
//! it is mutable process state with a lifetime longer than any expression, and
//! open-coding it in two backends would be two allocators for one array. The
//! `Allocator` counters (`memory.rs`'s `buri_rt_alloc_new_counter`) are the same
//! shape and are already here for the same reason.
//!
//! `alloc()` and `TestAllocator::allocate` are the exception and are deliberately
//! **not** here: `$host_testing_TestAllocator_allocate` answers the byte count it
//! was handed and reads no state at all, so both backends open-code it and the
//! handle names nothing.
//!
//! ## `FileSystem`'s eleven methods, and the divergence that used to be here
//!
//! Most answer a `Result<T, IoError>`, which was the shape neither native
//! backend had a `Ret` for and the reason the original four were held back. It
//! has one now — `lib.rs` §2.1 — and all eleven are here.
//!
//! The slot holds **octets**, not text, so `writeFileBytes` reads back through
//! `readFileBytes` unchanged; and it holds the directories `makeDir` was asked
//! for separately, because a flat map has no empty directory otherwise. Both
//! are `$t.h`'s shape written for a language that has statics, and `runtime.js`
//! stores exactly the same two things.
//!
//! There was one answer this file and `runtime.js` gave differently, and it is
//! worth recording that it is gone rather than leaving a reader to wonder. A
//! suite's `BUILD.buri` could declare `test { data: [...] }`; the JavaScript
//! runner read those files off disk and handed them to the suite as its
//! filesystem, and a linked test binary has no runner to be handed them by — so
//! a declared file read `.Err(.NotFound)` here where `buri test` read its
//! contents. The toolchain hid that by refusing to run such a suite natively at
//! all.
//!
//! The field is gone. A fresh `fs()` is empty on both
//! backends, which is what a package declaring nothing was always specified to
//! get, and a suite that wants a filesystem writes one with
//! `fs().files([...])` — text in the suite, read the same way by both. Nothing
//! in this file can see a `BUILD.buri`, and nothing needs to.
//!
//! ## Ownership
//!
//! `lib.rs` §3, unchanged: every parameter is borrowed and every result is a
//! fresh block with `rc == 1`. A slot **copies** the text it is given rather
//! than keeping the caller's pointer, which is the same sentence as "a runtime
//! function never stores a pointer it was passed".
#![expect(
    clippy::arithmetic_side_effects,
    reason = "the arithmetic here is counters over a test's own recorded calls, replay positions \
              bounded by the number of orders, and offsets inside a script or file body that \
              bounds them"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::Arc;

use crate::BURI_OK;
use crate::sync::Mutex;
use crate::value::{BuriList, BuriStr, list_of_bytes, list_of_headers, list_of_strs, str_of};

/// One live handle's state.
///
/// One table rather than one per implementation, as `$t.h` is one array: a
/// handle is a position in it, and no two implementations ever read each
/// other's, because the Buri type of the value carrying the handle says which
/// one made it.
enum Slot {
    /// `TestStdout` and `TestStderr` — the transcript, as text.
    Text(String),
    /// `TestStdin` — the lines, how many have been read, the octets where it
    /// was built by `bytes` rather than by `lines`, and the reads made through
    /// this handle.
    ///
    /// A stream is lines or octets and never both, and one slot holds either:
    /// a second variant would cost every `readLine` a second arm that answered
    /// the same thing.
    Stdin {
        lines: Vec<String>,
        at: usize,
        bytes: Option<Vec<u8>>,
        calls: Vec<StdinLog>,
    },
    /// The file store — the files, and the directories `makeDir` has been
    /// asked for.
    ///
    /// Sorted by path, so a lookup is one search and everything under a
    /// directory `d` is one run of keys: every one of them starts with `d/`.
    /// Neither order is one a program sees, because `readDir` and `snapshot`
    /// sort by UTF-16 code unit on the way out, as the JavaScript side does.
    ///
    /// **Octets**, not text: `writeFileBytes` must read back through
    /// `readFileBytes` unchanged, and a `String` cannot hold what is not UTF-8.
    /// `readFile` decodes lossily on the way out, which is what a real
    /// filesystem's does. The directories are separate because a flat map has
    /// no empty one otherwise, and `readDir` after `makeDir` has to see one.
    Files { entries: Entries, dirs: Dirs },
    /// `TestClock` — the current instant, in milliseconds.
    Clock(i64),
    /// `TestRandom` — the xorshift32 state.
    Rand(u32),
    /// `TestEnvironment`.
    Env {
        vars: Vec<(String, String)>,
        args: Vec<String>,
    },
    /// `TestSpawn` — the log, and nothing else. The scripted answer stays in
    /// the program, because `IoError::Other` carries a `Str`.
    Spawn {
        calls: Vec<SpawnLog>,
        children: Vec<TestChild>,
        signals: Vec<(i64, i64)>,
    },
    /// `platform/effect/testing`'s `TestFileSystem` — a **view**: the handle of the
    /// [`Slot::Files`] store its files live in, and whether writes through this
    /// view are refused.
    ///
    /// The one shape that names another slot, and it is what makes `readOnly`
    /// a method rather than a wrapper type. An attenuating wrapper holds the
    /// inner value, so a read through it sees whatever that filesystem holds
    /// now; `readOnly` here installs a second view onto the same store and
    /// keeps that property, where a flag inside `Slot::Files` would have forced
    /// either a copy or a builder that edited its receiver.
    ///
    /// `store` is always an index below the view's own, because the store is
    /// installed first — which is what makes reading a view one lookup rather
    /// than a walk.
    ///
    /// `plan` names the [`Slot::Plan`] this view fails through, or `-1` where
    /// nothing has called `faults`. It travels with the view exactly as
    /// `read_only` does — a builder is configuration and not a write — so the
    /// filesystem `fs().faults(p).files(x)` answers fails what `p` names.
    Fs {
        store: i64,
        read_only: bool,
        plan: i64,
        calls: Vec<FsLog>,
    },
    /// `platform/effect/testing`'s `TestNetwork` — its log and the plan it fails through,
    /// and nothing else.
    ///
    /// The one slot that holds no state the double *reads*: a `TestNetwork` carries
    /// its responder as a value, because behaviour is what a runner cannot hold
    /// (`host_testing.buri`'s own documentation), and a log is state, which is
    /// what a runner is for. So the handle names the log and the responder
    /// travels in the program — and so does the plan, for the same reason read
    /// once more: a `NetError` carries a `Str` on two of its variants.
    Net { calls: Vec<NetLog>, plan: i64 },
    /// A fault plan's **promise**: what each of its entries reads like, and
    /// whether anything has fired it.
    ///
    /// The plan itself is a Buri value and stays in the program — an `IoError`
    /// is a value `lib.rs` §2.1 cannot hand back across a row, so matching is
    /// the `Equal` the `Call` records derive and happens there. What is here is the
    /// half a program cannot keep: a `test` block has returned by the time
    /// anyone could ask whether every fault it planned was used, so
    /// [`buri_rt_test_leave`] asks on its behalf.
    ///
    /// `retired` is set when `faults` is called a second time on a chain: that
    /// call replaces the plan, and a promise nothing can keep any more is not
    /// one to report.
    Plan {
        entries: Vec<PlanEntry>,
        retired: bool,
    },
    /// `platform/effect/testing`'s `TestTasks` — the order it schedules its tasks
    /// in, the plan it fails them through, and the tasks that have completed.
    ///
    /// `mode` is program order, one seeded order, or every order; `seed` is the
    /// order's own number, or `-1` for the mode's default. Both are numbers
    /// rather than a Rust enum because they are the numbers that cross:
    /// `host_testing.buri`'s `tasksOrdering` sends them, and one place spelling
    /// the mapping out is one place for the two sides to agree.
    ///
    /// `faults` is the plan itself, which the other two doubles keep in the
    /// program: a task's fault is an index, a count and a sentence, and all
    /// three of those cross, so the matching happens here beside the walk that
    /// needs it. `plan` still names the [`Slot::Plan`] holding the *promise*,
    /// entry for entry with this list.
    Tasks {
        mode: i64,
        seed: i64,
        plan: i64,
        log: Vec<i64>,
        faults: Vec<TaskFault>,
        interleaved: bool,
        replay: Option<Vec<ScheduleEntry>>,
        picker: Option<Arc<PickerClosure>>,
        recorded: Vec<ScheduleEntry>,
        next_task_id: i64,
    },
    /// `platform/effect/testing`'s `TestSockets` — every message pushed through it,
    /// oldest first, and nothing else.
    ///
    /// The sockets are not in here. [`Slot::Socket`] is one apiece, which makes
    /// a socket's number a position in this table and therefore unique across
    /// the process — so a socket one double minted is not one another double
    /// has, and that is what makes two `sockets()` calls two worlds the way two
    /// `fs()` calls are two filesystems.
    Sockets { sent: Vec<SentLog> },
    /// `platform/effect/testing`'s `TestTcp` — the octets a read draws from, how far
    /// through them it has got, which of its streams are still open, and the
    /// log.
    ///
    /// `stream` is the whole of the scripted answer and `taken` is the cursor
    /// into it, which is `Slot::Client`'s `script`/`next` arrangement one layer
    /// down: a TCP stream has no messages in it, so what a test writes down is
    /// bytes and what a read takes is a prefix.
    ///
    /// `open` is the streams this double has minted and not yet been told to
    /// close. A handle outside it is one already closed, which is what
    /// `platform/effect` promises of the real effect and therefore what the double
    /// has to promise too.
    Tcp {
        stream: Vec<u8>,
        taken: usize,
        open: Vec<i64>,
        calls: Vec<TcpLog>,
    },
    /// One socket `TestSockets::open` minted: which double owns it, whether it
    /// is still open, and the close code it was closed with.
    ///
    /// The second slot shape that names another (`Slot::Fs` is the first), and
    /// it points the other way: a view names its store, and a socket names the
    /// double that will record what is pushed on it.
    ///
    /// `closed` is the code `socketClose` was given, so a socket a program
    /// closed reads back the reason the program chose — `net.rs`'s `told`, which
    /// is what makes `socket.close(c, .GoingAway)` reach `onClose` as
    /// `.GoingAway`. `None` while the socket is open.
    Socket {
        owner: i64,
        open: bool,
        closed: Option<i64>,
        /// Present only for wire-backed sockets (`diallingWire` / `acceptingWire`).
        wire: Option<std::sync::Arc<dyn WireSocketOps>>,
    },
    /// `platform/effect/testing`'s `TestWebSocketClient` — the `sockets()` double its
    /// socket belongs to, the messages it will deliver, and how far through them
    /// it has got.
    ///
    /// It mints no sockets of its own, which is why `owner` names somebody
    /// else's double: a program's `socket.send` is recorded by *that* double's
    /// `sent()` and its close shows up in that double's `isOpen`. Reading a
    /// socket and writing on one are two authorities, and this is the two
    /// doubles arranged the same way.
    ///
    /// `socket` is `None` until `connectSocket` mints one, `next` is the
    /// position in `script`, and `gone` is set once the close has been
    /// answered.
    ///
    /// `gone` is a flag rather than a question asked of the socket, because the
    /// two states a reader has to tell apart are "the program closed this and
    /// has not been told yet" and "this socket has been told". Both are a
    /// socket the `sockets()` double will no longer write for, and only the
    /// first of them still owes a `.Closed`.
    Client {
        owner: i64,
        socket: Option<i64>,
        script: Vec<Scripted>,
        next: usize,
        gone: bool,
    },
    /// `TestWebSocketClient` backed by an in-memory `tungstenite` wire
    /// (`sockets().diallingWire(...)`).
    WireClient(std::sync::Arc<dyn WireClientOps>),
}

/// Operations a wire-backed socket (`diallingWire` / `acceptingWire`) exposes
/// to `TestSockets` without pulling `net.rs` or `tungstenite` into
/// `buri-rt-core`.
pub trait WireSocketOps: Send + Sync {
    fn send_text(&self, text: &str);
    fn send_bytes(&self, data: &[u8]);
    fn ping(&self);
    fn close(&self, code: i64, reason: &str);
    fn written_bytes(&self) -> Vec<u8>;
}

/// One frame returned by a wire-backed `TestWebSocketClient::connectReceive`.
pub struct WireFrame {
    pub frame: i8,
    pub text: String,
    pub data: Vec<u8>,
    pub code: i64,
}

/// Operations a wire-backed `TestWebSocketClient` exposes to `connectSocket`,
/// `connectReceive`, and `maskSeed` without pulling `net.rs` into
/// `buri-rt-core`.
pub trait WireClientOps: Send + Sync {
    fn connect(&self, url: &str) -> Result<i64, (i8, String)>;
    fn receive(&self, socket: i64) -> Result<WireFrame, (i8, String)>;
    fn with_mask_seed(&self, seed: i64) -> std::sync::Arc<dyn WireClientOps>;
}

/// Mints a new open wire-backed `Socket` owned by `owner`.
pub fn mint_wire_socket(owner: i64, wire: std::sync::Arc<dyn WireSocketOps>) -> i64 {
    install(Slot::Socket {
        owner,
        open: true,
        closed: None,
        wire: Some(wire),
    })
}

/// Marks a wire-backed `Socket` closed on its `TestSockets` double without
/// re-entering `WireSocketOps::close`.
pub fn close_wire_socket(socket: i64, code: i64) {
    let told = code.clamp(CLOSED_NORMALLY, 4999);
    with(socket, (), |slot| {
        if let Slot::Socket { open, closed, .. } = slot {
            *open = false;
            if closed.is_none() {
                *closed = Some(told);
            }
        }
    });
}

/// Installs a wire-backed `TestWebSocketClient` and returns its handle.
pub fn install_wire_client(ops: std::sync::Arc<dyn WireClientOps>) -> i64 {
    install(Slot::WireClient(ops))
}

/// One message a `websocketClient` will deliver, in the flat shape
/// [`SentLog`] uses and for the same reason.
struct Scripted {
    frame: i8,
    text: String,
    data: Vec<u8>,
}

/// One call to a `TestFileSystem`, as `platform/effect/testing`'s `FsCall` records it: the
/// method's name, the path, and the second argument as text.
///
/// `name` is `&'static str` because the only names are the eleven this file
/// writes down; a call a program invented is not reachable.
struct FsLog {
    name: &'static str,
    path: String,
    body: String,
}

/// One request through a `TestNetwork`, as `NetCall` records it — `Request`'s five
/// fields, in the order `platform/effect` declares them.
///
/// `method` is the variant's index, which is what crosses in either direction:
/// `host_testing.buri`'s `methodCode` sends it and [`BuriNetCall`] writes it
/// back.
#[derive(Clone)]
struct NetLog {
    method: i8,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    timeout_millis: i64,
}

/// One call through a `TestTcp`, as `platform/effect/testing`'s `TcpCall` records it.
///
/// One record for four operations, because a log a test compares by value is
/// easier to read as one shape than as four: the fields an operation does not
/// use are empty, and the constructors in `host_testing.buri` are what a test
/// actually writes.
#[derive(Clone)]
struct TcpLog {
    name: &'static str,
    host: String,
    port: i64,
    stream: i64,
    limit: i64,
    body: Vec<u8>,
}

/// One read from a `TestStdin`. `count` is what `readBytes` asked for, and zero
/// for `readLine`.
struct StdinLog {
    name: &'static str,
    count: i64,
}

/// One command run through a `TestSpawn`, as `SpawnCall` records it.
struct SpawnLog {
    program: String,
    arguments: Vec<String>,
}

/// One child a `TestSpawn` started: the code a wait ends it with, and its
/// status, in `core/process`'s numbering, once something has ended it.
struct TestChild {
    code: i64,
    status: Option<i64>,
}

/// One entry of a fault plan, as the runner sees it: the sentence a failure
/// would print, and whether the call it names has happened.
///
/// The text is assembled where the plan is installed rather than where it is
/// reported, because the pieces are the program's — a call's three fields and an
/// error's variant index and payload — and this side has no Buri value to render
/// from. `host_testing.buri`'s `describeFsPlan` hands them over one entry at a
/// time.
struct PlanEntry {
    shown: String,
    fired: bool,
}

static TABLE: Mutex<Vec<Slot>> = Mutex::new(Vec::new());

/// Lock, recovering from poisoning, for the reason `host.rs`'s `lock` gives:
/// the language has no threads, so a poisoned lock means this runtime already
/// panicked and failing a second time on top of the first helps nobody.
fn lock() -> crate::sync::MutexGuard<'static, Vec<Slot>> {
    match TABLE.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Record a slot and answer the handle that names it.
///
/// Fresh every call, which is what makes a double a *call* rather than a
/// value referred to: what one test writes is invisible to the next
/// (`host_testing.buri`'s header).
fn install(slot: Slot) -> i64 {
    let mut table = lock();
    table.push(slot);
    (table.len() as i64) - 1
}

/// Read or update the slot a handle names.
///
/// A handle that names nothing answers the fallback rather than aborting: it
/// cannot arise from a program — every one of these values is built by a
/// constructor above — and a runtime that aborted on it would be reporting a
/// toolchain bug as a program error.
fn with<R>(handle: i64, fallback: R, f: impl FnOnce(&mut Slot) -> R) -> R {
    let mut table = lock();
    match usize::try_from(handle).ok().and_then(|i| table.get_mut(i)) {
        Some(slot) => f(slot),
        None => fallback,
    }
}

/// Borrow a `Str` argument's bytes. `lib.rs` §2 rule 1 flattens it to three
/// parameters, and `base` is unused because §3 says a parameter is borrowed.
///
/// # Safety
/// `ptr` must be readable for the byte length in `len`, or null with a zero
/// length.
unsafe fn view<'a>(ptr: *const u8, len: u64) -> &'a [u8] {
    let n = (len & crate::value::BURI_RT_STR_LEN_MASK) as usize;
    if ptr.is_null() || n == 0 {
        return &[];
    }
    // SAFETY: the caller promises `n` readable bytes at `ptr`.
    unsafe { std::slice::from_raw_parts(ptr, n) }
}

/// A `[Str]` argument, as text. The stride is a `BuriStr` because the element
/// type is fixed, which is the same reason `buri_rt_list_join` may assume it.
///
/// # Safety
/// `xs` points at `count` [`BuriStr`]s, or is null with a zero count.
unsafe fn strings(xs: *const u8, count: u64) -> Vec<String> {
    let stride = size_of::<BuriStr>();
    let mut out = Vec::new();
    if xs.is_null() {
        return out;
    }
    for i in 0..count {
        // SAFETY: the caller promises `count` elements at `xs`.
        let element = unsafe {
            &*xs.add((i as usize).saturating_mul(stride))
                .cast::<BuriStr>()
        };
        // SAFETY: an element of a live `[Str]` is a live view.
        out.push(unsafe { element.as_str() }.into_owned());
    }
    out
}

/// `(Str, Str)` — two `BuriStr`s end to end, which is what `middle::layout`
/// gives a tuple of two 24-byte, 8-aligned records.
#[repr(C)]
struct BuriPair {
    key: BuriStr,
    value: BuriStr,
}

/// `(Str, [U8])` — a 24-byte `Str` and a 16-byte list, both 8-aligned.
#[repr(C)]
struct BuriBytePair {
    key: BuriStr,
    value: BuriList,
}

/// A `[(Str, [U8])]` argument, as pairs.
///
/// # Safety
/// `xs` points at `count` [`BuriBytePair`]s, or is null with a zero count.
unsafe fn byte_pairs(xs: *const u8, count: u64) -> Vec<(String, Vec<u8>)> {
    let stride = size_of::<BuriBytePair>();
    let mut out = Vec::new();
    if xs.is_null() {
        return out;
    }
    for i in 0..count {
        // SAFETY: the caller promises `count` elements at `xs`.
        let element = unsafe {
            &*xs.add((i as usize).saturating_mul(stride))
                .cast::<BuriBytePair>()
        };
        // SAFETY: both halves of a live element are live.
        let key = unsafe { element.key.as_str() }.into_owned();
        // SAFETY: a `[U8]` element's payload is `len` readable bytes at `ptr`.
        let value = unsafe { view(element.value.ptr, element.value.len) }.to_vec();
        out.push((key, value));
    }
    out
}

/// A `[(Str, Str)]` argument, as pairs.
///
/// # Safety
/// `xs` points at `count` [`BuriPair`]s, or is null with a zero count.
unsafe fn pairs(xs: *const u8, count: u64) -> Vec<(String, String)> {
    let stride = size_of::<BuriPair>();
    let mut out = Vec::new();
    if xs.is_null() {
        return out;
    }
    for i in 0..count {
        // SAFETY: the caller promises `count` elements at `xs`.
        let element = unsafe {
            &*xs.add((i as usize).saturating_mul(stride))
                .cast::<BuriPair>()
        };
        // SAFETY: both halves of a live element are live views.
        let (key, value) = unsafe { (element.key.as_str(), element.value.as_str()) };
        out.push((key.into_owned(), value.into_owned()));
    }
    out
}

// ---------------------------------------------------------------------------
// What every double is written out of
// ---------------------------------------------------------------------------
//
// A transcript, a filesystem store and the two generators are read and written
// from more than one entry below, so they are functions here rather than bodies
// there. Nothing in this section crosses the ABI.

fn append(handle: i64, bytes: &[u8], newline: bool) {
    with(handle, (), |slot| {
        if let Slot::Text(text) = slot {
            text.push_str(&String::from_utf8_lossy(bytes));
            if newline {
                text.push('\n');
            }
        }
    });
}

/// The four captured writers.
///
/// Each answers `Result<(), IoError>`, and each answers `.Ok(())`: a captured
/// stream is a `String` this runner owns, so there is nothing here to fail. The
/// shape is the *effect's* rather than the implementation's — a test writes the
/// same line a program does, and a double that could not fail is still a double
/// of something that can.
macro_rules! sink {
    ($name:ident, $newline:expr) => {
        /// # Safety
        /// The three `Str` parameters must describe a live view. `_out_err` is
        /// never written: this never fails.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            handle: i64,
            _base: *mut u8,
            ptr: *const u8,
            len: u64,
            _out_err: *mut crate::value::BuriStr,
        ) -> i32 {
            // SAFETY: forwarded to the caller.
            append(handle, unsafe { view(ptr, len) }, $newline);
            crate::BURI_OK
        }
    };
}

fn transcript(handle: i64) -> String {
    with(handle, String::new(), |slot| match slot {
        Slot::Text(text) => text.clone(),
        _ => String::new(),
    })
}

/// `IoError`'s variant indices, in declaration order in `platform/effect`, for the
/// two errors this filesystem produces.
///
/// Named rather than written as literals because the numbers are `lib.rs`
/// §2.1's "the error variant's index in declaration order" and not ordinary
/// constants — a reader who reorders `IoError` has to find these lines.
const IO_NOT_FOUND: i32 = 0;
const IO_ALREADY_EXISTS: i32 = 3;
/// `IoError::NotADirectory`, which `removeDir` answers for a path naming a
/// file.
const IO_NOT_A_DIRECTORY: i32 = 4;
/// `IoError::Other`, whose payload is the one an entry writes through §2.1's
/// message out-pointer. This double reaches it where a real filesystem answers
/// an `errno` `IoError` has no variant for — `ENOTEMPTY`, `EISDIR`, `EINVAL` —
/// and writes the sentence the JavaScript double writes, so a conformance block
/// asserting on it reads the same on both backends.
const IO_OTHER: i32 = 6;

/// A store's files, by path.
type Entries = BTreeMap<String, Vec<u8>>;

/// A store's recorded directories, [`fs_clean`]ed.
type Dirs = BTreeSet<String>;

/// Keys of a store a walk of its sorted run under a prefix read, since the
/// last block's `left` line said how many ([`note_left`]). `BURI_PROFILE`
/// counts them, which no load can move, where it can't count the process's
/// instructions to within a factor of two.
static FS_WALKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One more key walked.
fn fs_walked(_: &&String) {
    FS_WALKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// `f` of the bytes a store holds at `path`, or `None` where there is no file
/// there. The bytes are lent rather than copied, so a caller that only measures
/// or slices them pays for no copy.
///
/// A handle that names no `Files` slot cannot arise from a program — `newFs` is
/// the only constructor of one — so the fallback is "empty" rather than an
/// abort, per [`with`]'s rule.
fn fs_file<R>(handle: i64, path: &str, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    with(handle, None, |slot| match slot {
        Slot::Files { entries, .. } => entries.get(path).map(|body| f(body)),
        _ => None,
    })
}

/// Every file path and then every directory a store holds that starts with
/// `prefix`. Sorted keys keep those as one run each, beginning where `prefix`
/// itself would go, so this reads what it answers and nothing else.
fn fs_under<'a>(
    entries: &'a Entries,
    dirs: &'a Dirs,
    prefix: &'a str,
) -> impl Iterator<Item = &'a String> + 'a {
    let from = (Bound::Included(prefix), Bound::Unbounded);
    let under = move |k: &&String| k.starts_with(prefix);
    let files = entries.range::<str, _>(from).map(|(k, _)| k);
    files.inspect(fs_walked).take_while(under).chain(
        dirs.range::<str, _>(from)
            .inspect(fs_walked)
            .take_while(under),
    )
}

/// A path with its trailing slashes removed, which is how a directory is
/// recorded and compared. `""` and `"."` both name the root.
fn fs_clean(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed == "." { "" } else { trimmed }
}

/// Replace the file at `path`, or add it where its directory is there.
fn fs_put(handle: i64, path: String, body: Vec<u8>) -> i32 {
    with(handle, IO_NOT_FOUND, |slot| {
        let Slot::Files { entries, dirs } = slot else {
            return IO_NOT_FOUND;
        };
        if let Err(tag) = fs_parents(entries, dirs, fs_clean(&path)) {
            return tag;
        }
        entries.insert(path, body);
        BURI_OK
    })
}

/// Move a test clock forward, which is all `sleepMilliseconds` does.
fn advance(handle: i64, millis: i64) {
    with(handle, (), |slot| {
        if let Slot::Clock(now) = slot {
            *now = now.wrapping_add(millis);
        }
    });
}

/// One xorshift32 step, byte for byte `$nextRand`'s: the sequence is part of
/// what a seeded test asserts, so the two backends have to be the same
/// generator and not merely two reproducible ones.
fn next(handle: i64) -> u32 {
    with(handle, 0, |slot| match slot {
        Slot::Rand(state) => {
            let mut x = *state;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *state = x;
            x
        }
        _ => 0,
    })
}

// ---------------------------------------------------------------------------
// `platform/effect/testing` — the same doubles, under `core/host`'s names
// ---------------------------------------------------------------------------
//
// One table, not two: these share [`TABLE`] with the entries above, because a
// handle is a position in it and no two implementations ever read each other's
// — the Buri type of the value carrying the handle says which one made it.
// Two tables would be two allocators for one array.
//
// Two things are the shape of the module, and both are deliberate:
//
//   * **Every constructor takes no arguments.** `clock()` is at zero and
//     `rand()` is at seed zero; a test that wants another says so with a
//     builder.
//   * **A builder answers a new handle.** `at`, `seed`, `variables` and
//     `withArguments` each `install` rather than editing the slot they were called
//     on, so the value a test already holds is unchanged and two clocks built
//     from one are two clocks. That is what makes
//     `let base = env(); base.withArguments([..])` safe to write twice.
//
// `alloc()` and `TestAllocator::allocate` are absent for the reason the module
// header gives: both native backends open-code them, because the handle names
// nothing and `allocate` answers the count it was handed.
//
// One shape is genuinely new rather than a second spelling: `TestFileSystem` is a
// *view* onto a store, so that `readOnly` can attenuate a filesystem without
// copying it. [`Slot::Fs`] says why.

/// `stdout()` — a fresh, empty transcript.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_stdout(out: *mut i64) {
    let handle = install(Slot::Text(String::new()));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `stderr()` — the same, for standard error.
///
/// # Safety
/// As [`buri_rt_host_testing_stdout`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_stderr(out: *mut i64) {
    let handle = install(Slot::Text(String::new()));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

sink!(buri_rt_host_testing_test_stdout_print, false);
sink!(buri_rt_host_testing_test_stdout_println, true);
sink!(buri_rt_host_testing_test_stderr_eprint, false);
sink!(buri_rt_host_testing_test_stderr_eprintln, true);

/// `TestStdout::writeBytes` — captured as the text the octets spell, so
/// `captured` answers one question rather than two.
///
/// # Safety
/// `ptr` must be readable for `len` bytes, or null with `len == 0`. `_out_err`
/// is never written: a captured stream cannot fail.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_stdout_write_bytes(
    handle: i64,
    ptr: *const u8,
    len: u64,
    _out_err: *mut crate::value::BuriStr,
) -> i32 {
    if ptr.is_null() || len == 0 {
        return crate::BURI_OK;
    }
    // SAFETY: the caller promises `len` readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => bytes.iter().map(|b| char::from(*b)).collect(),
    };
    with(handle, (), |slot| {
        if let Slot::Text(buffer) = slot {
            buffer.push_str(&text);
        }
    });
    crate::BURI_OK
}

/// `TestStdout::captured`.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_stdout_captured(handle: i64, out: *mut BuriStr) {
    let text = transcript(handle);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(str_of(&text)) }
}

/// `TestStderr::captured` — the same question of the other stream, which is
/// why it is the same name and a different receiver.
///
/// # Safety
/// As [`buri_rt_host_testing_test_stdout_captured`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_stderr_captured(handle: i64, out: *mut BuriStr) {
    let text = transcript(handle);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(str_of(&text)) }
}

/// `stdin()` — end of input, until a test says otherwise.
///
/// `lines` empty and `bytes` absent, so `readLine` runs off the end of the
/// lines and `readBytes` falls through to the `_` arm: both `.None`, which is
/// the empty fixture stated twice rather than a special case.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_stdin(out: *mut i64) {
    let handle = install(Slot::Stdin {
        lines: Vec::new(),
        at: 0,
        bytes: None,
        calls: Vec::new(),
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `TestStdin::lines` — a **new** stdin reading those lines.
///
/// It does not keep the receiver's octets, and `bytes` does not keep its
/// lines: a stream is one or the other, and the last builder in a chain is the
/// stream. `platform/effect/testing`'s header says so where a reader meets it.
///
/// # Safety
/// `xs` points at `count` [`BuriStr`]s; `out` is writable and aligned for an
/// `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_stdin_lines(
    _handle: i64,
    xs: *const u8,
    count: u64,
    out: *mut i64,
) {
    // SAFETY: forwarded to the caller.
    let lines = unsafe { strings(xs, count) };
    let handle = install(Slot::Stdin {
        lines,
        at: 0,
        bytes: None,
        calls: Vec::new(),
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `TestStdin::bytes` — a **new** stdin reading those octets.
///
/// # Safety
/// `ptr` is readable for `len` bytes, or null with `len == 0`; `out` is
/// writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_stdin_bytes(
    _handle: i64,
    ptr: *const u8,
    len: u64,
    out: *mut i64,
) {
    let bytes = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        // SAFETY: the caller promises `len` readable bytes.
        unsafe { std::slice::from_raw_parts(ptr, len as usize) }.to_vec()
    };
    let handle = install(Slot::Stdin {
        lines: Vec::new(),
        at: 0,
        bytes: Some(bytes),
        calls: Vec::new(),
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `TestStdin::readLine` — `.Some(line)` or `.None` at end of input.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_stdin_read_line(
    handle: i64,
    out: *mut BuriStr,
) -> i32 {
    let _recorded = recording_stdin(handle, "readLine", 0);
    let line = with(handle, None, |slot| match slot {
        Slot::Stdin {
            lines, at, bytes, ..
        } if bytes.is_none() => {
            let line = lines.get(*at).cloned();
            if line.is_some() {
                *at = at.saturating_add(1);
            }
            line
        }
        _ => None,
    });
    let Some(line) = line else { return 0 };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(str_of(&line)) };
    BURI_OK
}

/// `TestStdin::readBytes` — up to `n` octets, and `.None` when there were none.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_stdin_read_bytes(
    handle: i64,
    n: i64,
    out: *mut BuriList,
) -> i32 {
    let _recorded = recording_stdin(handle, "readBytes", n);
    let taken = with(handle, None, |slot| match slot {
        Slot::Stdin {
            at,
            bytes: Some(bytes),
            ..
        } => {
            if *at >= bytes.len() || n <= 0 {
                return None;
            }
            let end = at.saturating_add(n as usize).min(bytes.len());
            let chunk = bytes.get(*at..end).unwrap_or(&[]).to_vec();
            *at = end;
            Some(chunk)
        }
        _ => None,
    });
    let Some(chunk) = taken else { return 0 };
    let value = list_of_bytes(&chunk);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) };
    BURI_OK
}

// -- `platform/effect/testing`'s filesystem ---------------------------------------
//
// A `TestFileSystem` handle is a **view**: [`Slot::Fs`] names the [`Slot::Files`] store
// its files live in and says whether writes through *this* view are refused.
// `readOnly` installs a second view onto the same store, which is what folds
// `ReadOnly<C>` into a method without turning it into a copy — the wrapper
// holds the inner value, so a read through the attenuated handle sees whatever
// the filesystem holds now.
//
// Two slots per `fs()` rather than one, and that is the price of the fold. The
// alternative — a flag inside `Slot::Files` — would make `readOnly` either
// copy the files (a different value, not an attenuation of this one) or
// attenuate the receiver as well (a builder that edited what it was called
// on, which no other builder in this module does).

/// `IoError::ReadOnly`'s index, in declaration order in `platform/effect`.
///
/// `lib.rs` §2.1's "the error variant's index in declaration order", like
/// [`IO_NOT_FOUND`] and [`IO_ALREADY_EXISTS`] above.
const IO_READ_ONLY: i32 = 2;

/// The store a `TestFileSystem` handle reads and writes, and whether writes through it
/// are refused.
///
/// A handle naming no view answers `-1`, which no `usize` conversion accepts,
/// so every caller below falls through to [`with`]'s fallback rather than
/// aborting — [`with`]'s rule, for the reason it gives.
fn fs_view(handle: i64) -> (i64, bool) {
    let table = lock();
    match usize::try_from(handle).ok().and_then(|i| table.get(i)) {
        Some(Slot::Fs {
            store, read_only, ..
        }) => (*store, *read_only),
        _ => (-1, false),
    }
}

/// The plan a handle fails through, or `-1` where it has none.
///
/// Separate from [`fs_view`] because only the three builders read it, and every
/// method below reads the view: a third element on that tuple would be a value
/// eleven callers destructure and discard.
fn slot_plan(handle: i64) -> i64 {
    let table = lock();
    match usize::try_from(handle).ok().and_then(|i| table.get(i)) {
        Some(Slot::Fs { plan, .. } | Slot::Net { plan, .. } | Slot::Tasks { plan, .. }) => *plan,
        _ => -1,
    }
}

/// A store holding `entries`, and a view onto it with `read_only` and `plan`.
///
/// The order matters: the store is installed first so that a view's `store` is
/// always an index below its own, which is what makes [`fs_view`] one lookup
/// rather than a walk.
fn fs_install(entries: Entries, dirs: Dirs, read_only: bool, plan: i64) -> i64 {
    let store = install(Slot::Files { entries, dirs });
    install(Slot::Fs {
        store,
        read_only,
        plan,
        calls: Vec::new(),
    })
}

/// This view's files and directories, copied.
fn fs_contents(store: i64) -> (Entries, Dirs) {
    with(store, (Entries::new(), Dirs::new()), |slot| match slot {
        Slot::Files { entries, dirs } => (entries.clone(), dirs.clone()),
        _ => (Entries::new(), Dirs::new()),
    })
}

/// A `[(Str, Str)]`, as one block of 48-byte elements.
///
/// Two `Str`s end to end is what `middle::layout` gives a tuple of two 24-byte,
/// 8-aligned records, and it is the shape [`BuriPair`] already describes on the
/// way in — `buri_rt_str_split_once` writes the same pair through an
/// out-pointer. Each string's bytes are their own block, as
/// [`crate::value::list_of_strs`]' comment says.
fn list_of_pairs(items: &[(String, String)]) -> BuriList {
    let stride = size_of::<BuriPair>();
    if items.is_empty() {
        return BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    }
    let bytes = items.len().saturating_mul(stride);
    let ptr = crate::memory::buri_rt_alloc(bytes as u64);
    for (i, (key, value)) in items.iter().enumerate() {
        // SAFETY: `i * stride` is within the `items.len() * stride` block, and
        // the destination is 8-aligned because the payload is 16-aligned and
        // the stride is a multiple of 8.
        unsafe {
            ptr.add(i.saturating_mul(stride))
                .cast::<BuriPair>()
                .write(BuriPair {
                    key: str_of(key),
                    value: str_of(value),
                })
        };
    }
    BuriList {
        ptr,
        len: items.len() as u64,
    }
}

/// `newFs()` — in-memory, empty, writable, and failing nothing.
///
/// A bare handle rather than a `TestFileSystem`, for `newNet`'s reason: `fs()` is a Buri
/// body that builds the value around it, because the second field is a fault
/// plan and a plan is a list of Buri values this side cannot make.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_new_fs() -> i64 {
    fs_install(Entries::new(), Dirs::new(), false, -1)
}

/// `TestFileSystem::files` — a **new** filesystem holding this one's files and these as
/// well, as the UTF-8 the text spells.
///
/// Additive rather than replacing, so `files` and `filesBytes` compose in
/// either order: both write into the one map a file lives in, and a path
/// written twice is the later body — `fs_put`'s rule, and an object
/// assignment's.
///
/// The attenuation travels with the files, and so does the fault plan:
/// `fs().readOnly().files(..)` is a read-only filesystem with those files in it
/// and `fs().faults(p).files(..)` still fails what `p` names, because a builder
/// is configuration and not a write.
///
/// # Safety
/// `xs` points at `count` `(Str, Str)` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_files(
    handle: i64,
    xs: *const u8,
    count: u64,
) -> i64 {
    // SAFETY: forwarded to the caller.
    let added = unsafe { pairs(xs, count) };
    let added = added.into_iter().map(|(k, v)| (k, v.into_bytes()));
    fs_extended(handle, added)
}

/// `TestFileSystem::filesBytes` — the byte twin, for a fixture that is not text.
///
/// # Safety
/// `xs` points at `count` `(Str, [U8])` elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_files_bytes(
    handle: i64,
    xs: *const u8,
    count: u64,
) -> i64 {
    // SAFETY: forwarded to the caller.
    let added = unsafe { byte_pairs(xs, count) };
    fs_extended(handle, added)
}

/// The handle both builders answer: this view's files with `added` written over
/// them, in a store of its own, under this view's attenuation and plan. A
/// fixture's files imply their directories, which is how a test seeds a tree.
fn fs_extended(handle: i64, added: impl IntoIterator<Item = (String, Vec<u8>)>) -> i64 {
    let (store, read_only) = fs_view(handle);
    let plan = slot_plan(handle);
    let (mut entries, mut dirs) = fs_contents(store);
    for (path, body) in added {
        if let Some((parent, _)) = fs_clean(&path).rsplit_once('/') {
            fs_record_dirs(&mut dirs, parent);
        }
        entries.insert(path, body);
    }
    fs_install(entries, dirs, read_only, plan)
}

/// `TestFileSystem::readOnly` — a **new** handle onto the *same* files, through which
/// every write fails.
///
/// The same store, deliberately: `ReadOnly<C>` holds the inner value, so a read
/// through it answers whatever that filesystem holds now, and a method that
/// copied would be a snapshot wearing an attenuator's name. The plan travels
/// with it, as it does through the other two builders.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_fs_read_only(handle: i64) -> i64 {
    let (store, _) = fs_view(handle);
    let plan = slot_plan(handle);
    install(Slot::Fs {
        store,
        read_only: true,
        plan,
        calls: Vec::new(),
    })
}

/// `TestFileSystem::faults` — a **new** view onto the same store, with a fresh, empty
/// plan and this one's attenuation.
///
/// The plan the receiver was using is retired: `faults` replaces rather than
/// composing, and a promise that has been replaced is not one
/// [`buri_rt_test_leave`] should report. A fresh log, as every builder here
/// answers one, so the calls `failsOnCall` counts are the calls made through the
/// value the test put in its context.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_fs_with_plan(handle: i64) -> i64 {
    let (store, read_only) = fs_view(handle);
    retire(slot_plan(handle));
    let plan = install(Slot::Plan {
        entries: Vec::new(),
        retired: false,
    });
    install(Slot::Fs {
        store,
        read_only,
        plan,
        calls: Vec::new(),
    })
}

/// Marks a plan as one nothing can keep any more.
fn retire(plan: i64) {
    with(plan, (), |slot| {
        if let Slot::Plan { retired, .. } = slot {
            *retired = true;
        }
    });
}

/// `TestFileSystem::read(self, path) -> Result<Str, IoError>` — the read-back, without
/// the effect.
///
/// The same answer `readFile` gives, including `.Err(.NotFound)` and the lossy
/// decode; what it does not need is an `FileSystem` bound, because asserting on what a
/// function wrote is reading an environment back rather than performing an
/// effect.
///
/// # Safety
/// `ptr`/`len` describe a readable range; `out` is writable and aligned for a
/// [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_read(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) -> i32 {
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let (store, _) = fs_view(handle);
    let Some(value) = fs_file(store, &path, |body| str_of(&String::from_utf8_lossy(body))) else {
        return IO_NOT_FOUND;
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) };
    BURI_OK
}

/// `TestFileSystem::snapshot(self) -> [(Str, Str)]` — every file, as text, sorted by
/// path.
///
/// **UTF-16 code-unit order**, which is `sort()`'s on the other backend and the
/// comparison [`crate::buri_rt_str_compare`] makes: the same reason
/// `buri_rt_host_testing_fs_read_dir` sorts that way, and the same two
/// strings it would differ on.
///
/// Files only. A directory `makeDir` recorded holds no octets and is not a
/// file, and `readDir` is the question it answers.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_snapshot(handle: i64, out: *mut BuriList) {
    let (store, _) = fs_view(handle);
    let (entries, _) = fs_contents(store);
    let mut items: Vec<(String, String)> = entries
        .into_iter()
        .map(|(k, v)| (k, String::from_utf8_lossy(&v).into_owned()))
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let value = list_of_pairs(&items);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `TestFileSystem.readFile(self, path) -> Result<Str, IoError>`, forwarded through the
/// view. A read is never refused.
///
/// # Safety
/// As [`buri_rt_host_testing_fs_read`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_read_file(
    handle: i64,
    base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) -> i32 {
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    // The recording is here and not in `read`, which the two share: `read` is
    // the read-back and a read-back is not a call.
    let _recorded = recording_fs(handle, "readFile", &path, "");
    // SAFETY: forwarded to the caller.
    unsafe { buri_rt_host_testing_fs_read(handle, base, ptr, len, out) }
}

/// `TestFileSystem.writeFile(self, path, body) -> Result<(), IoError>`.
///
/// `.Err(.ReadOnly)` through an attenuated view, and `fs_parents`' answer where
/// the directory is not there. A write to a path already there replaces it in
/// place, so `files` written twice reads back once.
///
/// # Safety
/// Both ranges are readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_write_file(
    handle: i64,
    _pbase: *mut u8,
    pptr: *const u8,
    plen: u64,
    _bbase: *mut u8,
    bptr: *const u8,
    blen: u64,
) -> i32 {
    let (store, read_only) = fs_view(handle);
    // SAFETY: the caller promises both ranges.
    let (path, body) = unsafe {
        (
            String::from_utf8_lossy(view(pptr, plen)).into_owned(),
            view(bptr, blen).to_vec(),
        )
    };
    let _recorded = recording_fs(handle, "writeFile", &path, String::from_utf8_lossy(&body));
    if read_only {
        return IO_READ_ONLY;
    }
    fs_put(store, path, body)
}

/// `TestFileSystem.fileExists(self, path) -> Bool` — true for a file, and for a
/// directory `makeDir` recorded.
///
/// # Safety
/// The range is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_file_exists(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
) -> u8 {
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "fileExists", &path, "");
    let (store, _) = fs_view(handle);
    let found = with(store, false, |slot| match slot {
        Slot::Files { entries, dirs } => entries.contains_key(&path) || dirs.contains(&path),
        _ => false,
    });
    u8::from(found)
}

/// `TestFileSystem.readDir(self, path) -> Result<[Str], IoError>` — one entry per
/// immediate child, deduplicated, in UTF-16 code-unit order.
///
/// `readDir`'s two subtleties, unchanged: a
/// directory that holds nothing is still not an error, and the directories
/// `makeDir` recorded are listed alongside the files.
///
/// # Safety
/// The range is readable; `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_read_dir(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriList,
) -> i32 {
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "readDir", &path, "");
    let prefix = if path.is_empty() || path == "." {
        String::new()
    } else {
        format!("{}/", path.trim_end_matches('/'))
    };
    let (store, _) = fs_view(handle);
    let mut names: Vec<String> = with(store, Vec::new(), |slot| {
        let Slot::Files { entries, dirs } = slot else {
            return Vec::new();
        };
        let firsts = fs_under(entries, dirs, &prefix).filter_map(|key| {
            let rest = key.strip_prefix(prefix.as_str())?;
            rest.split('/').next().filter(|s| !s.is_empty())
        });
        let unique: BTreeSet<&str> = firsts.collect();
        unique.into_iter().map(str::to_string).collect()
    });
    names.sort();
    let value = list_of_strs(&names);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) };
    BURI_OK
}

/// `TestFileSystem.readFileBytes(self, path) -> Result<[U8], IoError>` — the octets as
/// they were stored.
///
/// # Safety
/// The range is readable; `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_read_file_bytes(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriList,
) -> i32 {
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "readFileBytes", &path, "");
    let (store, _) = fs_view(handle);
    let Some(value) = fs_file(store, &path, list_of_bytes) else {
        return IO_NOT_FOUND;
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) };
    BURI_OK
}

/// `TestFileSystem.writeFileBytes(self, path, body) -> Result<(), IoError>` — replaces
/// the file, or creates it where its directory is there. `.Err(.ReadOnly)` through
/// an attenuated view.
///
/// # Safety
/// Both ranges are readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_write_file_bytes(
    handle: i64,
    _pbase: *mut u8,
    pptr: *const u8,
    plen: u64,
    bptr: *const u8,
    blen: u64,
) -> i32 {
    let (store, read_only) = fs_view(handle);
    // SAFETY: the caller promises both ranges.
    let (path, body) = unsafe {
        (
            String::from_utf8_lossy(view(pptr, plen)).into_owned(),
            view(bptr, blen).to_vec(),
        )
    };
    let _recorded = recording_fs(
        handle,
        "writeFileBytes",
        &path,
        String::from_utf8_lossy(&body),
    );
    if read_only {
        return IO_READ_ONLY;
    }
    fs_put(store, path, body)
}

/// `TestFileSystem.appendFile(self, path, body) -> Result<(), IoError>` — adds the
/// octets to the end, creating the file when it is absent and its directory is there.
///
/// # Safety
/// Both ranges are readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_append_file(
    handle: i64,
    _pbase: *mut u8,
    pptr: *const u8,
    plen: u64,
    bptr: *const u8,
    blen: u64,
) -> i32 {
    let (store, read_only) = fs_view(handle);
    // SAFETY: the caller promises both ranges.
    let (path, body) = unsafe {
        (
            String::from_utf8_lossy(view(pptr, plen)).into_owned(),
            view(bptr, blen).to_vec(),
        )
    };
    let _recorded = recording_fs(handle, "appendFile", &path, String::from_utf8_lossy(&body));
    if read_only {
        return IO_READ_ONLY;
    }
    with(store, IO_NOT_FOUND, |slot| {
        let Slot::Files { entries, dirs } = slot else {
            return IO_NOT_FOUND;
        };
        if let Err(tag) = fs_parents(entries, dirs, fs_clean(&path)) {
            return tag;
        }
        entries.entry(path).or_default().extend_from_slice(&body);
        BURI_OK
    })
}

/// `TestFileSystem.renameFile(self, from, to) -> Result<(), IoError>` — `rename(2)`
/// over a flat map: a file or a whole directory moves, replacing what `to` named.
///
/// [`fs_rename`] says what is refused and why. A refusal `IoError` has no variant
/// for is `.Other`, carrying the sentence the JavaScript double writes.
///
/// # Safety
/// Both ranges are readable; `out_err` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_rename_file(
    handle: i64,
    _fbase: *mut u8,
    fptr: *const u8,
    flen: u64,
    _tbase: *mut u8,
    tptr: *const u8,
    tlen: u64,
    out_err: *mut BuriStr,
) -> i32 {
    let (store, read_only) = fs_view(handle);
    // SAFETY: the caller promises both ranges.
    let (from, to) = unsafe {
        (
            String::from_utf8_lossy(view(fptr, flen)).into_owned(),
            String::from_utf8_lossy(view(tptr, tlen)).into_owned(),
        )
    };
    let _recorded = recording_fs(handle, "renameFile", &from, &to);
    if read_only {
        return IO_READ_ONLY;
    }
    let answer = with(store, Err((IO_NOT_FOUND, "")), |slot| match slot {
        Slot::Files { entries, dirs } => fs_rename(entries, dirs, fs_clean(&from), fs_clean(&to)),
        _ => Err((IO_NOT_FOUND, "")),
    });
    match answer {
        Ok(()) => BURI_OK,
        Err((tag, message)) => {
            if tag == IO_OTHER {
                // SAFETY: the caller promises a writable, aligned destination.
                unsafe { out_err.write(str_of(message)) };
            }
            tag
        }
    }
}

/// What a path names in a file store. A directory is one `makeDir` recorded or
/// one something is stored under, and the root (`""`) always is one.
#[derive(Clone, Copy, PartialEq)]
enum Named {
    File,
    Directory,
    Nothing,
}

fn fs_named(entries: &Entries, dirs: &Dirs, path: &str) -> Named {
    if path.is_empty() {
        Named::Directory
    } else if entries.contains_key(path) {
        Named::File
    } else if dirs.contains(path) || fs_holds(entries, dirs, path) {
        Named::Directory
    } else {
        Named::Nothing
    }
}

/// Whether anything is stored under the directory `dir`.
fn fs_holds(entries: &Entries, dirs: &Dirs, dir: &str) -> bool {
    if dir.is_empty() {
        // Everything is under the root but the root itself, and `""` is the
        // least key there is.
        return entries.keys().any(|k| !k.is_empty()) || !dirs.is_empty();
    }
    fs_under(entries, dirs, &format!("{dir}/")).next().is_some()
}

/// Whether `path` is strictly under the directory `dir`; everything is under the root.
fn fs_inside(path: &str, dir: &str) -> bool {
    (dir.is_empty() && !path.is_empty())
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether every directory on the way to `path` is there, as `open(2)` and
/// `rename(2)` walk it: `.NotFound` at the first one missing, `.NotADirectory`
/// at the first file.
fn fs_parents(entries: &Entries, dirs: &Dirs, path: &str) -> Result<(), i32> {
    for (end, _) in path.match_indices('/') {
        match fs_named(entries, dirs, path.get(..end).unwrap_or_default()) {
            Named::Directory => {}
            Named::File => return Err(IO_NOT_A_DIRECTORY),
            Named::Nothing => return Err(IO_NOT_FOUND),
        }
    }
    Ok(())
}

/// `rename(2)` on a store, with both paths [`fs_clean`]ed. The refusals are the
/// ones macOS and Linux both give, found in the order the kernel finds them:
///
/// * `from` naming nothing, or a directory on the way to `to` missing — `ENOENT`, `.NotFound`;
/// * a file on the way to `to` — `ENOTDIR`, `.NotADirectory`;
/// * a directory into itself or below itself — `EINVAL`;
/// * a directory onto a file — `ENOTDIR`, `.NotADirectory`;
/// * a file onto a directory — `EISDIR`;
/// * a directory onto one that holds something — `ENOTEMPTY`.
///
/// `from` and `to` naming one thing is `.Ok` and changes nothing.
fn fs_rename(
    entries: &mut Entries,
    dirs: &mut Dirs,
    from: &str,
    to: &str,
) -> Result<(), (i32, &'static str)> {
    let source = fs_named(entries, dirs, from);
    if source == Named::Nothing {
        return Err((IO_NOT_FOUND, ""));
    }
    fs_parents(entries, dirs, to).map_err(|tag| (tag, ""))?;
    if from == to {
        return Ok(());
    }
    if source == Named::Directory && fs_inside(to, from) {
        return Err((IO_OTHER, "invalid argument"));
    }
    match (source, fs_named(entries, dirs, to)) {
        (Named::Directory, Named::File) => Err((IO_NOT_A_DIRECTORY, "")),
        (Named::File, Named::Directory) => Err((IO_OTHER, "is a directory")),
        (Named::Directory, Named::Directory) if fs_holds(entries, dirs, to) => {
            Err((IO_OTHER, "directory not empty"))
        }
        (Named::Directory, _) => {
            dirs.remove(to);
            // `from` and the run of keys under `from/`. None lands on a key
            // already there: `to` is absent or an empty directory, and is
            // neither inside `from` nor, holding nothing, above it.
            let under = format!("{from}/");
            let after = (Bound::Included(under.as_str()), Bound::Unbounded);
            let inside = |k: &&String| k.starts_with(&under);
            let files: Vec<String> = (entries.get_key_value(from).map(|(k, _)| k).into_iter())
                .chain(
                    entries
                        .range::<str, _>(after)
                        .map(|(k, _)| k)
                        .inspect(fs_walked)
                        .take_while(inside),
                )
                .cloned()
                .collect();
            let directories: Vec<String> = (dirs.get(from).into_iter())
                .chain(
                    dirs.range::<str, _>(after)
                        .inspect(fs_walked)
                        .take_while(inside),
                )
                .cloned()
                .collect();
            let moved = |k: &str| format!("{to}{}", k.strip_prefix(from).unwrap_or_default());
            for k in files {
                if let Some(body) = entries.remove(&k) {
                    entries.insert(moved(&k), body);
                }
            }
            for k in directories {
                dirs.remove(&k);
                dirs.insert(moved(&k));
            }
            Ok(())
        }
        (_, _) => {
            let Some(body) = entries.remove(from) else {
                return Err((IO_NOT_FOUND, ""));
            };
            entries.insert(to.to_string(), body);
            Ok(())
        }
    }
}

/// `TestFileSystem.removeFile(self, path) -> Result<(), IoError>` — `.Err(.NotFound)`
/// where the path names nothing, as `unlink(2)` answers.
///
/// # Safety
/// The range is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_remove_file(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
) -> i32 {
    let (store, read_only) = fs_view(handle);
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "removeFile", &path, "");
    if read_only {
        return IO_READ_ONLY;
    }
    with(store, IO_NOT_FOUND, |slot| {
        let Slot::Files { entries, .. } = slot else {
            return IO_NOT_FOUND;
        };
        match entries.remove(&path) {
            Some(_) => BURI_OK,
            None => IO_NOT_FOUND,
        }
    })
}

/// `TestFileSystem.removeDir(self, path) -> Result<(), IoError>` — the directory must
/// be there and must be **empty**.
///
/// A flat map has no containment, so "empty" is "no file and no recorded
/// directory has this one as a prefix", which is the same question `readDir`
/// answers off the same two lists. `.Err(.NotFound)` where nothing is recorded
/// there, `.Err(.NotADirectory)` where a file is, and `.Err(.Other)` where it
/// still holds something — the one place this module writes §2.1's message,
/// because `ENOTEMPTY` has no classified `IoError` variant on a real
/// filesystem either.
///
/// # Safety
/// The range is readable; `out_err` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_remove_dir(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out_err: *mut BuriStr,
) -> i32 {
    let (store, read_only) = fs_view(handle);
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "removeDir", &path, "");
    if read_only {
        return IO_READ_ONLY;
    }
    let clean = fs_clean(&path).to_string();
    if clean.is_empty() {
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out_err.write(str_of("cannot remove the root")) };
        return IO_OTHER;
    }
    // The order is the one `backend/js/runtime.js`'s double uses, and the two
    // are written to agree: a path naming a file is `.NotADirectory`, one naming
    // nothing is `.NotFound`, and only a directory that is really there can be
    // reported as still holding something. A different order here would make
    // one conformance block answer two things.
    let answer = with(store, IO_NOT_FOUND, |slot| {
        let Slot::Files { entries, dirs } = slot else {
            return IO_NOT_FOUND;
        };
        if entries.contains_key(&clean) {
            return IO_NOT_A_DIRECTORY;
        }
        if !dirs.contains(&clean) {
            return IO_NOT_FOUND;
        }
        if fs_holds(entries, dirs, &clean) {
            return IO_OTHER;
        }
        dirs.remove(&clean);
        BURI_OK
    });
    if answer == IO_OTHER {
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out_err.write(str_of("directory not empty")) };
    }
    answer
}

/// `TestFileSystem.makeDir(self, path) -> Result<(), IoError>` — parents included, an
/// existing directory `.Ok`, a path already naming a file `.Err(.AlreadyExists)`,
/// and a file on the way `.Err(.NotADirectory)`, as `mkdir -p` answers.
///
/// # Safety
/// The range is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_make_dir(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
) -> i32 {
    let (store, read_only) = fs_view(handle);
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "makeDir", &path, "");
    if read_only {
        return IO_READ_ONLY;
    }
    let clean = fs_clean(&path).to_string();
    if clean.is_empty() {
        return BURI_OK;
    }
    with(store, BURI_OK, |slot| {
        let Slot::Files { entries, dirs } = slot else {
            return BURI_OK;
        };
        let mut ancestors = clean
            .match_indices('/')
            .map(|(end, _)| clean.get(..end).unwrap_or_default());
        if ancestors.any(|at| entries.contains_key(at)) {
            return IO_NOT_A_DIRECTORY;
        }
        if entries.contains_key(&clean) {
            return IO_ALREADY_EXISTS;
        }
        fs_record_dirs(dirs, &clean);
        BURI_OK
    })
}

/// Record `dir` and every directory above it.
fn fs_record_dirs(dirs: &mut Dirs, dir: &str) {
    let ends = dir
        .match_indices('/')
        .map(|(end, _)| end)
        .chain([dir.len()]);
    for at in ends.filter_map(|end| dir.get(..end)) {
        if !at.is_empty() && !dirs.contains(at) {
            dirs.insert(at.to_string());
        }
    }
}

/// `TestFileSystem.syncFile(self, path) -> Result<(), IoError>` — nothing to flush, so
/// it answers whether there was anything to have flushed.
///
/// **Not** refused through an attenuated view: `sync` is not a write, and there
/// is nothing an attenuator could be hiding — whatever the filesystem already
/// holds is what gets flushed. `ReadOnly<C>::syncFile` forwards for the same
/// reason, in those words.
///
/// # Safety
/// The range is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_sync_file(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
) -> i32 {
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "syncFile", &path, "");
    let clean = fs_clean(&path).to_string();
    if clean.is_empty() {
        return BURI_OK;
    }
    let (store, _) = fs_view(handle);
    with(store, IO_NOT_FOUND, |slot| match slot {
        Slot::Files { entries, dirs } => {
            let held = entries.contains_key(&path) || dirs.contains(&clean);
            if held { BURI_OK } else { IO_NOT_FOUND }
        }
        _ => IO_NOT_FOUND,
    })
}

/// `clock()` — at zero, and advancing only when a test advances it.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_clock(out: *mut i64) {
    let handle = install(Slot::Clock(0));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `TestClock::at` — a **new** clock at that instant. The receiver is read for
/// nothing, and that is the whole shape: a builder answers a handle rather than
/// editing one.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_clock_at(
    _handle: i64,
    millis: i64,
    out: *mut i64,
) {
    let handle = install(Slot::Clock(millis));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `TestClock::nowMilliseconds`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_test_clock_now_milliseconds(handle: i64) -> i64 {
    let _fx = EffectGuard::enter("nowMilliseconds");
    clock_now_raw(handle)
}

fn clock_now_raw(handle: i64) -> i64 {
    let current = with(handle, 0, |slot| match slot {
        Slot::Clock(now) => *now,
        _ => 0,
    });
    #[cfg(feature = "net")]
    {
        crate::rt::det_clock_now(handle, current)
    }
    #[cfg(not(feature = "net"))]
    {
        current
    }
}

/// Updates a `TestClock` slot to at least `target` milliseconds.
#[cfg(feature = "net")]
pub(crate) fn sync_test_clock(handle: i64, target: i64) {
    with(handle, (), |slot| {
        if let Slot::Clock(now) = slot
            && *now < target
        {
            *now = target;
        }
    });
}

/// `TestClock::sleepMilliseconds` — moves the clock without sleeping.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_test_clock_sleep_milliseconds(handle: i64, millis: i64) {
    let _fx = EffectGuard::enter("sleepMilliseconds");
    #[cfg(feature = "net")]
    if crate::rt::det_sleep_milliseconds(handle, millis) {
        return;
    }
    advance(handle, millis);
}

/// `TestClock::monotonicNanoseconds` — the same reading, in nanoseconds.
///
/// One slot, two clocks. A test clock that moved its two readings separately
/// would let a test assert an elapsed time the wall clock disagreed with, and
/// the double would be teaching something no real clock does.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_test_clock_monotonic_nanoseconds(handle: i64) -> i64 {
    let _fx = EffectGuard::enter("monotonicNanoseconds");
    clock_now_raw(handle).saturating_mul(1_000_000)
}

/// `rand()` — seeded at zero, and a zero state is a fixed point of xorshift,
/// so it becomes one. `seed(0)` reaches the same state by the same rule.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_rand(out: *mut i64) {
    let handle = install(Slot::Rand(1));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `TestRandom::seed` — a **new** generator at that seed, drawing from the start
/// of its sequence.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_random_seed(
    _handle: i64,
    seed: i64,
    out: *mut i64,
) {
    let state = seed as u32;
    let handle = install(Slot::Rand(if state == 0 { 1 } else { state }));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `TestRandom::nextInt` — uniform enough for a fixture, in `lo ..< hi`.
///
/// An empty range aborts with the same message `host.HostRandom.nextInt` and
/// `runtime.js` use, which `cli/tests/crash/random_range_empty` pins.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_test_random_next_int(handle: i64, lo: i64, hi: i64) -> i64 {
    if hi <= lo {
        crate::buri_rt_abort_random_range();
    }
    let span = hi.wrapping_sub(lo);
    lo.wrapping_add(i64::from(next(handle)) % span)
}

/// `TestRandom::nextFloat` — `x / 2^32`, as `$host_testing_TestRandom_nextFloat`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_test_random_next_float(handle: i64) -> f64 {
    f64::from(next(handle)) / 4294967296.0
}

/// `entropy()` — the seeded `Entropy`, on [`Slot::Rand`]'s own state.
///
/// **One slot for two doubles**, deliberately. `entropy().seed(7)` and
/// `rand().seed(7)` are two handles onto two independent generators, but they
/// are the *same* generator by construction, so the octets one hands back are
/// the low bytes the other's `nextInt(0, 256)` would have taken. That is a
/// property worth having rather than a saving: a fixture that was written
/// against `rand` and is ported to `entropy` keeps its expected values, and
/// there is one sequence in this file to keep in step with `runtime.js` rather
/// than two.
///
/// It is also the whole of what a *test* wants from this effect, and the exact
/// opposite of what `platform/effect`'s `Entropy` promises a program — which is why
/// `platform/effect/testing` is importable only from a test source.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_entropy(out: *mut i64) {
    let handle = install(Slot::Rand(1));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `TestEntropy::seed` — a **new** generator at that seed, drawing from the
/// start of its sequence. `TestRandom::seed`'s rule, including the zero one.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_entropy_seed(
    _handle: i64,
    seed: i64,
    out: *mut i64,
) {
    let state = seed as u32;
    let handle = install(Slot::Rand(if state == 0 { 1 } else { state }));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// `TestEntropy::bytes` — one step of the generator per octet, low byte first,
/// as `$host_testing_TestEntropy_bytes`.
///
/// A negative count aborts with the message the real `Entropy` uses, so a test
/// that gets the argument wrong reads the same sentence a program would.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_entropy_bytes(
    handle: i64,
    count: i64,
    out: *mut BuriList,
) {
    if count < 0 {
        crate::buri_rt_abort_entropy_count();
    }
    let len = count as usize;
    let mut bytes = Vec::with_capacity(len);
    for _ in 0..len {
        bytes.push(next(handle) as u8);
    }
    let value = list_of_bytes(&bytes);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `env()` — no variables and no arguments.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_env(out: *mut i64) {
    let handle = install(Slot::Env {
        vars: Vec::new(),
        args: Vec::new(),
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// The arguments a handle holds, or none where it names no `Environment` slot.
fn env_args(handle: i64) -> Vec<String> {
    with(handle, Vec::new(), |slot| match slot {
        Slot::Env { args, .. } => args.clone(),
        _ => Vec::new(),
    })
}

/// `TestEnvironment::variables` — a **new** environment with these variables and this
/// one's arguments, so the two builders compose in either order.
///
/// # Safety
/// `xs` points at `count` `(Str, Str)` elements; `out` is writable and aligned
/// for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_environment_variables(
    handle: i64,
    xs: *const u8,
    count: u64,
    out: *mut i64,
) {
    // SAFETY: forwarded to the caller.
    let vars = unsafe { pairs(xs, count) };
    let args = env_args(handle);
    let fresh = install(Slot::Env { vars, args });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(fresh) }
}

/// `TestEnvironment::arguments` — a **new** environment with these arguments and this
/// one's variables.
///
/// The name the design note asks for, which it can have because `Environment`'s reader
/// moved to `args`; the module header says why where a reader of the source
/// will meet it.
///
/// # Safety
/// `xs` points at `count` [`BuriStr`]s; `out` is writable and aligned for an
/// `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_environment_with_arguments(
    handle: i64,
    xs: *const u8,
    count: u64,
    out: *mut i64,
) {
    // SAFETY: forwarded to the caller.
    let args = unsafe { strings(xs, count) };
    let vars = with(handle, Vec::new(), |slot| match slot {
        Slot::Env { vars, .. } => vars.clone(),
        _ => Vec::new(),
    });
    let fresh = install(Slot::Env { vars, args });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(fresh) }
}

/// `TestEnvironment::variable` — `.Some(value)` or `.None`.
///
/// The **last** binding of a name wins, because
/// `for (const e of vars) v[e[0]] = e[1]` is what builds the object on the
/// other backend and each assignment overwrites the one before it. A duplicate
/// in a `variables` fixture is a mistake either way; agreeing about which
/// mistake costs one `rev`.
///
/// # Safety
/// The name must be a live `Str` view; `out` writable and aligned for a
/// [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_environment_variable(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) -> i32 {
    // SAFETY: forwarded to the caller.
    let name = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let found = with(handle, None, |slot| match slot {
        Slot::Env { vars, .. } => vars
            .iter()
            .rev()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.clone()),
        _ => None,
    });
    let Some(value) = found else { return 0 };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(str_of(&value)) };
    BURI_OK
}

/// `TestEnvironment::args`.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_environment_arguments(
    handle: i64,
    out: *mut BuriList,
) {
    let value = list_of_strs(&env_args(handle));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

// `platform/effect/testing`'s `proc()` has no entries here, and that is the whole of
// the double: `TestProcess` records nothing, because nothing can read it back.
// `proc()` is `TestProcess(0)` and `exitWith` is an empty body, both written in
// `host_testing.buri` — the same shape `TestNetwork` has, reached for the plainer
// reason.

// -- `platform/effect/testing`'s `sockets()` ---------------------------------------
//
// A socket with no network behind it. `open` mints one, the three `Sockets`
// methods act on it, and `sent` reads back what was pushed — which is the whole
// double, because writing on a socket is the whole of what `effect Sockets` is
// (`host_testing.buri`'s own header, and `effect Sockets`').
//
// **A socket is a slot of this same table**, so its number is unique across the
// process and a socket one double minted is not one another has. That makes the
// three cases `effect Sockets` says are alike genuinely alike here: a handle a
// program invented names a slot of some other shape, a closed socket names a
// [`Slot::Socket`] whose flag is down, and another double's socket names one
// whose `owner` is somebody else. All three drop the message.
//
// Nothing in here waits, and there is no queue: the real `socketSendText`
// promises never to wait, and a double that records the push and returns keeps
// that promise with nothing behind it.

/// `Frame::Text`'s variant index, which is `platform/effect`'s declared order and
/// the same number `net.rs` writes into a `Received`.
const FRAME_TEXT: i8 = 0;

/// `Frame::Binary`'s. `Frame::Closed` is never written here — only the two
/// sends write this log, and neither of them is a close.
const FRAME_BINARY: i8 = 1;

/// One push through a `TestSockets`, as `sent()` reads it back: which socket,
/// which framing, and the payload of the field that framing names.
///
/// The other field is empty rather than absent, which is `Received`'s shape one
/// file over and is there for `Received`'s reason: a flat record crosses whole,
/// and `platform/effect/testing` builds the `Message` out of it on the Buri side.
struct SentLog {
    socket: i64,
    frame: i8,
    text: String,
    data: Vec<u8>,
}

/// `Sent` — `struct { socket: Int, frame: Frame, text: Str, data: [U8] }`.
///
/// `#[repr(C)]` for [`BuriFsCall`]'s reason, and `frame` is an `i8` for
/// [`BuriNetCall`]'s: a payload-free enum of at most 256 variants *is* its tag,
/// so the discriminant is the value.
#[repr(C)]
struct BuriSent {
    socket: i64,
    frame: i8,
    /// Zeros: Buri code reads every byte of a list element, padding too
    /// (`stencil/glue.rs`'s `unless_spare`).
    pad: [u8; 7],
    text: BuriStr,
    data: BuriList,
}

/// `sockets()` — a double with no sockets open and nothing pushed.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_sockets(out: *mut i64) {
    let handle = install(Slot::Sockets { sent: Vec::new() });
    // SAFETY: the caller promises a writable destination.
    unsafe { out.write(handle) }
}

/// `socketsOpen(handle)` — a fresh socket of that double's.
///
/// A slot of its own, for the reason at the top of this section: the number a
/// `Socket` carries has to be one no other double can have minted.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_sockets_open(handle: i64) -> i64 {
    install(Slot::Socket {
        owner: handle,
        open: true,
        closed: None,
        wire: None,
    })
}

/// Returns the wire operations for an open wire-backed socket owned by `handle`.
fn wire_of(handle: i64, socket: i64) -> Option<std::sync::Arc<dyn WireSocketOps>> {
    with(socket, None, |slot| match slot {
        Slot::Socket {
            owner, open, wire, ..
        } if *owner == handle && *open => wire.as_ref().map(std::sync::Arc::clone),
        _ => None,
    })
}

/// Returns the wire operations for a wire-backed socket owned by `handle`,
/// whether open or closed, so `writtenBytes` remains readable after close.
fn wire_buffer_of(handle: i64, socket: i64) -> Option<std::sync::Arc<dyn WireSocketOps>> {
    with(socket, None, |slot| match slot {
        Slot::Socket { owner, wire, .. } if *owner == handle => {
            wire.as_ref().map(std::sync::Arc::clone)
        }
        _ => None,
    })
}

/// `socketsIsOpen(handle, socket)` — whether that double minted that socket and
/// has not closed it.
///
/// **A question about one socket**, never a count of the open ones: the blocks
/// of a suite share this table, so a count would answer differently depending
/// on what ran beside the block asking.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_sockets_is_open(handle: i64, socket: i64) -> u8 {
    u8::from(writable(handle, socket))
}

/// Whether a push through `handle` onto `socket` goes anywhere.
fn writable(handle: i64, socket: i64) -> bool {
    with(socket, false, |slot| match slot {
        Slot::Socket { owner, open, .. } => *owner == handle && *open,
        _ => false,
    })
}

/// The code a socket was closed with, or [`CLOSED_NORMALLY`] where none was
/// kept — a handle that names no socket, or one closed by the script running
/// out rather than by the program.
fn closed_with(socket: i64) -> i64 {
    with(socket, CLOSED_NORMALLY, |slot| match slot {
        Slot::Socket { closed, .. } => closed.unwrap_or(CLOSED_NORMALLY),
        _ => CLOSED_NORMALLY,
    })
}

/// Append one push, or drop it where the socket is not this double's and open.
///
/// Two locks and not one, because [`lock`] is not reentrant: the socket's slot
/// and the double's log are two entries of the same table, and a `with` inside
/// a `with` would be this runtime deadlocking on itself.
fn pushed(handle: i64, socket: i64, frame: i8, text: String, data: Vec<u8>) {
    if !writable(handle, socket) {
        return;
    }
    with(handle, (), |slot| {
        if let Slot::Sockets { sent } = slot {
            sent.push(SentLog {
                socket,
                frame,
                text,
                data,
            });
        }
    });
}

/// `TestSockets::socketSendText`.
///
/// # Safety
/// The text must be a live `Str` view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_sockets_socket_send_text(
    handle: i64,
    socket: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
) {
    let _fx = EffectGuard::enter("socketSendText");
    // SAFETY: the caller promises the range.
    let text = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let wire = wire_of(handle, socket);
    pushed(handle, socket, FRAME_TEXT, text.clone(), Vec::new());
    if let Some(wire) = wire {
        wire.send_text(&text);
    }
}

/// `TestSockets::socketSendBytes`.
///
/// # Safety
/// The body must be a live `[U8]` view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_sockets_socket_send_bytes(
    handle: i64,
    socket: i64,
    ptr: *const u8,
    len: u64,
) {
    let _fx = EffectGuard::enter("socketSendBytes");
    // SAFETY: the caller promises the range.
    let data = unsafe { view(ptr, len) }.to_vec();
    let wire = wire_of(handle, socket);
    pushed(handle, socket, FRAME_BINARY, String::new(), data.clone());
    if let Some(wire) = wire {
        wire.send_bytes(&data);
    }
}

/// `TestSockets::socketPing` — forwards to a wire-backed socket; no-op otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_test_sockets_socket_ping(handle: i64, socket: i64) {
    let _fx = EffectGuard::enter("socketPing");
    if let Some(wire) = wire_of(handle, socket) {
        wire.ping();
    }
}

/// `TestSockets::socketClose` — the socket closes, and the code is kept so the
/// socket's own reader can be told the reason the program chose.
///
/// # Safety
/// `ptr` must be readable for `len` bytes, or null with `len == 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_sockets_socket_close(
    handle: i64,
    socket: i64,
    code: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
) {
    let _fx = EffectGuard::enter("socketClose");
    if !writable(handle, socket) {
        return;
    }
    let wire = wire_of(handle, socket);
    let reason = if wire.is_some() {
        // SAFETY: the caller promises the range.
        String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned()
    } else {
        String::new()
    };
    let told = code.clamp(CLOSED_NORMALLY, 4999);
    with(socket, (), |slot| {
        if let Slot::Socket { open, closed, .. } = slot {
            *open = false;
            *closed = Some(told);
        }
    });
    if let Some(wire) = wire {
        wire.close(told, &reason);
    }
}

/// `socketsWrittenBytes(handle, socket)` — raw framed bytes written on a
/// wire-backed socket owned by `handle`.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_sockets_written_bytes(
    handle: i64,
    socket: i64,
    out: *mut BuriList,
) {
    let bytes = wire_buffer_of(handle, socket).map_or_else(Vec::new, |w| w.written_bytes());
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(list_of_bytes(&bytes)) }
}

/// `clientMaskSeed(handle, seed)` — returns a new `TestWebSocketClient` handle
/// seeded for deterministic client frame masking.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_client_mask_seed(handle: i64, seed: i64) -> i64 {
    let wire_client = with(handle, None, |slot| match slot {
        Slot::WireClient(ops) => Some(std::sync::Arc::clone(ops)),
        _ => None,
    });
    if let Some(ops) = wire_client {
        return install(Slot::WireClient(ops.with_mask_seed(seed)));
    }
    let plain = with(handle, None, |slot| match slot {
        Slot::Client { owner, script, .. } => {
            let cloned = script
                .iter()
                .map(|m| Scripted {
                    frame: m.frame,
                    text: m.text.clone(),
                    data: m.data.clone(),
                })
                .collect();
            Some((*owner, cloned))
        }
        _ => None,
    });
    match plain {
        Some((owner, script)) => install(Slot::Client {
            owner,
            socket: None,
            script,
            next: 0,
            gone: false,
        }),
        None => handle,
    }
}

/// `socketsSent(handle)` — every push through this double, oldest first.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_sockets_sent(handle: i64, out: *mut BuriList) {
    let sent = with(handle, Vec::new(), |slot| match slot {
        Slot::Sockets { sent } => sent
            .iter()
            .map(|s| (s.socket, s.frame, s.text.clone(), s.data.clone()))
            .collect(),
        _ => Vec::new(),
    });
    let value = list_of(
        &sent,
        |(socket, frame, text, data): &(i64, i8, String, Vec<u8>)| BuriSent {
            socket: *socket,
            frame: *frame,
            pad: [0; 7],
            text: str_of(text),
            data: list_of_bytes(data),
        },
    );
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

// -- `platform/effect/testing`'s `websocketClient()` -------------------------------
//
// A WebSocket client with a script instead of a network. `connectSocket` mints
// a socket on the `sockets()` double it was handed and answers a `101`;
// `connectReceive` takes the next message off the script, and answers a close
// when the script runs out or when the program has closed the socket.
//
// **Nothing here waits.** There is no timer, no thread and no deadline: the
// script is a list that is already in memory. That is the same promise
// `sockets()` makes, and it is what makes a socket test as deterministic as a
// filesystem one.

/// `Frame::Closed`'s variant index, beside [`FRAME_TEXT`] and [`FRAME_BINARY`].
const FRAME_CLOSED: i8 = 2;

/// `ServeFailure::Closed`'s variant index, in `platform/effect`'s declared order.
const SERVE_CLOSED: i8 = 5;

/// `ServeFailure::Unsupported`'s, which is what a URL this double cannot dial
/// answers — the same cause a real client gives a scheme it cannot speak.
const SERVE_UNSUPPORTED: i8 = 3;

/// What a socket the script ran out on closes with: 1000, which
/// `core/net/websocket` reads as `.Normal`.
const CLOSED_NORMALLY: i64 = 1000;

/// `Connected` — `{ socket: Int, status: Int, headers: [Header], body: [U8] }`.
///
/// Transcribed here rather than borrowed from `net.rs`, which is [`BuriSent`]'s
/// arrangement: the shape gets a name a reader can check against the Buri
/// declaration, in the file that writes it.
#[repr(C)]
struct BuriConnected {
    socket: i64,
    status: i64,
    headers: BuriList,
    body: BuriList,
}

/// `Received` — `{ frame: Frame, text: Str, data: [U8], code: Int }`.
#[repr(C)]
struct BuriReceived {
    frame: i8,
    /// Zeros: Buri code reads every byte of a list element, padding too
    /// (`stencil/glue.rs`'s `unless_spare`).
    pad: [u8; 7],
    text: BuriStr,
    data: BuriList,
    code: i64,
}

/// `ServeError` — `{ cause: ServeFailure, detail: Str }`.
#[repr(C)]
struct BuriServeError {
    cause: i8,
    /// Zeros: Buri code reads every byte of a list element, padding too
    /// (`stencil/glue.rs`'s `unless_spare`).
    pad: [u8; 7],
    detail: BuriStr,
}

/// `Message` — `enum { Text(Str), Binary([U8]) }`, which is how the script
/// arrives.
///
/// The value model lays an enum out as `tag ++ payload`, the payload area
/// starting at the first offset with its own alignment. A `Str` is three words
/// and eight-aligned, so the tag is one byte, the payload starts at 8, and the
/// whole is 32 — `net.rs`'s `BuriServe` is the same shape for the same reason.
#[repr(C)]
struct BuriMessage {
    tag: i8,
    payload: BuriMessagePayload,
}

/// `Message`'s payload area: a `Str` or a `[U8]`.
///
/// `ManuallyDrop` is Rust's rule for a union field rather than a claim about
/// ownership — nothing here owns anything, exactly as `[Header]` does not.
#[repr(C)]
union BuriMessagePayload {
    text: std::mem::ManuallyDrop<BuriStr>,
    data: std::mem::ManuallyDrop<BuriList>,
}

/// The `[Message]` script, read into the flat records this double keeps.
///
/// A tag no variant has is dropped rather than refused. It cannot arise from a
/// program this toolchain built, and a double that aborted on it would be
/// reporting a toolchain bug as a test failure.
///
/// # Safety
/// `ptr` must address `len` live `Message` values.
unsafe fn script_of(ptr: *const u8, len: u64) -> Vec<Scripted> {
    let mut out = Vec::new();
    if ptr.is_null() || len == 0 {
        return out;
    }
    for index in 0..len as usize {
        // SAFETY: the caller promises `len` live elements at `Message`'s own
        // stride.
        let element = unsafe { &*ptr.cast::<BuriMessage>().add(index) };
        match element.tag {
            // SAFETY: the tag says which arm of the union is live, and an
            // element of a live list holds a live `Str` view.
            0 => {
                let text = unsafe { element.payload.text.as_str() }.into_owned();
                out.push(Scripted {
                    frame: FRAME_TEXT,
                    text,
                    data: Vec::new(),
                });
            }
            // SAFETY: as above, for a `[U8]` whose stride is one.
            1 => {
                let list = unsafe { &element.payload.data };
                let data = if list.ptr.is_null() || list.len == 0 {
                    Vec::new()
                } else {
                    // SAFETY: the list is live and a `[U8]`'s payload is its
                    // bytes.
                    unsafe { std::slice::from_raw_parts(list.ptr, list.len as usize) }.to_vec()
                };
                out.push(Scripted {
                    frame: FRAME_BINARY,
                    text: String::new(),
                    data,
                });
            }
            _ => {}
        }
    }
    out
}

/// `TestSockets::dialling(messages)` — a client that will deliver those messages
/// on a socket of that double's.
///
/// # Safety
/// The `[Message]` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_sockets_dialling(
    sockets: i64,
    ptr: *const u8,
    len: u64,
) -> i64 {
    // SAFETY: forwarded.
    let script = unsafe { script_of(ptr, len) };
    install(Slot::Client {
        owner: sockets,
        socket: None,
        script,
        next: 0,
        gone: false,
    })
}

/// Whether a URL is one this double will pretend to dial.
///
/// The scheme and nothing else. A double that parsed a URL properly would be a
/// second implementation of the thing under test, and what a test wants from
/// here is the refusal path with no network — so `ws://` and `wss://` succeed
/// and everything else is the `.Err` a real client answers for a scheme it
/// cannot speak.
fn dialable(url: &str) -> bool {
    url.starts_with("ws://") || url.starts_with("wss://")
}

/// `TestWebSocketClient::connectSocket` — a socket of the `sockets()` double
/// this client was built with, and a `101` with nothing in it.
///
/// # Safety
/// The URL must be a live `Str` view; both out-pointers writable and aligned.
#[expect(
    private_interfaces,
    reason = "the out-pointers' shapes are file-private transcriptions; C sees no Rust visibility"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_web_socket_client_connect_socket(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriConnected,
    err: *mut BuriServeError,
) -> i32 {
    let _fx = EffectGuard::enter("connectSocket");
    // SAFETY: the caller promises the range.
    let url = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let wire_client = with(handle, None, |slot| match slot {
        Slot::WireClient(ops) => Some(std::sync::Arc::clone(ops)),
        _ => None,
    });
    if let Some(ops) = wire_client {
        return match ops.connect(&url) {
            Ok(socket) => {
                let value = BuriConnected {
                    socket,
                    status: 101,
                    headers: list_of_headers(&[]),
                    body: list_of_bytes(&[]),
                };
                // SAFETY: the caller promises a writable destination.
                unsafe { out.write(value) };
                BURI_OK
            }
            Err((cause, detail)) => {
                // SAFETY: the caller promises a writable destination.
                unsafe {
                    err.write(BuriServeError {
                        cause,
                        pad: [0; 7],
                        detail: str_of(&detail),
                    })
                };
                0
            }
        };
    }
    if !dialable(&url) {
        let detail =
            format!("this is not a WebSocket URL: `{url}` names neither `ws://` nor `wss://`");
        // SAFETY: the caller promises a writable destination.
        unsafe {
            err.write(BuriServeError {
                cause: SERVE_UNSUPPORTED,
                pad: [0; 7],
                detail: str_of(&detail),
            })
        };
        return 0;
    }
    // Two locks and not one, because [`lock`] is not reentrant: the mint is a
    // slot of the same table, so it happens outside the `with` that records it.
    let owner = with(handle, -1, |slot| match slot {
        Slot::Client { owner, .. } => *owner,
        _ => -1,
    });
    let socket = buri_rt_host_testing_sockets_open(owner);
    // **Every dial starts the script again.** `connect` returns when a socket
    // closes and reconnecting is a loop around it, so a double that delivered
    // its messages once would answer the second dial with a socket that was
    // already spent — and a reconnect loop written against it would read as
    // working while proving nothing. So the new socket takes the place of the
    // old one, the cursor goes back to the front, and `gone` comes down.
    with(handle, (), |slot| {
        if let Slot::Client {
            socket: held,
            next,
            gone,
            ..
        } = slot
        {
            *held = Some(socket);
            *next = 0;
            *gone = false;
        }
    });
    let value = BuriConnected {
        socket,
        status: 101,
        headers: list_of_headers(&[]),
        body: list_of_bytes(&[]),
    };
    // SAFETY: the caller promises a writable destination.
    unsafe { out.write(value) };
    BURI_OK
}

/// `TestWebSocketClient::connectReceive` — the next scripted message, or the
/// close that ends the script.
///
/// A socket this client did not mint is `.Err(.Closed)`, which is the same
/// answer a spent one gives: "a handle that names no open socket is one that has
/// already gone" is `effect Sockets`' sentence, and this is it from the reading
/// side.
///
/// # Safety
/// Both out-pointers writable and aligned.
#[expect(
    private_interfaces,
    reason = "the out-pointers' shapes are file-private transcriptions; C sees no Rust visibility"
)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_web_socket_client_connect_receive(
    handle: i64,
    socket: i64,
    out: *mut BuriReceived,
    err: *mut BuriServeError,
) -> i32 {
    let _fx = EffectGuard::enter("connectReceive");
    let wire_client = with(handle, None, |slot| match slot {
        Slot::WireClient(ops) => Some(std::sync::Arc::clone(ops)),
        _ => None,
    });
    if let Some(ops) = wire_client {
        return match ops.receive(socket) {
            Ok(wf) => {
                let value = BuriReceived {
                    frame: wf.frame,
                    pad: [0; 7],
                    text: str_of(&wf.text),
                    data: list_of_bytes(&wf.data),
                    code: wf.code,
                };
                // SAFETY: the caller promises a writable destination.
                unsafe { out.write(value) };
                BURI_OK
            }
            Err((cause, detail)) => {
                // SAFETY: the caller promises a writable destination.
                unsafe {
                    err.write(BuriServeError {
                        cause,
                        pad: [0; 7],
                        detail: str_of(&detail),
                    })
                };
                0
            }
        };
    }
    // Whose socket this is, and whether the close has already been answered on
    // it. `-1` is "not this client's socket", which a made-up handle and
    // another client's both reach.
    let (owner, gone) = with(handle, (-1, true), |slot| match slot {
        Slot::Client {
            owner,
            socket: held,
            gone,
            ..
        } if *held == Some(socket) => (*owner, *gone),
        _ => (-1, true),
    });
    if gone {
        // SAFETY: the caller promises a writable destination.
        unsafe {
            err.write(BuriServeError {
                cause: SERVE_CLOSED,
                pad: [0; 7],
                detail: str_of("this socket has already closed"),
            })
        };
        return 0;
    }
    // Whether the program has closed the socket out from under the script.
    // Asked outside the `with` below, for the reentrancy reason above.
    let open = writable(owner, socket);
    let next = with(handle, None, |slot| match slot {
        Slot::Client { script, next, .. } => {
            let message = script.get(*next).filter(|_| open)?;
            *next += 1;
            Some((message.frame, message.text.clone(), message.data.clone()))
        }
        _ => None,
    });
    let Some((frame, text, data)) = next else {
        // The script has run out, or the program closed the socket. Either way
        // this socket is finished, and the close is answered **once**: the
        // socket is closed on the double that owns it so a later send is
        // dropped, `gone` goes up, and the next `connectReceive` is `.Err`.
        //
        // A program that closed the socket itself is told the same thing rather
        // than getting the error straight away, because `core/net/websocket`
        // runs `onClose` off this answer — and a client whose `onMessage`
        // hung up would otherwise reach that hook as `.Abnormal`.
        //
        // **The reason is the one the program chose.** A socket the program
        // closed already carries the code `socketClose` was given, and that is
        // what a real client reads back for a close it started (`net.rs`'s
        // `told`); a script that simply ran out is a close with no program
        // behind it, which is `.Normal`. So the code is read from the socket
        // when the program closed it — `open` is `false` there — and is
        // [`CLOSED_NORMALLY`] otherwise, which is also what the close below
        // records for the socket the script ended.
        let code = if open {
            CLOSED_NORMALLY
        } else {
            closed_with(socket)
        };
        with(handle, (), |slot| {
            if let Slot::Client { gone, .. } = slot {
                *gone = true;
            }
        });
        // SAFETY: null pointer with zero length is a valid empty view.
        unsafe {
            buri_rt_host_testing_test_sockets_socket_close(
                owner,
                socket,
                CLOSED_NORMALLY,
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
            );
        }
        let value = BuriReceived {
            frame: FRAME_CLOSED,
            pad: [0; 7],
            text: str_of(""),
            data: list_of_bytes(&[]),
            code,
        };
        // SAFETY: the caller promises a writable destination.
        unsafe { out.write(value) };
        return BURI_OK;
    };
    let value = BuriReceived {
        frame,
        pad: [0; 7],
        text: str_of(&text),
        data: list_of_bytes(&data),
        code: 0,
    };
    // SAFETY: the caller promises a writable destination.
    unsafe { out.write(value) };
    BURI_OK
}

// -- `platform/effect/testing`'s call log -----------------------------------------
//
// One append-only log per handle: `Slot::Fs`'s, `Slot::Net`'s and
// `Slot::Stdin`'s. What a double answers comes from its fixture and what it was
// *asked* comes from here, and the two are separate because a test asserting on
// a call is asking a different question from one asserting on an outcome.
//
// **In completion order**, which is what `calls()` promises. Nothing here
// suspends yet, so completion order is program order — but the recording is
// still done on the way *out* of a call rather than on the way in, by
// [`Recording`]'s `Drop`, so that the day a call can be in flight the order
// does not have to be revisited. That is also what makes one line per method
// enough: a refusal returns early and is recorded exactly as an answer is.
//
// The three `Buri*Call` records below are the Buri types' layouts, and they are
// `#[repr(C)]` for `value.rs`'s reason: the value model lays a struct out in
// declaration order at natural alignment under C rules, so a `#[repr(C)]`
// record of the same fields *is* the layout rather than a description of it.

/// `FsCall` — `struct { name: Str, path: Str, body: Str }`, three `Str`s end to
/// end.
#[repr(C)]
struct BuriFsCall {
    name: BuriStr,
    path: BuriStr,
    body: BuriStr,
}

/// `NetCall(Request)` — a newtype *is* its field, and `Request` is
/// `{ method: Method, url: Str, headers: [Header], body: [U8] }`.
///
/// `Method` is seven payload-free variants, which the first niche makes the tag
/// itself — an `i8`, since `middle::layout` gives every enum of at most 256
/// variants one. It is the only discriminant this file writes, and
/// `cli/tests/conformance/lib/semantics/test/host_testing.buri` asserts a round
/// trip through all seven on every backend.
#[repr(C)]
struct BuriNetCall {
    method: i8,
    /// Zeros: Buri code reads every byte of a list element, padding too
    /// (`stencil/glue.rs`'s `unless_spare`).
    pad: [u8; 7],
    url: BuriStr,
    headers: BuriList,
    body: BuriList,
    timeout_millis: i64,
}

/// `TcpCall` — `struct { name: Str, host: Str, port: Int, stream: Int,
/// limit: Int, body: [U8] }`, in declaration order at natural alignment.
#[repr(C)]
struct BuriTcpCall {
    name: BuriStr,
    host: BuriStr,
    port: i64,
    stream: i64,
    limit: i64,
    body: BuriList,
}

/// `StdinCall` — `struct { name: Str, count: Int }`.
#[repr(C)]
struct BuriStdinCall {
    name: BuriStr,
    count: i64,
}

/// `SpawnCall` — `struct { program: Str, arguments: [Str] }`, so a 24-byte
/// `Str` and a 16-byte list back to back.
#[repr(C)]
struct BuriSpawnCall {
    program: BuriStr,
    arguments: BuriList,
}

/// `SignalSent` — `struct { child: Int, signal: Int }`.
#[repr(C)]
struct BuriSignalSent {
    child: i64,
    signal: i64,
}

/// A `[T]` of one of the four records this file writes — the three above and
/// [`BuriSent`]: one block of `size_of::<T>()` strides, each written in place.
///
/// [`list_of_pairs`] with the element type abstracted, and the same two
/// promises: the stride is a multiple of 8 and the payload is 16-aligned, so
/// every element is 8-aligned; and each element's strings are their own blocks.
fn list_of<T, S>(items: &[S], element: impl Fn(&S) -> T) -> BuriList {
    let stride = size_of::<T>();
    if items.is_empty() {
        return BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
    }
    let bytes = items.len().saturating_mul(stride);
    let ptr = crate::memory::buri_rt_alloc(bytes as u64);
    for (i, item) in items.iter().enumerate() {
        // SAFETY: `i * stride` is within the `items.len() * stride` block, and
        // the destination is 8-aligned because the payload is 16-aligned and
        // every one of the four strides is a multiple of 8.
        unsafe {
            ptr.add(i.saturating_mul(stride))
                .cast::<T>()
                .write(element(item))
        };
    }
    BuriList {
        ptr,
        len: items.len() as u64,
    }
}

/// One call, appended to `handle`'s log when it goes out of scope.
///
/// Which is where the call *completes*, whichever arm returned it — an early
/// refusal and a plain answer are one line at the top of the function rather
/// than two call sites that could drift apart.
struct Recording {
    handle: i64,
    call: Option<Call>,
}

/// What a [`Recording`] is holding until the call it names finishes.
enum Call {
    Fs(FsLog),
    Stdin(StdinLog),
}

impl Drop for Recording {
    fn drop(&mut self) {
        let Some(call) = self.call.take() else { return };
        let fx_name = match &call {
            Call::Fs(one) => Some(one.name),
            Call::Stdin(_) => None,
        };
        with(self.handle, (), |slot| match (slot, call) {
            (Slot::Fs { calls, .. }, Call::Fs(one)) => calls.push(one),
            (Slot::Stdin { calls, .. }, Call::Stdin(one)) => calls.push(one),
            _ => {}
        });
        if let Some(name) = fx_name {
            yield_effect_after(name);
        }
    }
}

/// A `TestFileSystem` call, recorded on the **view** it was made through.
///
/// The view and not the store: `calls()` is per handle, so a builder's new
/// filesystem and `readOnly`'s new view each start with an empty log, and the
/// calls a test reads back are the ones made through the value it put in the
/// context.
fn recording_fs(handle: i64, name: &'static str, path: &str, body: impl Into<String>) -> Recording {
    yield_effect_before(name);
    Recording {
        handle,
        call: Some(Call::Fs(FsLog {
            name,
            path: path.to_string(),
            body: body.into(),
        })),
    }
}

/// A `TestStdin` read, recorded on the stream it was made through.
fn recording_stdin(handle: i64, name: &'static str, count: i64) -> Recording {
    Recording {
        handle,
        call: Some(Call::Stdin(StdinLog { name, count })),
    }
}

/// `TestFileSystem.metadata(self, path) -> Result<Metadata, IoError>`.
///
/// A flat map holds no links, so `kind` is `.File` for a file, `.Directory` for
/// a path `makeDir` recorded, and never `.Symlink`. `modified` is the epoch: a
/// hermetic double has no clock behind it, and a timestamp that moved would be
/// the one value in a fixture nobody could write down.
///
/// # Safety
/// The range is readable; `out` is writable and aligned for a [`BuriMetadata`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_metadata(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut crate::host::BuriMetadata,
) -> i32 {
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "metadata", &path, "");
    let (store, _) = fs_view(handle);
    if let Some(size) = fs_file(store, &path, <[u8]>::len) {
        let value = crate::host::metadata_of(0, size as i64);
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out.write(value) };
        return BURI_OK;
    }
    let clean = fs_clean(&path).to_string();
    let directory = clean.is_empty()
        || with(store, false, |slot| match slot {
            Slot::Files { dirs, .. } => dirs.contains(&clean),
            _ => false,
        });
    if !directory {
        return IO_NOT_FOUND;
    }
    let value = crate::host::metadata_of(1, 0);
    // SAFETY: as above.
    unsafe { out.write(value) };
    BURI_OK
}

/// `TestFileSystem.readRange(self, path, at, count) -> Result<[U8], IoError>`.
///
/// Clamped at both ends: an offset past the end is the empty list, and a short
/// file gives back what it has. A negative offset or count is `.Other` with the
/// sentence the JavaScript double writes.
///
/// # Safety
/// The range is readable; both out-pointers writable and aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_read_range(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    at: i64,
    count: i64,
    out: *mut BuriList,
    out_err: *mut BuriStr,
) -> i32 {
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "readRange", &path, "");
    if at < 0 || count < 0 {
        // SAFETY: the caller promises a writable destination.
        unsafe { out_err.write(str_of("a negative offset or count")) };
        return IO_OTHER;
    }
    let (store, _) = fs_view(handle);
    let window = |body: &[u8]| {
        let start = (at as usize).min(body.len());
        let end = start.saturating_add(count as usize).min(body.len());
        list_of_bytes(body.get(start..end).unwrap_or(&[]))
    };
    let Some(value) = fs_file(store, &path, window) else {
        return IO_NOT_FOUND;
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) };
    BURI_OK
}

/// `TestFileSystem.realPath(self, path) -> Result<Str, IoError>` — the path back.
///
/// There are no links and no `..` to resolve in a flat map, so what comes back
/// is what went in. A path that names nothing is still `.NotFound`, which is
/// the half of `realpath(3)` a double can keep.
///
/// # Safety
/// The range is readable; `out` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_real_path(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) -> i32 {
    // SAFETY: the caller promises the range.
    let path = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let _recorded = recording_fs(handle, "realPath", &path, "");
    let (store, _) = fs_view(handle);
    let clean = fs_clean(&path).to_string();
    let there = fs_file(store, &path, |_| ()).is_some()
        || clean.is_empty()
        || with(store, false, |slot| match slot {
            Slot::Files { dirs, .. } => dirs.contains(&clean),
            _ => false,
        });
    if !there {
        return IO_NOT_FOUND;
    }
    let value = str_of(&path);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) };
    BURI_OK
}

/// `TestFileSystem.copyFile(self, source, destination) -> Result<(), IoError>`.
///
/// `.Err(.ReadOnly)` through an attenuated view, `.Err(.NotFound)` where the
/// source is not there, and `fs_parents`' answer for the destination's
/// directory — the answers `renameFile` gives, minus the move.
///
/// # Safety
/// Both ranges are readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_copy_file(
    handle: i64,
    _fbase: *mut u8,
    fptr: *const u8,
    flen: u64,
    _tbase: *mut u8,
    tptr: *const u8,
    tlen: u64,
) -> i32 {
    let (store, read_only) = fs_view(handle);
    // SAFETY: the caller promises both ranges.
    let (from, to) = unsafe {
        (
            String::from_utf8_lossy(view(fptr, flen)).into_owned(),
            String::from_utf8_lossy(view(tptr, tlen)).into_owned(),
        )
    };
    let _recorded = recording_fs(handle, "copyFile", &from, &to);
    if read_only {
        return IO_READ_ONLY;
    }
    let Some(body) = fs_file(store, &from, <[u8]>::to_vec) else {
        return IO_NOT_FOUND;
    };
    fs_put(store, to, body)
}

/// `TestEnvironment::currentDirectory` — `/`, whatever the machine running the suite is.
///
/// A double that answered the runner's own directory would give one test two
/// answers on two machines, which is the one thing a hermetic double is for.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_environment_current_directory(
    _handle: i64,
    out: *mut BuriStr,
) {
    let value = str_of("/");
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `TestEnvironment::allVariables` — the variables a test set, **sorted by name**.
///
/// Sorted, unlike the real thing: a hermetic double owes a test one order, and
/// the JavaScript half sorts for the same reason. The **last** binding of a
/// name wins, as `variable` does.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_environment_all_variables(
    handle: i64,
    out: *mut BuriList,
) {
    let vars = with(handle, Vec::new(), |slot| match slot {
        Slot::Env { vars, .. } => vars.clone(),
        _ => Vec::new(),
    });
    let mut named: Vec<(String, String)> = Vec::new();
    for (name, value) in vars {
        match named.iter_mut().find(|(k, _)| *k == name) {
            Some(entry) => entry.1 = value,
            None => named.push((name, value)),
        }
    }
    named.sort_by(|a, b| a.0.cmp(&b.0));
    let value = list_of_headers(&named);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `TestEnvironment::operatingSystemName` — `test`.
///
/// A double is not an operating system, and answering `linux` on a Mac would be
/// a lie a program could branch on.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_environment_operating_system_name(
    _handle: i64,
    out: *mut BuriStr,
) {
    let value = str_of("test");
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `newSpawn()` — a fresh, empty log, and the handle that names it.
///
/// [`buri_rt_host_testing_new_net`]'s shape and its reason: `spawn()` is a Buri
/// body, because the scripted answer in the other field holds an `IoError` and
/// `lib.rs` §2.1 cannot hand one back across a row.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_new_spawn() -> i64 {
    install(Slot::Spawn {
        calls: Vec::new(),
        children: Vec::new(),
        signals: Vec::new(),
    })
}

/// `recordSpawn(handle, plan)` — one command, recorded.
///
/// The program and its arguments and nothing else: a `SpawnCall` a test writes
/// down should be short enough to read.
///
/// # Safety
/// `xs` points at `count` [`BuriStr`]s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_record_spawn(handle: i64, xs: *const u8, count: u64) {
    // SAFETY: forwarded to the caller.
    let plan = unsafe { strings(xs, count) };
    // The plan is the program, the working directory, the two output files and
    // then the arguments, which is `spawnProcess`'s own encoding: the split
    // happens here because a Buri body would need an `Allocator` to make the
    // two lists and an effect method takes only `self`.
    let program = plan.first().cloned().unwrap_or_default();
    let arguments: Vec<String> = plan.iter().skip(4).cloned().collect();
    with(handle, (), |slot| {
        if let Slot::Spawn { calls, .. } = slot {
            calls.push(SpawnLog { program, arguments });
        }
    });
}

/// `spawnCalls(handle)` — every command run through this double, in order.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_spawn_calls(handle: i64, out: *mut BuriList) {
    let calls = with(handle, Vec::new(), |slot| match slot {
        Slot::Spawn { calls, .. } => calls
            .iter()
            .map(|c| (c.program.clone(), c.arguments.clone()))
            .collect(),
        _ => Vec::new(),
    });
    let value = list_of(&calls, |(program, arguments): &(String, Vec<String>)| {
        BuriSpawnCall {
            program: str_of(program),
            arguments: list_of_strs(arguments),
        }
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `spawnStart(handle, code)` — a running child that exits with `code` when
/// waited on. Its id is its place in the list, from one.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_spawn_start(handle: i64, code: i64) -> i64 {
    with(handle, 0, |slot| match slot {
        Slot::Spawn { children, .. } => {
            children.push(TestChild { code, status: None });
            children.len() as i64
        }
        _ => 0,
    })
}

/// `spawnSignal(handle, child, signal)` — logged, and a running child ended
/// unless it is `core/process`'s stop (`-4`) or continue (`-5`).
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_spawn_signal(handle: i64, child: i64, signal: i64) {
    with(handle, (), |slot| {
        if let Slot::Spawn {
            children, signals, ..
        } = slot
        {
            signals.push((child, signal));
            let ended = match signal {
                -1 => Some(-2),
                -2 => Some(-15),
                -3 => Some(-9),
                -4 | -5 => None,
                n => Some(-n),
            };
            if let (Some(status), Some(it)) = (ended, test_child(children, child))
                && it.status.is_none()
            {
                it.status = Some(status);
            }
        }
    });
}

/// `spawnExited(handle, child)` — whether a signal or a wait has ended it.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_spawn_exited(handle: i64, child: i64) -> u8 {
    with(handle, 1, |slot| match slot {
        Slot::Spawn { children, .. } => {
            test_child(children, child).map_or(1, |it| u8::from(it.status.is_some()))
        }
        _ => 1,
    })
}

/// `spawnWait(handle, child)` — its status, ending a running child with its
/// code first.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_spawn_wait(handle: i64, child: i64) -> i64 {
    with(handle, 0, |slot| match slot {
        Slot::Spawn { children, .. } => test_child(children, child).map_or(0, |it| {
            let code = it.code;
            *it.status.get_or_insert(code)
        }),
        _ => 0,
    })
}

/// `spawnSignals(handle)` — every signal sent, in order.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_spawn_signals(handle: i64, out: *mut BuriList) {
    let signals = with(handle, Vec::new(), |slot| match slot {
        Slot::Spawn { signals, .. } => signals.clone(),
        _ => Vec::new(),
    });
    let value = list_of(&signals, |&(child, signal): &(i64, i64)| BuriSignalSent {
        child,
        signal,
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// The child a double's id names: one more than its index.
fn test_child(children: &mut [TestChild], id: i64) -> Option<&mut TestChild> {
    let index = usize::try_from(id.checked_sub(1)?).ok()?;
    children.get_mut(index)
}

/// `TestFileSystem::calls` — every call through this view, in completion order.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fs_calls(handle: i64, out: *mut BuriList) {
    let calls = with(handle, Vec::new(), |slot| match slot {
        Slot::Fs { calls, .. } => calls
            .iter()
            .map(|c| (c.name, c.path.clone(), c.body.clone()))
            .collect(),
        _ => Vec::new(),
    });
    let value = list_of(
        &calls,
        |(name, path, body): &(&'static str, String, String)| BuriFsCall {
            name: str_of(name),
            path: str_of(path),
            body: str_of(body),
        },
    );
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `TestStdin::calls` — every read through this stream, in completion order.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_stdin_calls(handle: i64, out: *mut BuriList) {
    let calls = with(handle, Vec::new(), |slot| match slot {
        Slot::Stdin { calls, .. } => calls.iter().map(|c| (c.name, c.count)).collect(),
        _ => Vec::new(),
    });
    let value = list_of(&calls, |(name, count): &(&'static str, i64)| {
        BuriStdinCall {
            name: str_of(name),
            count: *count,
        }
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `newNet()` — a fresh, empty log, and the handle that names it.
///
/// A bare `I64` rather than a slot-shaped value, in
/// `buri_rt_alloc_new_counter`'s shape and for its reason: `net()` is a Buri
/// body that builds the `TestNetwork` itself, because the responder in the other
/// field is a value the archive cannot make.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_new_net() -> i64 {
    install(Slot::Net {
        calls: Vec::new(),
        plan: -1,
    })
}

/// `netRebind(handle)` — a fresh, empty log carrying this one's plan.
///
/// `respond` answers a new network and a new log, because a network that shared
/// its receiver's log would report calls made to a different one; what it does
/// not change is what the test said would fail.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_net_rebind(handle: i64) -> i64 {
    install(Slot::Net {
        calls: Vec::new(),
        plan: slot_plan(handle),
    })
}

/// `netWithPlan(handle)` — a fresh, empty log with a fresh, empty plan.
///
/// [`buri_rt_host_testing_fs_with_plan`] for the network, retiring the replaced
/// plan for the same reason.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_net_with_plan(handle: i64) -> i64 {
    retire(slot_plan(handle));
    let plan = install(Slot::Plan {
        entries: Vec::new(),
        retired: false,
    });
    install(Slot::Net {
        calls: Vec::new(),
        plan,
    })
}

/// `recordFetch(handle, method, url, headers, body, timeoutMillis)` — one
/// request, recorded after the responder has answered it.
///
/// The five pieces are `Request`'s five fields flattened by §2 rule 1: the
/// method's variant index, the URL's three `Str` leaves, two `(ptr, len)`
/// pairs, and the bound in milliseconds. They are put back together by
/// [`buri_rt_host_testing_net_calls`].
///
/// # Safety
/// The URL view, the `[Header]` and the `[U8]` must be live for the call.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn buri_rt_host_testing_record_fetch(
    handle: i64,
    method: i64,
    _ubase: *mut u8,
    uptr: *const u8,
    ulen: u64,
    hptr: *const u8,
    hlen: u64,
    bptr: *const u8,
    blen: u64,
    timeout_millis: i64,
) {
    let _fx = EffectGuard::enter("fetch");
    // SAFETY: the caller promises the range.
    let url = String::from_utf8_lossy(unsafe { view(uptr, ulen) }).into_owned();
    // SAFETY: the caller promises `hlen` live `Header`s at `hptr`.
    let headers = unsafe { header_pairs(hptr, hlen) };
    // SAFETY: the caller promises `blen` readable bytes; a `[U8]`'s stride is
    // one, so the payload is the octets themselves.
    let body = unsafe { view(bptr, blen) }.to_vec();
    let call = NetLog {
        method: method as i8,
        url,
        headers,
        body,
        timeout_millis,
    };
    with(handle, (), |slot| {
        if let Slot::Net { calls, .. } = slot {
            calls.push(call);
        }
    });
}

// ---------------------------------------------------------------------------
// `tcp()` — a connection with nothing behind it
// ---------------------------------------------------------------------------

/// `newTcp() -> I64` — a fresh double: nothing scripted, nothing recorded.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_new_tcp() -> i64 {
    install(Slot::Tcp {
        stream: Vec::new(),
        taken: 0,
        open: Vec::new(),
        calls: Vec::new(),
    })
}

/// `tcpStream(handle, bytes) -> I64` — a **new** double answering reads from
/// those octets.
///
/// A new one rather than an edit, on `TestStdin::bytes`'s rule: a builder
/// answers a value, so a test that keeps the receiver keeps what it had.
///
/// # Safety
/// `ptr`/`len` must be a readable range, or null with a zero length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_tcp_stream(
    _handle: i64,
    ptr: *const u8,
    len: u64,
) -> i64 {
    // SAFETY: forwarded.
    let stream = unsafe { view(ptr, len) }.to_vec();
    install(Slot::Tcp {
        stream,
        taken: 0,
        open: Vec::new(),
        calls: Vec::new(),
    })
}

/// `recordTcpConnect(handle, host, port) -> Int` — the dial, recorded, and the
/// stream handle it answers.
///
/// Handles start at one and only go up, exactly as `cli/runtime/tcp.rs`'s do:
/// a spent handle that came back would let a test write to a stream it had
/// closed and see it recorded against a live one.
///
/// # Safety
/// The host view must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_record_tcp_connect(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    port: i64,
) -> i64 {
    let _fx = EffectGuard::enter("tcpConnect");
    // SAFETY: forwarded.
    let host = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    with(handle, 0, |slot| {
        let Slot::Tcp { open, calls, .. } = slot else {
            return 0;
        };
        let stream = (calls.iter().filter(|c| c.name == "connect").count() as i64) + 1;
        calls.push(TcpLog {
            name: "connect",
            host,
            port,
            stream,
            limit: 0,
            body: Vec::new(),
        });
        open.push(stream);
        stream
    })
}

/// `recordTcpRead(handle, stream, limit) -> Option<[U8]>` — up to `limit`
/// octets off the scripted stream, and `.None` for a handle this double does
/// not hold open.
///
/// The empty list is the far side closing, which is what a script that has run
/// out answers — the same thing the real effect answers when the peer goes.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_record_tcp_read(
    handle: i64,
    stream: i64,
    limit: i64,
    out: *mut BuriList,
) -> i32 {
    let _fx = EffectGuard::enter("tcpRead");
    let taken = with(handle, None, |slot| {
        let Slot::Tcp {
            stream: script,
            taken,
            open,
            calls,
        } = slot
        else {
            return None;
        };
        if !open.contains(&stream) {
            return None;
        }
        calls.push(TcpLog {
            name: "read",
            host: String::new(),
            port: 0,
            stream,
            limit,
            body: Vec::new(),
        });
        let want = usize::try_from(limit).unwrap_or(0);
        let end = script.len().min(taken.saturating_add(want));
        let piece = script.get(*taken..end).unwrap_or(&[]).to_vec();
        *taken = end;
        Some(piece)
    });
    match taken {
        Some(bytes) => {
            let value = list_of_bytes(&bytes);
            // SAFETY: the caller promises a writable destination.
            unsafe { out.write(value) };
            crate::BURI_OK
        }
        None => 0,
    }
}

/// `recordTcpWrite(handle, stream, body) -> Bool` — the write, recorded. False
/// is a handle this double does not hold open, which the Buri body turns into
/// `.Err(.NotFound)`.
///
/// # Safety
/// `ptr`/`len` must be a readable range, or null with a zero length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_record_tcp_write(
    handle: i64,
    stream: i64,
    ptr: *const u8,
    len: u64,
) -> u8 {
    let _fx = EffectGuard::enter("tcpWrite");
    // SAFETY: forwarded.
    let body = unsafe { view(ptr, len) }.to_vec();
    with(handle, 0, |slot| {
        let Slot::Tcp { open, calls, .. } = slot else {
            return 0;
        };
        if !open.contains(&stream) {
            return 0;
        }
        calls.push(TcpLog {
            name: "write",
            host: String::new(),
            port: 0,
            stream,
            limit: 0,
            body,
        });
        1
    })
}

/// `recordTcpClose(handle, stream) -> ()` — the close, recorded, and the stream
/// forgotten.
///
/// Recorded whether or not the stream was open, because what a test asserts is
/// what the code under test *did*, and closing something twice is a thing a
/// program can do.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_record_tcp_close(handle: i64, stream: i64) {
    let _fx = EffectGuard::enter("tcpClose");
    with(handle, (), |slot| {
        let Slot::Tcp { open, calls, .. } = slot else {
            return;
        };
        calls.push(TcpLog {
            name: "close",
            host: String::new(),
            port: 0,
            stream,
            limit: 0,
            body: Vec::new(),
        });
        open.retain(|s| *s != stream);
    });
}

/// `tcpCalls(handle) -> [TcpCall]` — every call through this double, in the
/// order they completed.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_tcp_calls(handle: i64, out: *mut BuriList) {
    let calls = with(handle, Vec::new(), |slot| match slot {
        Slot::Tcp { calls, .. } => calls.clone(),
        _ => Vec::new(),
    });
    let value = list_of(&calls, |call: &TcpLog| BuriTcpCall {
        name: str_of(call.name),
        host: str_of(&call.host),
        port: call.port,
        stream: call.stream,
        limit: call.limit,
        body: list_of_bytes(&call.body),
    });
    // SAFETY: the caller promises a writable destination.
    unsafe { out.write(value) };
}

/// The name/value pairs of a `[Header]` argument.
///
/// `Header` is two `Str`s end to end, which is [`BuriPair`]'s shape — the same
/// element [`list_of_pairs`] writes, read the other way.
///
/// # Safety
/// `ptr` is the payload of a live `[Header]` of `len` elements, or null with a
/// zero length.
unsafe fn header_pairs(ptr: *const u8, len: u64) -> Vec<(String, String)> {
    let stride = size_of::<BuriPair>();
    let mut out = Vec::new();
    if ptr.is_null() {
        return out;
    }
    for i in 0..len as usize {
        // SAFETY: the caller promises `len` elements at `ptr`.
        let element = unsafe { &*ptr.add(i.saturating_mul(stride)).cast::<BuriPair>() };
        // SAFETY: an element of a live list holds live `Str` views.
        out.push(unsafe {
            (
                element.key.as_str().into_owned(),
                element.value.as_str().into_owned(),
            )
        });
    }
    out
}

/// `netCalls(handle)` — every request through this network, in the order they
/// were answered.
///
/// By the handle and not by the `TestNetwork`: that value carries a responder as
/// well, and an argument crosses as its leaves, so `self` would arrive here as
/// a handle *and* a `{ code, env }` pair this side has no name for.
/// `TestNetwork.calls` is the Buri body that unwraps it.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_net_calls(handle: i64, out: *mut BuriList) {
    let calls = with(handle, Vec::new(), |slot| match slot {
        Slot::Net { calls, .. } => calls.clone(),
        _ => Vec::new(),
    });
    let value = list_of(&calls, |call: &NetLog| BuriNetCall {
        method: call.method,
        pad: [0; 7],
        url: str_of(&call.url),
        headers: crate::value::list_of_headers(&call.headers),
        body: list_of_bytes(&call.body),
        timeout_millis: call.timeout_millis,
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `spelled(body)` — the text these octets spell, replacing what is not UTF-8.
///
/// The decode `readFile` already does on the way out of a byte fixture, reached
/// by an `FsCall` constructor rather than by a filesystem: a test writing a call
/// down performs no effect and so has no context to decode with.
///
/// # Safety
/// `ptr` is readable for `len` bytes, or null with a zero length; `out` is
/// writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_spelled(ptr: *const u8, len: u64, out: *mut BuriStr) {
    // SAFETY: the caller promises the range.
    let body = unsafe { view(ptr, len) };
    let value = str_of(&String::from_utf8_lossy(body));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

// ---------------------------------------------------------------------------
// The fault plan's promise
// ---------------------------------------------------------------------------
//
// The plan itself is a Buri value and is matched there, by the `Equal` the `Call`
// records derive: an `IoError` carries a `Str` on `.Other` and `lib.rs` §2.1
// cannot name an error variant that carries anything, so a plan the archive held
// could not hand its errors back. What is here is the half a program cannot
// keep — *which entries have fired* — because the block that would ask has
// returned by the time the answer matters.
//
// So `faults` installs a [`Slot::Plan`] and then tells this side, one entry at a
// time, what each fault would read like in a failure message. The pieces are the
// program's and the sentence is assembled here, which is the same division
// `note_failure` already makes: the compiler's `Show` renders the values and
// this file writes the line.

/// `IoError`'s variant names, in declaration order in `platform/effect`, as a
/// failure message spells them.
///
/// The indices are `ioCode`'s, and the two lists are held together by
/// `conformance/lib/semantics/test/host_testing.buri`, which asserts the message
/// for a fault of each shape.
const IO_ERROR_NAMES: [&str; 7] = [
    ".NotFound",
    ".PermissionDenied",
    ".ReadOnly",
    ".AlreadyExists",
    ".NotADirectory",
    ".CrossDevice",
    ".Other",
];

/// `NetError`'s variant names, in declaration order — `netCode`'s indices.
const NET_ERROR_NAMES: [&str; 5] = [".Timeout", ".Refused", ".BadUrl", ".Transport", ".Aborted"];

/// One error, as a message names it: the variant, and the text it carries where
/// it carries any.
fn error_shown(names: &[&str], code: i64, payload: &str) -> String {
    let name = usize::try_from(code)
        .ok()
        .and_then(|i| names.get(i))
        .copied()
        .unwrap_or("?");
    if payload.is_empty() {
        name.to_string()
    } else {
        format!("{name}(\"{payload}\")")
    }
}

/// Adds one entry to the plan the handle names, with only its call spelled.
///
/// The other half arrives in a second call, and the split is the frame-threaded
/// backend's: `stencil/abi.rs`'s `MAX_INT_ARGS` is ten and a `Str` is three of
/// them, so one row carrying a call *and* an error would be fifteen.
fn plan_push(handle: i64, shown: String) {
    let plan = slot_plan(handle);
    with(plan, (), |slot| {
        if let Slot::Plan { entries, .. } = slot {
            entries.push(PlanEntry {
                shown,
                fired: false,
            });
        }
    });
}

/// `addFsFault(handle, name, path, body)` — the call half of one entry of a
/// filesystem's plan, as a failure message would spell it.
///
/// The call's three fields rather than an `FsCall`: this side does not read Buri
/// records, and `describeFsPlan` is already walking the plan to get here.
///
/// # Safety
/// Each pointer must address its byte length, or be null with a zero length.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn buri_rt_host_testing_add_fs_fault(
    handle: i64,
    _name_base: *mut u8,
    name: *const u8,
    name_len: u64,
    _path_base: *mut u8,
    path: *const u8,
    path_len: u64,
    _body_base: *mut u8,
    body: *const u8,
    body_len: u64,
) {
    // SAFETY: the caller promises each range.
    let (name, path, body) = unsafe {
        (
            String::from_utf8_lossy(view(name, name_len)).into_owned(),
            String::from_utf8_lossy(view(path, path_len)).into_owned(),
            String::from_utf8_lossy(view(body, body_len)).into_owned(),
        )
    };
    let call = if body.is_empty() {
        format!("{name}(\"{path}\")")
    } else {
        format!("{name}(\"{path}\", \"{body}\")")
    };
    plan_push(handle, call);
}

/// `addNetFault(handle, url)` — the call half of one entry of a network's plan.
///
/// The URL and not the whole request: matching is `NetCall`'s derived `Equal` and
/// reads every field of it, and a message that named every header would be a
/// paragraph where a reader wants a line.
///
/// # Safety
/// The pointer must address its byte length, or be null with a zero length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_add_net_fault(
    handle: i64,
    _url_base: *mut u8,
    url: *const u8,
    url_len: u64,
) {
    // SAFETY: the caller promises the range.
    let url = unsafe { String::from_utf8_lossy(view(url, url_len)).into_owned() };
    plan_push(handle, format!("fetch(\"{url}\")"));
}

/// `faultFails(handle, nth, code, payload)` — the failure half of the entry the
/// call above just added, for whichever double added it.
///
/// One row for both, which is what the split turned out to be worth: a fault
/// fails the same way whatever it names, and the error's variant index is the
/// only thing that differs — `IoError`'s or `NetError`'s, told apart by the
/// slot the plan hangs from.
///
/// # Safety
/// The pointer must address its byte length, or be null with a zero length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_fault_fails(
    handle: i64,
    nth: i64,
    code: i64,
    _payload_base: *mut u8,
    payload: *const u8,
    payload_len: u64,
) {
    // SAFETY: the caller promises the range.
    let payload = unsafe { String::from_utf8_lossy(view(payload, payload_len)).into_owned() };
    let names: &[&str] = match slot_kind(handle) {
        Kind::Net => &NET_ERROR_NAMES,
        Kind::Fs => &IO_ERROR_NAMES,
    };
    let error = error_shown(names, code, &payload);
    let plan = slot_plan(handle);
    with(plan, (), |slot| {
        if let Slot::Plan { entries, .. } = slot
            && let Some(entry) = entries.last_mut()
        {
            entry.shown.push_str(&format!(" fails {error}"));
            if nth != 0 {
                entry.shown.push_str(&format!(" on call {nth}"));
            }
        }
    });
}

/// Which double a handle names, which is which error enum its plan spells.
enum Kind {
    Fs,
    Net,
}

fn slot_kind(handle: i64) -> Kind {
    let table = lock();
    match usize::try_from(handle).ok().and_then(|i| table.get(i)) {
        Some(Slot::Net { .. }) => Kind::Net,
        _ => Kind::Fs,
    }
}

/// `noteFault(handle, index)` — the entry at `index` has fired.
///
/// Idempotent: a `fails` entry fires on every matching call and the promise is
/// kept by the first of them.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_note_fault(handle: i64, index: i64) {
    let plan = slot_plan(handle);
    with(plan, (), |slot| {
        if let Slot::Plan { entries, .. } = slot
            && let Some(entry) = usize::try_from(index).ok().and_then(|i| entries.get_mut(i))
        {
            entry.fired = true;
        }
    });
}

/// `noteFsCall(handle, name, path, body)` — one call on the path that never
/// reached the row that would have recorded it.
///
/// A call the plan failed is a call: the code under test asked the filesystem
/// for something and was answered. The eleven rows record through [`Recording`]
/// on their way out; this is the twelfth way in, and it is a plain push because
/// there is nothing to guard — the answer is already decided.
///
/// # Safety
/// Each pointer must address its byte length, or be null with a zero length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_note_fs_call(
    handle: i64,
    _name_base: *mut u8,
    name: *const u8,
    name_len: u64,
    _path_base: *mut u8,
    path: *const u8,
    path_len: u64,
    _body_base: *mut u8,
    body: *const u8,
    body_len: u64,
) {
    // SAFETY: the caller promises each range.
    let (name, path, body) = unsafe {
        (
            String::from_utf8_lossy(view(name, name_len)).into_owned(),
            String::from_utf8_lossy(view(path, path_len)).into_owned(),
            String::from_utf8_lossy(view(body, body_len)).into_owned(),
        )
    };
    // The name is one of the eleven the constructors write, so it is matched
    // back onto the `&'static str` the log holds rather than leaked: a log
    // entry's name is not a string a program invented.
    let known = FS_CALL_NAMES
        .iter()
        .find(|n| **n == name)
        .copied()
        .unwrap_or("");
    with(handle, (), |slot| {
        if let Slot::Fs { calls, .. } = slot {
            calls.push(FsLog {
                name: known,
                path,
                body,
            });
        }
    });
}

/// The names an `FsCall` can carry, which are the sixteen methods of `FileSystemRead`
/// and `FileSystemWrite`.
///
/// **Every one of them, or a fault on the missing one records a call with no
/// name.** `removeDir` was absent for as long as this list was eleven long, and
/// the symptom is quiet: the plan fires, the answer is right, and `calls()`
/// reports an entry no constructor can match.
const FS_CALL_NAMES: [&str; 16] = [
    "readFile",
    "writeFile",
    "fileExists",
    "readDir",
    "readFileBytes",
    "writeFileBytes",
    "appendFile",
    "renameFile",
    "removeFile",
    "removeDir",
    "makeDir",
    "syncFile",
    "metadata",
    "readRange",
    "realPath",
    "copyFile",
];

// ---------------------------------------------------------------------------
// The runner's side of a native test binary
// ---------------------------------------------------------------------------
//
// `buri test` reports per test: which one failed, its message, and the two
// sides of the comparison. On JavaScript that report is assembled by
// `commands/test.rs` from the JSON array `runtime.js`'s `$run` writes, and the
// same function assembles the native one — so what a native binary owes the
// runner is the same *facts*, not a second format for them.
//
// A failed assertion is still an abort (SPEC 6.9: there is nothing to catch),
// so one process cannot report two failures. The runner runs the binary again
// from the block after the one that aborted, which is the sharding
// `commands/test.rs`'s header already permits — a suite's result may not depend
// on the order its blocks run in, nor on how many processes ran them.
//
// The protocol is four facts and nothing else:
//
//   * `BURI_TEST_FROM=<index>` — the block to start at. **Absent means nothing
//     is driving this process**: it runs every block, writes no record, and a
//     failure is the message on standard error and the exit status it always
//     was. A binary run by hand is unchanged by any of this.
//   * `BURI_TEST_TO=<index>` — the block to stop before, so several processes
//     can share one binary's blocks. Absent means the last block.
//   * `BURI_TEST_PULL` — set, and the process runs the blocks the runner hands
//     it rather than a range: before each block it holds none for, it writes
//     `{"next":1}` and reads the next block's index from standard input
//     ([`handed_this`]). A closed input means there is nothing left. This is
//     how several processes share one suite's blocks without a process per
//     few blocks.
//   * [`buri_rt_test_enter`] — before each block, answering whether to run it.
//   * one line on standard output when the process reaches its first block
//     ([`note_started`]), so that a binary that never started is told apart
//     from one whose first block died.
//   * one line on standard output when a block aborts, naming its index, the
//     message, and both rendered values where the assertion had them — and one
//     when a block *returns*, naming its index and nothing else
//     ([`note_left`]). The second is what makes a death this protocol cannot
//     report attributable: the block that died is the first one with no line.
//
// A test cannot reach real standard output — every effect it has is one the
// runner supplied, and `core/host` has no name inside a test source — so the
// line has the stream to itself.

/// The environment variable the runner starts a process with, holding the
/// index of the first block this process is to run.
const RESUME: &str = "BURI_TEST_FROM";

/// The environment variable holding the index of the block this process stops
/// before.
const STOP: &str = "BURI_TEST_TO";

/// The environment variable holding the order `tasks().anyOrder()` schedules
/// with — one number for every block, or a comma-separated list in the binary's
/// own block numbering.
///
/// The list is what a batched binary needs: its blocks belong to several suites
/// and each suite's seed is its own action key's ([`commands::test::seed_of`],
/// on the other side of this protocol). **Absent means nothing is driving this
/// process**, and the default is then the one D5 chose — the last rank, the
/// reverse of program order — so a binary run by hand, and the conformance
/// harness that drives the backends directly, are unchanged by any of this.
const SEED: &str = "BURI_TEST_SEED";

/// The seeds the runner supplied, in the binary's block numbering. Empty where
/// nothing supplied any.
///
/// Read once, for [`resume_at`]'s reason: the environment cannot change under a
/// process that has no way to set one.
fn seeds() -> &'static [u128] {
    static ASKED: std::sync::OnceLock<Vec<u128>> = std::sync::OnceLock::new();
    ASKED.get_or_init(|| seeds_from(&std::env::var(SEED).unwrap_or_default()))
}

/// The list a `BURI_TEST_SEED` names. A malformed entry is no entry rather than
/// a panic: this is a report's detail, and a runner that wrote nonsense should
/// cost a suite its replay line and not its verdict.
fn seeds_from(text: &str) -> Vec<u128> {
    text.split(',')
        .filter(|s| !s.trim().is_empty())
        .filter_map(|s| s.trim().parse().ok())
        .collect()
}

/// The seed for the block at `index`, or `None` where the runner supplied none.
///
/// One entry applies to every block — the single-suite case, which is almost
/// every case — and a longer list is read at the block's own position. A list
/// too short for the block it is asked about answers `None` rather than
/// somebody else's seed.
fn seed_at(seeds: &[u128], index: i64) -> Option<u128> {
    match seeds {
        [] => None,
        [only] => Some(*only),
        many => usize::try_from(index)
            .ok()
            .and_then(|i| many.get(i))
            .copied(),
    }
}

/// Where this process is in the suite, and what the assertion that ended it
/// had to say.
struct Runner {
    /// The block being run, or `-1` before the first — which is also what a
    /// process nothing is driving leaves it at.
    at: i64,
    /// The two sides of a failed comparison, rendered by the `Show` the derive
    /// pass generated for the type. `None` for a failure that has no pair:
    /// `assert.notEmpty`, and every abort.
    shown: Option<(String, String)>,
}

static RUNNER: Mutex<Runner> = Mutex::new(Runner {
    at: -1,
    shown: None,
});

/// Lock, recovering from poisoning, for the reason [`lock`] gives.
fn runner() -> crate::sync::MutexGuard<'static, Runner> {
    match RUNNER.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The block being run, or `-1` before the first.
pub fn test_block_at() -> i64 {
    runner().at
}

/// The index the runner asked this process to start at, or `None` when nothing
/// is driving it.
///
/// Read once: the environment cannot change under a process that has no way to
/// set one, and a failing suite reads this on the abort path where allocating
/// is the thing to avoid.
fn resume_at() -> Option<i64> {
    static ASKED: std::sync::OnceLock<Option<i64>> = std::sync::OnceLock::new();
    *ASKED.get_or_init(|| std::env::var(RESUME).ok().and_then(|v| v.parse().ok()))
}

/// The index [`STOP`] names, or `None` to run to the end. Read once, as [`resume_at`] is.
fn stop_at() -> Option<i64> {
    static ASKED: std::sync::OnceLock<Option<i64>> = std::sync::OnceLock::new();
    *ASKED.get_or_init(|| std::env::var(STOP).ok().and_then(|v| v.parse().ok()))
}

/// The environment variable that makes this process ask the runner for each
/// block it runs, instead of running a range of them.
const PULL: &str = "BURI_TEST_PULL";

/// Whether [`PULL`] is set. Read once, as [`resume_at`] is.
fn pulling() -> bool {
    static ASKED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ASKED.get_or_init(|| std::env::var_os(PULL).is_some())
}

/// The block the runner handed this process and it has not reached yet.
/// `None` when it has none and must ask; `i64::MAX` once the runner has no
/// more to hand.
static HANDED: Mutex<Option<i64>> = Mutex::new(None);

/// Whether the block at `index` is the one the runner handed this process,
/// asking for the next one first where it holds none.
///
/// Blocks are entered in program order and the runner hands them out in that
/// order too, so a handed block is never behind the one being entered: the
/// blocks before it are skipped until it is reached.
fn handed_this(index: i64) -> bool {
    // Askers queue on the input's own lock rather than on `HANDED`, which an
    // exit would wait on across a reply that may never come.
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    while !matches!(*handed(), Some(at) if at >= index) {
        let next = ask_for_a_block(&mut input);
        *handed() = Some(next);
    }
    let mut handed = handed();
    if *handed == Some(index) {
        *handed = None;
        return true;
    }
    false
}

/// Lock, recovering from poisoning, for the reason [`lock`] gives.
fn handed() -> crate::sync::MutexGuard<'static, Option<i64>> {
    match HANDED.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Asks the runner for the next block: one line on standard output, and the
/// block's index as one line on standard input. An empty or closed input, or
/// anything that is not a number, means there is nothing left to run.
fn ask_for_a_block(input: &mut std::io::StdinLock<'_>) -> i64 {
    use std::io::{BufRead as _, Write as _};
    {
        let stream = std::io::stdout();
        let mut stream = stream.lock();
        let _ = stream.write_all(b"{\"next\":1}\n");
        let _ = stream.flush();
    }
    let mut line = String::new();
    #[cfg(all(test, feature = "valgrind"))]
    crate::sync::BLOCKING.store(true, std::sync::atomic::Ordering::SeqCst);
    match input.read_line(&mut line) {
        Ok(n) if n > 0 => line.trim().parse().unwrap_or(i64::MAX),
        _ => i64::MAX,
    }
}

/// Set by the first `test` block this process enters, and never cleared.
static IN_A_TEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the `test` block being run has made a `TestTasks` double.
///
/// `core/tasks` asks, because the double promises that nothing runs
/// concurrently: a scope in such a block runs its tasks after its body, as a
/// development build does, whatever backend built it. A block that schedules
/// only through a `Tasks` of its own runs its scopes as its program would.
///
/// The block's doubles are the slots after [`WATERMARK`], so one that an
/// earlier block made doesn't count.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub(crate) fn a_double_schedules() -> bool {
    let from = WATERMARK.load(std::sync::atomic::Ordering::Relaxed);
    lock().get(from..).is_some_and(|slots| {
        slots.iter().any(|slot| {
            matches!(
                slot,
                Slot::Tasks {
                    interleaved: false,
                    ..
                }
            )
        })
    })
}

/// Whether the current test block has created an interleaved `TestTasks` double.
#[cfg(feature = "net")]
pub(crate) fn interleaved_double_active() -> bool {
    if crate::rt::det_is_active() {
        return true;
    }
    let from = WATERMARK.load(std::sync::atomic::Ordering::Relaxed);
    lock().get(from..).is_some_and(|slots| {
        slots.iter().any(|slot| {
            matches!(
                slot,
                Slot::Tasks {
                    interleaved: true,
                    ..
                }
            )
        })
    })
}

/// Whether to run the `test` block at `index`, and a note of which one it is.
///
/// Answers 1 for every block where nothing is driving this process, so the
/// binary is the same program run by hand that it is under the runner.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_test_enter(index: i64) -> i32 {
    if !IN_A_TEST.swap(true, std::sync::atomic::Ordering::AcqRel) {
        note_started();
    }
    // Where the block's own slots begin. Unconditional, and before the two
    // early answers: a binary nothing is driving checks the post-condition too,
    // because it is the program's rule and not the runner's protocol.
    WATERMARK.store(lock().len(), std::sync::atomic::Ordering::Relaxed);
    // And this block has been run no times. `TestTasks.everyOrder` counts the
    // runs of one *body*, so the count belongs to the block and is reset where
    // the block is: `buri_rt_test_replay` advances it, and a block that never
    // schedules anything leaves it at the one run every block makes.
    *replay() = Replay {
        pass: 0,
        total: 1,
        note: None,
    };
    let Some(from) = resume_at() else { return 1 };
    if pulling() {
        if !handed_this(index) {
            return 0;
        }
    } else if index < from || stop_at().is_some_and(|to| index >= to) {
        return 0;
    }
    runner().at = index;
    BLOCK_STARTED.store(now(), std::sync::atomic::Ordering::Relaxed);
    BURI_RT_BLOCK_TIMER.store(
        block_time as *const () as *mut (),
        std::sync::atomic::Ordering::Release,
    );
    BURI_RT_FAILURE_LINE.store(
        write_failure as *const () as *mut (),
        std::sync::atomic::Ordering::Release,
    );
    1
}

/// When the block being run started, on [`now`]'s clock. Taken once the
/// runner has handed the block over, so a test's time is its own.
static BLOCK_STARTED: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// [`block_time`], for [`write_failure`]. Reached through this rather than by
/// name because every program links the abort path, and only a test binary
/// needs the clock: a hello world stays the size it was.
/// [`block_time`], for [`write_failure`]. `no_mangle` prevents LTO/GlobalOpt
/// from devirtualizing the indirect call in [`note_failure`] into a direct
/// reference to [`write_failure`], keeping test-runner formatting out of
/// non-test binaries.
#[unsafe(no_mangle)]
static BURI_RT_BLOCK_TIMER: std::sync::atomic::AtomicPtr<()> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// [`write_failure`], for [`note_failure`], set where a block is entered, for
/// [`BURI_RT_BLOCK_TIMER`]'s reason: only a test binary writes the line, and a
/// program with no `test` block links none of it.
#[unsafe(no_mangle)]
static BURI_RT_FAILURE_LINE: std::sync::atomic::AtomicPtr<()> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// The process's monotonic clock, in nanoseconds.
fn now() -> i64 {
    crate::host::buri_rt_host_clock_monotonic_nanoseconds()
}

/// How long the block being run has taken so far, in nanoseconds.
fn block_time() -> i64 {
    now().saturating_sub(BLOCK_STARTED.load(std::sync::atomic::Ordering::Relaxed))
}

/// The handle table's length when the current block started.
///
/// A `test` block's doubles are the slots installed after this point, which is
/// what makes [`buri_rt_test_leave`] a question about *this* block: the table
/// grows for the life of the process and the block before this one left its
/// filesystems in it.
static WATERMARK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The end of a `test` block: every fault the block planned has happened.
///
/// The other half of `platform/effect/testing`'s `faults`, and the half a program
/// cannot check for itself — the block has returned by the time the question can
/// be asked. `middle::monomorphize` emits this call after every test body, so it
/// runs on all three backends from one place; `runtime.js`'s `$test_leave` is
/// the same function for JavaScript, and `$run` marks the watermark there that
/// [`buri_rt_test_enter`] marks here.
///
/// A block that ended by aborting never reaches this, which is the right order
/// of report: a failed assertion is what went wrong, and an unused fault plan is
/// a consequence of stopping early rather than a second failure.
///
/// **One watermark per run of a block, and the reruns move it.**
/// `TestTasks.everyOrder` runs the body once per completion order, and every one
/// of those runs installs its own doubles; a plan the third run declared and
/// never reached is the third run's failure and not the block's. So this is
/// asked at the end of *every* run, and [`buri_rt_test_replay`] moves the
/// watermark up before the next one — which is the question this comment used to
/// leave open, answered in the direction that keeps each run's promise its own.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_test_leave() {
    // The block as [`buri_rt_test_enter`] numbered it, which is the runner's
    // numbering.
    let index = runner().at;
    note_left(index);
    let unconsumed = unconsumed_since(WATERMARK.load(std::sync::atomic::Ordering::Relaxed));
    if unconsumed.is_empty() {
        return;
    }
    let listed = unconsumed.join("; ");
    crate::abort::die(&[
        b"a fault was planned and never happened: ",
        listed.as_bytes(),
    ])
}

/// Every entry of every plan installed at or after `from` that nothing fired,
/// in the order the plans were installed and the entries were written.
///
/// A retired plan is skipped: `faults` replaces, and a promise that has been
/// replaced is not one to report. Separate from [`buri_rt_test_leave`] because
/// that function ends the process and this is the part with an answer to check.
fn unconsumed_since(from: usize) -> Vec<String> {
    let table = lock();
    let mut out: Vec<String> = Vec::new();
    for slot in table.iter().skip(from) {
        if let Slot::Plan {
            entries,
            retired: false,
        } = slot
        {
            out.extend(entries.iter().filter(|e| !e.fired).map(|e| e.shown.clone()));
        }
    }
    out
}

/// A failed `assert` comparison, with both values already rendered.
///
/// The rendering is the *program*'s: `middle::derives` generates the `Show`
/// this backend calls, so the bytes here are the bytes `$show` produces for the
/// same value. Nothing in this file walks a type.
///
/// # Safety
/// Each pointer must address its byte length, or be null with a zero length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_test_fail_compared(
    kind: *const u8,
    kind_len: u64,
    actual: *const u8,
    actual_len: u64,
    expected: *const u8,
    expected_len: u64,
) -> ! {
    // SAFETY: the caller promises each pointer addresses its length.
    let (kind, actual, expected) = unsafe {
        (
            view(kind, kind_len),
            view(actual, actual_len),
            view(expected, expected_len),
        )
    };
    stash(actual, expected);
    crate::abort::die(&[b"assert.", kind, b" failed"])
}

/// `failExpected(kind, got)`: one rendered value, against the variant its
/// caller wanted.
///
/// The other side is the kind with an initial capital and a leading dot —
/// `.Ok`, `.Some` — which is `$testing_assert_failExpected`'s
/// `"." + kind[0].toUpperCase() + kind.slice(1)` and is the syntax the variant
/// is written in.
///
/// # Safety
/// Each pointer must address its byte length, or be null with a zero length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_test_fail_expected(
    kind: *const u8,
    kind_len: u64,
    shown: *const u8,
    shown_len: u64,
) -> ! {
    // SAFETY: the caller promises each pointer addresses its length.
    let (kind, shown) = unsafe { (view(kind, kind_len), view(shown, shown_len)) };
    let mut want = String::with_capacity(kind.len() + 1);
    want.push('.');
    for (i, c) in String::from_utf8_lossy(kind).chars().enumerate() {
        if i == 0 {
            want.extend(c.to_uppercase());
        } else {
            want.push(c);
        }
    }
    stash(shown, want.as_bytes());
    crate::abort::die(&[b"assert.", kind, b" failed"])
}

/// Where the assertion running now was written, as
/// `middle::monomorphize::assertion_site` numbers it, with the top bit set
/// once one is marked: a site is never negative.
static SITE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `test.at(site)`: an assertion called from outside the standard library
/// starts with it (`middle::monomorphize`'s `Key::Sited`), so a failure can
/// say where the call is.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_test_at(site: i64) {
    SITE.store(site as u64 | 1 << 63, std::sync::atomic::Ordering::Relaxed);
}

/// The site [`buri_rt_test_at`] last marked, if any.
fn site() -> Option<String> {
    let site = SITE.load(std::sync::atomic::Ordering::Relaxed);
    (site >> 63 == 1).then(|| (site & !(1 << 63)).to_string())
}

/// Keeps both rendered sides for the line [`note_failure`] is about to write.
///
/// A separate step from writing it because the message is the abort's, and
/// every abort goes through one place.
fn stash(actual: &[u8], expected: &[u8]) {
    let (actual, expected) = (
        String::from_utf8_lossy(actual).into_owned(),
        String::from_utf8_lossy(expected).into_owned(),
    );
    runner().shown = Some((actual, expected));
}

/// The line a block that **returned** writes: it reached the end.
///
/// One line and a flush per block, and it is what lets the runner tell a
/// process that died *inside* a block from one that died outside every block.
/// A binary killed by a signal writes nothing on its own, so without this the
/// runner could only guess which block it was in — and it guessed the one it
/// had asked the process to start at. A suite whose binary died in its second
/// block therefore reported its first, which had passed, as
/// `the run exited -1`, and reported every block after it the same way.
///
/// The record shares [`note_failure`]'s stream and shape and is told apart by
/// carrying **no `message`**, which is what `commands/test.rs`'s
/// `noted_failure` reads. A block that ran more than once —
/// `TestTasks.everyOrder` — writes one line per run, and the runner takes the
/// last index it sees.
/// The line a process writes when it reaches its first `test` block.
///
/// This is what tells a binary that died inside its first block apart from one
/// that never started. A binary the operating system would not load writes
/// nothing at all. Without this line the runner blamed the block it had asked
/// for, started the binary again at the next one, and so turned one loader
/// failure into one launch and one failure per block.
fn note_started() {
    if resume_at().is_none() {
        return;
    }
    use std::io::Write;
    let stream = std::io::stdout();
    let mut stream = stream.lock();
    let _ = stream.write_all(b"{\"started\":1}\n");
    let _ = stream.flush();
}

fn note_left(index: i64) {
    if resume_at().is_none() || index < 0 {
        return;
    }
    use std::io::Write;
    let walked = FS_WALKED.swap(0, std::sync::atomic::Ordering::Relaxed);
    let line = format!(
        "{{\"i\":{index},\"left\":1,\"ns\":{},\"fs\":{walked}}}\n",
        block_time()
    );
    let stream = std::io::stdout();
    let mut stream = stream.lock();
    let _ = stream.write_all(line.as_bytes());
    let _ = stream.flush();
}

/// The line an aborting block writes, from `abort::die` and from nowhere else.
///
/// Every way a `test` block can end other than by returning is an abort — a
/// failed assertion, a division by zero, an allocation past a budget — so one
/// call here attributes all of them, and the message the runner prints is the
/// one the process was going to print anyway.
pub(crate) fn note_failure(parts: &[&[u8]]) {
    let f = core::hint::black_box(BURI_RT_FAILURE_LINE.load(std::sync::atomic::Ordering::Acquire));
    if !f.is_null() {
        // SAFETY: `BURI_RT_FAILURE_LINE` only stores `write_failure as fn(&[&[u8]])`.
        let write: fn(&[&[u8]]) = unsafe { std::mem::transmute(f) };
        write(parts);
    }
}

/// [`note_failure`]'s line, once a block has been entered.
fn write_failure(parts: &[&[u8]]) {
    if resume_at().is_none() {
        return;
    }
    // The guard is dropped before the write: `die` is not re-entered from here,
    // but a lock held across I/O is a lock held for no reason.
    let (at, shown) = {
        let mut r = runner();
        (r.at, r.shown.take())
    };
    if at < 0 {
        return;
    }
    let mut message = String::new();
    for part in parts {
        message.push_str(&String::from_utf8_lossy(part));
    }
    let mut line = format!("{{\"i\":{at},");
    let timer =
        core::hint::black_box(BURI_RT_BLOCK_TIMER.load(std::sync::atomic::Ordering::Acquire));
    if !timer.is_null() {
        // SAFETY: `BURI_RT_BLOCK_TIMER` only stores `block_time as fn() -> i64`.
        let time: fn() -> i64 = unsafe { std::mem::transmute(timer) };
        line.push_str(&format!("\"ns\":{},", time()));
    }
    line.push_str("\"message\":");
    quote_into(&message, &mut line);
    if let Some((actual, expected)) = shown {
        line.push_str(",\"actual\":");
        quote_into(&actual, &mut line);
        line.push_str(",\"expected\":");
        quote_into(&expected, &mut line);
    }
    // Only an assertion's failure is at its site: every one says `assert.`,
    // and any other abort may come after an assertion that passed.
    if let Some(site) = site().filter(|_| message.starts_with("assert.")) {
        line.push_str(",\"site\":");
        quote_into(&site, &mut line);
    }
    // The order the tasks completed in, and the seed that replays it. Beside
    // the message rather than inside a nested object, because it is a fact
    // about the *run* and not about the abort: the same sentence is worth
    // printing under a failure that carried no rendered values at all. Elided
    // where a block scheduled nothing, which is almost every block, so a suite
    // that never says `tasks()` writes the bytes it always wrote.
    if let Some(note) = task_order_note() {
        line.push_str(",\"order\":");
        quote_into(&note, &mut line);
    }
    line.push_str("}\n");
    use std::io::Write;
    let stream = std::io::stdout();
    let mut stream = stream.lock();
    let _ = stream.write_all(line.as_bytes());
    let _ = stream.flush();
}

/// One JSON string literal, escaped the way `JSON.stringify` escapes it.
///
/// The same escapes, because the runner parses this line with the parser it
/// parses a JavaScript run's record with: a difference here would be a
/// difference in the report for a value holding a tab.
fn quote_into(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

// ---------------------------------------------------------------------------
// `tasks()` — the order the work happens in
// ---------------------------------------------------------------------------
//
// The one double whose subject is scheduling rather than state.
// `Tasks.parallel` promises its results in the items' order and promises
// nothing about the order the work runs in; `TestTasks` makes that order a
// value a test writes down, and this file is where the choice is made.
//
// The walk is `cli/runtime/rt.rs`'s walk with a permutation in front of it and
// a log behind it, and it is the *same boundary* — the closure trampoline of
// [`crate::list::StepEntry`] — because a double that reached its steps some
// other way would be testing a different thing from the one that ships.
//
// A seed is the order's own number in the factorial number system, counted
// from zero over the orders in lexicographic order. That is what makes
// `everyOrder`'s `k`th run and `seed(k)` the same order, and it is what lets a
// failure report print one line that replays what failed.

/// Program order — the items' own.
const ORDER_PROGRAM: i64 = 0;
/// One seeded order per run of the body.
const ORDER_SEEDED: i64 = 1;
/// Every order, one run of the body each.
const ORDER_EVERY: i64 = 2;

/// The largest fan-out `everyOrder` will enumerate.
///
/// Six items are 720 runs of the block and seven are 5040. A test that wants a
/// wider fan-out wants `anyOrder`, and one that wanted every order of it wanted
/// something no machine is going to finish.
const EVERY_ORDER_CEILING: i64 = 6;

/// One planned failure, as the runner matches it: which task, which call of it,
/// and what the failure will say.
///
/// The whole fault, unlike `TestFileSystem`' and `TestNetwork`'s, which keep the plan in the
/// program because an `IoError` cannot cross. A task's fault carries an index, a
/// count and a sentence — three things that cross — so the matching is here
/// beside the walk that needs it, and `Slot::Plan` holds the *promise* exactly as
/// it does for the other two.
struct TaskFault {
    index: i64,
    nth: i64,
    reason: String,
}

/// `tasks()` — program order, no plan, an empty log.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_tasks(out: *mut i64) {
    let handle = install(Slot::Tasks {
        mode: ORDER_PROGRAM,
        seed: -1,
        plan: -1,
        log: Vec::new(),
        faults: Vec::new(),
        interleaved: false,
        replay: None,
        picker: None,
        recorded: Vec::new(),
        next_task_id: 0,
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(handle) }
}

/// Configuration cloned by `TestTasks` builders.
struct TasksConfig {
    mode: i64,
    seed: i64,
    plan: i64,
    faults: Vec<TaskFault>,
    interleaved: bool,
    replay: Option<Vec<ScheduleEntry>>,
    picker: Option<Arc<PickerClosure>>,
}

fn tasks_config_of(handle: i64) -> TasksConfig {
    with(
        handle,
        TasksConfig {
            mode: ORDER_PROGRAM,
            seed: -1,
            plan: -1,
            faults: Vec::new(),
            interleaved: false,
            replay: None,
            picker: None,
        },
        |slot| match slot {
            Slot::Tasks {
                mode,
                seed,
                plan,
                faults,
                interleaved,
                replay,
                picker,
                ..
            } => TasksConfig {
                mode: *mode,
                seed: *seed,
                plan: *plan,
                faults: faults
                    .iter()
                    .map(|f| TaskFault {
                        index: f.index,
                        nth: f.nth,
                        reason: f.reason.clone(),
                    })
                    .collect(),
                interleaved: *interleaved,
                replay: replay.clone(),
                picker: picker.clone(),
            },
            _ => TasksConfig {
                mode: ORDER_PROGRAM,
                seed: -1,
                plan: -1,
                faults: Vec::new(),
                interleaved: false,
                replay: None,
                picker: None,
            },
        },
    )
}

fn install_tasks(cfg: TasksConfig) -> i64 {
    install(Slot::Tasks {
        mode: cfg.mode,
        seed: cfg.seed,
        plan: cfg.plan,
        log: Vec::new(),
        faults: cfg.faults,
        interleaved: cfg.interleaved,
        replay: cfg.replay,
        picker: cfg.picker,
        recorded: Vec::new(),
        next_task_id: 0,
    })
}

/// A **new** scheduler at that mode and seed, carrying this one's plan.
///
/// A fresh log, as every builder in this module answers one: the tasks a test
/// reads back are the tasks run through the value it put in its context. The
/// plan travels, exactly as `TestFileSystem`' does through `files` — a builder is
/// configuration and not a write.
fn tasks_at(handle: i64, mode: i64, seed: i64) -> i64 {
    let mut cfg = tasks_config_of(handle);
    cfg.mode = mode;
    cfg.seed = seed;
    install_tasks(cfg)
}

/// The mode and seed a scheduler handle names, or program order for a handle
/// naming nothing — [`with`]'s fallback rule.
fn tasks_ordering_of(handle: i64) -> (i64, i64) {
    let table = lock();
    match usize::try_from(handle).ok().and_then(|i| table.get(i)) {
        Some(Slot::Tasks { mode, seed, .. }) => (*mode, *seed),
        _ => (ORDER_PROGRAM, -1),
    }
}

/// `TestTasks::anyOrder` — one seeded order, at the default seed.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_tasks_any_order(handle: i64, out: *mut i64) {
    let next = tasks_at(handle, ORDER_SEEDED, -1);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(next) }
}

/// `TestTasks::everyOrder` — every order, one run of the body each.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_tasks_every_order(handle: i64, out: *mut i64) {
    let next = tasks_at(handle, ORDER_EVERY, -1);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(next) }
}

/// `TestTasks::seed` — one seeded order, at the seed the test named.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_tasks_seed(
    handle: i64,
    seed: i64,
    out: *mut i64,
) {
    let next = tasks_at(handle, ORDER_SEEDED, seed);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(next) }
}

// ---------------------------------------------------------------------------
// Deterministic cooperative scheduler types & intrinsics
// ---------------------------------------------------------------------------

/// Kind of cooperative scheduling point in an interleaved test run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PointKind {
    TaskStart,
    TaskExit,
    Checkpoint(String),
    EffectBefore(String),
    EffectAfter(String),
    TimerFired(i64),
    ActorStepEnter(i64),
    ActorStepExit(i64),
    ActorLockEnter(i64),
    ActorMailboxEnter(i64),
    ActorCloseEnter(i64),
}

impl PointKind {
    pub(crate) fn tag(&self) -> i64 {
        match self {
            Self::TaskStart => 0,
            Self::TaskExit => 1,
            Self::Checkpoint(_) => 2,
            Self::EffectBefore(_) => 3,
            Self::EffectAfter(_) => 4,
            Self::TimerFired(_) => 5,
            Self::ActorStepEnter(_) => 6,
            Self::ActorStepExit(_) => 7,
            Self::ActorLockEnter(_) => 8,
            Self::ActorMailboxEnter(_) => 9,
            Self::ActorCloseEnter(_) => 10,
        }
    }

    pub(crate) fn text(&self) -> &str {
        match self {
            Self::Checkpoint(s) | Self::EffectBefore(s) | Self::EffectAfter(s) => s.as_str(),
            _ => "",
        }
    }

    pub(crate) fn id(&self) -> i64 {
        match self {
            Self::TimerFired(n)
            | Self::ActorStepEnter(n)
            | Self::ActorStepExit(n)
            | Self::ActorLockEnter(n)
            | Self::ActorMailboxEnter(n)
            | Self::ActorCloseEnter(n) => *n,
            _ => 0,
        }
    }

    pub(crate) fn format(&self) -> String {
        match self {
            Self::TaskStart => "TaskStart".to_string(),
            Self::TaskExit => "TaskExit".to_string(),
            Self::Checkpoint(s) => format!("Checkpoint({})", escape_schedule_text(s)),
            Self::EffectBefore(s) => format!("EffectBefore({})", escape_schedule_text(s)),
            Self::EffectAfter(s) => format!("EffectAfter({})", escape_schedule_text(s)),
            Self::TimerFired(n) => format!("TimerFired({n})"),
            Self::ActorStepEnter(n) => format!("ActorStepEnter({n})"),
            Self::ActorStepExit(n) => format!("ActorStepExit({n})"),
            Self::ActorLockEnter(n) => format!("ActorLockEnter({n})"),
            Self::ActorMailboxEnter(n) => format!("ActorMailboxEnter({n})"),
            Self::ActorCloseEnter(n) => format!("ActorCloseEnter({n})"),
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "TaskStart" => return Ok(Self::TaskStart),
            "TaskExit" => return Ok(Self::TaskExit),
            _ => {}
        }
        let Some((name, rest)) = raw.split_once('(') else {
            return Err(format!("unknown point kind `{raw}`"));
        };
        let Some(inner) = rest.strip_suffix(')') else {
            return Err(format!("missing closing `)` in point kind `{raw}`"));
        };
        match name {
            "Checkpoint" => Ok(Self::Checkpoint(unescape_schedule_text(inner)?)),
            "EffectBefore" => Ok(Self::EffectBefore(unescape_schedule_text(inner)?)),
            "EffectAfter" => Ok(Self::EffectAfter(unescape_schedule_text(inner)?)),
            "TimerFired" => inner
                .parse::<i64>()
                .map(Self::TimerFired)
                .map_err(|_| format!("invalid integer in `{raw}`")),
            "ActorStepEnter" => inner
                .parse::<i64>()
                .map(Self::ActorStepEnter)
                .map_err(|_| format!("invalid integer in `{raw}`")),
            "ActorStepExit" => inner
                .parse::<i64>()
                .map(Self::ActorStepExit)
                .map_err(|_| format!("invalid integer in `{raw}`")),
            "ActorLockEnter" => inner
                .parse::<i64>()
                .map(Self::ActorLockEnter)
                .map_err(|_| format!("invalid integer in `{raw}`")),
            "ActorMailboxEnter" => inner
                .parse::<i64>()
                .map(Self::ActorMailboxEnter)
                .map_err(|_| format!("invalid integer in `{raw}`")),
            "ActorCloseEnter" => inner
                .parse::<i64>()
                .map(Self::ActorCloseEnter)
                .map_err(|_| format!("invalid integer in `{raw}`")),
            _ => Err(format!("unknown point kind `{name}`")),
        }
    }
}

fn escape_schedule_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '%' => out.push_str("%25"),
            ';' => out.push_str("%3B"),
            '#' => out.push_str("%23"),
            '@' => out.push_str("%40"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_schedule_text(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let Some(hex) = text.get(i + 1..i + 3) else {
                return Err(format!("truncated percent-escape in `{text}`"));
            };
            let byte = u8::from_str_radix(hex, 16)
                .map_err(|_| format!("invalid percent-escape `%{hex}` in `{text}`"))?;
            out.push(byte);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("invalid UTF-8 in schedule text `{text}`"))
}

/// One recorded scheduling decision: `(kind, currentTaskId, chosenTaskId)`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct ScheduleEntry {
    pub(crate) kind: PointKind,
    pub(crate) current: i64,
    pub(crate) chosen: i64,
}

impl ScheduleEntry {
    pub(crate) fn format(&self) -> String {
        format!("{}#{}@{}", self.kind.format(), self.current, self.chosen)
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let Some((lhs, chosen_str)) = raw.rsplit_once('@') else {
            return Err(format!("schedule entry `{raw}` missing `@chosen`"));
        };
        let Some((kind_str, current_str)) = lhs.rsplit_once('#') else {
            return Err(format!("schedule entry `{raw}` missing `#current`"));
        };
        let kind = PointKind::parse(kind_str)?;
        let current = current_str
            .parse::<i64>()
            .map_err(|_| format!("invalid current task id `{current_str}` in `{raw}`"))?;
        let chosen = chosen_str
            .parse::<i64>()
            .map_err(|_| format!("invalid chosen task id `{chosen_str}` in `{raw}`"))?;
        Ok(Self {
            kind,
            current,
            chosen,
        })
    }
}

pub(crate) fn format_schedule(entries: &[ScheduleEntry]) -> String {
    let mut out = String::new();
    for (i, entry) in entries.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        out.push_str(&entry.format());
    }
    out
}

pub(crate) fn parse_schedule(text: &str) -> Result<Vec<ScheduleEntry>, String> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for part in text.split(';') {
        if part.is_empty() {
            return Err("empty entry in schedule".to_string());
        }
        out.push(ScheduleEntry::parse(part)?);
    }
    Ok(out)
}

/// Kept closure for `TestTasks.choose(picker)`.
pub(crate) struct PickerClosure {
    entry: crate::list::StepEntry,
    state: *mut u8,
    bytes: usize,
    frame_at: i64,
    body: crate::list::Release,
}

// SAFETY: `state` is an owned leaked slice copy only invoked on the test thread.
unsafe impl Send for PickerClosure {}
// SAFETY: as above.
unsafe impl Sync for PickerClosure {}

impl PickerClosure {
    #[cfg(feature = "net")]
    pub(crate) fn call(&self, token: i64) -> i64 {
        let frame = if self.frame_at >= 0 {
            crate::memory::buri_rt_stack_acquire()
        } else {
            std::ptr::null_mut()
        };
        if let Ok(at) = usize::try_from(self.frame_at) {
            // SAFETY: `frame_at` is a backend-verified offset inside `self.state`.
            unsafe { self.state.add(at).cast::<*mut u8>().write(frame) };
        }
        let mut out: i64 = 0;
        // SAFETY: `entry`/`state` are the backend-generated thunk and copied record;
        // `token` and `out` are live 8-byte scalars.
        unsafe {
            (self.entry)(
                self.state,
                0,
                std::ptr::addr_of!(token).cast(),
                std::ptr::addr_of_mut!(out).cast(),
            );
        }
        if !frame.is_null() {
            // SAFETY: acquired above and thunk has returned.
            unsafe { crate::memory::buri_rt_stack_release(frame) };
        }
        out
    }
}

impl Drop for PickerClosure {
    fn drop(&mut self) {
        if let Some(release) = self.body
            && !self.state.is_null()
        {
            // SAFETY: `state` holds the closure record `body` was generated for.
            unsafe { release(self.state) };
        }
        if !self.state.is_null() {
            // SAFETY: leaked boxed slice from `buri_rt_host_testing_tasks_choose`.
            drop(unsafe {
                Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.state, self.bytes))
            });
            self.state = std::ptr::null_mut();
        }
    }
}

/// Active scheduling point exposed to `buildSchedulingPoint` during a `choose` callback.
#[cfg_attr(not(feature = "net"), allow(dead_code))]
pub(crate) struct ActivePoint {
    pub(crate) kind: PointKind,
    pub(crate) current: i64,
    pub(crate) choices: Vec<(i64, String)>,
}

static ACTIVE_POINT: Mutex<Option<ActivePoint>> = Mutex::new(None);

fn active_point() -> crate::sync::MutexGuard<'static, Option<ActivePoint>> {
    match ACTIVE_POINT.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Installs `point` as the active scheduling point while invoking `f`.
#[cfg(feature = "net")]
pub(crate) fn with_active_point<R>(point: ActivePoint, f: impl FnOnce() -> R) -> R {
    *active_point() = Some(point);
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            *active_point() = None;
        }
    }
    let _reset = Reset;
    f()
}

/// `Choice` — `struct { taskId: Int, waitingOn: Str }`.
#[repr(C)]
struct BuriChoice {
    task_id: i64,
    waiting_on: BuriStr,
}

/// RAII guard emitting `.EffectBefore(name)` on entry and `.EffectAfter(name)` on drop.
struct EffectGuard(&'static str);

impl EffectGuard {
    #[inline]
    fn enter(name: &'static str) -> Self {
        yield_effect_before(name);
        Self(name)
    }
}

impl Drop for EffectGuard {
    #[inline]
    fn drop(&mut self) {
        yield_effect_after(self.0);
    }
}

#[inline]
fn yield_effect_before(name: &'static str) {
    #[cfg(feature = "net")]
    if crate::rt::det_is_active() {
        crate::rt::det_yield_point(PointKind::EffectBefore(name.to_string()));
    }
    #[cfg(not(feature = "net"))]
    let _ = name;
}

#[inline]
fn yield_effect_after(name: &'static str) {
    #[cfg(feature = "net")]
    if crate::rt::det_is_active() {
        crate::rt::det_yield_point(PointKind::EffectAfter(name.to_string()));
    }
    #[cfg(not(feature = "net"))]
    let _ = name;
}

/// `tasks.checkpoint(ctx, label)` — yields `.Checkpoint(label)` under an active
/// interleaved scheduler; a single null check no-op in production.
///
/// # Safety
/// `ptr`/`len` must describe a live `Str` view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_tasks_checkpoint(_base: *mut u8, ptr: *const u8, len: u64) {
    #[cfg(feature = "net")]
    if crate::rt::det_is_active() {
        // SAFETY: the caller promises a live view.
        let label = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
        crate::rt::det_yield_point(PointKind::Checkpoint(label));
    }
    #[cfg(not(feature = "net"))]
    let _ = (ptr, len);
}

/// `TestTasks::interleaved()` — returns a new scheduler with cooperative interleaving enabled.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_tasks_interleaved(handle: i64, out: *mut i64) {
    let mut cfg = tasks_config_of(handle);
    cfg.interleaved = true;
    let next = install_tasks(cfg);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(next) }
}

/// `tasksReplay(handle, schedule) -> I64` — returns a new scheduler replaying `schedule`.
///
/// # Safety
/// `ptr`/`len` must describe a live `Str` view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_tasks_replay(
    handle: i64,
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
) -> i64 {
    // SAFETY: the caller promises a live view.
    let text = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    let entries = match parse_schedule(&text) {
        Ok(entries) => entries,
        Err(err) => {
            crate::abort::die(&[
                b"invalid schedule passed to TestTasks.replay: ",
                err.as_bytes(),
            ]);
        }
    };
    let mut cfg = tasks_config_of(handle);
    cfg.replay = Some(entries);
    install_tasks(cfg)
}

/// `tasksChoose(handle, picker) -> I64` — returns a new scheduler driven by `picker`.
///
/// # Safety
/// `entry`/`state`/`bytes`/`frame_at`/`body` follow `Arg::Compute`'s ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_tasks_choose(
    handle: i64,
    entry: crate::list::StepEntry,
    state: *const u8,
    bytes: usize,
    frame_at: i64,
    _stride: usize,
    _release: crate::list::Release,
    body: crate::list::Release,
) -> i64 {
    give_back_at_exit();
    let copy = if state.is_null() || bytes == 0 {
        std::ptr::null_mut()
    } else {
        // SAFETY: the caller promises `bytes` readable bytes.
        let record = unsafe { std::slice::from_raw_parts(state, bytes) }.to_vec();
        Box::leak(record.into_boxed_slice()).as_mut_ptr()
    };
    let closure = Arc::new(PickerClosure {
        entry,
        state: copy,
        bytes,
        frame_at,
        body,
    });
    let mut cfg = tasks_config_of(handle);
    cfg.picker = Some(closure);
    install_tasks(cfg)
}

/// `tasksSchedule(handle) -> Str` — returns the serialized schedule recorded on `handle`.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_tasks_schedule(handle: i64, out: *mut BuriStr) {
    let text = with(handle, String::new(), |slot| match slot {
        Slot::Tasks { recorded, .. } => format_schedule(recorded),
        _ => String::new(),
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(str_of(&text)) }
}

/// `scheduleParseError(text) -> Option<Str>` — `.None` (`0`) when valid, `.Some(err)` (`BURI_OK`) when invalid.
///
/// # Safety
/// `ptr`/`len` must describe a live `Str` view; `out` is writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_schedule_parse_error(
    _base: *mut u8,
    ptr: *const u8,
    len: u64,
    out: *mut BuriStr,
) -> i32 {
    // SAFETY: the caller promises a live view.
    let text = String::from_utf8_lossy(unsafe { view(ptr, len) }).into_owned();
    match parse_schedule(&text) {
        Ok(_) => 0,
        Err(msg) => {
            // SAFETY: the caller promises a writable, aligned destination.
            unsafe { out.write(str_of(&msg)) };
            BURI_OK
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_point_kind_tag(_token: i64) -> i64 {
    active_point().as_ref().map_or(0, |p| p.kind.tag())
}

/// # Safety
/// `out` must be writable and aligned for a [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_point_kind_text(_token: i64, out: *mut BuriStr) {
    let text = active_point()
        .as_ref()
        .map_or_else(String::new, |p| p.kind.text().to_string());
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(str_of(&text)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_point_kind_id(_token: i64) -> i64 {
    active_point().as_ref().map_or(0, |p| p.kind.id())
}

#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_point_current(_token: i64) -> i64 {
    active_point().as_ref().map_or(-1, |p| p.current)
}

/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_point_choices(_token: i64, out: *mut BuriList) {
    let choices: Vec<(i64, String)> = active_point()
        .as_ref()
        .map_or_else(Vec::new, |p| p.choices.clone());
    let list = list_of(&choices, |(task_id, waiting_on)| BuriChoice {
        task_id: *task_id,
        waiting_on: str_of(waiting_on),
    });
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(list) }
}

/// Configuration extracted by `rt.rs` when launching an interleaved scheduler run.
#[cfg(feature = "net")]
pub(crate) struct InterleavedRunConfig {
    pub(crate) seed: u64,
    pub(crate) replay: Option<Vec<ScheduleEntry>>,
    pub(crate) picker: Option<Arc<PickerClosure>>,
    pub(crate) recorded: Vec<ScheduleEntry>,
    pub(crate) next_task_id: i64,
}

#[cfg(feature = "net")]
pub(crate) fn tasks_interleaved_config(handle: i64) -> InterleavedRunConfig {
    let default_seed = seed_at(seeds(), runner().at).unwrap_or(0) as u64;
    with(
        handle,
        InterleavedRunConfig {
            seed: 0,
            replay: None,
            picker: None,
            recorded: Vec::new(),
            next_task_id: 0,
        },
        |slot| match slot {
            Slot::Tasks {
                mode,
                seed,
                replay,
                picker,
                recorded,
                next_task_id,
                ..
            } => {
                let effective_seed = match (*mode, *seed) {
                    (ORDER_SEEDED, s) if s >= 0 => s as u64,
                    (ORDER_SEEDED, _) => default_seed,
                    _ => 0,
                };
                InterleavedRunConfig {
                    seed: effective_seed,
                    replay: replay.clone(),
                    picker: picker.clone(),
                    recorded: recorded.clone(),
                    next_task_id: *next_task_id,
                }
            }
            _ => InterleavedRunConfig {
                seed: 0,
                replay: None,
                picker: None,
                recorded: Vec::new(),
                next_task_id: 0,
            },
        },
    )
}

#[cfg(feature = "net")]
pub(crate) fn tasks_finish_interleaved(
    handle: i64,
    recorded: Vec<ScheduleEntry>,
    next_task_id: i64,
) {
    with(handle, (), |slot| {
        if let Slot::Tasks {
            recorded: rec,
            next_task_id: next,
            ..
        } = slot
        {
            *rec = recorded;
            *next = next_task_id;
        }
    });
}

#[cfg(feature = "net")]
pub(crate) fn tasks_check_fault(handle: i64, index: i64) {
    let _ = fail_planned_task(handle, index);
}

#[cfg(feature = "net")]
pub(crate) fn tasks_note_completed(handle: i64, index: i64) {
    note_task(handle, index);
}

/// `TestTasks::replan` — a **new** scheduler with a fresh, empty plan and this
/// one's ordering, retiring the plan it was using.
///
/// [`buri_rt_host_testing_fs_with_plan`]'s function at the third double, and its
/// reason read once more: `faults` replaces rather than composing, and a promise
/// that has been replaced is not one [`buri_rt_test_leave`] should report.
///
/// # Safety
/// `out` must be writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_tasks_replan(handle: i64, out: *mut i64) {
    let mut cfg = tasks_config_of(handle);
    retire(slot_plan(handle));
    let plan = install(Slot::Plan {
        entries: Vec::new(),
        retired: false,
    });
    cfg.plan = plan;
    cfg.faults = Vec::new();
    let next = install_tasks(cfg);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(next) }
}

/// `TestTasks::addFault(index, nth, reason)` — one entry of a scheduler's plan.
///
/// It lands in two places, which is one place more than the other two doubles
/// need: [`Slot::Plan`] holds what a failure message would say, exactly as
/// `addFsFault` leaves it, and the slot holds the three fields the walk matches
/// on — because for tasks the matching is here rather than in the program. The
/// two lists are appended together and are read by the same index, which is what
/// lets [`buri_rt_host_testing_note_fault`] mark the entry a walk fired.
///
/// # Safety
/// The pointer must address its byte length, or be null with a zero length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_tasks_add_fault(
    handle: i64,
    index: i64,
    nth: i64,
    _reason_base: *mut u8,
    reason: *const u8,
    reason_len: u64,
) {
    // SAFETY: the caller promises the range.
    let reason = unsafe { String::from_utf8_lossy(view(reason, reason_len)).into_owned() };
    let mut shown = format!("task({index}) fails \"{reason}\"");
    if nth != 0 {
        shown.push_str(&format!(" on call {nth}"));
    }
    plan_push(handle, shown);
    with(handle, (), |slot| {
        if let Slot::Tasks { faults, .. } = slot {
            faults.push(TaskFault {
                index,
                nth,
                reason: reason.clone(),
            });
        }
    });
}

/// `TestTasks::calls() -> [TaskCall]` — the tasks that completed, in the order
/// they completed.
///
/// `TaskCall` is one `Int`, so the element is a word and the list is the log
/// itself: there is no record to build the way `fsCalls` builds one.
///
/// # Safety
/// `out` must be writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_tasks_calls(handle: i64, out: *mut BuriList) {
    let log: Vec<i64> = with(handle, Vec::new(), |slot| match slot {
        Slot::Tasks { log, .. } => log.clone(),
        _ => Vec::new(),
    });
    let value = list_of(&log, |index: &i64| *index);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(value) }
}

/// `TestTasks::runs()` — which run of the body this is, counted from one.
///
/// The receiver is read for nothing: the runs are the *block*'s, and a block
/// with two schedulers in it is still one block being run again.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_test_tasks_runs(_handle: i64) -> i64 {
    i64::try_from(replay().pass + 1).unwrap_or(i64::MAX)
}

/// `TestTasks::orders()` — how many runs of the body there will be.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_testing_test_tasks_orders(_handle: i64) -> i64 {
    i64::try_from(replay().total).unwrap_or(i64::MAX)
}

/// `TestTasks.parallel(self, ctx, items, f) -> [B]` — `f` at every item, in the order
/// this scheduler chose, and the results in the items' order.
///
/// `buri_rt_host_tasks_parallel`'s walk with three things around it: the
/// permutation in front, the log behind, and the plan between them. The four
/// words after `len` are [`crate::list::StepEntry`]'s ABI, and the `[B]` block is
/// written at each item's **own** index rather than at the position the work was
/// done in — which is the whole of `Tasks.parallel`'s order promise, and is why
/// a scheduler is free to hand the work out in any order at all.
///
/// Every element of the result is written by exactly one step, because the order
/// is a permutation of `0..n`; a plan that fails one of them ends the process
/// before the block is handed back, so there is no arm here that leaves the
/// result half-filled and returns it.
///
/// # Safety
/// `ptr` covers `len * in_stride` bytes; `entry` is the thunk the backend
/// generated for this call and `state` the record it was generated against;
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_test_tasks_parallel(
    handle: i64,
    ptr: *const u8,
    len: u64,
    entry: crate::list::StepEntry,
    state: *mut u8,
    in_stride: u64,
    out_stride: u64,
    out: *mut BuriList,
) {
    let is_interleaved = with(handle, false, |slot| match slot {
        Slot::Tasks { interleaved, .. } => *interleaved,
        _ => false,
    });
    if is_interleaved {
        #[cfg(feature = "net")]
        {
            // SAFETY: forwarded to the caller's promise.
            unsafe {
                crate::rt::run_interleaved_parallel(
                    handle, ptr, len, entry, state, in_stride, out_stride, out,
                );
            }
            return;
        }
        #[cfg(not(feature = "net"))]
        {
            crate::abort::die(&[
                b"TestTasks.interleaved() requires the native runtime with feature `net`",
            ]);
        }
    }
    let (n, from, to) = (len as usize, in_stride as usize, out_stride as usize);
    let result = crate::list::block(n, to);
    for index in task_order(handle, n) {
        let i = usize::try_from(index).unwrap_or(0);
        fail_planned_task(handle, index);
        // SAFETY: `i * from` is inside the `n`-element source the caller
        // promised, and `i * to` is inside the block just allocated. The thunk
        // is the one the backend generated for these two element types, and `i`
        // is a member of a permutation of `0..n`, so both are in range whatever
        // order the walk is in.
        unsafe {
            entry(
                state,
                index as u64,
                ptr.add(i.saturating_mul(from)),
                result.ptr.add(i.saturating_mul(to)),
            );
        }
        note_task(handle, index);
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(result) }
}

/// The order this run schedules `count` tasks in, and where `everyOrder` learns
/// how many runs there are to make.
///
/// The count is not known until a `parallel` says it, and this is the call that
/// says it. A second fan-out in the same run does not change the number of runs
/// — the first is the one being enumerated — and is scheduled by the same rank
/// at its own length.
fn task_order(handle: i64, count: usize) -> Vec<i64> {
    let (mode, seed) = tasks_ordering_of(handle);
    let orders = orders_of(count);
    if mode == ORDER_EVERY && count as i64 > EVERY_ORDER_CEILING {
        let named = format!("{count}");
        crate::abort::die(&[
            b"everyOrder over ",
            named.as_bytes(),
            b" tasks is more runs of this block than a suite can finish: ",
            b"a fan-out that wide is anyOrder's question",
        ]);
    }
    let rank = match mode {
        ORDER_EVERY => {
            let mut replay = replay();
            if replay.total <= 1 {
                replay.total = orders;
            }
            replay.pass
        }
        // `anyOrder()` with no seed of its own: the program's content names the
        // order (D-10), and the last rank — the reverse of program order —
        // where nothing named a program. The rank wraps, which is what makes a
        // content-derived number legal at every length.
        ORDER_SEEDED if seed < 0 => match seed_at(seeds(), runner().at) {
            Some(from_content) => from_content % orders.max(1),
            None => orders.saturating_sub(1),
        },
        ORDER_SEEDED => (seed as u128) % orders.max(1),
        _ => 0,
    };
    let order = permutation(count, rank);
    note_order(mode, rank, &order);
    order
}

/// `n!`, saturating.
///
/// A `u128` holds `34!`. Past that the count is not a number any suite is going
/// to reach, and saturating is what keeps a seed legal at every length rather
/// than making one length a panic.
fn orders_of(n: usize) -> u128 {
    (1..=n as u128)
        .try_fold(1u128, |acc, i| acc.checked_mul(i))
        .unwrap_or(u128::MAX)
}

/// The `rank`th permutation of `0..n`, counted from zero in lexicographic
/// order, wrapping past the last.
///
/// The factorial number system, read out digit by digit: the first digit is the
/// rank over `(n-1)!` and names which of the remaining items goes first. Written
/// this way rather than as a shuffle because a shuffle is not invertible — a
/// report that names a seed has to be a report a reader can replay, and this is
/// the mapping that makes `everyOrder`'s `k`th run and `seed(k)` the same
/// sentence.
fn permutation(n: usize, rank: u128) -> Vec<i64> {
    let mut pool: Vec<i64> = (0..n as i64).collect();
    let mut left = rank % orders_of(n).max(1);
    let mut out = Vec::with_capacity(n);
    for taken in 0..n {
        let remaining = orders_of(n - taken - 1);
        let digit = usize::try_from(left / remaining.max(1))
            .unwrap_or(0)
            .min(pool.len() - 1);
        left %= remaining.max(1);
        out.push(pool.remove(digit));
    }
    out
}

/// One completed task, appended to the log.
fn note_task(handle: i64, index: i64) {
    with(handle, (), |slot| {
        if let Slot::Tasks { log, .. } = slot {
            log.push(index);
        }
    });
}

/// The plan's answer for the task about to run — and the end of the block where
/// there is one.
///
/// A task answers `B` and every `B` comes from the closure, so a double cannot
/// fail one and carry on: what a task that died would do to the run is end it,
/// and that is what this does, with the test's own words where a real one would
/// have had a stack. The tasks scheduled before it have already had their
/// effects, which is the state a reader of the report wants.
///
/// The count is of *matching* tasks — this index in the log — so
/// `failsOnCall(2, …)` names the second `parallel` that reached it, a walk
/// reaching each index once.
fn fail_planned_task(handle: i64, index: i64) -> Option<()> {
    let (at, reason) = chosen_task_fault(handle, index)?;
    buri_rt_host_testing_note_fault(handle, at as i64);
    let named = format!("task({index}): ");
    crate::abort::die(&[
        b"a task was failed by the plan: ",
        named.as_bytes(),
        reason.as_bytes(),
    ])
}

/// The first entry of the plan this task matches and its position satisfies —
/// which entry, and what the failure would say.
///
/// `chosenFsFault`'s rule, on this side rather than in the program: the first,
/// so a plan is read in the order it was written, and every entry sees the same
/// count of matching tasks. Separate from [`fail_planned_task`] because that
/// function ends the process and this is the half with an answer to check.
fn chosen_task_fault(handle: i64, index: i64) -> Option<(usize, String)> {
    let nth = with(handle, 0, |slot| match slot {
        Slot::Tasks { log, .. } => log.iter().filter(|entry| **entry == index).count() as i64,
        _ => 0,
    }) + 1;
    with(handle, None, |slot| match slot {
        Slot::Tasks { faults, .. } => faults
            .iter()
            .enumerate()
            .find(|(_, f)| f.index == index && (f.nth == 0 || f.nth == nth))
            .map(|(at, f)| (at, f.reason.clone())),
        _ => None,
    })
}

/// Which run of the `test` body this is, and how many there are.
///
/// One per block rather than one per double, which is what `everyOrder` means:
/// the body is what re-runs, and every run of it builds its own doubles from the
/// same lines. [`buri_rt_test_enter`] resets it and [`buri_rt_test_replay`]
/// advances it.
struct Replay {
    /// The run being made, counted from zero. It is also the rank of the order
    /// this run schedules with, which is why `seed(runs() - 1)` replays it.
    pass: u128,
    /// How many runs there are. One until an `everyOrder` fan-out says
    /// otherwise.
    total: u128,
    /// The mode, the rank and the order of the first fan-out of this run — the
    /// datum a failure report names. **D6 renders it**; this file records it and
    /// [`task_order_note`] writes the sentence.
    note: Option<(i64, u128, Vec<i64>)>,
}

static REPLAY: Mutex<Replay> = Mutex::new(Replay {
    pass: 0,
    total: 1,
    note: None,
});

/// Lock, recovering from poisoning, for the reason [`lock`] gives.
fn replay() -> crate::sync::MutexGuard<'static, Replay> {
    match REPLAY.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Records the order a fan-out was handed, for the report to name.
///
/// The **first** of the run, not the last: `everyOrder` enumerates the orders of
/// the first fan-out, so that is the one whose number a replay line has to
/// carry.
fn note_order(mode: i64, rank: u128, order: &[i64]) {
    let mut replay = replay();
    if replay.note.is_none() {
        replay.note = Some((mode, rank, order.to_vec()));
    }
}

/// What a failure report says about the order this run used, or `None` where
/// nothing ordered anything.
///
/// **The datum D6 renders.** The sentence is assembled here for
/// [`note_failure`]'s reason — the pieces are the runner's and this file writes
/// the line — and it is deliberately not printed by anything yet: the failure
/// report is one wire format shared by three backends, and widening it is a
/// slice of its own. A caller that has one prints it under the message.
pub fn task_order_note() -> Option<String> {
    let replay = replay();
    let (mode, rank, order) = replay.note.as_ref()?;
    if *mode == ORDER_PROGRAM {
        return None;
    }
    let listed: Vec<String> = order.iter().map(i64::to_string).collect();
    let run = if replay.total > 1 {
        format!(", order {} of {}", replay.pass + 1, replay.total)
    } else {
        String::new()
    };
    Some(format!(
        "the tasks completed in the order {}{run} — replay it with `tasks().seed({rank})`",
        listed.join(", ")
    ))
}

/// The end of one run of a `test` body: whether to run it again.
///
/// `middle::monomorphize` emits this after [`buri_rt_test_leave`], so the two
/// questions are asked in the order a reader wants — *did this run keep what it
/// promised*, and only then *is there another order to try*. Answering 1 makes
/// the body call itself, which is what "reruns the body" means on all three
/// backends from one lowering.
///
/// It moves the watermark up, which is the question
/// [`buri_rt_test_leave`]'s doc comment left for whoever landed `everyOrder`:
/// every run installs its own doubles, so a plan the *next* run declares is the
/// only plan the next `leave` is asking about. The runs before it have each been
/// asked already.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_test_replay() -> u8 {
    let mut replay = replay();
    if replay.pass + 1 >= replay.total {
        return 0;
    }
    replay.pass += 1;
    replay.note = None;
    drop(replay);
    if resume_at().is_some() {
        BURI_RT_FAILURE_LINE.store(
            write_failure as *const () as *mut (),
            std::sync::atomic::Ordering::Release,
        );
    }
    WATERMARK.store(lock().len(), std::sync::atomic::Ordering::Relaxed);
    1
}

// ---------------------------------------------------------------------------
// core/platforms/testing/state
// ---------------------------------------------------------------------------
//
// One whole `T` per handle, kept as bytes beside its release glue, the way
// `ui.rs` keeps a signal's value. Why it is sound:
//
// - **Counting.** Every parameter is borrowed (`lib.rs` §3), so `new` and `put`
//   retain the bytes they keep and the caller releases its own. `read` copies
//   and retains, so the caller owns what it gets. `take` moves the kept
//   reference out without retaining, and marks the slot empty until `put`.
// - **Lifetime.** A slot lives for the whole process, because a handle is an
//   `Int` and nothing says when the last copy goes. At exit, [`give_back`]
//   releases every value still kept, registered after the heap audit so it
//   runs first. `core/platforms/testing/state` copies a value with
//   `alloc.copyAcross` before handing it over, so no `alloc.scoped` arena owns
//   any block a slot points at.
// - **Threads.** A kept value is reachable from a second thread only through a
//   handle that got there, and a handle crosses only through a key
//   `middle::rc::crosses_tasks` already lists. Such a program counts every
//   block atomically, and so do the retain and release glue it hands this
//   side. A program with no crossing has one thread, so plain counts are
//   right. These keys hand nothing to another task themselves, so they are
//   not on that list.
// - **Atomic `update`.** `take` waits until no other thread is inside an
//   update, then makes the calling thread the owner; `put` gives ownership up
//   and wakes the waiters. `read` and `new` wait the same way. The lock is one
//   for every state and re-entrant per thread, so `f` may update another state
//   without two threads ever taking two locks in opposite orders. `f` can't
//   park while it holds the lock: it gets a `StateAllocator` and nothing else,
//   and a lambda can't capture a context (SPEC 10.6), so no other task runs on
//   the owner's thread in between and no waiter waits for long.
// - **Re-entry.** A `read` or `take` of a slot whose value is out is the
//   program using a state inside its own `update`. There is no value to
//   answer, so the program stops with [`NESTED`], as `runtime.js` does.

use crate::list::{Release, Retain};
use crate::sync::{Condvar, MutexGuard};
use std::thread::ThreadId;

/// `runtime.js`'s message, word for word.
const NESTED: &str = "a state was used inside its own update";

/// One kept value.
struct Kept {
    /// The value's bytes, in words so the glue reads aligned pointers.
    words: Vec<u64>,
    /// The glue that gives the value back.
    release: Release,
    /// Whether an `update` has the value right now.
    out: bool,
}

struct States {
    kept: Vec<Kept>,
    /// The thread inside an `update`, and how many `update`s deep.
    owner: Option<ThreadId>,
    depth: usize,
}

static STATES: Mutex<States> = Mutex::new(States {
    kept: Vec::new(),
    owner: None,
    depth: 0,
});

/// Signalled when the owner's last `update` puts its value back.
static UNOWNED: Condvar = Condvar::new();

/// The table, once no other thread is inside an `update`.
fn settled() -> MutexGuard<'static, States> {
    let me = std::thread::current().id();
    let mut g = match STATES.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    while g.owner.is_some_and(|o| o != me) {
        g = match UNOWNED.wait(g) {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
    }
    g
}

/// The slot `handle` names. Stops the program on a handle nothing made, or on
/// one whose value is out.
fn slot(g: MutexGuard<'static, States>, handle: i64) -> (MutexGuard<'static, States>, usize) {
    let at = usize::try_from(handle)
        .ok()
        .and_then(|i| Some((i, g.kept.get(i)?.out)));
    match at {
        Some((i, false)) => (g, i),
        Some(_) => {
            drop(g);
            crate::abort::die(&[NESTED.as_bytes()])
        }
        None => {
            drop(g);
            crate::abort::die(&[b"this state does not exist"])
        }
    }
}

/// Runs a retain or release over one value, where there is one to run.
///
/// # Safety
/// `at` addresses a whole value of the type `glue` was generated for.
unsafe fn walk(glue: Retain, at: *mut u8) {
    if let Some(f) = glue {
        // SAFETY: forwarded to the caller's promise.
        unsafe { f(at) };
    }
}

/// `stride` bytes at `from`, in words.
///
/// # Safety
/// `from` is readable for `stride` bytes.
unsafe fn copied(from: *const u8, stride: usize) -> Vec<u64> {
    let mut words = vec![0u64; stride.div_ceil(8)];
    if stride > 0 {
        // SAFETY: the caller promises `stride` readable bytes, and `words` has
        // at least that many.
        unsafe { std::ptr::copy_nonoverlapping(from, words.as_mut_ptr().cast(), stride) };
    }
    words
}

/// Registers [`give_back`] after the heap audit, once, so it runs first.
fn give_back_at_exit() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        crate::memory::arm_heap_audit();
        // SAFETY: `give_back` is an `extern "C" fn()` taking no arguments and
        // returning normally, which is the whole of `atexit`'s contract.
        #[cfg(not(miri))]
        unsafe {
            atexit(give_back)
        };
    });
}

unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> i32;
}

/// Every value still kept, released. `try_lock` for `ui.rs`'s reason: an abort
/// can exit while this lock is held, and then the audit is quiet anyway.
extern "C" fn give_back() {
    if let Ok(mut table) = TABLE.try_lock() {
        for slot in table.iter_mut() {
            if let Slot::Tasks { picker, .. } = slot {
                *picker = None;
            }
        }
    }
    let Ok(mut g) = STATES.try_lock() else { return };
    for k in &mut g.kept {
        if !k.out && !k.words.is_empty() {
            // SAFETY: the slot holds one whole value of the type `release` was
            // generated for, and nothing names it after this.
            unsafe { walk(k.release, k.words.as_mut_ptr().cast()) };
        }
        k.words.clear();
    }
}

/// `stateNew(value)`: keeps a retained copy, and answers its handle.
///
/// # Safety
/// `value` points at `stride` readable bytes, and the glue is for that type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_platforms_testing_state_state_new(
    value: *const u8,
    stride: usize,
    retain: Retain,
    release: Release,
    _same: crate::ui::Equal,
) -> i64 {
    give_back_at_exit();
    // SAFETY: forwarded to the caller's promise.
    let mut words = unsafe { copied(value, stride) };
    if stride > 0 {
        // SAFETY: `words` holds one whole value of that type.
        unsafe { walk(retain, words.as_mut_ptr().cast()) };
    }
    let mut g = settled();
    g.kept.push(Kept {
        words,
        release,
        out: false,
    });
    i64::try_from(g.kept.len() - 1).unwrap_or(i64::MAX)
}

/// `stateRead(handle)`: a retained copy of the kept value.
///
/// # Safety
/// `out` is writable for `stride` bytes, and `retain` is for that type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_platforms_testing_state_state_read(
    handle: i64,
    stride: usize,
    retain: Retain,
    out: *mut u8,
) {
    let (g, i) = slot(settled(), handle);
    if stride == 0 {
        return;
    }
    let Some(kept) = g.kept.get(i) else { return };
    // SAFETY: the slot holds `stride` bytes and `out` is writable for as many.
    unsafe {
        std::ptr::copy_nonoverlapping(kept.words.as_ptr().cast::<u8>(), out, stride);
        walk(retain, out);
    }
}

/// `stateTake(handle)`: makes this thread the owner and moves the value out.
///
/// # Safety
/// As [`buri_rt_platforms_testing_state_state_read`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_platforms_testing_state_state_take(
    handle: i64,
    stride: usize,
    _retain: Retain,
    out: *mut u8,
) {
    let (mut g, i) = slot(settled(), handle);
    g.owner = Some(std::thread::current().id());
    g.depth += 1;
    let Some(kept) = g.kept.get_mut(i) else {
        return;
    };
    kept.out = true;
    if stride > 0 {
        // SAFETY: as in `read`. The kept reference moves to the caller.
        unsafe {
            std::ptr::copy_nonoverlapping(kept.words.as_ptr().cast::<u8>(), out, stride);
        }
    }
}

/// `statePut(handle, value)`: keeps a retained copy and, at the outermost
/// `update`, gives up ownership.
///
/// # Safety
/// As [`buri_rt_platforms_testing_state_state_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_platforms_testing_state_state_put(
    handle: i64,
    value: *const u8,
    stride: usize,
    retain: Retain,
    _release: Release,
    _same: crate::ui::Equal,
) {
    // SAFETY: forwarded to the caller's promise.
    let mut words = unsafe { copied(value, stride) };
    if stride > 0 {
        // SAFETY: `words` holds one whole value of that type.
        unsafe { walk(retain, words.as_mut_ptr().cast()) };
    }
    let mut g = settled();
    let Some(k) = usize::try_from(handle).ok().and_then(|i| g.kept.get_mut(i)) else {
        drop(g);
        crate::abort::die(&[b"this state does not exist"])
    };
    k.words = words;
    k.out = false;
    g.depth = g.depth.saturating_sub(1);
    if g.depth == 0 {
        g.owner = None;
        UNOWNED.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **An abort ends a test binary another thread of which waits for the
    /// runner to hand it a block.**
    #[cfg(feature = "valgrind")]
    #[test]
    fn an_abort_ends_a_wait_for_the_runner() {
        use crate::sync::tests::{abort_once_blocked, exit_of, in_the_child};
        if in_the_child() {
            std::thread::spawn(|| handed_this(0));
            abort_once_blocked();
        }
        let (code, stderr) = exit_of("testing::tests::an_abort_ends_a_wait_for_the_runner");
        assert_eq!(code, Some(70), "{stderr}");
        assert!(stderr.contains("stopped\n"), "{stderr}");
    }

    #[test]
    fn two_read_lines_then_end_of_input() {
        let lines = list_of_strs(&[String::from("one"), String::from("two")]);
        let (mut empty, mut handle) = (0_i64, 0_i64);
        // SAFETY: both are live, aligned `i64`s, and `lines` is a live `[Str]`.
        unsafe {
            buri_rt_host_testing_stdin(&raw mut empty);
            buri_rt_host_testing_test_stdin_lines(empty, lines.ptr, lines.len, &raw mut handle);
        }
        let mut a = BuriStr::empty();
        let mut b = BuriStr::empty();
        // SAFETY: both destinations are live and aligned.
        let (ra, rb) = unsafe {
            (
                buri_rt_host_testing_test_stdin_read_line(handle, &raw mut a),
                buri_rt_host_testing_test_stdin_read_line(handle, &raw mut b),
            )
        };
        assert_eq!(ra, BURI_OK);
        assert_eq!(rb, BURI_OK);
        // SAFETY: both were written by a call that answered `BURI_OK`.
        assert_eq!(unsafe { a.as_str() }, "one");
        // SAFETY: as above.
        assert_eq!(unsafe { b.as_str() }, "two");
        let mut c = BuriStr::empty();
        // SAFETY: the destination is live and aligned.
        assert_eq!(
            unsafe { buri_rt_host_testing_test_stdin_read_line(handle, &raw mut c) },
            0
        );
        // SAFETY: the two lines read and the list this test built are its
        // own, and nothing reads them after this.
        unsafe {
            crate::memory::buri_rt_decref(a.base, None);
            crate::memory::buri_rt_decref(b.base, None);
            for i in 0..lines.len as usize {
                let line = &*lines.ptr.add(i * size_of::<BuriStr>()).cast::<BuriStr>();
                crate::memory::buri_rt_decref(line.base, None);
            }
            crate::memory::buri_rt_free(lines.ptr);
        }
    }

    #[test]
    fn a_transcript_accumulates_and_reads_back() {
        let mut handle = 0_i64;
        // SAFETY: `handle` is a live, aligned `i64`.
        unsafe { buri_rt_host_testing_stdout(&raw mut handle) };
        append(handle, b"hello", true);
        append(handle, b"there", false);
        assert_eq!(transcript(handle), "hello\nthere");
    }

    #[test]
    fn two_sinks_are_independent() {
        let (mut a, mut b) = (0_i64, 0_i64);
        // SAFETY: both are live, aligned `i64`s.
        unsafe {
            buri_rt_host_testing_stdout(&raw mut a);
            buri_rt_host_testing_stdout(&raw mut b);
        }
        append(a, b"one", false);
        assert_eq!(transcript(a), "one");
        assert_eq!(transcript(b), "");
    }

    /// The generator is `$nextRand`'s, and a seed of zero is one — the two
    /// backends have to answer the same sequence, not merely a reproducible
    /// one.
    #[test]
    fn the_generator_is_the_javascript_one() {
        let mut handle = 0_i64;
        // SAFETY: `handle` is a live, aligned `i64`.
        unsafe { buri_rt_host_testing_rand(&raw mut handle) };
        // xorshift32 from a state of 1: 270369, 67634689, 2647435461, …
        assert_eq!(next(handle), 270_369);
        assert_eq!(next(handle), 67_634_689);
        assert_eq!(next(handle), 2_647_435_461);
    }

    #[test]
    fn a_test_clock_moves_only_when_moved() {
        let (mut origin, mut handle) = (0_i64, 0_i64);
        // SAFETY: both are live, aligned `i64`s.
        unsafe {
            buri_rt_host_testing_clock(&raw mut origin);
            buri_rt_host_testing_test_clock_at(origin, 1_000, &raw mut handle);
        }
        assert_eq!(
            buri_rt_host_testing_test_clock_now_milliseconds(handle),
            1_000
        );
        buri_rt_host_testing_test_clock_sleep_milliseconds(handle, 5);
        buri_rt_host_testing_test_clock_sleep_milliseconds(handle, 5);
        assert_eq!(
            buri_rt_host_testing_test_clock_now_milliseconds(handle),
            1_010
        );
    }

    /// A handle nothing installed reads as empty rather than aborting, which is
    /// what keeps a toolchain bug from presenting as a program error.
    #[test]
    fn an_unknown_handle_is_inert() {
        assert_eq!(transcript(9_999_999), "");
        assert_eq!(buri_rt_host_testing_test_clock_now_milliseconds(-1), 0);
    }

    /// The escapes `JSON.stringify` writes, because `commands/test.rs` reads
    /// this line with the parser it reads a JavaScript run's record with.
    #[test]
    fn a_record_field_is_escaped_as_json() {
        let mut out = String::new();
        quote_into("a\tb\nc\"d\\e", &mut out);
        assert_eq!(out, "\"a\\tb\\nc\\\"d\\\\e\"");
        out.clear();
        quote_into("\u{1}\u{8}\u{c}", &mut out);
        assert_eq!(out, "\"\\u0001\\b\\f\"");
        // Text outside ASCII is text, not an escape: `$show` puts a `Str`
        // through `JSON.stringify`, which leaves it alone.
        out.clear();
        quote_into("héllo 🎉", &mut out);
        assert_eq!(out, "\"héllo 🎉\"");
    }

    /// A process nothing is driving runs every block and writes no record: a
    /// binary run by hand is the program it always was.
    ///
    /// It takes the lock for [`buri_rt_test_enter`]'s sake rather than for its
    /// own: entering a block resets the per-process run counter `everyOrder`
    /// walks, so a case that enters one at all is a case that writes what
    /// `the_body_is_run_once_per_order` is in the middle of reading.
    #[test]
    fn nothing_is_skipped_and_nothing_is_written_without_a_runner() {
        let _alone = one_runner_at_a_time();
        assert!(
            resume_at().is_none(),
            "the test process itself is not a test binary"
        );
        assert_eq!(buri_rt_test_enter(0), 1);
        assert_eq!(buri_rt_test_enter(9), 1);
        note_failure(&[b"division by zero"]);
    }

    /// A fault plan, end to end on this side: what a message names it, what
    /// firing one does, and what a block would be told on the way out.
    ///
    /// [`buri_rt_test_leave`] itself ends the process, so what is checked here
    /// is [`unconsumed_since`] — the part with an answer. The call site is
    /// checked by `cli/tests/failing/unconsumed_fault/`, whose report the
    /// native backend and the JavaScript one both produce.
    #[test]
    fn a_plan_reports_the_entries_nothing_fired() {
        // `unconsumed_since` is a question about the whole table above a
        // watermark, so a case that installs a plan of its own on another thread
        // would answer it. There are two now.
        let _alone = one_runner_at_a_time();
        let from = lock().len();
        let files = buri_rt_host_testing_new_fs();
        let handle = buri_rt_host_testing_fs_with_plan(files);
        add_fault(handle, "readFile", "log", "", 0, 0, "");
        add_fault(handle, "writeFile", "log", "one", 2, 6, "disk full");
        assert_eq!(
            unconsumed_since(from),
            vec![
                String::from("readFile(\"log\") fails .NotFound"),
                String::from("writeFile(\"log\", \"one\") fails .Other(\"disk full\") on call 2"),
            ]
        );

        // Firing the first keeps its promise and leaves the second's standing.
        buri_rt_host_testing_note_fault(handle, 0);
        assert_eq!(
            unconsumed_since(from),
            vec![String::from(
                "writeFile(\"log\", \"one\") fails .Other(\"disk full\") on call 2"
            )]
        );

        // A builder carries the plan, so the promise is the same one.
        let derived = buri_rt_host_testing_fs_read_only(handle);
        buri_rt_host_testing_note_fault(derived, 1);
        assert!(unconsumed_since(from).is_empty());

        // And a plan `faults` replaced makes no claim at all.
        let again = buri_rt_host_testing_fs_with_plan(handle);
        add_fault(again, "readDir", "log", "", 0, 1, "");
        buri_rt_host_testing_fs_with_plan(again);
        assert!(unconsumed_since(from).is_empty());
    }

    /// The two rows one entry arrives in, spelled once for the test above.
    fn add_fault(
        handle: i64,
        name: &str,
        path: &str,
        body: &str,
        nth: i64,
        code: i64,
        payload: &str,
    ) {
        // SAFETY: every range is a live `&str`'s.
        unsafe {
            buri_rt_host_testing_add_fs_fault(
                handle,
                std::ptr::null_mut(),
                name.as_ptr(),
                name.len() as u64,
                std::ptr::null_mut(),
                path.as_ptr(),
                path.len() as u64,
                std::ptr::null_mut(),
                body.as_ptr(),
                body.len() as u64,
            );
            buri_rt_host_testing_fault_fails(
                handle,
                nth,
                code,
                std::ptr::null_mut(),
                payload.as_ptr(),
                payload.len() as u64,
            );
        }
    }

    /// A seed is the order's own number, and the numbering is lexicographic.
    ///
    /// This is the mapping the whole double rests on: it is what makes
    /// `everyOrder`'s `k`th run and `seed(k)` the same order, which is what lets
    /// a failure report print a line a reader can paste back. `runtime.js`'s
    /// `$tpermutation` is the same function for the other backend, and
    /// `conformance/lib/semantics/test/host_testing.buri` asserts three of these
    /// six through both of them.
    #[test]
    fn a_seed_names_the_order_it_replays() {
        let all: Vec<Vec<i64>> = (0..6).map(|rank| permutation(3, rank)).collect();
        assert_eq!(
            all,
            vec![
                vec![0, 1, 2],
                vec![0, 2, 1],
                vec![1, 0, 2],
                vec![1, 2, 0],
                vec![2, 0, 1],
                vec![2, 1, 0],
            ]
        );
        // Past the last one it wraps, so a seed derived from a program's content
        // is legal at every length.
        assert_eq!(permutation(3, 6), vec![0, 1, 2]);
        assert_eq!(permutation(3, 11), vec![2, 1, 0]);
        // The degenerate lengths, which every fan-out eventually is.
        assert_eq!(permutation(0, 4), Vec::<i64>::new());
        assert_eq!(permutation(1, 4), vec![0]);
        assert_eq!(orders_of(0), 1);
        assert_eq!(orders_of(6), 720);
    }

    /// The three modes, at the handles a program would reach them through.
    ///
    /// The default seed is the **reverse** of program order — the one order most
    /// likely to catch a program that depended on the order it was given — and a
    /// builder carries the plan while answering a new log.
    #[test]
    fn the_ordering_a_builder_answers() {
        let _alone = one_runner_at_a_time();
        let plain = tasks_handle();
        assert_eq!(task_order(plain, 3), vec![0, 1, 2]);

        let any = tasks_at(plain, ORDER_SEEDED, -1);
        assert_eq!(task_order(any, 3), vec![2, 1, 0]);

        let seeded = tasks_at(plain, ORDER_SEEDED, 3);
        assert_eq!(task_order(seeded, 3), vec![1, 2, 0]);

        // A builder answers a new handle: the receiver still schedules the way
        // it did.
        assert_eq!(task_order(plain, 3), vec![0, 1, 2]);
    }

    /// `everyOrder` counts the runs of the **block**, and the count is the one
    /// `buri_rt_test_replay` walks.
    ///
    /// The call site is `cli/tests/failing/every_order/`, whose first block is
    /// true on five runs and false on the sixth: a golden holding that failure is
    /// the body having run six times. What is checked here is the protocol under
    /// it — the total is the first fan-out's `n!`, the pass advances once per
    /// answer, and the last answer is no.
    #[test]
    fn the_body_is_run_once_per_order() {
        let _alone = one_runner_at_a_time();
        buri_rt_test_enter(0);
        let every = tasks_at(tasks_handle(), ORDER_EVERY, -1);

        // The first fan-out is what says how many orders there are.
        assert_eq!(buri_rt_host_testing_test_tasks_orders(every), 1);
        assert_eq!(task_order(every, 3), vec![0, 1, 2]);
        assert_eq!(buri_rt_host_testing_test_tasks_orders(every), 6);
        assert_eq!(buri_rt_host_testing_test_tasks_runs(every), 1);

        let mut seen = vec![vec![0, 1, 2]];
        for run in 2..=6 {
            assert_eq!(buri_rt_test_replay(), 1, "run {run}");
            assert_eq!(buri_rt_host_testing_test_tasks_runs(every), run);
            seen.push(task_order(every, 3));
        }
        // Six runs, six orders, each of them once.
        assert_eq!(buri_rt_test_replay(), 0);
        assert_eq!(
            seen,
            (0..6).map(|rank| permutation(3, rank)).collect::<Vec<_>>()
        );

        // And a block that orders nothing is run once.
        buri_rt_test_enter(0);
        assert_eq!(buri_rt_test_replay(), 0);
        assert_eq!(buri_rt_host_testing_test_tasks_runs(every), 1);
    }

    /// The datum a failure report names — **D6 renders it**, and this is the
    /// sentence it will render.
    ///
    /// Program order says nothing, because there is nothing about it to replay;
    /// a seeded order names its seed; and an `everyOrder` run names which of the
    /// orders it is as well, because the failing one is the last that ran.
    #[test]
    fn the_report_can_name_the_order_and_the_seed() {
        let _alone = one_runner_at_a_time();
        buri_rt_test_enter(0);
        let plain = tasks_handle();
        let _ = task_order(plain, 3);
        assert_eq!(task_order_note(), None);

        buri_rt_test_enter(0);
        let seeded = tasks_at(plain, ORDER_SEEDED, 3);
        let _ = task_order(seeded, 3);
        assert_eq!(
            task_order_note(),
            Some(String::from(
                "the tasks completed in the order 1, 2, 0 — replay it with `tasks().seed(3)`"
            ))
        );

        buri_rt_test_enter(0);
        let every = tasks_at(plain, ORDER_EVERY, -1);
        let _ = task_order(every, 3);
        assert_eq!(buri_rt_test_replay(), 1);
        let _ = task_order(every, 3);
        assert_eq!(
            task_order_note(),
            Some(String::from(
                "the tasks completed in the order 0, 2, 1, order 2 of 6 \
                 — replay it with `tasks().seed(1)`"
            ))
        );
    }

    /// The seed protocol, as the two pure halves it is made of.
    ///
    /// Written against the functions rather than against the environment
    /// because `BURI_TEST_SEED` is read once per process ([`seeds`]) and a test
    /// that set it would be a test of `cargo test`'s thread scheduling.
    /// `commands/test.rs` writes the other side of these two literals.
    #[test]
    fn a_seed_list_is_read_by_the_block_it_belongs_to() {
        // Nothing, whitespace and rubbish are all "the runner said nothing":
        // this is a report's detail, and a suite should not lose its verdict to
        // one.
        assert_eq!(seeds_from(""), Vec::<u128>::new());
        assert_eq!(seeds_from(" , ,"), Vec::<u128>::new());
        assert_eq!(seeds_from("7,not a number,9"), vec![7, 9]);
        // A `u128` is the width the whole list is read at, because a rank is
        // taken modulo `n!` and a `u128` holds `34!`.
        assert_eq!(seeds_from(&u128::MAX.to_string()), vec![u128::MAX]);

        // One entry is every block's — the single-suite case, which is almost
        // every case.
        assert_eq!(seed_at(&[7], 0), Some(7));
        assert_eq!(seed_at(&[7], 40), Some(7));
        // A list is read at the block's own position, which is what a batched
        // binary needs: its blocks belong to several suites and each suite's
        // seed is its own.
        assert_eq!(seed_at(&[7, 8, 9], 2), Some(9));
        // And nothing rather than somebody else's seed, for a block outside the
        // list and for a process nothing is driving (`at` is then -1).
        assert_eq!(seed_at(&[7, 8, 9], 3), None);
        assert_eq!(seed_at(&[7, 8, 9], -1), None);
        assert_eq!(seed_at(&[], 0), None);
    }

    /// A content-derived seed is a rank, so it is legal at every length — and
    /// the order it names is the order `seed(n)` names, which is the whole
    /// reason the report's line is worth pasting back.
    #[test]
    fn a_seed_past_the_last_rank_names_the_order_its_remainder_does() {
        // Six orders of three tasks. A 128-bit digest is not a number anybody
        // wrote down, and every one of them is a legal seed.
        for seed in [0u128, 5, 6, 7, u128::MAX] {
            assert_eq!(
                permutation(3, seed),
                permutation(3, seed % 6),
                "seed {seed}"
            );
        }
        // The degenerate lengths, where `orders_of` is one and the remainder is
        // zero however large the digest.
        assert_eq!(permutation(0, u128::MAX), Vec::<i64>::new());
        assert_eq!(permutation(1, u128::MAX), vec![0]);
    }

    /// A fault is matched here rather than in the program, because a task's
    /// fault is three things that cross — and the promise is still
    /// [`Slot::Plan`]'s, entry for entry.
    ///
    /// The firing itself ends the process, so what is checked is the half with an
    /// answer: which entry a walk would choose. `cli/tests/failing/every_order/`
    /// is the call site, on both backends.
    #[test]
    fn a_fault_is_chosen_by_the_task_and_the_count() {
        let _alone = one_runner_at_a_time();
        let from = lock().len();
        let scheduler = replan_of(tasks_handle());
        add_task_fault(scheduler, 1, 0, "gone");
        add_task_fault(scheduler, 2, 2, "twice is too many");
        assert_eq!(
            unconsumed_since(from),
            vec![
                String::from("task(1) fails \"gone\""),
                String::from("task(2) fails \"twice is too many\" on call 2"),
            ]
        );

        // Task 0 is named by nothing; task 1 by an entry that fires every time;
        // task 2 by one that waits for the second fan-out to reach it.
        assert_eq!(chosen_task_fault(scheduler, 0), None);
        assert_eq!(
            chosen_task_fault(scheduler, 1),
            Some((0, String::from("gone")))
        );
        assert_eq!(chosen_task_fault(scheduler, 2), None);
        note_task(scheduler, 2);
        assert_eq!(
            chosen_task_fault(scheduler, 2),
            Some((1, String::from("twice is too many")))
        );

        // A builder carries the plan and its promise; a second `faults` retires
        // both.
        let carried = tasks_at(scheduler, ORDER_SEEDED, -1);
        assert_eq!(
            chosen_task_fault(carried, 1),
            Some((0, String::from("gone")))
        );
        replan_of(scheduler);
        assert!(unconsumed_since(from).is_empty());
    }

    /// Two things in this file are one per *process* rather than one per handle
    /// — the run counter `everyOrder` walks, and *"every plan installed since a
    /// watermark"* — and `cargo test` runs these cases on many threads at once.
    /// A case that asks about either takes this first. It is a lock over those
    /// cases and not over the crate: every other case here asks about a handle
    /// it minted itself.
    static ONE_RUNNER: Mutex<()> = Mutex::new(());

    fn one_runner_at_a_time() -> crate::sync::MutexGuard<'static, ()> {
        match ONE_RUNNER.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// `tasks()`, without the out-pointer the row is called through.
    fn tasks_handle() -> i64 {
        let mut handle = 0i64;
        // SAFETY: `handle` is a live, aligned `i64`.
        unsafe { buri_rt_host_testing_tasks(&raw mut handle) };
        handle
    }

    /// `TestTasks::replan`, likewise.
    fn replan_of(handle: i64) -> i64 {
        let mut next = 0i64;
        // SAFETY: `next` is a live, aligned `i64`.
        unsafe { buri_rt_host_testing_test_tasks_replan(handle, &raw mut next) };
        next
    }

    /// One entry of a plan, at the row's own signature.
    fn add_task_fault(handle: i64, index: i64, nth: i64, reason: &str) {
        // SAFETY: the range is a live `&str`'s.
        unsafe {
            buri_rt_host_testing_test_tasks_add_fault(
                handle,
                index,
                nth,
                std::ptr::null_mut(),
                reason.as_ptr(),
                reason.len() as u64,
            );
        }
    }

    // -- `sockets()` ---------------------------------------------------------
    //
    // The double's own rules, at the rows a program reaches them through.
    // `cli/tests/conformance/lib/semantics/test/host_testing.buri` asserts the
    // same rules from a Buri program on every backend; these assert the half
    // only this side can see, which is the log's shape and the drop.

    /// `sockets()`, without the out-pointer the row is called through.
    fn sockets_handle() -> i64 {
        let mut handle = 0i64;
        // SAFETY: `handle` is a live, aligned `i64`.
        unsafe { buri_rt_host_testing_sockets(&raw mut handle) };
        handle
    }

    /// One text push, at the row's own signature.
    fn send_text(handle: i64, socket: i64, text: &str) {
        // SAFETY: the range is a live `&str`'s.
        unsafe {
            buri_rt_host_testing_test_sockets_socket_send_text(
                handle,
                socket,
                std::ptr::null_mut(),
                text.as_ptr(),
                text.len() as u64,
            );
        }
    }

    /// One close, likewise. The phrase is handed over and dropped, which is
    /// what the double promises.
    fn close_socket(handle: i64, socket: i64, code: i64, phrase: &str) {
        // SAFETY: the range is a live `&str`'s.
        unsafe {
            buri_rt_host_testing_test_sockets_socket_close(
                handle,
                socket,
                code,
                std::ptr::null_mut(),
                phrase.as_ptr(),
                phrase.len() as u64,
            );
        }
    }

    /// The log as `(socket, frame, text)`, read off the slot.
    fn sent_on(handle: i64) -> Vec<(i64, i8, String)> {
        with(handle, Vec::new(), |slot| match slot {
            Slot::Sockets { sent } => sent
                .iter()
                .map(|s| (s.socket, s.frame, s.text.clone()))
                .collect(),
            _ => Vec::new(),
        })
    }

    #[test]
    fn a_socket_takes_a_message_until_it_is_closed() {
        let double = sockets_handle();
        let socket = buri_rt_host_testing_sockets_open(double);
        assert_eq!(buri_rt_host_testing_sockets_is_open(double, socket), 1);
        send_text(double, socket, "before");
        close_socket(double, socket, 1000, "closing normally");
        send_text(double, socket, "after");
        // The close is the whole of what a close does here, and the drop is the
        // real platform's own sentence: "did this arrive" was never answerable
        // from this side, so a message to a socket that has gone is dropped.
        assert_eq!(buri_rt_host_testing_sockets_is_open(double, socket), 0);
        assert_eq!(
            sent_on(double),
            vec![(socket, FRAME_TEXT, String::from("before"))]
        );
    }

    /// Two `sockets()` are two worlds, exactly as two `fs()` are two
    /// filesystems — and a socket is a slot of its own precisely so that this
    /// is a fact rather than a convention.
    #[test]
    fn one_double_never_writes_on_another_doubles_socket() {
        let (mine, theirs) = (sockets_handle(), sockets_handle());
        let ours = buri_rt_host_testing_sockets_open(mine);
        let alien = buri_rt_host_testing_sockets_open(theirs);
        assert_ne!(ours, alien);
        assert_eq!(buri_rt_host_testing_sockets_is_open(mine, alien), 0);
        send_text(mine, alien, "not yours");
        send_text(mine, ours, "mine");
        assert_eq!(
            sent_on(mine),
            vec![(ours, FRAME_TEXT, String::from("mine"))]
        );
        assert_eq!(sent_on(theirs), Vec::new());
    }

    /// A handle a program invented, and a handle that names a slot of some
    /// other shape, are both "a socket that has already gone" — which is
    /// `effect Sockets`' promise and is why a forged `Socket` is inert rather
    /// than an abort.
    #[test]
    fn a_handle_that_names_no_socket_of_this_doubles_is_one_that_has_gone() {
        let double = sockets_handle();
        let not_a_socket = sockets_handle();
        for handle in [-1, i64::MAX, not_a_socket, double] {
            assert_eq!(buri_rt_host_testing_sockets_is_open(double, handle), 0);
            send_text(double, handle, "nowhere");
        }
        assert_eq!(sent_on(double), Vec::new());
    }

    /// The log's shape, at the row `platform/effect/testing`'s `sent` reads it
    /// through: a `[Sent]` whose stride is `Sent`'s own layout.
    ///
    /// `Sent` is `{ socket: Int, frame: Frame, text: Str, data: [U8] }` and the
    /// value model lays a struct out in declaration order at natural alignment
    /// under C rules — 8, then a tag padded to 8, then 24, then 16 — so this
    /// number is the layout rather than a description of it, exactly as
    /// `net.rs` asserts for `BuriReceived`.
    #[test]
    fn the_log_crosses_as_a_list_of_flat_records() {
        assert_eq!(size_of::<BuriSent>(), 56);
        let double = sockets_handle();
        let socket = buri_rt_host_testing_sockets_open(double);
        send_text(double, socket, "one");
        let body = [7u8, 8, 9];
        // SAFETY: the range is a live `[u8]`'s.
        unsafe {
            buri_rt_host_testing_test_sockets_socket_send_bytes(
                double,
                socket,
                body.as_ptr(),
                body.len() as u64,
            );
        }
        let mut out = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // SAFETY: `out` is a live, aligned `BuriList`.
        unsafe { buri_rt_host_testing_sockets_sent(double, &raw mut out) };
        assert_eq!(out.len, 2);
        // SAFETY: `out.ptr` is a block of two `BuriSent` strides, just written.
        let (first, second) = unsafe {
            (
                &*out.ptr.cast::<BuriSent>(),
                &*out.ptr.add(size_of::<BuriSent>()).cast::<BuriSent>(),
            )
        };
        assert_eq!(first.frame, FRAME_TEXT);
        assert_eq!(first.socket, socket);
        // SAFETY: written by the call above.
        assert_eq!(unsafe { first.text.as_str() }, "one");
        assert_eq!(second.frame, FRAME_BINARY);
        assert_eq!(second.data.len, 3);
        // A framing names one field and the other is empty rather than absent,
        // which is what lets `platform/effect/testing` build the `Message` from it.
        // SAFETY: written by the call above.
        assert_eq!(unsafe { second.text.as_str() }, "");
        assert_eq!(first.data.len, 0);
        // SAFETY: the log is this test's: every field of both records, and
        // then the block that holds them. Empty fields are null and ignored.
        unsafe {
            for sent in [first, second] {
                crate::memory::buri_rt_decref(sent.text.base, None);
                crate::memory::buri_rt_free(sent.data.ptr);
            }
            crate::memory::buri_rt_free(out.ptr);
        }
    }

    /// Eight threads, each taking and putting one state a thousand times,
    /// lose no update: `take` to `put` is one critical section.
    #[test]
    fn a_state_update_is_atomic_across_threads() {
        let zero = 0_i64;
        // SAFETY: `zero` is eight readable bytes, and an `Int` has no glue.
        let handle = unsafe {
            buri_rt_platforms_testing_state_state_new((&raw const zero).cast(), 8, None, None, None)
        };
        let workers: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(move || {
                    for _ in 0..1000 {
                        let mut n = 0_i64;
                        // SAFETY: `n` is eight writable and readable bytes.
                        unsafe {
                            buri_rt_platforms_testing_state_state_take(
                                handle,
                                8,
                                None,
                                (&raw mut n).cast(),
                            );
                            std::thread::yield_now();
                            let next = n + 1;
                            buri_rt_platforms_testing_state_state_put(
                                handle,
                                (&raw const next).cast(),
                                8,
                                None,
                                None,
                                None,
                            );
                        }
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
        let mut total = 0_i64;
        // SAFETY: as above.
        unsafe {
            buri_rt_platforms_testing_state_state_read(handle, 8, None, (&raw mut total).cast());
        }
        assert_eq!(total, 8000);
    }
}
