//! The thread runtime — the tokio handle, the scheduler and the task table,
//! behind feature `net`.
//!
//! ## 0. What a green task is, and what it is not
//!
//! A Buri task is **a pair of stacks**, not a state machine. Buri machine code
//! stays exactly what it is — ordinary frame-threaded synchronous code, no CPS,
//! no coroutine, no `musttail` — and a suspending host call is one [`park_on`]
//! in an otherwise unremarkable `extern "C"` body. That is the whole of the
//! integration, and it is deliberate: a native CPS transform is larger than
//! both backends' relooper-shaped alternatives put together, and
//! `middle/mod.rs` has already rejected the shape once.
//!
//! **Phase 2 landed in B9 and this is it.** A task was an OS thread from a
//! pool until then, and the row said what would replace it: *"a hand-written
//! `swapcontext`-shaped switch per `(arch, os)`, behind the same
//! `buri_rt_task_*` ABI; the per-task data stack from B7 is reused; parked
//! tasks stop costing an OS thread."*
//!
//! ```text
//!   a task  = a machine stack   (mmap, 64 MiB + a 1 MiB PROT_NONE guard
//!             |                  below it: it grows down)
//!             + a Buri data stack list  (B7's, moved off the thread)
//!             + one saved stack pointer
//!
//!   a thread = an OS thread that runs `thread_loop` and nothing else:
//!               take a task, switch to its stack, come back when it parks
//!               or finishes, take the next one.
//! ```
//!
//! Nothing above this file changed. `park_on` is still the name a suspension
//! goes through, `on_thread` still answers a [`Handoff`], `Tasks.parallel` is
//! still one exported symbol with the same signature, and `host.rs` was not
//! edited. What changed is the cost of waiting: **ten thousand parked tasks,
//! which the thread pool could not create at all — `pthread_create` refuses at
//! 8 192 on this platform — run on a couple of dozen threads and 40 % less
//! resident memory.** `reports/wave8-b9.md` has the table.
//!
//! ## 1. The baton is gone, and what stands in its place
//!
//! Until G3 this file held a **run baton**: a token admitting exactly one
//! thread to Buri code at a time. It was a staging device, and it said so —
//! non-atomic reference counts, the `rc == 1` in-place licence and a
//! single-threaded allocator were all correct only because the thing they are
//! not safe against did not happen. Atomic refcounting costs 2–3×, and the
//! baton let that cost land as its own slice rather than as a prerequisite for
//! every other one.
//!
//! **That slice landed, and this is it.** What replaces the baton is not
//! another lock; it is that the *values* two threads can both reach are
//! marked, and a marked block is counted atomically and is never eligible for
//! an in-place write:
//!
//! * `middle::rc::crosses_tasks` asks the whole program whether any of its
//!   values can come to be reachable from a second thread. The release
//!   backend turns a `true` into one call at startup,
//!   `memory::buri_rt_values_may_cross_tasks`, which says its reference
//!   operations read `buri_rt_shared_mask` as well as the block's own bit.
//! * [`fan_out`] and a scope's side-by-side tasks are **gated on that
//!   statement**, and call `memory::begin_sharing` before the first step
//!   leaves this thread. From then on every block counts as marked, the ones
//!   allocated before included, so G2's fork takes its atomic arm everywhere
//!   and `buri_rt_unique_cap` answers `None` everywhere. Before it, one thread
//!   does every count and nothing pays for the second (buri-lang/buri#243).
//!
//! So the exclusion the baton provided is still there; it moved from a lock
//! held across a whole call into the header word of the blocks the call
//! touches, which is the only place it can be while two steps genuinely
//! compute at once. Everything else in this runtime was already thread-safe
//! and was checked rather than assumed: `host.rs`'s four streams are
//! process-global `Mutex`es, `memory.rs`'s counters are atomics and its caches
//! are per-thread, `rng.rs` and the `Allocator` counters are `Mutex`es.
//!
//! ## 2. What creates a second thread, and what still does not
//!
//! [`buri_rt_host_tasks_parallel`] does: it fans a `Tasks.parallel` call's
//! steps out as tasks on the pool and waits for them. Every thread a Buri
//! program starts comes through its [`fan_out`], and `core/tasks` reaches it
//! two ways:
//!
//! * `parallel` calls it directly.
//! * A scope that runs its spawned tasks beside its body
//!   ([`buri_rt_tasks_scope_beside`]) does it through a two-step `parallel`:
//!   the body is one step, and draining the scope is the other.
//!
//! `core/actor` starts no thread. An actor's state, messages and answers sit
//! in this file's tables, and whichever thread drives the actor steps it, so
//! they cross threads without a thread being started for them. [`task_start`]
//! and the task table below are reached by nothing but this file's tests.
//!
//! It does it only where **both** statements the artifact makes about itself
//! are true, and they are different facts:
//!
//! * `lib.rs`'s `buri_rt_frames_are_per_thread` — a thread entering Buri
//!   code gets frames of its own. The LLVM backend's frames are machine
//!   frames; the frame-threaded backend's step thunk takes a Buri stack of the
//!   task's own.
//! * `memory::buri_rt_values_may_cross_tasks` — a block this program allocates
//!   may be reached from two threads, so its counts read the shared mask. A
//!   property of the *program*, and both backends say it for the programs it
//!   is true of, alongside the first.
//!
//! Where either is missing the steps run one after another on the calling
//! thread, in index order, answering the same `[B]`. The order promise is
//! what makes those two the same program; the timing is not part of it.
//!
//! [`Clock::sleepMilliseconds`][slp] and [`Network::fetch`][fch] route through
//! [`park_on`], so two steps that wait overlap. **Two steps that compute now
//! overlap too**, which is the whole of what this slice changed at this level:
//! `the_steps_of_one_fan_out_compute_at_the_same_time` is the case that would
//! have been impossible to write while the baton existed, and
//! `a_shared_counter_survives_a_fan_out` is the one that says the counts under
//! it are exact.
//!
//! ### The `buri_rt_task_*` ABI, and the half of it that is still undefined
//!
//! This file used to say there was **no `buri_rt_task_*` C ABI here, on
//! purpose**, because an exported symbol is a contract somebody emits calls
//! into and writing one before there is a caller is a guess about a
//! signature. That reason has not changed, and B9 splits the family in two by
//! it:
//!
//! | symbol | caller | status |
//! |---|---|---|
//! | `buri_rt_task_switch` | `rt.rs`, through [`switch`] | **defined**, and its caller is in this repository |
//! | `buri_rt_task_launch` | the switch's own `ret` | **defined**, for the same reason |
//! | [`buri_rt_task_main`] | `buri_rt_task_launch`, in `switch_*.s` | **defined**: the Rust side of the pad |
//! | a Buri-facing start / join / is-live | nothing, still | **not defined** — track F |
//!
//! The three that exist are the ones this slice is *made of*: a hand-written
//! assembly block cannot call a Rust function without a C symbol between them,
//! so the caller is not a prediction but a file three directories away in the
//! same commit. [`task_start`], [`task_join`] and [`task_is_live`] stay
//! Rust-only: nothing in a Buri program starts, joins or polls one task on its
//! own, so their signatures would still be guesses.
//!
//! [slp]: crate::buri_rt_host_clock_sleep_milliseconds
//! [fch]: crate::buri_rt_host_network_fetch
//!
//! ## 3. Threads, locks and poisoning
//!
//! Locks recover from poisoning, for the reason `host.rs` and `testing.rs`
//! give at theirs: a poisoned lock means this runtime already panicked, and
//! failing a second time on top of the first helps nobody.
//!
//! Thread stacks are [`THREAD_STACK_BYTES`], and since B9 that number
//! bounds a scheduler loop rather than any Buri code: a *task* runs on a
//! mapping of its own, `memory::BURI_RT_STACK_BYTES` wide with a `PROT_NONE`
//! guard at the end it grows towards, and it acquires its Buri data stack from
//! `memory::buri_rt_stack_acquire` exactly as B7 wrote it. `main`'s static
//! block is left exactly as it is.
//!
//! ## 4. Thread-local storage, and the one hazard the switch introduces
//!
//! A task may be resumed on a thread it did not start on. That makes
//! **thread-local storage the one thing in this file that can be silently
//! wrong**: the address of a thread-local is a value a compiler is entitled to
//! compute once and reuse, and a task that switched threads between the
//! computing and the using would read or write another thread's slot.
//!
//! There are exactly two thread-locals here — [`THREAD_SP`] and [`HERE`] —
//! and every access to either goes through an `#[inline(never)]` function that
//! takes the address, uses it, and does not let it out. The rule is stated at
//! [`running`] and it is why those four one-line functions exist rather than
//! `.with(…)` at the use.
//!
//! `memory.rs`'s own thread-locals are not affected and were checked rather
//! than assumed: the G2 block caches hold `malloc` blocks, which any thread
//! may free, so which thread a cached block came from does not matter. The
//! one that *did* matter is B7's Buri-stack free list, and it moved onto the
//! task — `memory::stack_list` is the seam.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "the arithmetic here is scheduler counters bounded by the threads and tasks that \
              exist, table positions answered by a push, and deadlines a bounded duration past now"
)]

use crate::allocator::valgrind;
use crate::sync::{Condvar, Mutex, MutexGuard};
use std::cell::{Cell, UnsafeCell};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
use std::thread;
use std::time::Duration;

use crate::list::{Release, StepEntry, block};
use crate::memory::Blocks;
use crate::switch;
use crate::value::BuriList;

// ---------------------------------------------------------------------------
// The tokio handle
// ---------------------------------------------------------------------------

/// The process's reactor, timer wheel and blocking pool.
///
/// A `OnceLock` and never dropped, which is the point: dropping a
/// multi-threaded runtime joins its workers, and the last thing a program
/// should do on the way out is wait for an idle timer thread. The process
/// exits and the kernel reclaims them.
///
/// Built on first use rather than at startup, because a program that never
/// suspends should not pay for a reactor. `buri_rt_argv_init` would be the
/// obvious place for an eager one and it is deliberately not used: the
/// generated `main` calls it unconditionally, and most programs never reach
/// this file at all.
static REACTOR: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// The handle every [`park_on`] blocks on.
///
/// Multi-threaded, with tokio's own default worker count, which is the
/// available parallelism. This file's threads are **not** tokio's workers —
/// they are its own OS threads — so `Handle::block_on` from one is legal, and
/// that legality is the whole of the integration. Nothing in `host.rs` is `async`.
///
/// # Panics
/// If the reactor cannot be built, which on a supported platform means the
/// process cannot create threads.
pub fn handle() -> &'static tokio::runtime::Handle {
    let reactor = REACTOR.get_or_init(|| {
        #[expect(
            clippy::expect_used,
            reason = "a program with no reactor has nothing left to run on"
        )]
        let built = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("buri-reactor")
            .build()
            .expect("the buri runtime could not start a reactor");
        // What the `OnceLock`'s futex orders, told to helgrind: the thread that
        // built the reactor happens before every thread that uses it.
        valgrind::happens_before(&raw const REACTOR);
        built
    });
    valgrind::happens_after(&raw const REACTOR);
    reactor.handle()
}

// ---------------------------------------------------------------------------
// Parking
// ---------------------------------------------------------------------------

/// Wait for `future`, **without holding a thread while it waits**.
///
/// **Three lines until G3, one after it, and a scheduler after B9.** The two
/// G3 deleted were the run baton's. What replaced the one that was left is not
/// a bigger wait but a smaller one: a task that suspends now switches its
/// machine stack out from under the thread and the thread goes back for
/// other work, so a parked task costs a mapping and not a thread.
///
/// ```text
///   on a task            poll -> Pending -> save this stack -> the thread
///                        ^                                       goes back
///                        |                                       for work
///                        +---- the waker puts the task on the run queue
///
///   not on a task        handle().block_on(future)     -- what it always was
/// ```
///
/// **Both arms are here on purpose.** `main`'s own thread is not a task and
/// must not become one — the process's Buri stack is the `__bss` block
/// `asm.rs` guards and its machine stack is the OS's — so a program that never
/// starts a second task reaches exactly the `block_on` it reached before, and
/// the switch is code it never runs. [`running`] is the one-word test that
/// chooses, and it is the same test `memory::stack_list` makes for the other
/// stack.
///
/// The future is polled on **this** thread, in both arms, so it need be neither
/// `Send` nor `'static`: a task's frame goes where the task goes. A body that
/// is still synchronous (`http.rs`'s client) costs no thread hop to route
/// through here.
///
/// **The future is boxed, not pinned in this frame.** tokio's threads keep
/// pointers into what it waits on, a timer's entry or a `Notified`'s place in a
/// queue, and order their accesses with locks helgrind can't see. On a stack,
/// the frames that reused that memory after the wait were races to helgrind
/// (#348): on x86_64 Valgrind counts the 128 bytes below the stack pointer as
/// still in use, so a frame that reuses them is never new memory to it. A
/// freed block is.
///
/// **The loop is not a spin.** `Poll::Pending` is answered by a switch, and
/// the only thing that goes round again is a task the waker reached *during*
/// the poll — the [`NOTIFIED`] arm — which is a re-poll the waker asked for
/// and not a wait.
///
/// # Panics
/// The non-task arm panics if called from a tokio worker thread, which
/// `Handle::block_on` refuses. No thread is one, and nothing in `host.rs`
/// runs inside a tokio task.
pub fn park_on<T>(future: impl Future<Output = T>) -> T {
    // **What was printed goes out before the wait**, which is
    // `host::about_to_block`'s rule and this is the door it is kept at: an
    // `accept` between requests, a sleep, a mailbox with no room, a fan-out
    // being joined and a `fetch` all wait here, and every one of them is a
    // moment an operator reading a redirected log is entitled to what the
    // program has already said. It is before the first poll rather than around
    // the park, because a body that blocks synchronously (`net.rs`'s `park`)
    // does its waiting *inside* that poll and answers `Ready`.
    crate::host::about_to_block();
    let here = running();
    if here.is_null() {
        return firing_while(future);
    }
    // SAFETY: the thread that resumed this task holds an `Arc` to it for as
    // long as the task is on its stack, which is the whole of this call.
    let task: &Task = unsafe { &*here };
    let waker = task.waker();
    let mut cx = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        task.state.store(RUNNING, Ordering::Release);
        if let Poll::Ready(answer) = poll_in_reactor(future.as_mut(), &mut cx) {
            return answer;
        }
        if task
            .state
            .compare_exchange(RUNNING, PARKING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            // The waker reached this task while it was being polled, so the
            // poll it asked for is the next turn of this loop rather than a
            // park and a wake.
            continue;
        }
        task.why.store(WHY_PARK, Ordering::Release);
        leave(task);
    }
}

/// One poll of a task's future, with the reactor entered around it.
///
/// The reactor is entered around the **poll and nothing else**. `EnterGuard`
/// restores a thread-local when it is dropped, so a task that changed threads
/// between entering and dropping would restore the wrong thread's.
///
/// **`#[inline(never)]` is load-bearing, for the reason given on [`running`].**
/// tokio keeps the current reactor in a thread-local. Entering it and dropping
/// the guard both write that thread-local. [`park_on`] is generic, so it is
/// inlined into its callers, and if this were inlined with it, a caller could
/// work out the thread-local's address once, before its first poll, and use it
/// again after [`leave`] had resumed the task on another thread. That is not
/// hypothetical: built by rustc 1.99 for Linux, `buri_rt_tasks_scope_claim` did
/// exactly that. A worker that woke on a new thread entered the old thread's
/// reactor while the old thread was using it, and the program aborted inside
/// tokio. As a separate function, the address is worked out inside this call,
/// on the thread doing the poll.
#[inline(never)]
fn poll_in_reactor<F: Future>(future: Pin<&mut F>, cx: &mut Context<'_>) -> Poll<F::Output> {
    let _in_reactor = handle().enter();
    future.poll(cx)
}

// ---------------------------------------------------------------------------
// Tasks: a machine stack, a Buri data stack, and one saved word
// ---------------------------------------------------------------------------

/// A thread's machine stack, in bytes.
///
/// 512 KiB, and **what it bounds changed in B9**. It used to be the stack a
/// job's Buri code ran on, which made it the LLVM backend's recursion limit and
/// left the two backends with two different depths (`reports/wave6-b7b8.md`
/// §5.2). A thread now runs [`thread_loop`] and nothing else: it takes a task
/// off the queue, switches to *the task's* stack, and is back here the moment
/// the task parks. So this number bounds a scheduler loop, and every Buri frame
/// — on either backend — is on the [`memory::BURI_RT_STACK_BYTES`] mapping the
/// task owns.
pub const THREAD_STACK_BYTES: usize = 512 * 1024;

/// How many threads this process will start.
///
/// **A ceiling and not a target**: threads are started one at a time, only
/// when a task is queued that no idle thread will pick up, and a program
/// whose tasks all park keeps one or two however many tasks it has. The
/// measurement is in `reports/wave8-b9.md`: ten thousand parked tasks, which
/// the thread-per-task pool could not create at all, run on a couple of dozen.
///
/// It exists because **a task may block rather than park.** `park_on` is the
/// door a suspension goes through and a task that instead calls something
/// blocking — a `std` channel, a `Mutex`, a spin over another task's flag —
/// holds its thread while it does. Two hundred and fifty-six is what a
/// program may have blocked at once and still make progress; past it the queue
/// waits. The old pool had no such ceiling and paid for it in the other
/// direction: it could not reach ten thousand threads because the kernel
/// refused at 8 192 (`os error 35`), which is a ceiling too, discovered at
/// run time and expressed as an abort.
const MAX_THREADS: usize = 256;

/// What a task is doing, as one atomic word.
///
/// Six states, and the two that look redundant are the handshake that makes
/// the switch safe: **a task must not be resumed by a second thread before
/// the first has finished saving its context.** [`PARKING`] is the window
/// between "the task has decided to leave" and "the thread has written its
/// stack pointer down", and a waker that arrives inside it leaves
/// [`NOTIFIED_PARKING`] for the thread to act on rather than queueing the
/// task itself.
///
/// ```text
///   QUEUED --take--> RUNNING --poll Pending--> PARKING --switch--> PARKED
///                      |  ^                       |                  |
///                 wake |  | re-poll          wake |             wake |
///                      v  |                       v                  v
///                   NOTIFIED              NOTIFIED_PARKING  ------> QUEUED
///                                          (the thread queues it)
/// ```
const RUNNING: u8 = 0;
/// Woken while running: poll again rather than park.
const NOTIFIED: u8 = 1;
/// Leaving; the context is not saved yet, so nobody else may resume it.
const PARKING: u8 = 2;
/// Woken while leaving; the thread queues it once the context is down.
const NOTIFIED_PARKING: u8 = 3;
/// Context saved. A waker may queue it from here.
const PARKED: u8 = 4;
/// On the run queue, waiting for a thread.
const QUEUED: u8 = 5;
/// The body returned. Terminal: a waker that arrives now does nothing.
const FINISHED: u8 = 6;

/// Why a task switched back to its thread: it parked, or it finished.
const WHY_PARK: u8 = 0;
const WHY_DONE: u8 = 1;

/// One task: two stacks, one saved stack pointer, and a state word.
///
/// The design's `Task` named a `StackBlock` and a mailbox `Sender`. The first
/// is here twice over — `stack` is the machine one and `blocks` is B7's Buri
/// data list, moved off the thread because a parked task outlives the thread it
/// started on — and the second is still track F's.
pub(crate) struct Task {
    /// The state machine above.
    state: AtomicU8,
    /// Which of the two switches back the thread is looking at.
    why: AtomicU8,
    /// The task's machine stack pointer while it is **not** running.
    ///
    /// Written by [`switch::buri_rt_task_switch`] on the way out and read on
    /// the way in, so it is only ever touched by the one thread the task is
    /// on — which is what makes an `UnsafeCell` right and a lock wrong: a lock
    /// would have to be released *after* the stack it protects had gone.
    sp: UnsafeCell<*mut u8>,
    /// The base of the task's machine stack, for the thread to give back when
    /// the task ends. Null until the task's first turn maps it ([`turn`]), so
    /// a step still waiting in the queue holds no stack: a 3,000-step fan-out
    /// queues 1,024 and runs a dozen at a time.
    ///
    /// An `UnsafeCell` for `sp`'s reason: only the thread running the task's
    /// turn touches it, and the run queue orders one turn before the next.
    stack: UnsafeCell<*mut u8>,
    /// The task's Buri data stacks: B7's free list, keyed by task rather than
    /// by thread. `memory::stack_list` is what reaches it.
    blocks: UnsafeCell<Blocks>,
    /// Taken by [`buri_rt_task_main`] on the task's own stack, exactly once.
    ///
    /// An `UnsafeCell` rather than a `Mutex`: it is written before the task is
    /// queued and read once by the task itself, and the queue's lock orders
    /// the two. A `Mutex` here was a boxed `pthread_mutex_t` per task, made,
    /// locked once and destroyed.
    body: UnsafeCell<Option<Box<dyn FnOnce() + Send>>>,
    /// Set by the thread after the task's stack has been given back, which is
    /// the moment a joiner may look at the answer.
    done: AtomicBool,
    /// Whether the body returned rather than unwinding out of it.
    ok: AtomicBool,
    /// Everybody waiting for `done`, woken once.
    waiters: Mutex<Vec<Waker>>,
    /// The fan-out this task is a step of, told after `done` and the waiters.
    latch: Option<Arc<Latch>>,
    /// G5: the `core/alloc` scope this task is inside — the arena, and the bump
    /// window into it (`memory::ArenaSlot`).
    ///
    /// **On the task and not on the thread**, because since B9 two tasks share
    /// a thread and the arena a value is allocated out of belongs to
    /// the one whose stack is running. A task that parks inside a `scoped`
    /// leaves its scope here and finds it again on whichever thread resumes
    /// it, and the thread's own slot goes back to what it was.
    ///
    /// Read and written only by the thread running the task, before and after
    /// its turn, so an `UnsafeCell`: the run queue orders one turn's writes
    /// before the next turn's reads, whichever threads they are on.
    arena: UnsafeCell<crate::memory::ArenaSlot>,
    /// What started this task, outermost first: the thread that is not a task
    /// at the root, then every task between it and this one.
    ///
    /// Written once, before the task is queued, and read by [`within`]. An
    /// actor's state held by an ancestor is held by the step this task is
    /// working for, so a send to that actor must not wait for it.
    ///
    /// Shared, because every step of a fan-out has the same one: the fan-out
    /// builds it once rather than once per step.
    lineage: Arc<[Who]>,
    /// Whether [`CONTEXTS`] counted this task when it was made, and so counts
    /// its end.
    counted: bool,
}

/// Who is running Buri code: a task, or a thread that is not one.
///
/// `main`'s own thread is the second kind, and so is every thread a Rust test
/// in this file starts by hand. A task is named by its address, which stays
/// its own while it runs: nothing reaps a task that is still running.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Who {
    Task(usize),
    Thread(u64),
}

/// The caller, as [`Who`] names it.
fn who() -> Who {
    let here = running();
    if here.is_null() {
        Who::Thread(this_thread())
    } else {
        Who::Task(here as usize)
    }
}

/// Whether `holder` is the caller, or something the caller was started from.
///
/// The question `stateTake` asks before it waits: a state held by the caller's
/// own step — or by the step a fan-out it belongs to is working for — is
/// never going to be put back while the caller waits, because putting it back
/// is what that step does *after* the caller has answered.
///
/// An ancestor's address cannot have been handed to another task while this
/// one runs, because every task that starts another waits for it: a fan-out
/// joins its steps before it returns.
fn within(holder: Who) -> bool {
    let here = running();
    if here.is_null() {
        return holder == Who::Thread(this_thread());
    }
    if holder == Who::Task(here as usize) {
        return true;
    }
    // SAFETY: a task on this thread's stack is one the thread holds an `Arc`
    // to, and its lineage was written before it was queued and never again.
    unsafe { (*here).lineage.contains(&holder) }
}

/// The lineage a task started from here carries: the caller's own, and the
/// caller.
fn lineage_here() -> Arc<[Who]> {
    let here = running();
    if here.is_null() {
        return Arc::from([Who::Thread(this_thread())]);
    }
    // SAFETY: as in [`within`].
    let mut lineage = unsafe { (*here).lineage.to_vec() };
    lineage.push(Who::Task(here as usize));
    lineage.into()
}

// SAFETY: every field is either atomic, behind a `Mutex`, or an `UnsafeCell`
// touched only by the single thread the task is running on — and a task runs
// on one thread at a time by construction, because it is on the run queue or
// on a thread and never both (the state machine above is what enforces it).
// `stack` is touched only by the thread running or reaping the task.
unsafe impl Send for Task {}
// SAFETY: as above; sharing a `&Task` is what a `Waker` does, and every field
// a waker reaches is atomic or locked.
unsafe impl Sync for Task {}

impl Task {
    /// A `Waker` that queues this task.
    ///
    /// Built from a borrowed pointer rather than from an owned `Arc` because
    /// the running task only has a `&Task` to hand: [`running`] answers an
    /// address, and the `Arc` it came from is the one the thread is holding.
    fn waker(&self) -> Waker {
        let p: *const Task = self;
        // Everything this thread knows of the task, its making included,
        // happens before a wake on another thread: `waker_wake`.
        valgrind::happens_before(p);
        // SAFETY: `p` came from an `Arc<Task>` the thread holds for the
        // length of this task's turn, so incrementing is sound and the count
        // the vtable's `drop` decrements is the one incremented here.
        unsafe {
            Arc::increment_strong_count(p);
            Waker::from_raw(RawWaker::new(p.cast(), &WAKER))
        }
    }
}

static WAKER: RawWakerVTable =
    RawWakerVTable::new(waker_clone, waker_wake, waker_wake_ref, waker_drop);

/// # Safety
/// `p` came from `Arc<Task>::into_raw`, or from a live `Arc<Task>`.
unsafe fn waker_clone(p: *const ()) -> RawWaker {
    // As in [`waker_wake`].
    valgrind::happens_after(p);
    // SAFETY: the caller's promise.
    unsafe { Arc::increment_strong_count(p.cast::<Task>()) };
    RawWaker::new(p, &WAKER)
}

/// # Safety
/// As [`waker_clone`], and this consumes the count.
unsafe fn waker_wake(p: *const ()) {
    // The waker reached this thread through whatever the waking side uses to
    // hand it on, a tokio timer's atomics say, which helgrind can't see. What
    // that orders is told: the task was made before its count is touched here.
    valgrind::happens_after(p);
    // SAFETY: the caller's promise; the `Arc` is dropped at the end of the
    // scope, after the notification has taken a count of its own if it needs
    // one.
    unsafe {
        let task = Arc::from_raw(p.cast::<Task>());
        notify(Arc::as_ptr(&task));
    }
}

/// # Safety
/// As [`waker_clone`]; the count is not consumed.
unsafe fn waker_wake_ref(p: *const ()) {
    // SAFETY: the caller's promise.
    unsafe { notify(p.cast::<Task>()) };
}

/// # Safety
/// As [`waker_clone`], and this consumes the count.
unsafe fn waker_drop(p: *const ()) {
    // As in [`waker_wake`].
    valgrind::happens_after(p);
    // SAFETY: the caller's promise.
    unsafe { Arc::decrement_strong_count(p.cast::<Task>()) };
}

/// Make a parked task runnable again, or record that it was woken too early
/// for that to mean anything yet.
///
/// **The one place the state machine's races are resolved**, and the whole of
/// its correctness is that it never queues a task whose context is not yet
/// saved: [`PARKING`] leaves [`NOTIFIED_PARKING`] behind, and the thread that
/// is doing the saving is the one that then queues it. A wake that lands on a
/// [`FINISHED`] task does nothing, which is what makes a waker that outlives
/// its future harmless.
///
/// # Safety
/// `p` names a live `Task` — the caller holds a reference to it for the length
/// of this call.
unsafe fn notify(p: *const Task) {
    // SAFETY: the caller's promise.
    let task = unsafe { &*p };
    loop {
        let seen = task.state.load(Ordering::Acquire);
        let next = match seen {
            RUNNING => NOTIFIED,
            PARKING => NOTIFIED_PARKING,
            PARKED => QUEUED,
            // NOTIFIED, NOTIFIED_PARKING, QUEUED, FINISHED: somebody else has
            // already taken responsibility, or there is nothing left to do.
            _ => return,
        };
        if task
            .state
            .compare_exchange_weak(seen, next, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            continue;
        }
        if seen == PARKED {
            // After `parked`'s save, which the `AcqRel` orders.
            valgrind::happens_after(p);
            // SAFETY: `p` came from an `Arc` the caller holds, so a count for
            // the queue can be taken from it.
            let owned = unsafe {
                Arc::increment_strong_count(p);
                Arc::from_raw(p)
            };
            push(owned);
        }
        return;
    }
}

// ---------------------------------------------------------------------------
// The thread pool
// ---------------------------------------------------------------------------

/// The run queue and the two counts that decide whether a thread is started.
///
/// One lock over all three, because the decision is a **relation** between
/// them — "is there a queued task no idle thread will take?" — and reading
/// two atomics would answer it about no instant in particular.
struct Sched<T> {
    queue: VecDeque<T>,
    /// Threads inside [`take`], whether or not they are blocked yet.
    idle: usize,
    /// Threads started, ever. Never decremented: a thread is not
    /// retired, for the reason the pool never retired one before — a pool that
    /// reaped idle threads would trade a thread for a thread creation on every
    /// burst.
    threads: usize,
    /// A thread is started and has not reached [`take`] yet.
    starting: bool,
    /// Of the idle threads, those blocked in [`READY`]'s wait.
    sleeping: usize,
    /// Wake-ups [`Sched::wake`] sent that no thread has come back from yet.
    waking: usize,
}

static SCHED: Mutex<Sched<Arc<Task>>> = Mutex::new(Sched {
    queue: VecDeque::new(),
    idle: 0,
    threads: 0,
    starting: false,
    sleeping: 0,
    waking: 0,
});
/// Woken by [`push`], waited on by [`take`].
static READY: Condvar = Condvar::new();

fn sched() -> MutexGuard<'static, Sched<Arc<Task>>> {
    match SCHED.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

impl<T> Sched<T> {
    /// Whether a queued task needs a thread started for it, counting the
    /// thread if so.
    ///
    /// **One start at a time.** A thread that is starting will take a task, so
    /// a second start before it arrives is a guess that the first one is not
    /// coming. Under load that guess was made on every push of a burst, and a
    /// thousand tasks that all park started the whole [`MAX_THREADS`]. The
    /// arriving thread asks again in [`take`], so a backlog of tasks that block
    /// still grows the pool, one thread per arrival.
    ///
    /// **Only when no thread is idle.** An idle thread will take the next
    /// task, so a queue longer than the idle count is not yet short of threads:
    /// it is short once every thread is busy or blocked with work still
    /// queued, and [`take`] asks again after each pop, so a backlog behind
    /// threads that block still grows the pool one thread at a time. Comparing
    /// the queue's length with `idle` started a thread for every step of a
    /// fan-out wider than the idle count: a 64-step `parallel` of trivial work
    /// ran on 64 threads on a ten-core machine, and every round's broadcast
    /// woke all of them.
    ///
    /// Counted here, under the lock, rather than in the thread that is about
    /// to be created: two pushes racing would otherwise each see the same
    /// count and start a thread apiece.
    fn grow(&mut self) -> bool {
        let short = !self.queue.is_empty()
            && self.idle == 0
            && !self.starting
            && self.threads < MAX_THREADS;
        if short {
            self.threads += 1;
            self.starting = true;
        }
        short
    }

    /// Whether to wake a sleeping thread for the queued work, counting the
    /// wake-up if so.
    ///
    /// **One thread on its way at a time.** A thread that wakes and takes a
    /// task asks again, so a backlog wakes the pool one thread after another,
    /// and work that's gone before the next thread arrives wakes no more. A
    /// broadcast per fan-out woke every sleeping thread, and on a fan-out of
    /// trivial steps most of them found the queue empty: `a_tiny` spent 8.6 s
    /// of CPU in the kernel for 1.4 s of wall.
    ///
    /// **Only when no idle thread is awake.** One that has just finished a
    /// task is on its way to [`take`] already, and asks again after its pop.
    fn wake(&mut self) -> bool {
        let wake = !self.queue.is_empty()
            && self.sleeping > 0
            && self.waking == 0
            && self.idle == self.sleeping;
        if wake {
            self.waking += 1;
        }
        wake
    }
}

/// How many threads a fan-out's dispatch has woken, over the whole run. A
/// count for a test to read through [`buri_rt_tasks_dispatch_wakes`].
static DISPATCH_WAKES: AtomicU64 = AtomicU64::new(0);

/// How many sleeping threads fan-outs have woken to take their steps so far
/// in this run.
///
/// A probe: `cli/tests/native/fan_out.rs` links a destructor that prints it, so
/// a test can bound the wake-ups a fan-out costs without timing anything.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_tasks_dispatch_wakes() -> u64 {
    DISPATCH_WAKES.load(Ordering::Relaxed)
}

/// How many batches fan-outs have queued, over the whole run. A count for a
/// test to read through [`buri_rt_tasks_batches`].
static BATCHES: AtomicU64 = AtomicU64::new(0);

/// How many batches of steps fan-outs have queued so far in this run.
///
/// A probe, like [`buri_rt_tasks_dispatch_wakes`]: a fan-out wider than its
/// window queues a batch per [`REFILL`] steps, not per step.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_tasks_batches() -> u64 {
    BATCHES.load(Ordering::Relaxed)
}

/// How many threads exist.
#[must_use]
pub fn threads() -> usize {
    sched().threads
}

/// Put a runnable task on the queue, starting a thread if nothing idle will
/// take it.
fn push(task: Arc<Task>) {
    let start = {
        let mut s = sched();
        s.queue.push_back(task);
        s.grow()
    };
    READY.notify_one();
    if start {
        start_thread();
    }
}

/// [`push`] for a batch: one lock, and at most one wake-up.
///
/// The thread it wakes wakes the next if work is still queued when it takes a
/// task ([`Sched::wake`]), and the dispatcher runs steps itself meanwhile
/// ([`help`]).
fn push_all(tasks: impl IntoIterator<Item = Arc<Task>>) {
    BATCHES.fetch_add(1, Ordering::Relaxed);
    let (start, wake) = {
        let mut s = sched();
        s.queue.extend(tasks);
        (s.grow(), s.wake())
    };
    if wake {
        DISPATCH_WAKES.fetch_add(1, Ordering::Relaxed);
        READY.notify_one();
    }
    if start {
        start_thread();
    }
}

/// Take the next runnable task, waiting for one.
///
/// `armed` says the caller has already counted itself idle — which the
/// finishing arm of [`thread_loop`] does **before** it tells a joiner the
/// answer is ready, so that a caller which dispatches again the instant it has
/// one finds an idle thread rather than starting a second. That ordering is
/// the pool's oldest promise; what changed in B9 is that it is a counter
/// rather than a channel put back in a vector.
///
/// `fresh` says this is the thread's first call: the arrival [`Sched::grow`]
/// waits for before it starts another.
fn take(armed: bool, fresh: bool) -> Arc<Task> {
    let mut s = sched();
    if fresh {
        s.starting = false;
    }
    if !armed {
        s.idle += 1;
    }
    loop {
        if let Some(task) = s.queue.pop_front() {
            s.idle -= 1;
            let start = s.grow();
            let wake = s.wake();
            drop(s);
            if wake {
                READY.notify_one();
            }
            if start {
                start_thread();
            }
            return task;
        }
        s.sleeping += 1;
        s = match READY.wait(s) {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        s.sleeping -= 1;
        // Saturating: a spurious wake-up, or one from `push`, comes back too.
        s.waking = s.waking.saturating_sub(1);
    }
}

/// Count this thread as available before it goes back for work.
fn arm() {
    sched().idle += 1;
}

/// Start one thread. The count was taken by [`push`].
#[expect(
    clippy::panic,
    reason = "the count already promised this thread to the scheduler"
)]
fn start_thread() {
    let id = {
        let s = sched();
        s.threads
    };
    // What this thread did happens before the new one starts, which a static
    // binary's `pthread_create` doesn't tell helgrind.
    valgrind::happens_before(&raw const SCHED);
    let started = thread::Builder::new()
        .name(format!("buri-thread-{id}"))
        .stack_size(THREAD_STACK_BYTES)
        .spawn(thread_loop);
    if let Err(e) = started {
        panic!("the buri runtime could not start a thread: {e}");
    }
}

thread_local! {
    /// Where this thread's own context is saved while a task is on its stack.
    ///
    /// Read back by [`leave`] on whichever thread the task is running on, which
    /// is what makes migration work: a task does not remember the thread it
    /// started on, it asks the one it is on now.
    static THREAD_SP: Cell<*mut u8> = const { Cell::new(std::ptr::null_mut()) };
    /// The task on this thread's stack, or null.
    static HERE: Cell<*const Task> = const { Cell::new(std::ptr::null()) };
    /// This thread's number for [`Who::Thread`], or 0 before [`this_thread`]
    /// first gives it one.
    static NUMBER: Cell<u64> = const { Cell::new(0) };
}

/// The last number [`this_thread`] gave a thread.
static NUMBERED: AtomicU64 = AtomicU64::new(0);

/// **`#[inline(never)]` on all four of these, and it is load-bearing.**
///
/// The address of a thread-local is a value a compiler is entitled to compute
/// once and reuse, and a task that switched threads between the computing and
/// the using would read or write the wrong thread's slot. An opaque call is
/// what stops it: the address is computed inside the callee, used inside the
/// callee, and never crosses the switch. It is the one thing in this file that
/// would still be correct-looking and wrong.
///
/// The rule holds for every thread-local in the runtime, `std`'s and tokio's
/// included, read from any frame that can switch: the allocator's heap, the
/// memory cache, the current thread, the reactor. The runtime test
/// `no_frame_that_can_switch_threads_reads_a_thread_local` checks the built
/// archive for it.
#[inline(never)]
fn running() -> *const Task {
    HERE.with(Cell::get)
}

#[inline(never)]
fn set_running(task: *const Task) {
    HERE.with(|slot| slot.set(task));
}

#[inline(never)]
fn thread_slot() -> *mut *mut u8 {
    THREAD_SP.with(Cell::as_ptr)
}

#[inline(never)]
fn thread_context() -> *mut u8 {
    THREAD_SP.with(Cell::get)
}

/// This thread's number, for [`Who::Thread`]. Out of line for the reason the
/// four above are.
///
/// A number of the runtime's own rather than `std`'s `ThreadId`, which is read
/// from a handle `std` makes the first time a thread asks for it, in a block
/// from the system allocator. On `main`'s thread that first time can come late,
/// in a block another thread freed. musl's lock orders the two and helgrind
/// can't see it, so every later read of the handle looked like a race. A number
/// in a thread-local takes no block.
#[inline(never)]
fn this_thread() -> u64 {
    NUMBER.with(|number| {
        if number.get() == 0 {
            number.set(NUMBERED.fetch_add(1, Ordering::Relaxed) + 1);
        }
        number.get()
    })
}

/// The list `memory::buri_rt_stack_acquire` draws a Buri data stack from, when
/// a task is running on this thread.
///
/// The seam between the two stacks, and it points the way it does — the
/// allocator asking the scheduler — because the *task* is what owns a data
/// stack now and only this file knows which task that is.
#[inline(never)]
pub(crate) fn running_task_blocks() -> Option<*mut Blocks> {
    let task = running();
    if task.is_null() {
        return None;
    }
    // SAFETY: a task on this thread's stack is one the thread holds an `Arc`
    // to, and it is the only task this thread can be inside.
    Some(unsafe { (*task).blocks.get() })
}

/// Leave this task and return to the thread that is running it.
///
/// Comes back when — and if — a thread resumes the task, which need not be
/// the same one.
#[inline(never)]
fn leave(task: &Task) {
    let thread_sp = thread_context();
    // SAFETY: `thread_sp` is the context this thread saved when it switched
    // into this task, and `task.sp` is this task's own slot, which nothing
    // else touches while the task is running.
    unsafe { switch::buri_rt_task_switch(task.sp.get(), thread_sp) };
}

/// The scope a parked task left behind, and where it is put back.
fn task_arena(task: &Task) -> crate::memory::ArenaSlot {
    // SAFETY: only the thread running this task's turn touches the slot.
    unsafe { *task.arena.get() }
}

fn set_task_arena(task: &Task, slot: crate::memory::ArenaSlot) {
    // SAFETY: as above.
    unsafe { *task.arena.get() = slot }
}

/// What every thread does, for the life of the process.
///
/// **This loop is the slice.** Before B9 a thread ran a job to completion and
/// a job that waited held the thread; now it runs a task until the task parks
/// or finishes, and either way it is back here with a thread to spend on
/// something else.
fn thread_loop() {
    valgrind::happens_after(&raw const SCHED);
    crate::host::no_pointer_prefetch();
    crate::overflow::arm_thread();
    let mut armed = false;
    let mut fresh = true;
    loop {
        let task = take(armed, fresh);
        armed = false;
        fresh = false;
        let done = turn(&task);

        if done {
            // On the thread's stack again, which is the only place the task's
            // own stack can be given back from.
            //
            // SAFETY: `task.stack` came from `buri_rt_task_stack_acquire` and
            // nothing is running on it — the task's last act was to switch off
            // it, and its state is `FINISHED`, so no waker will queue it.
            unsafe { crate::memory::buri_rt_task_stack_release(*task.stack.get()) };
            // Available *before* anybody is told the answer is ready, so a
            // caller that dispatches again immediately finds this thread.
            arm();
            armed = true;
            // What `Release` publishes, told to helgrind: see `finished`.
            valgrind::happens_before(Arc::as_ptr(&task));
            task.done.store(true, Ordering::Release);
            // A fan-out's step is waited for through its latch and nothing
            // else, so its waiter list, a boxed lock, is never made.
            match &task.latch {
                Some(latch) => latch.arrive(task.ok.load(Ordering::Acquire)),
                None => wake_waiters(&task),
            }
            task_ended(&task);
        } else {
            parked(task);
        }
    }
}

/// One turn of `task` on this thread, until it parks or finishes. Answers
/// whether it finished.
fn turn(task: &Arc<Task>) -> bool {
    // SAFETY: only the thread running this turn touches `stack` and `sp`.
    unsafe {
        if (*task.stack.get()).is_null() {
            give_stack(task);
        }
    }
    set_running(Arc::as_ptr(task));
    task.state.store(RUNNING, Ordering::Release);
    // G5: the arena belongs to the task, not to the thread it is on this
    // turn. The thread's own slot goes aside, the task's comes in, and the
    // two are exchanged again on the way back — so a task that parks inside
    // a `core/alloc::scoped` finds its arena on whichever thread resumes
    // it, and a thread between tasks is inside no scope at all.
    let thread_arena = crate::memory::arena_slot_of_thread();
    crate::memory::set_arena_slot_of_thread(task_arena(task));
    // Its glue walks find their floor on its stack, not on this thread's.
    // SAFETY: only the thread running this turn touches `stack`, which `turn`
    // filled.
    let walks = crate::memory::walks_enter_task_stack(unsafe { *task.stack.get() });
    // SAFETY: the task came off the queue, so no other thread is running
    // it, and its saved context is either the frame `new_task` prepared
    // or one this very call wrote on a previous turn. The `Arc` held here
    // keeps the task — and the stack under that context — alive for the
    // whole of it.
    unsafe { switch::buri_rt_task_switch(thread_slot(), *task.sp.get()) };
    crate::memory::walks_leave(walks);
    set_task_arena(task, crate::memory::arena_slot_of_thread());
    crate::memory::set_arena_slot_of_thread(thread_arena);
    set_running(std::ptr::null());
    task.why.load(Ordering::Acquire) == WHY_DONE
}

/// A task's turn ended in a park: it is `PARKED` now, unless a waker reached
/// it while its context was still being saved.
fn parked(task: Arc<Task>) {
    // The saved context happens before whoever queues the task: `notify`.
    valgrind::happens_before(Arc::as_ptr(&task));
    if task
        .state
        .compare_exchange(PARKING, PARKED, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        // `NOTIFIED_PARKING`: a waker reached the task while its context
        // was still being saved and left the queueing here, where the
        // context is known to be down.
        task.state.store(QUEUED, Ordering::Release);
        push(task);
    }
}

/// Run a fan-out's own steps on the thread that is joining it, while they are
/// still queued, newest first.
///
/// A thread that is not a task has nothing else to do until the latch opens,
/// and a step it runs is a step no worker is woken for. Workers take from the
/// front, so this takes from the back: the steps they would reach last. It
/// stops at the first queued task that isn't one of its own, so another
/// caller's work never runs here and holds up this caller's answer.
///
/// It also stops while a timer is pending. Timers fire on this thread while it
/// waits (`firing_while`), and a step run here would hold one back for as long
/// as the step runs.
fn help(latch: &Arc<Latch>) {
    let mine = Arc::as_ptr(latch);
    while latch.left.load(Ordering::Acquire) > 0 && !timers_pending() {
        let task = {
            let mut s = sched();
            match s.queue.back() {
                Some(t) if t.latch.as_ref().is_some_and(|l| Arc::as_ptr(l) == mine) => {
                    s.queue.pop_back()
                }
                _ => None,
            }
        };
        let Some(task) = task else { return };
        if turn(&task) {
            // SAFETY: as in `thread_loop`'s finishing arm: the task switched
            // off its stack for the last time.
            unsafe { crate::memory::buri_rt_task_stack_release(*task.stack.get()) };
            valgrind::happens_before(Arc::as_ptr(&task));
            task.done.store(true, Ordering::Release);
            latch.arrive(task.ok.load(Ordering::Acquire));
            task_ended(&task);
        } else {
            parked(task);
        }
    }
}

/// The entry every task is reached through, on its own stack.
///
/// **A `buri_rt_task_*` symbol, and the first one this runtime has.** `rt.rs`
/// §2 refused to export one before a backend had a call to emit, because a
/// signature with no caller is a guess. This one's caller is
/// `switch_*.s`'s `buri_rt_task_launch`, which is in this repository, in this
/// slice, and cannot disagree with it: the launch pad moves the first
/// callee-saved register into the first argument register and calls this, and
/// `switch::prepare` is what put the argument there. The Buri-facing task
/// vocabulary — start, join, is-live — is still Rust-only, still for the
/// reason §2 gives, and still track F's to give a caller.
///
/// It never returns: a task that has finished has nowhere to return *to*, its
/// caller being a frame this runtime wrote by hand. The last thing it does is
/// switch to the thread, which reaps it.
///
/// **The panic guard is not decoration.** The runtime archive is built
/// `panic = "abort"`, so in a shipped program `catch_unwind` never catches
/// anything; under a test harness, which unwinds, a body that panics would
/// otherwise unwind into a frame with no landing pad above it and take the
/// process out. Catching it here keeps the old shape exactly: `Handoff::join`
/// answers `None`, and `fan_out`'s `finish` turns that into *"a buri task did
/// not finish"*.
///
/// # Safety
/// `arg` is the address of a live `Task` whose `Arc` the thread holds, and
/// this is the first and only entry into that task.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_task_main(arg: *mut u8) -> ! {
    // SAFETY: the thread planted the address of the task it is holding.
    let task: &Task = unsafe { &*arg.cast::<Task>() };
    // SAFETY: the one read of a slot written before the task was queued.
    let body = unsafe { (*task.body.get()).take() };
    if let Some(body) = body {
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
        task.ok.store(ran.is_ok(), Ordering::Release);
    }
    task.why.store(WHY_DONE, Ordering::Release);
    task.state.store(FINISHED, Ordering::Release);
    leave(task);
    // Nothing switches back into a finished task, and a runtime that found
    // itself here would be running on a stack it had already given back.
    std::process::abort()
}

/// Wake everybody waiting for a task, once.
fn wake_waiters(task: &Task) {
    let waiters = {
        let mut held = match task.waiters.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        std::mem::take(&mut *held)
    };
    for waker in waiters {
        waker.wake();
    }
}

/// Map a task's machine stack and build the frame it starts from.
///
/// # Safety
/// Nothing else is touching the task's `stack` and `sp`: it isn't queued
/// yet, or this thread is running its turn.
unsafe fn give_stack(task: &Arc<Task>) {
    let (base, top) = crate::memory::buri_rt_task_stack_acquire();
    // SAFETY: the caller's promise.
    unsafe {
        *task.stack.get() = base;
        // The task's *own* address travels in the frame, and the `Arc` that
        // keeps it alive travels with it: the launch pad hands the address
        // back and `buri_rt_task_main` borrows it.
        *task.sp.get() = switch::prepare(top, Arc::as_ptr(task).cast_mut().cast::<u8>());
    }
}

/// A task the caller queues. `mapped` maps its machine stack now; otherwise
/// its first turn does, so it holds none while it waits.
///
/// Mapping now is cheaper for a fan-out from a thread that isn't a task, when
/// the pool can take back these stacks and every other one out: the work is
/// done before the batch wakes anybody, and the dispatcher, which runs most of
/// a fan-out of trivial steps itself, then runs each one sooner. A task that
/// fans out runs none of its steps. Otherwise queued steps hold stacks the
/// pool can't take back, and each one given back is unmapped for the next step
/// to map again.
fn new_task(
    body: Box<dyn FnOnce() + Send>,
    latch: Option<Arc<Latch>>,
    lineage: Arc<[Who]>,
    mapped: bool,
    counted: bool,
) -> Arc<Task> {
    let task = Arc::new(Task {
        state: AtomicU8::new(QUEUED),
        why: AtomicU8::new(WHY_PARK),
        sp: UnsafeCell::new(std::ptr::null_mut()),
        stack: UnsafeCell::new(std::ptr::null_mut()),
        blocks: UnsafeCell::new(Blocks::new()),
        body: UnsafeCell::new(Some(body)),
        done: AtomicBool::new(false),
        ok: AtomicBool::new(false),
        waiters: Mutex::new(Vec::new()),
        latch,
        arena: UnsafeCell::new(crate::memory::ArenaSlot::NONE),
        lineage,
        counted,
    });
    // Flags threads poll and store: the state machine, the end and its answer.
    valgrind::atomic(&task.state);
    valgrind::atomic(&task.done);
    valgrind::atomic(&task.ok);
    if mapped {
        // SAFETY: the task was made on the line above and isn't queued yet.
        unsafe { give_stack(&task) };
    }
    task
}

/// What [`on_thread`] answers: the value the task produced, once it has.
///
/// The answer travels in a slot rather than out of the switch because the
/// thread loop is what reaps a task and it does not know `T`. `join` answers
/// `None` where the task did not finish — which, under `panic = "abort"`,
/// cannot happen in a released runtime, and can happen under a test harness
/// that unwinds.
#[must_use = "dropping the handoff drops the answer the task is computing"]
pub struct Handoff<T> {
    task: Arc<Task>,
    answer: Arc<Mutex<Option<T>>>,
}

impl<T> Handoff<T> {
    /// Wait for the task and answer what it produced.
    ///
    /// **Through [`park_on`]**, which is the difference B9 makes to joining: a
    /// task that joins another task parks rather than blocking, so a nested
    /// fan-out costs one thread for the whole tree instead of one per level.
    /// A join from a thread that is not a task is the `block_on` it always
    /// was.
    pub fn join(self) -> Option<T> {
        park_on(Complete(&self.task));
        if !self.task.ok.load(Ordering::Acquire) {
            return None;
        }
        match self.answer.lock() {
            Ok(mut slot) => slot.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        }
    }
}

/// Ready when a task has finished and its stack has been given back.
///
/// Borrows the task rather than owning it, because the only caller has one on
/// its own frame and a future that outlives the frame it was polled on is not
/// a shape this runtime has.
struct Complete<'a>(&'a Arc<Task>);

impl Future for Complete<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if finished(self.0) {
            return Poll::Ready(());
        }
        let mut waiters = match self.0.waiters.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        // Under the lock, because `wake_waiters` takes the same one: a waiter
        // registered after the drain and before the flag would never be woken.
        if finished(self.0) {
            return Poll::Ready(());
        }
        waiters.push(cx.waker().clone());
        Poll::Pending
    }
}

/// Whether `task` is done, and so everything it did happens before what the
/// caller does next: an `Acquire` of the thread loop's `Release`, which
/// helgrind can't see, so it is told.
fn finished(task: &Arc<Task>) -> bool {
    let done = task.done.load(Ordering::Acquire);
    if done {
        valgrind::happens_after(Arc::as_ptr(task));
    }
    done
}

/// Run `f` as a task, and answer the handle that waits for it.
///
/// The name is what it always was and so is the contract; what is underneath
/// it is a stack switch rather than a thread. A thread is started only if
/// none is idle (see [`push`]), so a program that fans out over work that
/// waits keeps the handful of threads it started with.
pub fn on_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Handoff<T> {
    let handoff = unqueued(f);
    push(Arc::clone(&handoff.task));
    handoff
}

/// [`on_thread`], leaving the task for the caller to queue.
fn unqueued<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Handoff<T> {
    let answer = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&answer);
    let task = new_task(
        Box::new(move || {
            let out = f();
            match slot.lock() {
                Ok(mut slot) => *slot = Some(out),
                Err(poisoned) => *poisoned.into_inner() = Some(out),
            }
        }),
        None,
        lineage_here(),
        true,
        tasks_made(1),
    );
    Handoff { task, answer }
}

// ---------------------------------------------------------------------------
// The task handle table
// ---------------------------------------------------------------------------

/// One task's state.
///
/// The shape `testing.rs`'s table already uses, for the same reason: a handle
/// is a *position* in one vector, so every task-shaped Buri value — `Address<M>`
/// and `Reply<R>` when track F writes them — is a `struct X(I64)` and the
/// runtime side is one table rather than one per vocabulary.
///
/// The design's `Task` carries two more fields that are two other slices': a
/// `StackBlock` from `buri_rt_stack_acquire` (B7) and a mailbox `Sender` (F6).
/// Both are additions to this enum, neither changes the handle.
enum Slot {
    /// Started, not yet joined. The receiver answers when the body returns.
    Running(Handoff<()>),
    /// Joined. **Tombstoned rather than reused within a run**, so that a handle
    /// held past its task's life names a dead task instead of somebody else's
    /// live one.
    Done,
}

static TASKS: Mutex<Vec<Slot>> = Mutex::new(Vec::new());

fn tasks() -> MutexGuard<'static, Vec<Slot>> {
    match TASKS.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Record a slot and answer the handle that names it.
fn install(slot: Slot) -> i64 {
    let mut table = tasks();
    table.push(slot);
    (table.len() as i64) - 1
}

/// Start `f` on a thread as a task, and answer its handle.
///
/// `f` runs **beside its starter**, which is what changed in G3: a task used
/// to take the run baton before its first instruction, so a task started from
/// Buri code waited for the starter to suspend. Now it runs, and the values it
/// and its starter share are the marked ones (§1).
///
/// Nothing in a Buri program reaches this. `core/actor` steps an actor on the
/// thread that drives it, and every thread a program starts comes through
/// `fan_out`. So what the change costs is one line of this file and one
/// assertion in `a_task_runs_beside_the_thread_that_started_it`.
pub fn task_start(f: impl FnOnce() + Send + 'static) -> i64 {
    install(Slot::Running(on_thread(f)))
}

/// Wait for a task and tombstone its slot. `false` where the handle names
/// nothing, or a task that was already joined.
///
/// A handle that names nothing answers `false` rather than aborting, for the
/// reason `testing.rs` gives: it cannot arise from a program, and a runtime
/// that aborted on it would report a toolchain bug as a program error.
pub fn task_join(handle: i64) -> bool {
    let taken = {
        let mut table = tasks();
        match usize::try_from(handle).ok().and_then(|i| table.get_mut(i)) {
            Some(slot @ Slot::Running(_)) => match std::mem::replace(slot, Slot::Done) {
                Slot::Running(handoff) => Some(handoff),
                Slot::Done => None,
            },
            _ => None,
        }
    };
    // Outside the lock: joining under it would stop every other task from
    // being started or joined for the length of this one.
    match taken {
        Some(handoff) => handoff.join().is_some(),
        None => false,
    }
}

/// Whether the handle names a task that has been started and not joined.
pub fn task_is_live(handle: i64) -> bool {
    let table = tasks();
    matches!(
        usize::try_from(handle).ok().and_then(|i| table.get(i)),
        Some(Slot::Running(_))
    )
}

// ---------------------------------------------------------------------------
// `Tasks.parallel`
// ---------------------------------------------------------------------------
//
// The first exported symbol this file has, and §2 said why there was none: an
// exported symbol is a contract both backends emit calls into, so it lands the
// day a backend has a call to emit. This is that day — `core/tasks` is written,
// `host.HostTasks.parallel` has a row in both runtime tables, and the C
// signature below is the one those two rows describe rather than a prediction
// of one.
//
// **Parallel, on the thread pool, answering in index order.** Every step is
// dispatched to a thread of its own and they run at the same time — two that
// wait overlap and, since G3, two that *compute* overlap as well. What used to
// stop the second was the run baton, and what stops it being a race now is
// that the blocks the steps share are marked and therefore counted atomically
// (§1). The allocator was already thread-safe; the counts and the in-place
// write licence are what the mark buys.
//
// The order promise is kept the way `core/tasks` says it is: the `[B]` block is
// allocated up front and each step writes its own element into it, so the answer
// is in the *items'* order whatever order the work finished in, and nothing is
// sorted afterwards.
//
// It lives in this file, behind `net`, rather than in `list.rs`, and that is
// the reason `backend/runtime_native.rs::net_intrinsic` already names
// `host.HostTasks.*`: a toolchain whose archive has no reactor refuses the key
// with a sentence before code generation.

/// How many steps of one `parallel` may be in flight at once.
///
/// **Sixty-four until B9, and the reason for the number changed rather than
/// going away.** It used to bound *threads*: a step was an OS thread, a list
/// of ten thousand items would have asked the kernel for ten thousand of them,
/// and the kernel refuses — measured on this platform, `pthread_create`
/// answers `EAGAIN` on the 8 192nd — which the old `spawn_thread` turned into
/// an abort.
///
/// A step is now a pair of mappings and no thread, so what the window bounds
/// is **address space**: a task reserves `memory::BURI_RT_STACK_BYTES` for its
/// machine stack and, once it enters Buri code, the same again for its Buri
/// data stack, which is 130 MiB of *reservation* — not of resident memory —
/// each. A thousand and twenty-four of them is about 133 GiB against the 128
/// TiB a 47-bit user address space offers, and measured: ten thousand pairs
/// map without complaint and cost 321 MiB resident.
///
/// The design row says B9 *removes* the bound rather than raising it. It is
/// raised sixteen-fold instead, and the reason is the sentence above: the
/// thing being spent stopped being a thread and started being a reservation,
/// which is cheap but not free, and a `parallel` over a million items should
/// slide a window rather than ask for 130 TiB. The window slides in steps of
/// [`REFILL`], and the answer and its order are the same either way.
const IN_FLIGHT: usize = 1024;

/// One `parallel` call's boundary, in a shape a thread can be handed.
///
/// The four words after `len` are [`crate::StepEntry`]'s ABI, which
/// `cli/runtime/lib.rs` §2 rule 5 states: the generated entry thunk, the backend's opaque record, and
/// the two strides. Gathered into one `Copy` value because a fan-out hands the
/// same six things to every step and differs only in the index.
#[derive(Clone, Copy)]
struct Steps {
    entry: StepEntry,
    state: *mut u8,
    src: *const u8,
    dst: *mut u8,
    in_stride: usize,
    out_stride: usize,
}

// SAFETY: the three pointers are the call's own — a source the caller keeps
// alive for the whole of the call, the record the backend generated for it, and
// a destination block allocated here and not published until every step has
// written into it. Each step reads and writes at its own index, so no two
// threads touch the same byte of the source or the answer. The blocks they
// *both* reach — the closure's record, the caller's context, an element that
// appears twice in the list — are reached through reference operations, and
// those are safe because `buri_rt_host_tasks_parallel` fans out only where
// every block in the program carries `CAP_SHARED_FLAG` (§1).
unsafe impl Send for Steps {}

impl Steps {
    /// The `i`-th step: its own element in, its own slot out.
    ///
    /// # Safety
    /// `i` is below the `len` the caller promised, and this is the only call
    /// for that `i`.
    unsafe fn run(self, i: usize) {
        // SAFETY: `i * in_stride` is inside the `n`-element source the caller
        // promised, and `i * out_stride` inside the block just allocated. The
        // thunk is the one the backend generated for these two element types.
        unsafe {
            (self.entry)(
                self.state,
                i as u64,
                self.src.add(i.saturating_mul(self.in_stride)),
                self.dst.add(i.saturating_mul(self.out_stride)),
            );
        }
    }
}

/// Every step on the calling thread, one after another, in index order.
///
/// What this file did before there was a fan-out, and still the answer where
/// either of the artifact's two statements about itself is missing — a program
/// that shares one Buri stack (`lib.rs`'s `buri_rt_frames_are_per_thread`) or
/// one whose blocks are not marked (`memory::values_may_cross_tasks`) — and
/// for the one- and no-item cases, where a second thread would be started
/// to do what this one is already doing.
///
/// **This arm is the safe answer, not merely the slow one.** It is what a
/// toolchain that forgot to emit either statement gets, which is why both
/// statements are gates here rather than assertions: a missing one is a
/// program that computes the same `[B]` a little slower, and never two
/// threads counting an unmarked block.
///
/// # Safety
/// `steps` describes `n` live elements and `n` writable slots.
unsafe fn in_order(steps: Steps, n: usize) {
    for i in 0..n {
        // SAFETY: `i < n`, and each index is run exactly once.
        unsafe { steps.run(i) };
    }
}

/// Every step on a thread of its own, at most [`IN_FLIGHT`] at a time —
/// **genuinely at once**, which is G3's half of this function.
///
/// Until G3 the calling thread gave the run baton up here before the first
/// dispatch and took it back after the last join, and the steps then took it
/// one at a time: two that waited overlapped and two that computed did not.
/// The baton is gone, so both overlap, and what makes that safe is not
/// anything this function does but that every block the program allocated
/// carries `CAP_SHARED_FLAG` — see §1 and [`buri_rt_host_tasks_parallel`]'s
/// gate, which is the run-time proof rather than an assumption about callers.
///
/// The **window** survives the baton and is unrelated to it: a step that
/// finishes during the dispatch loop puts its thread back in the pool in time
/// for the next index to reuse it, so a `parallel` over items that do not wait
/// costs a handful of threads rather than one per item.
///
/// This thread dispatches and waits. A thread that is not a task runs its own
/// queued steps meanwhile ([`help`]), each on the step's own stack, so its own
/// frames are untouched. A task that fans out runs none, so a **nested**
/// fan-out is a task dispatching to other threads, and needs nothing given up
/// first. `a_nested_fan_out_answers_the_same_numbers` is that case, and it is
/// what `a_nested_fan_out_gives_the_baton_up_first` became.
///
/// # Safety
/// As [`in_order`].
unsafe fn fan_out(steps: Steps, n: usize) {
    // One latch for every step, however many windows they take: a join per
    // step was a flush, a look at the timers and a trip into the reactor.
    let latch = Latch::new(n);
    let lineage = lineage_here();
    let mut started = 0;
    let mut kept: Vec<Arc<Task>> = Vec::new();
    loop {
        // In flight is what started less what finished: `left - (n - started)`.
        let in_flight = latch.left.load(Ordering::Acquire) - (n - started);
        let end = n.min(started + (IN_FLIGHT - in_flight));
        if end > started {
            let mapped = running().is_null() && crate::memory::task_pool_takes_back(n);
            let counted = tasks_made(end - started);
            // Made before the queue's lock is taken, not under it.
            let batch: Vec<Arc<Task>> = (started..end)
                .map(|j| {
                    new_task(
                        // SAFETY: `j < n`, each index dispatched once, and
                        // `Steps` is `Send` for the reason stated at its
                        // `unsafe impl`.
                        Box::new(move || unsafe { steps.run(j) }),
                        Some(Arc::clone(&latch)),
                        Arc::clone(&lineage),
                        mapped,
                        counted,
                    )
                })
                .collect();
            // Finished steps are dropped here, on the thread that made them,
            // rather than by whichever thread finished them: freed across
            // threads, they took `a_tiny` from 160 ms to 250.
            kept.retain(|t| !finished(t));
            kept.extend(batch.iter().cloned());
            push_all(batch);
            started = end;
        }
        // A task that fans out parks instead: its own stack is the one a step
        // would need to switch away from.
        if running().is_null() {
            // What was printed goes out at the dispatch, as it did when this
            // thread went straight to waiting.
            crate::host::about_to_block();
            help(&latch);
        }
        if started == n {
            break;
        }
        // Room for a batch, so a window refills in batches rather than a step
        // at a time.
        let batch = REFILL.min(n - started);
        arrived(&latch, n - started + IN_FLIGHT - batch);
    }
    arrived(&latch, 0);
    assert!(
        !latch.failed.load(Ordering::Acquire),
        "a buri task did not finish"
    );
    drop(kept);
}

/// How many steps of a window finish before the next ones are queued.
///
/// One lock and one wake-up for 64 steps rather than each. It makes the window
/// slide in steps of 64, so the 1,025th step starts once 64 of the first 1,024
/// have finished rather than one.
const REFILL: usize = 64;

/// A count of a fan-out's steps still to finish, and whoever waits for it to
/// fall to a mark.
///
/// [`thread_loop`] tells it after a step's `done`, at the same point it wakes
/// the step's joiners, so a step's thread is counted idle before the
/// dispatcher can go on.
struct Latch {
    left: AtomicUsize,
    /// The count the waiter is waiting for, or 0 when none waits.
    want: AtomicUsize,
    /// A step whose body didn't return.
    failed: AtomicBool,
    waiter: Mutex<Option<Waker>>,
}

impl Latch {
    fn new(n: usize) -> Arc<Latch> {
        let latch = Arc::new(Latch {
            left: AtomicUsize::new(n),
            want: AtomicUsize::new(0),
            failed: AtomicBool::new(false),
            waiter: Mutex::new(None),
        });
        // The two a step stores and its waiter loads.
        valgrind::atomic(&latch.want);
        valgrind::atomic(&latch.failed);
        latch
    }

    fn waiter(&self) -> crate::sync::MutexGuard<'_, Option<Waker>> {
        match self.waiter.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// One step has finished, its body having returned if `ok`. The one that
    /// brings the count to the waiter's mark wakes it.
    fn arrive(&self, ok: bool) {
        if !ok {
            self.failed.store(true, Ordering::Release);
        }
        // The step's writes happen before its waiter reads them, which the
        // count orders and helgrind is told.
        valgrind::happens_before(self);
        // Sequentially consistent with `Arrived::poll`'s store and load, so
        // either this sees the new mark or the poll sees this count.
        let left = self.left.fetch_sub(1, Ordering::SeqCst) - 1;
        if left <= self.want.load(Ordering::SeqCst) {
            let waker = {
                let mut waiter = self.waiter();
                self.want.store(0, Ordering::SeqCst);
                waiter.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }
}

/// Wait for `latch` to fall to `left`, held: what ends it is the steps.
fn arrived(latch: &Arc<Latch>, left: usize) {
    let _held = (latch.left.load(Ordering::Acquire) > left)
        .then(|| Parked::on(On::Latch(Arc::clone(latch), left), None));
    park_on(Arrived { latch, left });
}

/// Ready once a [`Latch`]'s count is at most `left`.
struct Arrived<'a> {
    latch: &'a Latch,
    left: usize,
}

impl Future for Arrived<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.latch.left.load(Ordering::Acquire) <= self.left {
            valgrind::happens_after(self.latch);
            return Poll::Ready(());
        }
        let mut waiter = self.latch.waiter();
        self.latch.want.store(self.left, Ordering::SeqCst);
        if self.latch.left.load(Ordering::SeqCst) <= self.left {
            self.latch.want.store(0, Ordering::SeqCst);
            valgrind::happens_after(self.latch);
            return Poll::Ready(());
        }
        *waiter = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// `Tasks.parallel(self, ctx, items, f) -> [B]` — `f` at every item, answering
/// in index order.
///
/// The `[B]` block is allocated here and every element of it is written by a
/// step, so the result is fully initialised before it is handed back — there is
/// no arm below that skips one.
///
/// Whether the steps run on threads of their own or one after another on this
/// one is the artifact's answer, not this call's, and it takes **two**
/// statements rather than one: [`crate::buri_rt_frames_are_per_thread`] and
/// [`crate::memory::buri_rt_values_may_cross_tasks`] (§2). Either way the `[B]`
/// is the same `[B]`, which is what `core/tasks`'s order promise is worth.
///
/// `in_order` below is the arm a scheduler falls back to rather than the whole
/// of it.
///
/// # Safety
/// `ptr` covers `len * in_stride` bytes; `entry` is the thunk the backend
/// generated for this call and `state` the record it was generated against;
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_tasks_parallel(
    ptr: *const u8,
    len: u64,
    entry: StepEntry,
    state: *mut u8,
    in_stride: u64,
    out_stride: u64,
    out: *mut BuriList,
) {
    let (n, from, to) = (len as usize, in_stride as usize, out_stride as usize);
    let result = block(n, to);
    let steps = Steps {
        entry,
        state,
        src: ptr,
        dst: result.ptr,
        in_stride: from,
        out_stride: to,
    };
    // SAFETY: the caller's `n` elements, at the strides it named.
    //
    // **Two gates, two different facts** (§2). The frames one is the backend's
    // — a second thread must have somewhere of its own to put a frame. The
    // marking one is the program's — the blocks two threads would both count
    // must carry `CAP_SHARED_FLAG`, or the counts race. Neither implies the
    // other and neither is assumed: an artifact that made only one of the two
    // calls gets `in_order`, which answers the same `[B]`.
    unsafe {
        if n > 1 && crate::frames_are_per_thread() && crate::memory::values_may_cross_tasks() {
            // Sharing begins here, before the first step leaves this thread,
            // and not at startup: a program that never fans out keeps plain
            // counts and its in-place writes (buri-lang/buri#243).
            crate::memory::begin_sharing();
            fan_out(steps, n);
        } else {
            in_order(steps, n);
        }
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(result) }
}

/// `ParallelTasks.parallel(self, ctx, items, f) -> [B]` — real parallel
/// fan-out for tests, delegating to [`buri_rt_host_tasks_parallel`].
///
/// # Safety
/// Same as [`buri_rt_host_tasks_parallel`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_host_testing_parallel_tasks_parallel(
    ptr: *const u8,
    len: u64,
    entry: StepEntry,
    state: *mut u8,
    in_stride: u64,
    out_stride: u64,
    out: *mut BuriList,
) {
    unsafe { buri_rt_host_tasks_parallel(ptr, len, entry, state, in_stride, out_stride, out) }
}

// ---------------------------------------------------------------------------
// `core/actor`
// ---------------------------------------------------------------------------
//
// Nine exported entries, and between them they are the only place in this
// runtime that **keeps a pointer it was passed**. `lib.rs` §3's third bullet is
// amended for them and for nothing else, because an actor is by definition a
// value that outlives the call which handed it over: a mailbox holds messages
// between the `send` that posted one and the step that reads it, and the state
// sits in the table between two steps.
//
// What makes that expressible against a runtime compiled once and against no
// Buri type is the shape `core/actor` crosses in: **a one-element `[T]`**. A
// `[T]` is `{ ptr, len }` whatever `T` is, so a message is two words here and
// nothing about its element ever crosses — no stride, no retain glue, no
// descriptor. The runtime takes a reference on the block ([`Held::keep`]) and
// gives that same reference back ([`Held::give`]); every block it takes is
// handed to somebody, so the count balances without this file ever knowing how
// to walk one. The exception is the state of an actor nobody stopped: nobody
// takes it, so `mailboxOpen` carries its stride and release glue and the exit
// hook lets it go. `core/actor`'s own `Carried<T>` wrapper is what keeps such a
// block from being *empty*, which is the one case a null `ptr` would make
// unreadable.
//
// The scheduling is `core/actor`'s, in Buri: this file holds the queue, the
// state, the reply slots and the two waits, and never calls a Buri closure. A
// step is entered by the task that drove it, from `core/actor::draining`, and
// the arm where an actor has a thread of its own is the one that needs a step
// record outliving its call — §2's undefined half, still.

/// How many messages wait in a mailbox that asked for no number.
///
/// It is **also** written in `core/actor` as `MAILBOX`, and the two must agree.
/// This file is what enforces the bound — a post past it waits — and the module
/// is what quotes the number to a reader, so a number that could drift from
/// this one is a claim nobody can check.
/// `the_default_mailbox_is_the_one_core_actor_names` is that agreement as a
/// test.
pub const MAILBOX: i64 = 64;

/// One Buri block this runtime is holding on a program's behalf.
///
/// The two words of a `[T]`, and a reference on the block behind them. It is
/// deliberately not a `BuriList`: that type is the *ABI* shape and is copied
/// freely, and this one is an **owned** reference with a rule attached — it was
/// increfed when it was taken and the count is given away when it is handed
/// back, exactly once.
#[derive(Clone, Copy)]
struct Held {
    ptr: *mut u8,
    len: u64,
}

// SAFETY: the pointer names a Buri block, and a block reaches another thread
// only through a second thread running Buri code. Only [`fan_out`] and a scope
// running its tasks beside its body start one, and both call
// `memory::begin_sharing` first, so from then on every block is counted
// atomically, the ones allocated before included (§1). Before that, one thread
// does every count.
unsafe impl Send for Held {}

impl Held {
    /// Take a reference on the caller's block, so that the release the caller
    /// already emits for its own reference does not free it.
    ///
    /// A null `ptr` is an empty block and there is nothing to count;
    /// `core/actor` does not produce one — every thread it builds has a
    /// non-zero stride, which is what `Carried<T>` is for — and this is total
    /// anyway, because a runtime that aborted on it would report a toolchain
    /// bug as a program error.
    fn keep(list: BuriList) -> Held {
        // SAFETY: `ptr` is null or a live payload pointer the caller owns for
        // the duration of the call (`lib.rs` §3's borrowed-parameter rule).
        unsafe { crate::memory::buri_rt_incref(list.ptr) };
        Held {
            ptr: list.ptr,
            len: list.len,
        }
    }

    /// Give the reference away. The caller of the entry that answers this owns
    /// it now, and its own release is what eventually frees the block.
    fn give(self) -> BuriList {
        BuriList {
            ptr: self.ptr,
            len: self.len,
        }
    }
}

/// One actor: a bounded queue, a state, and the two waits that order them.
struct Mailbox {
    /// Posted and not yet stepped, oldest first. One sender's messages are in
    /// the order it sent them because a `VecDeque` is, and because the permit
    /// below is handed out in the order it was asked for.
    queue: VecDeque<Held>,
    /// `Carried<S>`, or `None` while a driver has it — and after the close,
    /// which is what makes `mailboxClose` answer once.
    state: Option<Held>,
    /// Set by `mailboxClose`. A closed mailbox takes no more messages and
    /// hands out no more state; it still gives back what is already in it,
    /// which is what `core/actor::stop`'s discard loop reads.
    closed: bool,
    /// One permit per free slot. `mailboxPush` acquires one and `mailboxPop`
    /// gives it back, so a full mailbox is a `send` that waits rather than a
    /// queue that grows. Closing it is what turns a waiting `send` into
    /// `.Err(.Stopped)` instead of a wait nothing would end.
    room: Arc<tokio::sync::Semaphore>,
    /// How many messages `room` holds permits for: the mailbox is full at
    /// this many.
    bound: usize,
    /// Exactly one permit, and holding it *is* holding the state. It is what
    /// makes a step exclusive without a lock held across a call into Buri
    /// code, what `mailboxClose` waits on so that a `stop` racing a step lets
    /// that step finish, and what `stateTake` waits on so that a sender
    /// arriving mid-step gets its answer. Closed with the mailbox, which is
    /// what turns every `stateTake` still waiting into a `.None`.
    baton: Arc<tokio::sync::Semaphore>,
    /// Who took the state, while it is out. `stateTake` reads it to tell a
    /// sender that may wait from a step sending to its own actor, which may
    /// not.
    holder: Option<Who>,
    /// The stride and release glue of `Carried<S>`, so that [`give_back`] can
    /// let go of a state nobody stopped.
    stride: u64,
    release: Release,
    /// Whether a popped message's `step` is currently running under this mailbox.
    stepping: bool,
}

/// Every actor this program has started. Tombstoned rather than reused, for
/// [`Slot`]'s reason: a handle held past its actor's life names a dead actor
/// and not somebody else's live one.
static ACTORS: Mutex<Vec<Mailbox>> = Mutex::new(Vec::new());

fn actors() -> MutexGuard<'static, Vec<Mailbox>> {
    match ACTORS.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// One message's answer, on its way back.
enum Answer {
    /// Opened by `replyOpen` and not yet answered.
    Waiting,
    /// Answered and not yet read.
    Ready(Held),
    /// Taken, answered or not. The generation moved at the same moment, so no
    /// handle names this slot until `replyOpen` hands the index out again.
    Spent,
}

/// The reply slots, and the generation of each, beside the free list.
///
/// **Reused, unlike an actor's slot, and the generation is why that is safe.**
/// A server answering a million messages opens a million reply slots, so a table
/// that only grew would be a leak proportional to the program's uptime. A
/// handle is `generation << 20 | index`, so a stale one — held past the answer
/// it named — finds a generation that has moved on and is `.None` rather than
/// somebody else's answer. Twenty bits of index is a million live slots at
/// once, which is a different and much smaller number than a million over a
/// lifetime.
struct Slots {
    /// One `(generation, answer)` per index, never shrinking.
    slots: Vec<(u64, Answer)>,
    /// The indices a `replyTake` gave back, ready for the next `replyOpen`.
    free: Vec<usize>,
}

static REPLIES: Mutex<Slots> = Mutex::new(Slots {
    slots: Vec::new(),
    free: Vec::new(),
});

/// The index half of a reply handle.
const REPLY_INDEX_BITS: u32 = 20;

/// The mask that reads it back.
const REPLY_INDEX_MASK: u64 = (1 << REPLY_INDEX_BITS) - 1;

fn replies() -> MutexGuard<'static, Slots> {
    match REPLIES.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// `actor.mailboxOpen(ctx, state, bound) -> Int`.
///
/// `stride` and `release` describe `Carried<S>`, for [`give_back`]. The retain
/// and equality glue come with the row's shape (`runtime_table.rs`'s
/// `Extra::Owned`) and go unused.
///
/// # Safety
/// `ptr` is null or a live `[Carried<S>]` block the caller owns, and `release`,
/// where non-null, is the release glue for `Carried<S>`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_actor_mailbox_open(
    ptr: *mut u8,
    len: u64,
    bound: i64,
    stride: u64,
    _retain: *const u8,
    release: Release,
    _equal: *const u8,
) -> i64 {
    give_back_at_exit();
    // A bound that is not a positive number is [`MAILBOX`]. `core/actor` always
    // passes one — it has to, because it enforces the bound itself — so this is
    // the fallback for a caller that has not been written yet rather than the
    // path a program takes.
    let asked = if bound > 0 { bound } else { MAILBOX };
    let room = usize::try_from(asked).unwrap_or(MAILBOX as usize).max(1);
    let mut table = actors();
    table.push(Mailbox {
        queue: VecDeque::new(),
        state: Some(Held::keep(BuriList { ptr, len })),
        closed: false,
        room: Arc::new(tokio::sync::Semaphore::new(room)),
        bound: room,
        baton: Arc::new(tokio::sync::Semaphore::new(1)),
        holder: None,
        stride,
        release,
        stepping: false,
    });
    (table.len() as i64) - 1
}

/// The state of every actor still running when the program ends, given back
/// by [`give_back`].
///
/// `try_lock` for `ui.rs`'s reason: an abort can exit while this lock is held.
/// A state a step has out is that step's to give back.
fn give_back_states() {
    let Ok(mut table) = ACTORS.try_lock() else {
        return;
    };
    let states: Vec<(Held, u64, Release)> = table
        .iter_mut()
        .filter_map(|m| m.state.take().map(|h| (h, m.stride, m.release)))
        .collect();
    drop(table);
    for (state, stride, release) in states {
        ELEMENTS.with(|e| e.set((stride, release)));
        // SAFETY: the table held one reference on this live `[Carried<S>]`
        // block, and `release_elements` walks it with the glue just set.
        unsafe { crate::memory::buri_rt_decref(state.ptr, Some(release_elements)) };
    }
}

thread_local! {
    /// What [`release_elements`] walks with, since a drop glue takes only the
    /// block.
    static ELEMENTS: Cell<(u64, Release)> = const { Cell::new((0, None)) };
}

/// The drop glue of a `[T]` block for the `T` [`ELEMENTS`] names. It walks the
/// whole capacity and skips all-zero elements, as the generated glue does.
extern "C" fn release_elements(p: *mut u8) {
    let (stride, release) = ELEMENTS.with(Cell::get);
    let Some(release) = release else { return };
    let stride = usize::try_from(stride).unwrap_or(0);
    if stride == 0 {
        return;
    }
    // SAFETY: `p` is the payload of the block being freed.
    let cap = usize::try_from(unsafe { crate::memory::buri_rt_cap(p) }).unwrap_or(0);
    for i in 0..cap / stride {
        // SAFETY: element `i` lies inside the block's capacity.
        let at = unsafe { p.add(i * stride) };
        // SAFETY: the `stride` bytes from `at` lie inside it too.
        let bytes = unsafe { std::slice::from_raw_parts(at, stride) };
        if bytes.iter().any(|&b| b != 0) {
            // SAFETY: `at` holds one whole value of the type `release` is for.
            unsafe { release(at) };
        }
    }
}

/// How long a wait on the actor table lasts before it is answered rather than
/// waited out.
///
/// **The three waits below are the only ones in this runtime a *program* can
/// make unbounded**, which is why they carry a number at all. Everything else
/// that waits here is waiting on the runtime's own machinery — a thread
/// picking work up, a task the waker will reach — and cannot be deadlocked by
/// what a program does. These three can: `mailboxPush` waits on room a
/// *second* actor has to make, and `mailboxClose` and `stateTake` wait on a
/// step that is arbitrary Buri code. Two actors each posting into the other's
/// full mailbox is a deadlock with no participant at fault, so is two steps
/// each sending to the actor the other is stepping, and an `onStop` that never
/// returns is a `stop` that never does.
///
/// Thirty seconds, the same number `http.rs`, `tls.rs` and `net.rs` carry, and
/// for the reason `net.rs` states as the rule: **every wait is bounded except
/// the one a server is for**, and neither of these is one a server is for. It
/// is not a number a correct program reaches — `core/actor::sendMessage` runs
/// the mailbox down before it answers, so a single-task program never waits
/// here at all — so it is priced as "long enough that reaching it is a bug"
/// rather than as a latency budget.
///
/// Expiry is [`TIMED_OUT`] for the two waits a `sendMessage` makes, and
/// `.None` for `mailboxClose`, which is what a second close answers.
const ACTOR_DEADLINE: Duration = Duration::from_secs(30);

/// `core/actor`'s `SendError`, by index (`lib.rs` §2.1): what `mailboxPush` and
/// `stateTake` answer instead of [`crate::BURI_OK`].
///
/// The actor is closed.
const STOPPED: i32 = 0;
/// A wait ran past [`ACTOR_DEADLINE`].
const TIMED_OUT: i32 = 1;
/// The state is held by the caller's own step, or by a step the caller was
/// started from, so waiting for it would never end.
const WOULD_DEADLOCK: i32 = 2;

/// `core/actor`'s `Unclosed.Held`: what `mailboxClose` answers where the
/// caller's own step holds the state. Its `.Stopped` is [`STOPPED`].
const HELD: i32 = 1;

/// Take a permit from `sem`, or give up at `deadline`.
///
/// `None` is both endings, because both callers answer them the same way: the
/// semaphore was closed under the wait, which is a `stop`, or the wait ran out.
///
/// The deadline is a parameter and not the constant so that the bound can be
/// *asserted* rather than read — the same argument, and the same shape, as
/// `http.rs`'s `fetch_within`. A test that wanted to watch [`ACTOR_DEADLINE`]
/// fire would take thirty seconds, and a test nobody runs is the state every
/// hang this repository has had was found in.
///
/// `Err` says which ending it was: [`STOPPED`] for a semaphore closed under the
/// wait, [`TIMED_OUT`] for a wait that ran out.
///
/// `on` is what the wait is for, so that [`quiet`] can tell a wait nothing but
/// its deadline will end, and end it now with the answer the deadline gives.
fn permit_within(
    sem: &tokio::sync::Semaphore,
    deadline: Duration,
    on: On,
) -> Result<tokio::sync::SemaphorePermit<'_>, i32> {
    let parked = Parked::on(on, Some(deadline));
    let expire = parked.expire.clone();
    park_on(async {
        let mut waited = std::pin::pin!(tokio::time::timeout(deadline, sem.acquire()));
        let mut expired = std::pin::pin!(async {
            match expire {
                Some(expire) => expire.notified().await,
                None => std::future::pending().await,
            }
        });
        std::future::poll_fn(|cx| {
            if let Poll::Ready(waited) = waited.as_mut().poll(cx) {
                return Poll::Ready(match waited {
                    Ok(Ok(permit)) => Ok(permit),
                    Ok(Err(_)) => Err(STOPPED),
                    Err(_) => Err(TIMED_OUT),
                });
            }
            if expired.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(TIMED_OUT));
            }
            Poll::Pending
        })
        .await
    })
}

// ---------------------------------------------------------------------------
// When nothing can answer
// ---------------------------------------------------------------------------
//
// An actor wait carries [`ACTOR_DEADLINE`] because a program can make it
// unbounded. When it *is* unbounded, waiting the thirty seconds out changes
// nothing but the time: every context that could end the wait is itself
// waiting on another context, no timer is pending, and nothing outside the
// process is being waited for, so the deadline is the next thing that can
// happen. [`quiet`] sees that and lets the earliest deadline happen now. The
// answer is the one the deadline gives, to the wait it would have given it to;
// only the wait goes away.
//
// **What counts.** A *context* is somewhere Buri code runs: `main`'s thread,
// once [`enrol`] has counted it, and every task from the moment it is made
// until it has finished. A context is *held* while it waits on something only
// another context can give: an actor's room or state, a fan-out's steps, a
// scope's next task. Every other wait — a sleep, a socket, a child process, a
// join this file does not list — leaves its context live and not held, so a
// program waiting on the outside world is never quiet.
//
// **Quiet** is every context held, no timer pending or firing, and every held
// wait still unsatisfied. The last part is what keeps it safe from a wake on
// its way: a step that put its state back and then finished has satisfied the
// wait it woke before its own context stops counting, and [`stuck`] reads that
// from the tables rather than from whether the waiter has run yet. Nothing
// moves under that reading: a held context lets go only by taking [`WAITS`],
// which [`quiet`] holds, and with every context held and no timer left only a
// held one could start anything.

/// Contexts alive, in the high half, and contexts held, in the low half: one
/// word, so that a reading of both is a reading of one moment.
static CONTEXTS: AtomicU64 = AtomicU64::new(0);

/// One context, in [`CONTEXTS`]'s high half.
const ONE_LIVE: u64 = 1 << 32;

/// One held context, in its low half.
const ONE_HELD: u64 = 1;

/// Whether `main`'s thread has been counted, and so whether [`CONTEXTS`] counts
/// every place Buri code runs. A runtime test drives this file from threads of
/// its own, which nothing counts, so it never enrols and is never quiet.
static ENROLLED: AtomicBool = AtomicBool::new(false);

/// Timers taken out of the table to fire and not yet done. A body runs Buri
/// code on `main`'s thread while that thread's context may be held.
static FIRING: AtomicU64 = AtomicU64::new(0);

/// Count `main`'s thread as a context. `buri_rt_argv_init` calls this on that
/// thread, before the program's first line.
pub(crate) fn enrol() {
    if !ENROLLED.swap(true, Ordering::SeqCst) {
        CONTEXTS.fetch_add(ONE_LIVE, Ordering::SeqCst);
    }
}

/// What a held context is waiting for.
enum On {
    /// Room in this actor's mailbox.
    Room(i64),
    /// This actor's state.
    Baton(i64),
    /// This fan-out's steps, until no more than the mark are left.
    Latch(Arc<Latch>, usize),
    /// A task for this scope's worker to take, or the scope's last one to end.
    Claim(i64),
}

/// One held context's wait.
struct Wait {
    id: u64,
    on: On,
    /// When the wait answers by itself, if it does, and what [`quiet`] wakes
    /// to end it now.
    expire: Option<(std::time::Instant, Arc<tokio::sync::Notify>)>,
    /// Woken by [`quiet`] and not yet back.
    expired: bool,
}

/// Every held context's wait.
struct Waits {
    next: u64,
    held: Vec<Wait>,
}

static WAITS: Mutex<Waits> = Mutex::new(Waits {
    next: 0,
    held: Vec::new(),
});

fn waits() -> MutexGuard<'static, Waits> {
    match WAITS.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// A held context, for the length of its wait: counted when made, and let go
/// when dropped.
struct Parked {
    id: Option<u64>,
    /// What ends the wait early, where it has a deadline.
    expire: Option<Arc<tokio::sync::Notify>>,
}

impl Parked {
    /// Hold the calling context on `on`, and ask [`quiet`] whether that left
    /// nothing to wait for. A process that never enrolled holds nothing.
    fn on(on: On, deadline: Option<Duration>) -> Parked {
        if !ENROLLED.load(Ordering::SeqCst) {
            return Parked {
                id: None,
                expire: None,
            };
        }
        let expire = deadline.map(|d| (std::time::Instant::now() + d, Arc::default()));
        let mut w = waits();
        let id = w.next;
        w.next += 1;
        let notify = expire.as_ref().map(|(_, n)| Arc::clone(n));
        w.held.push(Wait {
            id,
            on,
            expire,
            expired: false,
        });
        CONTEXTS.fetch_add(ONE_HELD, Ordering::SeqCst);
        quiet(&mut w);
        Parked {
            id: Some(id),
            expire: notify,
        }
    }
}

impl Drop for Parked {
    fn drop(&mut self) {
        let Some(id) = self.id else { return };
        let mut w = waits();
        if let Some(at) = w.held.iter().position(|wait| wait.id == id) {
            w.held.remove(at);
        }
        CONTEXTS.fetch_sub(ONE_HELD, Ordering::SeqCst);
    }
}

/// Count `n` tasks as contexts, before any of them can run. Answers whether it
/// did, which each task keeps so that its end is counted the same way.
fn tasks_made(n: usize) -> bool {
    let counted = ENROLLED.load(Ordering::SeqCst);
    if counted {
        CONTEXTS.fetch_add(ONE_LIVE * n as u64, Ordering::SeqCst);
    }
    counted
}

/// A task has finished and told its joiners: one context fewer, which may
/// leave only held ones.
fn task_ended(task: &Task) {
    if task.counted {
        let left = CONTEXTS.fetch_sub(ONE_LIVE, Ordering::SeqCst) - ONE_LIVE;
        if left & (ONE_LIVE - 1) > 0 {
            quiet(&mut waits());
        }
    }
}

/// Timers have fired and their bodies are done, which may leave nothing
/// pending.
fn fired() {
    if CONTEXTS.load(Ordering::SeqCst) & (ONE_LIVE - 1) > 0 {
        quiet(&mut waits());
    }
}

/// Whether nothing but a deadline can end what the held contexts wait for, and
/// if so, the earliest deadline, now.
///
/// Called with [`WAITS`] held, after every change that can leave the process
/// with nothing to wait for: a context held ([`Parked::on`]), a task finished
/// ([`task_ended`]), and timers fired ([`fired`]). It takes the actor, scope
/// and timer tables' locks inside that one, and nothing takes them the other
/// way round.
fn quiet(w: &mut Waits) {
    if !ENROLLED.load(Ordering::SeqCst) {
        return;
    }
    // The timers first, and the count under their lock. A timer is taken to
    // fire only under it, so with none pending and none firing no body can
    // start before the count is read, and one that already ended counted what
    // it started before [`FIRING`] let it go. Read the other way round, a body
    // could start a task between the two reads, and the count would miss it.
    {
        let timers = timers();
        if !timers.due.is_empty() || FIRING.load(Ordering::SeqCst) > 0 {
            return;
        }
        let contexts = CONTEXTS.load(Ordering::SeqCst);
        if contexts >> 32 != contexts & (ONE_LIVE - 1) {
            return;
        }
    }
    if w.held.iter().any(|wait| wait.expired) || !w.held.iter().all(|wait| stuck(&wait.on)) {
        return;
    }
    // The earliest deadline; `held` is in the order the waits began, so a tie
    // goes to the one that began first.
    let mut first: Option<&mut Wait> = None;
    for wait in &mut w.held {
        if let Some((at, _)) = &wait.expire
            && first
                .as_ref()
                .and_then(|f| f.expire.as_ref())
                .is_none_or(|(soonest, _)| at < soonest)
        {
            first = Some(wait);
        }
    }
    if let Some(wait) = first
        && let Some((_, expire)) = &wait.expire
    {
        wait.expired = true;
        expire.notify_one();
    }
}

/// Whether what `on` waits for is still not there, so the wait cannot end
/// before some context does something.
fn stuck(on: &On) -> bool {
    match on {
        On::Room(handle) => {
            let mut table = actors();
            at(&mut table, *handle)
                .is_some_and(|m| !m.closed && !m.room.is_closed() && m.queue.len() >= m.bound)
        }
        On::Baton(handle) => {
            let mut table = actors();
            at(&mut table, *handle).is_some_and(|m| m.state.is_none() && !m.baton.is_closed())
        }
        On::Latch(latch, mark) => latch.left.load(Ordering::SeqCst) > *mark,
        On::Claim(handle) => {
            let mut table = scopes();
            scope_at(&mut table, *handle).is_some_and(|place| {
                place.waiting.is_empty() && place.beside.as_ref().is_some_and(|b| b.busy > 0)
            })
        }
    }
}

/// The mailbox a handle names, or nothing.
///
/// A handle that names none cannot arise from a program — `core/actor` mints
/// every one of them — so this answers `None` rather than aborting, for the
/// reason `task_join` gives at its own table.
fn at(table: &mut [Mailbox], handle: i64) -> Option<&mut Mailbox> {
    usize::try_from(handle)
        .ok()
        .and_then(move |i| table.get_mut(i))
}

/// `actor.mailboxPush(ctx, handle, message) -> Result<Int, SendError>` — the
/// number waiting, [`STOPPED`] for a closed mailbox, or [`TIMED_OUT`].
///
/// **Waits while the mailbox is full**, on the permit `mailboxPop` gives back.
/// `core/actor::sendMessage` runs the mailbox down after every post, so a
/// single-task program never reaches this wait; a second task posting into an
/// actor somebody else drives is what does.
///
/// # Safety
/// `ptr` is null or a live `[Carried<M>]` block the caller owns; `out` is
/// writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_actor_mailbox_push(
    handle: i64,
    ptr: *mut u8,
    len: u64,
    out: *mut i64,
) -> i32 {
    // SAFETY: forwarded.
    unsafe { push_within(handle, ptr, len, out, ACTOR_DEADLINE) }
}

/// [`buri_rt_actor_mailbox_push`], with the deadline as a parameter — see
/// [`permit_within`] for why there is one.
///
/// # Safety
/// As [`buri_rt_actor_mailbox_push`].
unsafe fn push_within(
    handle: i64,
    ptr: *mut u8,
    len: u64,
    out: *mut i64,
    deadline: Duration,
) -> i32 {
    if det_is_active() {
        det_yield_point(PointKind::ActorMailboxEnter(det_local_actor_id(handle)));
        let acquired = {
            let mut table = actors();
            match at(&mut table, handle) {
                Some(mailbox) if !mailbox.closed => match mailbox.room.try_acquire() {
                    Ok(permit) => {
                        permit.forget();
                        Ok(true)
                    }
                    Err(tokio::sync::TryAcquireError::Closed) => Err(STOPPED),
                    Err(tokio::sync::TryAcquireError::NoPermits) => Ok(false),
                },
                _ => Err(STOPPED),
            }
        };
        match acquired {
            Err(why) => return why,
            Ok(true) => {}
            Ok(false) => {
                let deadline_ms = i64::try_from(deadline.as_millis()).unwrap_or(30_000);
                if let Err(why) = det_wait_actor_room(handle, deadline_ms) {
                    return why;
                }
            }
        }
        let mut table = actors();
        let Some(mailbox) = at(&mut table, handle) else {
            return STOPPED;
        };
        if mailbox.closed {
            return STOPPED;
        }
        mailbox.queue.push_back(Held::keep(BuriList { ptr, len }));
        let waiting = mailbox.queue.len() as i64;
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out.write(waiting) };
        return crate::BURI_OK;
    }
    let room = {
        let mut table = actors();
        match at(&mut table, handle) {
            Some(mailbox) if !mailbox.closed => Arc::clone(&mailbox.room),
            _ => return STOPPED,
        }
    };
    // Outside the table's lock: the permit that frees this one is given back by
    // `mailboxPop`, which takes the same lock.
    //
    // **Bounded**, which is [`ACTOR_DEADLINE`]'s row. Either ending leaves the
    // block untaken, so the caller's own release frees it.
    let permit = match permit_within(&room, deadline, On::Room(handle)) {
        Ok(permit) => permit,
        Err(why) => return why,
    };
    permit.forget();
    let mut table = actors();
    let Some(mailbox) = at(&mut table, handle) else {
        return STOPPED;
    };
    if mailbox.closed {
        // Closed between the permit and the lock. The permit is not given back
        // — a closed semaphore hands out no more anyway — and the block is not
        // taken, so the caller's own release frees it.
        return STOPPED;
    }
    mailbox.queue.push_back(Held::keep(BuriList { ptr, len }));
    let waiting = mailbox.queue.len() as i64;
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(waiting) };
    crate::BURI_OK
}

/// `actor.mailboxPop(ctx, handle) -> Option<[Carried<M>]>` — the oldest
/// message, or `.None` for an empty mailbox. A closed mailbox still hands back
/// what is in it, which is what `core/actor::stop`'s discard loop reads.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_actor_mailbox_pop(handle: i64, out: *mut BuriList) -> i32 {
    let det = det_is_active();
    if det {
        let was_stepping = {
            let mut table = actors();
            match at(&mut table, handle) {
                Some(mailbox) if mailbox.stepping => {
                    mailbox.stepping = false;
                    true
                }
                _ => false,
            }
        };
        if was_stepping {
            det_yield_point(PointKind::ActorStepExit(det_local_actor_id(handle)));
        }
    }
    let held = {
        let mut table = actors();
        let Some(mailbox) = at(&mut table, handle) else {
            return 0;
        };
        let Some(held) = mailbox.queue.pop_front() else {
            return 0;
        };
        if det {
            mailbox.stepping = true;
            if !det_wake_oldest_room_waiter(handle) {
                mailbox.room.add_permits(1);
            }
        } else {
            mailbox.room.add_permits(1);
        }
        held
    };
    if det {
        det_yield_point(PointKind::ActorStepEnter(det_local_actor_id(handle)));
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(held.give()) };
    crate::BURI_OK
}

/// `actor.mailboxRest(ctx, handle) -> [[Carried<M>]]` — every message still
/// waiting, oldest first, as one block of the descriptors `mailboxPush` took.
///
/// The references the queue held are given away in the block, so dropping it
/// releases every message. Each one's room is given back, as `mailboxPop`
/// does.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_actor_mailbox_rest(handle: i64, out: *mut BuriList) {
    let rest: Vec<BuriList> = {
        let mut table = actors();
        match at(&mut table, handle) {
            None => Vec::new(),
            Some(mailbox) => {
                let rest: Vec<BuriList> = mailbox.queue.drain(..).map(Held::give).collect();
                if det_is_active() {
                    let mut remaining = 0usize;
                    for _ in 0..rest.len() {
                        if !det_wake_oldest_room_waiter(handle) {
                            remaining += 1;
                        }
                    }
                    if remaining > 0 {
                        mailbox.room.add_permits(remaining);
                    }
                } else {
                    mailbox.room.add_permits(rest.len());
                }
                rest
            }
        }
    };
    let list = crate::list::block(rest.len(), std::mem::size_of::<BuriList>());
    for (i, held) in rest.into_iter().enumerate() {
        // SAFETY: slot `i` is inside the block just allocated, and its payload
        // is 16-aligned, so every descriptor is aligned.
        unsafe { list.ptr.cast::<BuriList>().add(i).write(held) };
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(list) }
}

/// `actor.mailboxClose(ctx, handle) -> Result<[Carried<S>], Unclosed>` —
/// closes, once, and answers the final state.
///
/// **Waits for the baton**, so a `stop` that races a step lets that step
/// finish. A second close answers [`STOPPED`] without waiting, which is what
/// makes `core/actor`'s `onStop` run exactly once. [`HELD`] where the caller's
/// own step holds the state.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_actor_mailbox_close(handle: i64, out: *mut BuriList) -> i32 {
    // SAFETY: forwarded.
    unsafe { close_within(handle, out, ACTOR_DEADLINE) }
}

/// [`buri_rt_actor_mailbox_close`], with the deadline as a parameter — see
/// [`permit_within`] for why there is one.
///
/// # Safety
/// As [`buri_rt_actor_mailbox_close`].
unsafe fn close_within(handle: i64, out: *mut BuriList, deadline: Duration) -> i32 {
    if det_is_active() {
        det_yield_point(PointKind::ActorCloseEnter(det_local_actor_id(handle)));
        let need_wait = {
            let mut table = actors();
            match at(&mut table, handle) {
                Some(mailbox) if !mailbox.closed => {
                    mailbox.closed = true;
                    mailbox.room.close();
                    det_close_room_waiters(handle);
                    if matches!(mailbox.holder, Some(holder) if within(holder)) {
                        mailbox.baton.close();
                        det_close_baton_waiters(handle);
                        return HELD;
                    }
                    match mailbox.baton.try_acquire() {
                        Ok(permit) => {
                            permit.forget();
                            false
                        }
                        Err(_) => true,
                    }
                }
                _ => return 0,
            }
        };
        if need_wait {
            let deadline_ms = i64::try_from(deadline.as_millis()).unwrap_or(30_000);
            let _ = det_wait_actor_baton(handle, deadline_ms);
        }
        let mut table = actors();
        let Some(mailbox) = at(&mut table, handle) else {
            return 0;
        };
        mailbox.baton.close();
        det_close_baton_waiters(handle);
        let Some(held) = mailbox.state.take() else {
            return 0;
        };
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out.write(held.give()) };
        return crate::BURI_OK;
    }
    let baton = {
        let mut table = actors();
        match at(&mut table, handle) {
            Some(mailbox) if !mailbox.closed => {
                mailbox.closed = true;
                // Every `send` waiting for room is answered `.Err(.Stopped)`
                // rather than left waiting for a drain that will not come.
                mailbox.room.close();
                if matches!(mailbox.holder, Some(holder) if within(holder)) {
                    // **The caller's own step holds the state**, directly or
                    // through a task it started, so waiting for it would be
                    // waiting for itself. Close the baton instead: every
                    // `stateTake` waiting is answered now, and the `statePut`
                    // that ends the step hands the state back to its caller,
                    // who runs `onStop`.
                    mailbox.baton.close();
                    return HELD;
                }
                Arc::clone(&mailbox.baton)
            }
            _ => return 0,
        }
    };
    // Outside the lock: the step this waits for is Buri code, and it takes the
    // lock itself when it puts the state back.
    //
    // **Bounded**, which is [`ACTOR_DEADLINE`]'s row: the step is a handler a
    // program wrote, so a step that never returns would be a `stop` that never
    // does. Giving up costs nothing the close was going to get — the mailbox is
    // already marked closed above, so the actor takes no more messages and
    // `stateTake` refuses it whatever happens next — and the state below is
    // then gone for exactly as long as the step still holds it, which is the
    // [`STOPPED`] a *second* close already answers. The closed baton below makes
    // the `statePut` that ends that step leave the state with its caller, who
    // runs `onStop` then, if the step ever finishes.
    if let Ok(permit) = permit_within(&baton, deadline, On::Baton(handle)) {
        // Kept, never given back: the baton is what a `stateTake` needs, so
        // holding it forever is what makes a stopped actor unsteppable.
        permit.forget();
    }
    // And every `stateTake` still waiting for it is answered now rather than
    // at its own deadline: there is no state left to wait for.
    baton.close();
    let mut table = actors();
    let Some(mailbox) = at(&mut table, handle) else {
        return 0;
    };
    let Some(held) = mailbox.state.take() else {
        return 0;
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(held.give()) };
    crate::BURI_OK
}

/// `actor.stateTake(ctx, handle) -> Result<[Carried<S>], SendError>` — the
/// state, and with it the right to step this actor.
///
/// **Waits while another task is stepping it**, for the baton that task gives
/// back when it puts the state back, so a sender that arrives mid-step drives
/// the mailbox — or finds its answer already written — once that step is done.
/// Answering `.None` there instead was buri-lang/buri#205: the message was
/// posted and stepped, and the answer went nowhere.
///
/// **Never waits for itself.** [`WOULD_DEADLOCK`] at once where the state is
/// held by the caller, or by a task the caller was started from — a step
/// sending to its own actor, directly or from a fan-out it made. That state
/// goes back only after the caller has answered, and the loop that holds it
/// steps the message before it does. [`STOPPED`] for a stopped actor, and
/// [`TIMED_OUT`] for a wait that ran past [`ACTOR_DEADLINE`].
///
/// # Safety
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_actor_state_take(handle: i64, out: *mut BuriList) -> i32 {
    // SAFETY: forwarded.
    unsafe { take_within(handle, out, ACTOR_DEADLINE) }
}

/// [`buri_rt_actor_state_take`], with the deadline as a parameter — see
/// [`permit_within`] for why there is one.
///
/// # Safety
/// As [`buri_rt_actor_state_take`].
unsafe fn take_within(handle: i64, out: *mut BuriList, deadline: Duration) -> i32 {
    if det_is_active() {
        det_yield_point(PointKind::ActorLockEnter(det_local_actor_id(handle)));
        let need_wait = {
            let mut table = actors();
            let Some(mailbox) = at(&mut table, handle) else {
                return STOPPED;
            };
            if mailbox.closed {
                return STOPPED;
            }
            let free = match mailbox.baton.try_acquire() {
                Ok(permit) => {
                    permit.forget();
                    true
                }
                Err(_) => false,
            };
            if free {
                // SAFETY: forwarded.
                return unsafe { handed(mailbox, out) };
            }
            match mailbox.holder {
                Some(holder) if within(holder) => return WOULD_DEADLOCK,
                _ => true,
            }
        };
        if need_wait {
            let deadline_ms = i64::try_from(deadline.as_millis()).unwrap_or(30_000);
            if let Err(why) = det_wait_actor_baton(handle, deadline_ms) {
                return why;
            }
        }
        let mut table = actors();
        let Some(mailbox) = at(&mut table, handle) else {
            return STOPPED;
        };
        if mailbox.closed {
            if !det_wake_oldest_baton_waiter(handle) {
                mailbox.baton.add_permits(1);
            }
            return STOPPED;
        }
        // SAFETY: forwarded.
        return unsafe { handed(mailbox, out) };
    }
    let baton = {
        let mut table = actors();
        let Some(mailbox) = at(&mut table, handle) else {
            return STOPPED;
        };
        if mailbox.closed {
            return STOPPED;
        }
        let free = match mailbox.baton.try_acquire() {
            Ok(permit) => {
                permit.forget();
                true
            }
            Err(_) => false,
        };
        if free {
            // SAFETY: forwarded.
            return unsafe { handed(mailbox, out) };
        }
        match mailbox.holder {
            Some(holder) if within(holder) => return WOULD_DEADLOCK,
            _ => Arc::clone(&mailbox.baton),
        }
    };
    // Outside the lock: the step this waits for takes it to put the state
    // back. **Bounded**, which is [`ACTOR_DEADLINE`]'s row.
    let permit = match permit_within(&baton, deadline, On::Baton(handle)) {
        Ok(permit) => permit,
        Err(why) => return why,
    };
    permit.forget();
    let mut table = actors();
    let Some(mailbox) = at(&mut table, handle) else {
        return STOPPED;
    };
    if mailbox.closed {
        // Closed while this waited, and the close is waiting for this very
        // baton: give it straight back.
        mailbox.baton.add_permits(1);
        return STOPPED;
    }
    // SAFETY: forwarded.
    unsafe { handed(mailbox, out) }
}

/// The state out of `mailbox`, to a caller that has just taken its baton.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriList`].
unsafe fn handed(mailbox: &mut Mailbox, out: *mut BuriList) -> i32 {
    let Some(held) = mailbox.state.take() else {
        mailbox.baton.add_permits(1);
        return STOPPED;
    };
    mailbox.holder = Some(who());
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(held.give()) };
    crate::BURI_OK
}

/// `actor.statePut(ctx, handle, state) -> Option<[Carried<S>]>` — the state
/// back, and `.None`.
///
/// The block is kept wherever the actor exists, **including a closed one**: a
/// close is waiting on the baton this call gives back, and the state it is
/// waiting for is this one. The one exception is a closed baton, which means
/// no close is waiting: a `stop` made from inside this step, or one that gave
/// up waiting for it. Nothing will take the state then, so it comes straight
/// back as `.Some`, and `core/actor` runs `onStop` with it.
///
/// # Safety
/// `ptr` is null or a live `[Carried<S>]` block the caller owns; `out` is
/// writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_actor_state_put(
    handle: i64,
    ptr: *mut u8,
    len: u64,
    out: *mut BuriList,
) -> i32 {
    let det = det_is_active();
    if det {
        let was_stepping = {
            let mut table = actors();
            match at(&mut table, handle) {
                Some(mailbox) if mailbox.stepping => {
                    mailbox.stepping = false;
                    true
                }
                _ => false,
            }
        };
        if was_stepping {
            det_yield_point(PointKind::ActorStepExit(det_local_actor_id(handle)));
        }
    }
    let state = BuriList { ptr, len };
    let orphaned = {
        let mut table = actors();
        let Some(mailbox) = at(&mut table, handle) else {
            return 0;
        };
        mailbox.holder = None;
        if !mailbox.baton.is_closed() {
            mailbox.state = Some(Held::keep(state));
            if det {
                if !det_wake_oldest_baton_waiter(handle) {
                    mailbox.baton.add_permits(1);
                }
            } else {
                mailbox.baton.add_permits(1);
            }
            return 0;
        }
        Held::keep(state).give()
    };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(orphaned) };
    crate::BURI_OK
}

/// `actor.scopesLive() -> Bool` — whether any `alloc.scoped` arena holds pages
/// right now.
///
/// `false` means no block in the process is an arena block, so `core/actor`
/// can hand the runtime a value without copying it. The thread's own arena
/// can't answer this: a `Tasks.parallel` step runs outside its caller's arena
/// yet reads blocks that live in it.
///
/// A relaxed load is enough. An arena counts its pages before it makes a
/// block there, so a caller that can reach such a block sees a non-zero count
/// until the arena is released, and by then nothing can reach the block.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_actor_scopes_live() -> u8 {
    u8::from(crate::memory::arenas_hold_pages())
}

/// `actor.replyOpen(ctx) -> Int` — a fresh slot, and the handle that names it.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_actor_reply_open() -> i64 {
    let mut table = replies();
    if let Some(index) = table.free.pop()
        && let Some((generation, answer)) = table.slots.get_mut(index)
    {
        *answer = Answer::Waiting;
        return ((*generation << REPLY_INDEX_BITS) | index as u64) as i64;
    }
    table.slots.push((0, Answer::Waiting));
    (table.slots.len() as i64) - 1
}

/// The slot a reply handle names, checked against its generation.
fn reply_at(slots: &mut [(u64, Answer)], handle: i64) -> Option<&mut Answer> {
    let handle = u64::try_from(handle).ok()?;
    let index = usize::try_from(handle & REPLY_INDEX_MASK).ok()?;
    let generation = handle >> REPLY_INDEX_BITS;
    let slot = slots.get_mut(index)?;
    (slot.0 == generation).then_some(&mut slot.1)
}

/// `actor.replyPut(ctx, handle, value) -> Option<Int>` — the answer, once.
///
/// `.None` for a slot already filled, and for one already taken: a step that
/// answers a message whose sender gave up writes nothing, because the index it
/// names may belong to somebody else's ask by now. The block is not taken on
/// either path, so the caller still owns it.
///
/// # Safety
/// `ptr` is null or a live `[Carried<R>]` block the caller owns; `out` is
/// writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_actor_reply_put(
    handle: i64,
    ptr: *mut u8,
    len: u64,
    out: *mut i64,
) -> i32 {
    let mut table = replies();
    let Some(slot) = reply_at(&mut table.slots, handle) else {
        return 0;
    };
    if !matches!(slot, Answer::Waiting) {
        return 0;
    }
    *slot = Answer::Ready(Held::keep(BuriList { ptr, len }));
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(0) };
    crate::BURI_OK
}

/// `actor.replyTake(ctx, handle) -> Option<[Carried<R>]>` — the answer, once,
/// and the slot back either way.
///
/// **A take spends the slot even when there was nothing in it.** One
/// `sendMessage` opens one slot and takes it once, so a take that found no
/// answer is a sender giving up rather than a sender that will come back — and
/// a slot left `Waiting` would sit in the table for the life of the process.
/// The generation moves with it, which is what stops a `replyPut` that arrives
/// afterwards from writing into whatever ask the index now belongs to.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_actor_reply_take(handle: i64, out: *mut BuriList) -> i32 {
    let mut table = replies();
    let Some(slot) = reply_at(&mut table.slots, handle) else {
        return 0;
    };
    let held = match std::mem::replace(slot, Answer::Spent) {
        Answer::Ready(held) => Some(held),
        Answer::Waiting | Answer::Spent => None,
    };
    // The slot is free for reuse, at the next generation, so the handle just
    // spent names nothing from here on.
    let index = (handle as u64 & REPLY_INDEX_MASK) as usize;
    if let Some((generation, _)) = table.slots.get_mut(index) {
        *generation = generation.wrapping_add(1);
    }
    table.free.push(index);
    let Some(held) = held else { return 0 };
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(held.give()) };
    crate::BURI_OK
}

// ---------------------------------------------------------------------------
// `core/tasks` — the scope a task is spawned into
// ---------------------------------------------------------------------------
//
// Ten exported entries, and they are the `core/actor` exception a second time
// over: a scope is a place a task waits between the `spawn` that queued it and
// the drain that runs it, so `lib.rs` §3's third bullet is amended for these as
// well. Everything that made the actor entries expressible makes these
// expressible — a task crosses as a one-element `[T]`, which is `{ ptr, len }`
// whatever `T` is, so nothing about the closure reaches this file: no stride,
// no glue, no descriptor, and above all no way to call it.
//
// **That last part is the point.** This file never enters a spawned task.
// `core/tasks::running` does, in Buri, at the type the task was spawned at, and
// reaches it through `Tasks.parallel` — the boundary that already exists. So
// background work lands without the one thing §2 still calls undefined, a step
// record outliving the call that built it: a spawned closure outlives its call
// here as a *value* on the heap, not as a C function pointer and a stack
// scratch record.
//
// The scheduling is `core/tasks`'s, in Buri, exactly as the mailbox's is
// `core/actor`'s. This file holds a queue, a round, one flag, and — for a
// scope whose tasks run beside its body — the count its workers wait on.

/// One scope: what is waiting, what this round handed out, and who is draining.
struct ScopePlace {
    /// Spawned and not yet in a round, oldest first.
    waiting: VecDeque<Held>,
    /// The round `scopeRound` last cut, by index. An entry becomes `None` when
    /// `scopeTaskAt` hands it back, which is once.
    round: Vec<Option<Held>>,
    /// Whether somebody is running this scope's drain. `scopeOpen` answers a
    /// scope whose opener is, which is what keeps a `spawn` inside the body from
    /// running its task on the spawner.
    draining: bool,
    /// The workers running this scope's tasks beside its body, from
    /// `scopeBeside` on. `None` where the tasks wait for the body instead.
    beside: Option<Beside>,
}

/// What the workers of a scope that runs its tasks beside its body share.
struct Beside {
    /// The body and the tasks still running. The workers are done when this is
    /// zero and nothing is waiting.
    busy: usize,
    /// Workers holding no task, ready for the next spawn: parked in
    /// `scopeClaim`, on their way back to it from a task, or started and not
    /// yet there. One at first, the worker beside the body. A claim takes one
    /// and a finished task gives it back; a worker that is done takes one, and
    /// `scopeSpare` gives one for the worker its caller is about to start.
    ///
    /// Every change is made under the table's lock by the call that causes it,
    /// so a worker waking from its park changes nothing here and a claim never
    /// sees a free worker as busy.
    free: usize,
    /// Who opened the scope. A worker running *as* the opener was handed its
    /// half by a scheduler that runs steps one after another, and waiting there
    /// would be waiting for a body that runs after it.
    opener: Who,
    /// Woken by every spawn, and by the body or a task ending.
    wake: Arc<tokio::sync::Notify>,
}

/// Every scope a program has opened, by handle.
///
/// A `Vec` and an index, as the mailboxes are, and **nothing is ever removed**.
/// A scope is not closed: `core/tasks::scope` returns when its body and every
/// task spawned into it have finished, and the handle stays valid so that a task
/// spawned later — which on a page is what a handler does — still names
/// somewhere to go. A page is the outer scope and it closes when the page does,
/// so what is left here is one empty queue per `scope` call and the process is
/// what reclaims it.
static SCOPES: Mutex<Vec<ScopePlace>> = Mutex::new(Vec::new());

fn scopes() -> MutexGuard<'static, Vec<ScopePlace>> {
    match SCOPES.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The scope a handle names, or nothing.
///
/// [`at`]'s reason, one table over: a handle that names no scope cannot arise
/// from a program, because `core/tasks` mints every one of them and keeps the
/// `Int` private, so this answers `None` rather than aborting.
fn scope_at(table: &mut [ScopePlace], handle: i64) -> Option<&mut ScopePlace> {
    usize::try_from(handle)
        .ok()
        .and_then(move |i| table.get_mut(i))
}

/// `tasks.scopeOpen(ctx) -> Int` — a fresh scope, already being drained by
/// whoever opened it.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_tasks_scope_open() -> i64 {
    let mut table = scopes();
    table.push(ScopePlace {
        waiting: VecDeque::new(),
        round: Vec::new(),
        draining: true,
        beside: None,
    });
    (table.len() - 1) as i64
}

/// `tasks.scopePush(ctx, handle, task) -> Option<Int>` — how many are waiting.
///
/// The block is taken ([`Held::keep`]) only on the success path, so a handle
/// naming no scope leaves the caller's own reference to release, which is
/// [`buri_rt_actor_mailbox_push`]'s rule.
///
/// # Safety
/// `ptr` is null or a live `[Carried<T>]` block the caller owns; `out` is
/// writable and aligned for an `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_tasks_scope_push(
    handle: i64,
    ptr: *mut u8,
    len: u64,
    out: *mut i64,
) -> i32 {
    let mut table = scopes();
    let Some(place) = scope_at(&mut table, handle) else {
        return 0;
    };
    place.waiting.push_back(Held::keep(BuriList { ptr, len }));
    let waiting = place.waiting.len() as i64;
    if let Some(beside) = &place.beside {
        beside.wake.notify_waiters();
    }
    drop(table);
    if det_is_active() {
        det_wake_scope_claim(handle);
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(waiting) };
    crate::BURI_OK
}

/// `tasks.scopeRound(ctx, handle) -> [Int]` — this round's indices.
///
/// Everything waiting becomes the round, and the answer is `0 .. n`. An empty
/// list is what ends `core/tasks::draining`, so a scope with nothing in it costs
/// one call.
///
/// An empty round also gives the drain up, under the same lock that found
/// nothing waiting. So a `spawn` either queued before this call, and its task
/// is in the round, or it finds no drain and becomes it. There is no moment
/// where a task waits for a drain that has stopped.
///
/// The round replaces whatever the last one left, which is nothing: every index
/// of a round is handed out exactly once, and `core/tasks` runs all of them
/// before it cuts the next.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_tasks_scope_round(handle: i64, out: *mut BuriList) {
    let round = {
        let mut table = scopes();
        match scope_at(&mut table, handle) {
            None => 0,
            Some(place) => {
                place.round = place.waiting.drain(..).map(Some).collect();
                place.draining = !place.round.is_empty();
                place.round.len()
            }
        }
    };
    let list = crate::list::block(round, 8);
    for i in 0..round {
        // SAFETY: `i * 8` is inside the block just allocated, and its payload is
        // 16-aligned so every `i64` slot is aligned.
        unsafe {
            list.ptr
                .add(i.saturating_mul(8))
                .cast::<i64>()
                .write(i as i64)
        };
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(list) }
}

/// `tasks.scopeTaskAt(ctx, handle, index) -> [Carried<T>]` — the round's
/// task, once, and the empty block on every other call.
///
/// The reference `scopePush` took is given away here, which is what balances the
/// count: every task queued reaches exactly one `running`.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_tasks_scope_task_at(handle: i64, index: i64, out: *mut BuriList) {
    let held = {
        let mut table = scopes();
        scope_at(&mut table, handle).and_then(|place| {
            let at = usize::try_from(index).ok()?;
            place.round.get_mut(at)?.take()
        })
    };
    let list = held.map_or_else(|| crate::list::block(0, 0), Held::give);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(list) }
}

/// `tasks.scopeEnter(ctx, handle) -> Bool` — become the drain, where it has
/// none.
///
/// `false` where somebody already is, and that somebody is what will run what
/// this caller queued: it cuts another round before it leaves.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_tasks_scope_enter(handle: i64) -> u8 {
    let mut table = scopes();
    let Some(place) = scope_at(&mut table, handle) else {
        return 0;
    };
    if place.draining {
        return 0;
    }
    place.draining = true;
    1
}

/// `tasks.scopeBeside(ctx, handle) -> Bool` — whether this scope runs its
/// tasks beside its body, and if so, counts the body as running.
///
/// Yes only where [`buri_rt_host_tasks_parallel`] fans out — both of §2's
/// statements made — and outside a `test` block that has made a `TestTasks`
/// double, which promises that nothing runs at once. Everywhere else a
/// scope's tasks run after its body.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_tasks_scope_beside(handle: i64) -> u8 {
    let interleaved = crate::testing::interleaved_double_active();
    if !crate::frames_are_per_thread() {
        return 0;
    }
    if !interleaved
        && (!crate::memory::values_may_cross_tasks() || crate::testing::a_double_schedules())
    {
        return 0;
    }
    let mut table = scopes();
    let Some(place) = scope_at(&mut table, handle) else {
        return 0;
    };
    if !interleaved {
        // The scope's tasks are about to run beside its body: see
        // `buri_rt_host_tasks_parallel`'s gate.
        crate::memory::begin_sharing();
    }
    place.beside = Some(Beside {
        busy: 1,
        free: 1,
        opener: who(),
        wake: Arc::new(tokio::sync::Notify::new()),
    });
    1
}

/// `tasks.scopeClaim(ctx, handle) -> Int` — the next task for a worker, as an
/// index `scopeTaskAt` hands back, or `-1` once the worker is done.
///
/// **Waits** while nothing is waiting and something is still running: the body,
/// or a task that may spawn. Done is nothing waiting and nothing running, and
/// the call that makes it true wakes every worker.
///
/// Never waits as the opener, and answers `-1` there instead: the scope's drain
/// runs whatever is left after the body.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_tasks_scope_claim(handle: i64) -> i64 {
    loop {
        let mut table = scopes();
        let Some(place) = scope_at(&mut table, handle) else {
            return -1;
        };
        let Some(beside) = place.beside.as_mut() else {
            return -1;
        };
        if let Some(task) = place.waiting.pop_front() {
            beside.busy += 1;
            beside.free = beside.free.saturating_sub(1);
            let at = place
                .round
                .iter()
                .position(Option::is_none)
                .unwrap_or(place.round.len());
            match place.round.get_mut(at) {
                Some(slot) => *slot = Some(task),
                None => place.round.push(Some(task)),
            }
            return at as i64;
        }
        if beside.busy == 0 || beside.opener == who() {
            beside.free = beside.free.saturating_sub(1);
            return -1;
        }
        if det_is_active() {
            drop(table);
            det_park_on(WaitReason::ScopeClaim(handle));
            continue;
        }
        let wake = Arc::clone(&beside.wake);
        // Made before the lock is let go, so a spawn or an ending that lands
        // between here and the park still wakes this worker: a `Notified` is
        // owed every `notify_waiters` from when it is made, polled or not.
        let notified = wake.notified();
        drop(table);
        let _held = Parked::on(On::Claim(handle), None);
        park_on(notified);
    }
}

/// `tasks.scopeSpare(ctx, handle) -> Bool` — whether another worker is free
/// for the next spawn ([`Beside::free`]).
///
/// A worker that has just claimed a task asks. Where nobody is, it splits in
/// two before it runs the task, so a task that never ends never holds up one
/// spawned after it, and the worker it is about to start counts as free from
/// this answer on.
///
/// A scheduler that runs its steps one after another starts that worker after
/// the task, so a second task waiting by then finds it free.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_tasks_scope_spare(handle: i64) -> u8 {
    let mut table = scopes();
    let Some(beside) = scope_at(&mut table, handle).and_then(|p| p.beside.as_mut()) else {
        return 0;
    };
    if beside.free > 0 {
        return 1;
    }
    beside.free = 1;
    0
}

/// `tasks.scopeRan(ctx, handle, task) -> Bool` — the body, or a claimed task
/// where `task` is true, has finished. Answers whether nothing is running any
/// more.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_tasks_scope_ran(handle: i64, task: u8) -> u8 {
    let mut table = scopes();
    let Some(place) = scope_at(&mut table, handle) else {
        return 0;
    };
    let Some(beside) = place.beside.as_mut() else {
        return 0;
    };
    beside.busy = beside.busy.saturating_sub(1);
    if task != 0 {
        beside.free += 1;
    }
    beside.wake.notify_waiters();
    let done = u8::from(beside.busy == 0);
    drop(table);
    if det_is_active() {
        det_wake_scope_claim(handle);
    }
    done
}

// ---------------------------------------------------------------------------
// `core/tasks`'s timers
// ---------------------------------------------------------------------------
//
// Two exported entries and one table, and the second place in this file where
// the runtime **calls a Buri closure** rather than handing one back. A spawned
// task waits for a round some Buri code drives; a timer has nobody to drive it,
// because `after` holds no `Scope` and answers at once. So its body crosses as
// a kept handler (`backend/runtime_table.rs`'s `Extra::Press`): an entry
// thunk, a record this file copies, a frame slot, and the record's release.
// The context the timer was started with is in the record beside the closure,
// and the element the thunk reads is the timer's own handle.
//
// **Where a timer fires.** On `main`'s own thread, at the two places it waits
// with nothing of its own to do:
//
// * inside [`park_on`]'s arm for a thread that is not a task — a sleep, a
//   fetch, a fan-out being joined — which waits for the earliest due timer as
//   well as for its own future, and fires what came due before it waits again;
// * once `main` has returned `.Ok(())`, from the entry point's success arm,
//   which waits for every pending timer in turn ([`settle`]). That is the
//   event loop's rule on JavaScript: a pending timer keeps the process alive.
//   An abort, an `exitWith`, and a `main` that answered `.Err` end the process
//   at once, which is `process.exit`'s rule there.
//
// So a timer never runs beside code that is computing; it runs where the
// program would otherwise be idle, on the one thread whose Buri stack is not a
// task's.

/// The entry thunk a timer's body is reached through: [`StepEntry`]'s four
/// words, with the handle as the index-sized element.
type HandlerEntry = unsafe extern "C" fn(state: *mut u8, index: i64, arg: *const u8, out: *mut u8);

/// One pending timer: the handler the backend handed over, and its copy of the
/// record.
struct Pending {
    entry: HandlerEntry,
    state: *mut u8,
    bytes: usize,
    frame_at: i64,
    body: crate::list::Release,
}

// SAFETY: `state` is this file's own copy of the backend's record, reached by
// whichever thread takes the timer out of the table and by nobody else after.
// The blocks the closure holds are reached through reference operations, which
// are marked wherever a second thread can run Buri code (§1).
unsafe impl Send for Pending {}

impl Pending {
    /// Runs the body once, in a frame of its own.
    fn fire(&self, handle: i64) {
        let frame = if self.frame_at >= 0 {
            crate::memory::buri_rt_stack_acquire()
        } else {
            std::ptr::null_mut()
        };
        if let Ok(at) = usize::try_from(self.frame_at) {
            // SAFETY: the backend asked for the frame at this offset in a
            // record of its own, and `keep` copied the whole of it.
            unsafe { self.state.add(at).cast::<*mut u8>().write(frame) };
        }
        let mut sink = [0u8; 8];
        // SAFETY: `entry`/`state` are the handler's thunk and its kept record;
        // `handle` is one live word crossing as the element, and `sink` a live
        // destination a `()`-answering thunk writes nothing to.
        unsafe {
            (self.entry)(
                self.state,
                0,
                std::ptr::addr_of!(handle).cast(),
                sink.as_mut_ptr(),
            )
        };
        if !frame.is_null() {
            // SAFETY: this thread acquired it above and the thunk has returned.
            unsafe { crate::memory::buri_rt_stack_release(frame) };
        }
    }

    /// Gives back the reference the call site took on the closure, and the
    /// copy of the record.
    fn give_back(self) {
        if let Some(release) = self.body
            && !self.state.is_null()
        {
            // SAFETY: the record's first words are the closure `{ code, env }`,
            // which is what `body` was generated for.
            unsafe { release(self.state) };
        }
        if !self.state.is_null() {
            // SAFETY: `keep` leaked exactly this boxed slice.
            drop(unsafe {
                Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.state, self.bytes))
            });
        }
    }
}

/// Every pending timer, in the order it comes due, and each one's deadline by
/// handle so that a cancel can find it.
struct Timers {
    next: i64,
    due: std::collections::BTreeMap<(std::time::Instant, i64), Pending>,
    at: std::collections::BTreeMap<i64, std::time::Instant>,
}

static TIMERS: Mutex<Timers> = Mutex::new(Timers {
    next: 1,
    due: std::collections::BTreeMap::new(),
    at: std::collections::BTreeMap::new(),
});

fn timers() -> MutexGuard<'static, Timers> {
    match TIMERS.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// What a waiting `main` is woken by when a timer is started elsewhere, so it
/// can wait for the new deadline instead of the old one. `notify_one` keeps a
/// permit for a waiter that has not started waiting yet, so a start that lands
/// between reading the deadline and waiting is not lost.
fn started() -> &'static tokio::sync::Notify {
    static STARTED: OnceLock<tokio::sync::Notify> = OnceLock::new();
    STARTED.get_or_init(tokio::sync::Notify::new)
}

/// Whether any timer is pending. One load for a program that never started one.
fn timers_pending() -> bool {
    SETTLE.get().is_some() && earliest().is_some()
}

/// When the earliest pending timer comes due, if any is pending.
fn earliest() -> Option<std::time::Instant> {
    timers().due.keys().next().map(|(at, _)| *at)
}

/// Fires every timer that is due, in the order they come due.
///
/// Only timers started before this call: a body that starts a timer with no
/// delay has started the next round's, and the wait in between is what lets
/// the code it interrupted make progress.
fn fire_due() {
    let limit = timers().next;
    loop {
        let now = std::time::Instant::now();
        let taken = {
            let mut t = timers();
            let found = t
                .due
                .keys()
                .take_while(|(at, _)| *at <= now)
                .find(|(_, h)| *h < limit)
                .copied();
            found.and_then(|key| {
                t.at.remove(&key.1);
                t.due.remove(&key).map(|p| {
                    // Counted firing before the lock goes, so [`quiet`] sees
                    // either the timer pending or its body running.
                    FIRING.fetch_add(1, Ordering::SeqCst);
                    (key.1, p)
                })
            })
        };
        let Some((handle, pending)) = taken else {
            return;
        };
        pending.fire(handle);
        pending.give_back();
        FIRING.fetch_sub(1, Ordering::SeqCst);
        fired();
    }
}

/// [`park_on`]'s arm for a thread that is not a task: `future`, with every
/// timer that comes due meanwhile fired on this thread.
///
/// Both futures are boxed, for the reason [`park_on`] gives: `block_on` would
/// pin its own on this stack, and it holds a `Notified`.
///
/// Out of line, so tokio's thread-locals, which `block_on` reads, are read in
/// this frame and not in [`park_on`]'s caller, whose frame may be a task's.
#[inline(never)]
fn firing_while<T>(future: impl Future<Output = T>) -> T {
    let mut future = Box::pin(future);
    loop {
        let deadline = earliest();
        let mine = future.as_mut();
        let answer = handle().block_on(Box::pin(async move {
            let mut woken = std::pin::pin!(started().notified());
            let mut sleep = deadline
                .map(|at| Box::pin(tokio::time::sleep_until(tokio::time::Instant::from_std(at))));
            let mut mine = mine;
            std::future::poll_fn(move |cx| {
                if let Poll::Ready(answer) = mine.as_mut().poll(cx) {
                    return Poll::Ready(Some(answer));
                }
                if woken.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(None);
                }
                if let Some(s) = sleep.as_mut()
                    && s.as_mut().poll(cx).is_ready()
                {
                    return Poll::Ready(None);
                }
                Poll::Pending
            })
            .await
        }));
        match answer {
            // What came due while the wait was ending fires before the code
            // that waited goes on: a timer due before a sleep ends has fired
            // by the time the sleep returns, however late the thread woke.
            Some(answer) => {
                fire_due();
                return answer;
            }
            None => {
                fire_due();
                crate::host::about_to_block();
            }
        }
    }
}

/// `main` has returned `.Ok(())`: wait for every pending timer, firing each as
/// it comes due, until none is left. The entry point calls this, through
/// `buri_rt_main_returned`, on its success arm only, so a `main` that answered
/// `.Err` ends at once, as an abort and an `exitWith` do.
pub(crate) fn settle() {
    if let Some(settle) = SETTLE.get() {
        settle();
    }
}

/// [`wait_for_timers`], installed by the first [`buri_rt_tasks_timer_start`].
/// The entry point's success arm reaches the timers only through this, so a
/// program that never starts one does not link them: a hello world stays
/// dead-stripped down to what it uses.
static SETTLE: OnceLock<fn()> = OnceLock::new();

fn wait_for_timers() {
    while let Some(at) = earliest() {
        let now = std::time::Instant::now();
        if at > now {
            crate::host::about_to_block();
            thread::sleep(at - now);
        }
        fire_due();
    }
}

/// Registers [`give_back`] once, after the heap audit so that it runs before
/// it — `ui.rs`'s `give_back_at_exit`, for the timers a program that failed
/// left pending and the state of every actor nobody stopped.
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

/// Every timer still pending at exit, given back unfired: a `main` that
/// answered `.Err` does not wait for them, and the references their bodies
/// hold are not a leak. `try_lock`, for `ui.rs`'s `give_back`'s reason: an
/// abort can exit from inside a body that holds nothing here, but nothing is
/// gained by waiting on the way out. Then [`give_back_states`].
extern "C" fn give_back() {
    give_back_states();
    let Ok(mut t) = TIMERS.try_lock() else { return };
    t.at.clear();
    let pending = std::mem::take(&mut t.due);
    drop(t);
    for (_, p) in pending {
        p.give_back();
    }
}

/// `core/tasks`'s `timerStart(ctx, millis, run) -> Int` — keeps `run` and
/// answers the handle it is pending under.
///
/// # Safety
/// `entry` is the thunk the backend generated for the handler, `state` points
/// at `bytes` readable bytes of the record it was generated against,
/// `frame_at` is an offset inside that record or negative, and `body` is that
/// record's release glue or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_tasks_timer_start(
    millis: i64,
    entry: HandlerEntry,
    state: *const u8,
    bytes: usize,
    frame_at: i64,
    body: crate::list::Release,
) -> i64 {
    if det_is_active() {
        let copy = if state.is_null() || bytes == 0 {
            std::ptr::null_mut()
        } else {
            // SAFETY: the caller promises `bytes` readable bytes.
            let record = unsafe { std::slice::from_raw_parts(state, bytes) }.to_vec();
            Box::leak(record.into_boxed_slice()).as_mut_ptr()
        };
        return det_timer_start(
            millis,
            Pending {
                entry,
                state: copy,
                bytes,
                frame_at,
                body,
            },
        );
    }
    give_back_at_exit();
    let _ = SETTLE.set(wait_for_timers);
    let copy = if state.is_null() || bytes == 0 {
        std::ptr::null_mut()
    } else {
        // SAFETY: the caller promises `bytes` readable bytes.
        let record = unsafe { std::slice::from_raw_parts(state, bytes) }.to_vec();
        Box::leak(record.into_boxed_slice()).as_mut_ptr()
    };
    let wait = Duration::from_millis(u64::try_from(millis).unwrap_or(0));
    let at = std::time::Instant::now() + wait;
    let handle = {
        let mut t = timers();
        let handle = t.next;
        t.next = t.next.saturating_add(1);
        t.due.insert(
            (at, handle),
            Pending {
                entry,
                state: copy,
                bytes,
                frame_at,
                body,
            },
        );
        t.at.insert(handle, at);
        handle
    };
    started().notify_one();
    handle
}

/// `core/tasks`'s `timerStop(ctx, handle)` — forgets a pending timer. One that
/// has fired, been stopped already, or never existed is a no-op.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_tasks_timer_stop(handle: i64) {
    if det_is_active() {
        det_timer_stop(handle);
        return;
    }
    let taken = {
        let mut t = timers();
        let at = t.at.remove(&handle);
        at.and_then(|at| t.due.remove(&(at, handle)))
    };
    if let Some(pending) = taken {
        pending.give_back();
    }
}

// ---------------------------------------------------------------------------
// Deterministic single-threaded cooperative test scheduler (`TestTasks.interleaved`)
// ---------------------------------------------------------------------------

pub use crate::testing::PointKind;
use crate::testing::{
    ActivePoint, PickerClosure, ScheduleEntry, format_schedule, tasks_check_fault,
    tasks_finish_interleaved, tasks_interleaved_config, tasks_note_completed, with_active_point,
};
use std::sync::atomic::AtomicPtr;

thread_local! {
    /// Active deterministic scheduler on this thread, or null outside `TestTasks.interleaved()`.
    static ACTIVE_DET_SCHED: AtomicPtr<DetScheduler> = const { AtomicPtr::new(std::ptr::null_mut()) };
}

#[inline(never)]
fn active_det_ptr() -> *mut DetScheduler {
    ACTIVE_DET_SCHED.with(|p| p.load(Ordering::Relaxed))
}

#[inline(never)]
fn set_active_det_ptr(ptr: *mut DetScheduler) {
    ACTIVE_DET_SCHED.with(|p| p.store(ptr, Ordering::Relaxed));
}

/// Whether a deterministic cooperative scheduler is active on this thread
/// (and not currently inside a `TestTasks.choose` picker callback).
#[inline(never)]
pub fn det_is_active() -> bool {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return false;
    }
    // SAFETY: `ptr` points to the live `DetScheduler` on the test thread's stack.
    unsafe { !(*ptr).in_picker }
}

enum WaitReason {
    ParallelLatch(usize),
    ScopeClaim(i64),
    Sleep { wake_at: i64 },
    ActorBaton { actor: i64, deadline: i64 },
    ActorRoom { actor: i64, deadline: i64 },
}

impl WaitReason {
    fn describe(&self) -> String {
        match self {
            Self::ParallelLatch(idx) => format!("parallel latch #{idx}"),
            Self::ScopeClaim(scope) => format!("scopeClaim({scope})"),
            Self::Sleep { wake_at } => format!("sleep until {wake_at}ms"),
            Self::ActorBaton { actor, deadline } => {
                format!("actor({actor}) baton until {deadline}ms")
            }
            Self::ActorRoom { actor, deadline } => {
                format!("actor({actor}) mailbox room until {deadline}ms")
            }
        }
    }
}

enum DetTaskStatus {
    Runnable { waiting_on: String },
    Parked(WaitReason),
    Finished,
}

struct DetTask {
    task: Arc<Task>,
    status: DetTaskStatus,
    parallel_parent: Option<usize>,
    actor_wait_result: Option<Result<(), i32>>,
}

enum DetYield {
    Yield { kind: PointKind, waiting_on: String },
    Park { reason: WaitReason },
    SpawnAndPark { latch_idx: usize },
}

struct DetScheduler {
    handle: i64,
    next_task_id: i64,
    tasks: std::collections::BTreeMap<i64, DetTask>,
    current_id: i64,
    latches: Vec<usize>,
    virtual_now: i64,
    tracked_clocks: Vec<i64>,
    next_timer_handle: i64,
    timers: std::collections::BTreeMap<(i64, i64), Pending>,
    timer_at: std::collections::BTreeMap<i64, i64>,
    rng_state: u64,
    replay: Option<Vec<ScheduleEntry>>,
    replay_cursor: usize,
    picker: Option<Arc<PickerClosure>>,
    in_picker: bool,
    recorded: Vec<ScheduleEntry>,
    pending_yield: Option<DetYield>,
    actor_baton_waiters: std::collections::BTreeMap<i64, VecDeque<i64>>,
    actor_room_waiters: std::collections::BTreeMap<i64, VecDeque<i64>>,
    actor_ids: std::collections::BTreeMap<i64, i64>,
    next_actor_id: i64,
}

impl DetScheduler {
    fn new(handle: i64, cfg: crate::testing::InterleavedRunConfig, root_count: usize) -> Self {
        let mut rng_state = cfg.seed ^ 0x9E37_79B9_7F4A_7C15;
        if rng_state == 0 {
            rng_state = 1;
        }
        Self {
            handle,
            next_task_id: cfg.next_task_id,
            tasks: std::collections::BTreeMap::new(),
            current_id: -1,
            latches: vec![root_count],
            virtual_now: 0,
            tracked_clocks: Vec::new(),
            next_timer_handle: 1,
            timers: std::collections::BTreeMap::new(),
            timer_at: std::collections::BTreeMap::new(),
            rng_state,
            replay: cfg.replay,
            replay_cursor: 0,
            picker: cfg.picker,
            in_picker: false,
            recorded: cfg.recorded,
            pending_yield: None,
            actor_baton_waiters: std::collections::BTreeMap::new(),
            actor_room_waiters: std::collections::BTreeMap::new(),
            actor_ids: std::collections::BTreeMap::new(),
            next_actor_id: 0,
        }
    }

    fn next_rand(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    fn spawn_batch(
        &mut self,
        steps: Steps,
        n: usize,
        latch_idx: usize,
        lineage: Arc<[Who]>,
    ) -> i64 {
        let first_id = self.next_task_id;
        let handle = self.handle;
        for j in 0..n {
            let id = self.next_task_id;
            self.next_task_id += 1;
            let task = new_task(
                Box::new(move || {
                    tasks_check_fault(handle, j as i64);
                    // SAFETY: `j < n`, each index dispatched once.
                    unsafe { steps.run(j) };
                    tasks_note_completed(handle, j as i64);
                }),
                None,
                Arc::clone(&lineage),
                false,
                false,
            );
            self.tasks.insert(
                id,
                DetTask {
                    task,
                    status: DetTaskStatus::Runnable {
                        waiting_on: "start".to_string(),
                    },
                    parallel_parent: Some(latch_idx),
                    actor_wait_result: None,
                },
            );
        }
        first_id
    }

    fn spawn_timer_task(&mut self, timer_handle: i64, pending: Pending) -> i64 {
        let id = self.next_task_id;
        self.next_task_id += 1;
        let lineage: Arc<[Who]> = Arc::from([Who::Thread(this_thread())]);
        let task = new_task(
            Box::new(move || {
                pending.fire(timer_handle);
                pending.give_back();
            }),
            None,
            lineage,
            false,
            false,
        );
        self.tasks.insert(
            id,
            DetTask {
                task,
                status: DetTaskStatus::Runnable {
                    waiting_on: format!("timer({timer_handle})"),
                },
                parallel_parent: None,
                actor_wait_result: None,
            },
        );
        id
    }

    fn pick_next(&mut self, kind: PointKind, current: i64, runnable: &[(i64, String)]) -> i64 {
        let chosen = if let Some(expected_list) = &self.replay {
            let cursor = self.replay_cursor;
            let Some(expected) = expected_list.get(cursor) else {
                let got = format!("{}#{current}", kind.format());
                let msg = format!(
                    "schedule replay diverged at step {cursor}: schedule ended early, \
                     but execution reached {got}"
                );
                crate::abort::die(&[msg.as_bytes()]);
            };
            if expected.kind != kind || expected.current != current {
                let exp = expected.format();
                let got = format!("{}#{current}", kind.format());
                let msg =
                    format!("schedule replay diverged at step {cursor}: expected {exp}, got {got}");
                crate::abort::die(&[msg.as_bytes()]);
            }
            if !runnable.iter().any(|(id, _)| *id == expected.chosen) {
                let ids: Vec<String> = runnable.iter().map(|(id, _)| id.to_string()).collect();
                let msg = format!(
                    "schedule replay diverged at step {cursor}: chosen task {} is not runnable \
                     at {}#{current} (runnable: [{}])",
                    expected.chosen,
                    kind.format(),
                    ids.join(", ")
                );
                crate::abort::die(&[msg.as_bytes()]);
            }
            self.replay_cursor += 1;
            expected.chosen
        } else if let Some(picker) = self.picker.clone() {
            let point = ActivePoint {
                kind: kind.clone(),
                current,
                choices: runnable.to_vec(),
            };
            self.in_picker = true;
            let picked_index = with_active_point(point, || picker.call(0));
            self.in_picker = false;
            match usize::try_from(picked_index)
                .ok()
                .and_then(|idx| runnable.get(idx))
            {
                Some((task_id, _)) => *task_id,
                None => {
                    let msg = format!(
                        "TestTasks.choose picker returned out-of-range index {picked_index} \
                         for {} choices at {}#{current}",
                        runnable.len(),
                        kind.format()
                    );
                    crate::abort::die(&[msg.as_bytes()]);
                }
            }
        } else {
            let idx = (self.next_rand() as usize) % runnable.len();
            runnable.get(idx).map_or(0, |(id, _)| *id)
        };
        self.recorded.push(ScheduleEntry {
            kind,
            current,
            chosen,
        });
        chosen
    }

    fn advance_virtual_time(&mut self) -> Option<PointKind> {
        let mut earliest: Option<i64> = self.timers.keys().next().map(|(due, _)| *due);
        for dt in self.tasks.values() {
            let candidate = match dt.status {
                DetTaskStatus::Parked(WaitReason::Sleep { wake_at }) => Some(wake_at),
                DetTaskStatus::Parked(WaitReason::ActorBaton { deadline, .. })
                | DetTaskStatus::Parked(WaitReason::ActorRoom { deadline, .. }) => Some(deadline),
                _ => None,
            };
            if let Some(at) = candidate {
                earliest = Some(match earliest {
                    Some(cur) => cur.min(at),
                    None => at,
                });
            }
        }
        let target = earliest?;
        if target > self.virtual_now {
            self.virtual_now = target;
        }
        for &clock_h in &self.tracked_clocks {
            crate::testing::sync_test_clock(clock_h, self.virtual_now);
        }
        let mut expired_baton: Vec<(i64, i64)> = Vec::new();
        let mut expired_room: Vec<(i64, i64)> = Vec::new();
        for (&id, dt) in &mut self.tasks {
            match dt.status {
                DetTaskStatus::Parked(WaitReason::Sleep { wake_at })
                    if wake_at <= self.virtual_now =>
                {
                    dt.status = DetTaskStatus::Runnable {
                        waiting_on: "sleep-done".to_string(),
                    };
                }
                DetTaskStatus::Parked(WaitReason::ActorBaton { actor, deadline })
                    if deadline <= self.virtual_now =>
                {
                    expired_baton.push((actor, id));
                    dt.actor_wait_result = Some(Err(TIMED_OUT));
                    dt.status = DetTaskStatus::Runnable {
                        waiting_on: format!("actor({actor})-timeout"),
                    };
                }
                DetTaskStatus::Parked(WaitReason::ActorRoom { actor, deadline })
                    if deadline <= self.virtual_now =>
                {
                    expired_room.push((actor, id));
                    dt.actor_wait_result = Some(Err(TIMED_OUT));
                    dt.status = DetTaskStatus::Runnable {
                        waiting_on: format!("actor({actor})-timeout"),
                    };
                }
                _ => {}
            }
        }
        for (actor, id) in expired_baton {
            if let Some(q) = self.actor_baton_waiters.get_mut(&actor) {
                q.retain(|w| *w != id);
            }
        }
        for (actor, id) in expired_room {
            if let Some(q) = self.actor_room_waiters.get_mut(&actor) {
                q.retain(|w| *w != id);
            }
        }
        let due_keys: Vec<(i64, i64)> = self
            .timers
            .keys()
            .take_while(|(due, _)| *due <= self.virtual_now)
            .copied()
            .collect();
        let mut fired_kind: Option<PointKind> = None;
        for key in due_keys {
            self.timer_at.remove(&key.1);
            if let Some(pending) = self.timers.remove(&key) {
                self.spawn_timer_task(key.1, pending);
                if fired_kind.is_none() {
                    fired_kind = Some(PointKind::TimerFired(key.1));
                }
            }
        }
        Some(fired_kind.unwrap_or(PointKind::TaskStart))
    }

    fn wake_latch(&mut self, latch_idx: usize) {
        for dt in self.tasks.values_mut() {
            if let DetTaskStatus::Parked(WaitReason::ParallelLatch(idx)) = dt.status
                && idx == latch_idx
            {
                dt.status = DetTaskStatus::Runnable {
                    waiting_on: "parallel-done".to_string(),
                };
            }
        }
    }

    fn wake_scope_claim(&mut self, scope_handle: i64) {
        for dt in self.tasks.values_mut() {
            if let DetTaskStatus::Parked(WaitReason::ScopeClaim(h)) = dt.status
                && h == scope_handle
            {
                dt.status = DetTaskStatus::Runnable {
                    waiting_on: format!("scopeClaim({scope_handle})"),
                };
            }
        }
    }

    fn deadlock_abort(&self) -> ! {
        let mut graph = String::new();
        for (&id, dt) in &self.tasks {
            if let DetTaskStatus::Parked(reason) = &dt.status {
                graph.push_str(&format!("\n  task #{id}: waiting on {}", reason.describe()));
            }
        }
        let sched_text = format_schedule(&self.recorded);
        let msg = format!(
            "deterministic scheduler deadlock: no runnable tasks and no pending timers remain\
             {graph}\nschedule: {sched_text}"
        );
        crate::abort::die(&[msg.as_bytes()]);
    }

    fn drive_root(&mut self, first_task_id: i64) {
        let mut next_point: Option<(PointKind, i64)> = Some((PointKind::TaskStart, first_task_id));
        while self.latches.first().copied().unwrap_or(0) > 0 {
            let runnable: Vec<(i64, String)> = self
                .tasks
                .iter()
                .filter_map(|(&id, dt)| match &dt.status {
                    DetTaskStatus::Runnable { waiting_on } => Some((id, waiting_on.clone())),
                    _ => None,
                })
                .collect();
            if runnable.is_empty() {
                match self.advance_virtual_time() {
                    Some(kind) => {
                        next_point = Some((kind, -1));
                        continue;
                    }
                    None => self.deadlock_abort(),
                }
            }
            let chosen_id = match next_point.take() {
                Some((kind, cur)) => self.pick_next(kind, cur, &runnable),
                None if runnable.len() == 1 => runnable.first().map_or(0, |(id, _)| *id),
                None => self.pick_next(PointKind::TaskStart, self.current_id, &runnable),
            };
            let Some(task) = self.tasks.get(&chosen_id).map(|dt| Arc::clone(&dt.task)) else {
                crate::abort::die(&[b"interleaved scheduler selected unknown task id"]);
            };
            self.current_id = chosen_id;
            let done = turn(&task);
            self.current_id = -1;

            if done {
                // SAFETY: the task finished and switched off its stack.
                unsafe { crate::memory::buri_rt_task_stack_release(*task.stack.get()) };
                if !task.ok.load(Ordering::Acquire) {
                    crate::abort::die(&[b"a buri task did not finish"]);
                }
                let parent_latch = if let Some(dt) = self.tasks.get_mut(&chosen_id) {
                    dt.status = DetTaskStatus::Finished;
                    dt.parallel_parent
                } else {
                    None
                };
                if let Some(latch_idx) = parent_latch
                    && let Some(left) = self.latches.get_mut(latch_idx)
                {
                    *left = left.saturating_sub(1);
                    if *left == 0 {
                        self.wake_latch(latch_idx);
                    }
                }
                next_point = Some((PointKind::TaskExit, chosen_id));
            } else {
                match self.pending_yield.take() {
                    Some(DetYield::Yield { kind, waiting_on }) => {
                        if let Some(dt) = self.tasks.get_mut(&chosen_id) {
                            dt.status = DetTaskStatus::Runnable { waiting_on };
                        }
                        next_point = Some((kind, chosen_id));
                    }
                    Some(DetYield::Park { reason }) => {
                        if let Some(dt) = self.tasks.get_mut(&chosen_id) {
                            dt.status = DetTaskStatus::Parked(reason);
                        }
                        next_point = None;
                    }
                    Some(DetYield::SpawnAndPark { latch_idx }) => {
                        if let Some(dt) = self.tasks.get_mut(&chosen_id) {
                            dt.status = DetTaskStatus::Parked(WaitReason::ParallelLatch(latch_idx));
                        }
                        next_point = Some((PointKind::TaskStart, chosen_id));
                    }
                    None => {
                        crate::abort::die(&[
                            b"interleaved task yielded without a scheduling reason",
                        ]);
                    }
                }
            }
        }
        if let Some(expected) = &self.replay
            && let Some(next_entry) = expected.get(self.replay_cursor)
        {
            let remaining = expected.len() - self.replay_cursor;
            let next_expected = next_entry.format();
            let msg = format!(
                "schedule replay ended with {remaining} unconsumed entries \
                 (next expected: {next_expected})"
            );
            crate::abort::die(&[msg.as_bytes()]);
        }
        self.cleanup();
    }

    fn cleanup(&mut self) {
        self.timer_at.clear();
        let pending = std::mem::take(&mut self.timers);
        for (_, p) in pending {
            p.give_back();
        }
        for dt in self.tasks.values() {
            if !matches!(dt.status, DetTaskStatus::Finished) {
                // SAFETY: the scheduler loop has ended; no task stack is running.
                let stack = unsafe { *dt.task.stack.get() };
                if !stack.is_null() {
                    unsafe { crate::memory::buri_rt_task_stack_release(stack) };
                }
            }
        }
    }
}

/// Cooperative yield from a running `DetTask` back to the active `DetScheduler`.
pub fn det_yield_point(kind: PointKind) {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return;
    }
    let here = running();
    if here.is_null() {
        return;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread, and `here` is the
    // running `Task` currently executing on this thread.
    unsafe {
        if (*ptr).in_picker {
            return;
        }
        let waiting_on = kind.format();
        (*ptr).pending_yield = Some(DetYield::Yield { kind, waiting_on });
        let task: &Task = &*here;
        task.why.store(WHY_PARK, Ordering::Release);
        leave(task);
    }
}

fn det_park_on(reason: WaitReason) {
    let ptr = active_det_ptr();
    let here = running();
    if ptr.is_null() || here.is_null() {
        return;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread, and `here` is the
    // running `Task`.
    unsafe {
        (*ptr).pending_yield = Some(DetYield::Park { reason });
        let task: &Task = &*here;
        task.why.store(WHY_PARK, Ordering::Release);
        leave(task);
    }
}

fn det_wake_scope_claim(scope_handle: i64) {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    unsafe { (*ptr).wake_scope_claim(scope_handle) };
}

fn det_local_actor_id(handle: i64) -> i64 {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return handle;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    let sched = unsafe { &mut *ptr };
    if let Some(&id) = sched.actor_ids.get(&handle) {
        return id;
    }
    let id = sched.next_actor_id;
    sched.next_actor_id += 1;
    sched.actor_ids.insert(handle, id);
    id
}

fn det_wait_actor_baton(actor: i64, timeout_ms: i64) -> Result<(), i32> {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return Err(STOPPED);
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    let (id, deadline) = unsafe {
        let sched = &mut *ptr;
        let id = sched.current_id;
        let deadline = sched.virtual_now.saturating_add(timeout_ms.max(0));
        sched
            .actor_baton_waiters
            .entry(actor)
            .or_default()
            .push_back(id);
        (id, deadline)
    };
    det_park_on(WaitReason::ActorBaton { actor, deadline });
    // SAFETY: resumed on the test thread with the same live `DetScheduler`.
    unsafe {
        (*ptr)
            .tasks
            .get_mut(&id)
            .and_then(|dt| dt.actor_wait_result.take())
            .unwrap_or(Err(STOPPED))
    }
}

fn det_wait_actor_room(actor: i64, timeout_ms: i64) -> Result<(), i32> {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return Err(STOPPED);
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    let (id, deadline) = unsafe {
        let sched = &mut *ptr;
        let id = sched.current_id;
        let deadline = sched.virtual_now.saturating_add(timeout_ms.max(0));
        sched
            .actor_room_waiters
            .entry(actor)
            .or_default()
            .push_back(id);
        (id, deadline)
    };
    det_park_on(WaitReason::ActorRoom { actor, deadline });
    // SAFETY: resumed on the test thread with the same live `DetScheduler`.
    unsafe {
        (*ptr)
            .tasks
            .get_mut(&id)
            .and_then(|dt| dt.actor_wait_result.take())
            .unwrap_or(Err(STOPPED))
    }
}

fn det_wake_oldest_baton_waiter(actor: i64) -> bool {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return false;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    let sched = unsafe { &mut *ptr };
    let Some(queue) = sched.actor_baton_waiters.get_mut(&actor) else {
        return false;
    };
    while let Some(id) = queue.pop_front() {
        if let Some(dt) = sched.tasks.get_mut(&id)
            && matches!(
                dt.status,
                DetTaskStatus::Parked(WaitReason::ActorBaton { .. })
            )
        {
            dt.actor_wait_result = Some(Ok(()));
            dt.status = DetTaskStatus::Runnable {
                waiting_on: format!("actorBaton({actor})"),
            };
            return true;
        }
    }
    false
}

fn det_wake_oldest_room_waiter(actor: i64) -> bool {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return false;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    let sched = unsafe { &mut *ptr };
    let Some(queue) = sched.actor_room_waiters.get_mut(&actor) else {
        return false;
    };
    while let Some(id) = queue.pop_front() {
        if let Some(dt) = sched.tasks.get_mut(&id)
            && matches!(
                dt.status,
                DetTaskStatus::Parked(WaitReason::ActorRoom { .. })
            )
        {
            dt.actor_wait_result = Some(Ok(()));
            dt.status = DetTaskStatus::Runnable {
                waiting_on: format!("actorRoom({actor})"),
            };
            return true;
        }
    }
    false
}

fn det_close_baton_waiters(actor: i64) {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    let sched = unsafe { &mut *ptr };
    if let Some(mut queue) = sched.actor_baton_waiters.remove(&actor) {
        while let Some(id) = queue.pop_front() {
            if let Some(dt) = sched.tasks.get_mut(&id)
                && matches!(
                    dt.status,
                    DetTaskStatus::Parked(WaitReason::ActorBaton { .. })
                )
            {
                dt.actor_wait_result = Some(Err(STOPPED));
                dt.status = DetTaskStatus::Runnable {
                    waiting_on: format!("actorBatonClosed({actor})"),
                };
            }
        }
    }
}

fn det_close_room_waiters(actor: i64) {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    let sched = unsafe { &mut *ptr };
    if let Some(mut queue) = sched.actor_room_waiters.remove(&actor) {
        while let Some(id) = queue.pop_front() {
            if let Some(dt) = sched.tasks.get_mut(&id)
                && matches!(
                    dt.status,
                    DetTaskStatus::Parked(WaitReason::ActorRoom { .. })
                )
            {
                dt.actor_wait_result = Some(Err(STOPPED));
                dt.status = DetTaskStatus::Runnable {
                    waiting_on: format!("actorRoomClosed({actor})"),
                };
            }
        }
    }
}

fn det_timer_start(millis: i64, pending: Pending) -> i64 {
    let ptr = active_det_ptr();
    // SAFETY: caller checked `det_is_active()`.
    let sched = unsafe { &mut *ptr };
    let handle = sched.next_timer_handle;
    sched.next_timer_handle = sched.next_timer_handle.saturating_add(1);
    let due = sched.virtual_now.saturating_add(millis.max(0));
    sched.timers.insert((due, handle), pending);
    sched.timer_at.insert(handle, due);
    handle
}

fn det_timer_stop(handle: i64) {
    let ptr = active_det_ptr();
    // SAFETY: caller checked `det_is_active()`.
    let sched = unsafe { &mut *ptr };
    if let Some(due) = sched.timer_at.remove(&handle)
        && let Some(pending) = sched.timers.remove(&(due, handle))
    {
        pending.give_back();
    }
}

pub(crate) fn det_clock_now(clock_handle: i64, current: i64) -> i64 {
    let ptr = active_det_ptr();
    if ptr.is_null() {
        return current;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    let sched = unsafe { &mut *ptr };
    if !sched.tracked_clocks.contains(&clock_handle) {
        sched.tracked_clocks.push(clock_handle);
    }
    if current > sched.virtual_now {
        sched.virtual_now = current;
    }
    sched.virtual_now
}

pub(crate) fn det_sleep_milliseconds(clock_handle: i64, millis: i64) -> bool {
    let ptr = active_det_ptr();
    let here = running();
    if ptr.is_null() || here.is_null() {
        return false;
    }
    // SAFETY: `ptr` is the live `DetScheduler` on the test thread.
    let sched = unsafe { &mut *ptr };
    if sched.in_picker {
        return false;
    }
    if !sched.tracked_clocks.contains(&clock_handle) {
        sched.tracked_clocks.push(clock_handle);
    }
    if millis <= 0 {
        return true;
    }
    let wake_at = sched.virtual_now.saturating_add(millis);
    det_park_on(WaitReason::Sleep { wake_at });
    true
}

/// Entry point for `TestTasks.interleaved()`'s `parallel` fan-out.
///
/// # Safety
/// Same as [`buri_rt_host_tasks_parallel`].
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn run_interleaved_parallel(
    handle: i64,
    ptr: *const u8,
    len: u64,
    entry: StepEntry,
    state: *mut u8,
    in_stride: u64,
    out_stride: u64,
    out: *mut BuriList,
) {
    let (n, from, to) = (len as usize, in_stride as usize, out_stride as usize);
    let result = block(n, to);
    if n == 0 {
        // SAFETY: the caller promises a writable, aligned destination.
        unsafe { out.write(result) };
        return;
    }
    let steps = Steps {
        entry,
        state,
        src: ptr,
        dst: result.ptr,
        in_stride: from,
        out_stride: to,
    };

    let active = active_det_ptr();
    if !active.is_null() {
        // Nested `parallel` inside an already-running `DetTask`: spawn children on the
        // existing scheduler and park this task until its latch reaches zero.
        let here = running();
        let lineage = lineage_here();
        // SAFETY: `active` is the live `DetScheduler` on the test thread.
        unsafe {
            let sched = &mut *active;
            let latch_idx = sched.latches.len();
            sched.latches.push(n);
            sched.spawn_batch(steps, n, latch_idx, lineage);
            sched.pending_yield = Some(DetYield::SpawnAndPark { latch_idx });
            let task: &Task = &*here;
            task.why.store(WHY_PARK, Ordering::Release);
            leave(task);
            out.write(result);
        }
        return;
    }

    let cfg = tasks_interleaved_config(handle);
    let mut sched = DetScheduler::new(handle, cfg, n);
    let lineage = lineage_here();
    let first_id = sched.spawn_batch(steps, n, 0, lineage);

    set_active_det_ptr(&raw mut sched);
    struct ClearDet;
    impl Drop for ClearDet {
        fn drop(&mut self) {
            set_active_det_ptr(std::ptr::null_mut());
        }
    }
    let _clear = ClearDet;

    sched.drive_root(first_id);
    tasks_finish_interleaved(handle, sched.recorded, sched.next_task_id);
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(result) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::channel;
    use std::thread::ThreadId;
    use std::time::{Duration, Instant};

    /// The pool and the task table are one shared thing, and `cargo test` runs
    /// this module's cases on many threads at once. A case that asks "was the
    /// idle thread reused" is asking about global state, so the cases that do
    /// take this first. Nothing outside this file touches either, so it is a
    /// lock over this module and not over the crate.
    ///
    /// The **marking latch** is the one piece of global state this module
    /// shares with others, and it has a lock of its own: `memory::latch`, taken
    /// after this one by the cases that need both.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn alone() -> MutexGuard<'static, ()> {
        match ONE_AT_A_TIME.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// The reply table is global too, and the two cases below ask what the
    /// *table* did rather than only what one handle answered — which index came
    /// back, and who got it next. So they take this first, and they are the only
    /// cases in the crate that open a reply slot.
    static ONE_REPLY_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn replying_alone() -> MutexGuard<'static, ()> {
        match ONE_REPLY_AT_A_TIME.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// One `parallel` call, with the arm chosen here rather than read out of
    /// the artifact's answer.
    ///
    /// The two arms are the whole of what the exported entry decides between,
    /// so a case that is about the *walk* asks for one directly and says
    /// nothing about a global every other case can see. The one case that is
    /// about the decision drives the entry itself.
    ///
    /// # Safety
    /// `src` covers `n * in_stride` bytes and `entry` is a thunk written for
    /// these two element types.
    unsafe fn steps_of(
        src: *const u8,
        n: usize,
        entry: StepEntry,
        state: *mut u8,
        in_stride: usize,
        out_stride: usize,
        concurrent: bool,
    ) -> BuriList {
        let result = block(n, out_stride);
        let steps = Steps {
            entry,
            state,
            src,
            dst: result.ptr,
            in_stride,
            out_stride,
        };
        // SAFETY: the caller's promise, forwarded.
        unsafe {
            if concurrent {
                fan_out(steps, n);
            } else {
                in_order(steps, n);
            }
        }
        result
    }

    /// Read an `i64` answer back.
    ///
    /// # Safety
    /// `got` holds `n` `i64`s at a stride of eight.
    unsafe fn i64s(got: &BuriList, n: usize) -> Vec<i64> {
        // SAFETY: the caller's promise.
        (0..n)
            .map(|i| unsafe { got.ptr.add(i * 8).cast::<i64>().read() })
            .collect()
    }

    /// **The count of a marked block is exact under every thread at once.**
    ///
    /// The invariant the run baton used to provide, restated as the thing that
    /// replaced it. Eight threads each `incref` a marked block a thousand
    /// times; the count is one plus eight thousand or an update was lost.
    ///
    /// `increment_slowly` is what makes the *other* half of this test — the
    /// one in `a_shared_counter_survives_a_fan_out` — a wrong number rather
    /// than undefined behaviour. This half needs no such stand-in, because
    /// `buri_rt_incref`'s marked arm is a real `fetch_add` and its unmarked
    /// arm is the load-and-store the mark exists to keep two threads out of.
    /// **Running this without the mark is a data race and therefore not a
    /// test**; the red-proof is in `reports/wave8-g3.md`, taken against a tree
    /// with the marking latch forced off, where it loses updates every run.
    #[test]
    fn the_count_of_a_marked_block_is_exact_under_every_thread() {
        let _alone = alone();
        // `alone()` first, then this; `memory::latch` states the order.
        let _latch = crate::memory::latch();
        const THREADS: usize = 8;
        const ROUNDS: usize = 1000;

        crate::memory::share_now();
        let p = crate::memory::buri_rt_alloc(64);
        // SAFETY: `p` is live and was just allocated under the latch.
        let (rc, marked) = unsafe { crate::memory::count_and_mark(p) };
        assert_eq!(
            (rc, marked),
            (1, true),
            "a block allocated under the latch was not marked"
        );

        let shared = p as usize;
        thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(move || {
                    for _ in 0..ROUNDS {
                        // SAFETY: the block outlives this scope and every
                        // increment here is matched below.
                        unsafe { crate::memory::buri_rt_incref(shared as *mut u8) };
                    }
                });
            }
        });
        // SAFETY: `p` is still live — nothing decremented it.
        let (rc, _) = unsafe { crate::memory::count_and_mark(p) };
        assert_eq!(
            rc,
            1 + (THREADS * ROUNDS) as u64,
            "an increment was lost: the marked arm is not atomic",
        );

        // And back down the same way, so the block is freed exactly once.
        thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(move || {
                    for _ in 0..ROUNDS {
                        // SAFETY: one decrement per increment above, and the
                        // count is above one throughout.
                        unsafe { crate::memory::buri_rt_decref(shared as *mut u8, None) };
                    }
                });
            }
        });
        // SAFETY: `p` is still live at a count of one.
        let (rc, marked) = unsafe { crate::memory::count_and_mark(p) };
        assert_eq!((rc, marked), (1, true), "a decrement was lost");
        // Released the way generated code releases a marked block, whose last
        // decrement orders every other thread's before the free.
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_decref(p, None) };
        crate::memory::forget_values_may_cross_tasks();
    }

    /// **The latch is a property of the program**: before it, no block carries
    /// the mark; after it, every one does, and a recycled block comes back
    /// marked because it goes through `finish` like any other.
    ///
    /// This is the whole of the "err over-set" decision, asserted rather than
    /// argued: there is no per-value question, so there is no value the
    /// analysis can be wrong about.
    #[test]
    fn the_latch_marks_every_block_and_nothing_before_it() {
        let _alone = alone();
        // `alone()` first, then this; `memory::latch` states the order.
        let _latch = crate::memory::latch();
        assert!(
            !crate::memory::values_may_cross_tasks(),
            "the silent answer is the safe one"
        );

        let plain = crate::memory::buri_rt_alloc(48);
        // SAFETY: live, just allocated.
        assert!(!unsafe { crate::memory::count_and_mark(plain) }.1);

        crate::memory::share_now();
        assert!(crate::memory::values_may_cross_tasks());
        for size in [0u64, 1, 24, 48, 64, 4096] {
            let p = crate::memory::buri_rt_alloc(size);
            // SAFETY: live, just allocated.
            let (rc, marked) = unsafe { crate::memory::count_and_mark(p) };
            assert_eq!(
                (rc, marked),
                (1, true),
                "a {size}-byte block was not marked"
            );
            // SAFETY: the capacity is still the byte count it asked for, which
            // is what keeps the release glue's `cap / stride` walk honest.
            assert_eq!(unsafe { crate::memory::buri_rt_cap(p) }, size);
            // SAFETY: the only reference.
            unsafe { crate::memory::buri_rt_free(p) };
        }

        // The block freed before the latch comes back through the per-thread
        // cache, and it comes back marked.
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(plain) };
        let again = crate::memory::buri_rt_alloc(48);
        // SAFETY: live, just allocated.
        assert!(
            unsafe { crate::memory::count_and_mark(again) }.1,
            "a recycled block kept the mark it was made without",
        );
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(again) };
        crate::memory::forget_values_may_cross_tasks();
    }

    /// **A marked block is never unique**, so nothing writes through one.
    ///
    /// `buri_rt_unique_cap` is the licence for every in-place write in
    /// `list.rs` and `text.rs`, and G2 left it unforked on an argument whose
    /// premise the baton was keeping true. This is that premise closed: the
    /// same block, the same count of one, and the answer changes with the
    /// mark.
    #[test]
    fn a_marked_block_is_never_unique() {
        let _alone = alone();
        // `alone()` first, then this; `memory::latch` states the order.
        let _latch = crate::memory::latch();
        let plain = crate::memory::buri_rt_alloc(64);
        // SAFETY: live, count of one, unmarked.
        assert_eq!(
            unsafe { crate::memory::buri_rt_unique_cap(plain) },
            Some(64)
        );
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(plain) };

        crate::memory::share_now();
        let marked = crate::memory::buri_rt_alloc(64);
        // SAFETY: live, count of one, marked.
        let (rc, is_marked) = unsafe { crate::memory::count_and_mark(marked) };
        assert_eq!((rc, is_marked), (1, true));
        assert_eq!(
            // SAFETY: live payload pointer.
            unsafe { crate::memory::buri_rt_unique_cap(marked) },
            None,
            "a block two threads may reach was handed an in-place write",
        );
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(marked) };
        crate::memory::forget_values_may_cross_tasks();
    }

    #[test]
    fn a_parked_call_returns_the_right_value() {
        assert_eq!(park_on(async { "the answer" }), "the answer");
        assert_eq!(park_on(std::future::ready(7u64)) + 1, 8);
        assert_eq!(park_on(async { 41 + 1 }), 42);

        // Through the timer wheel, which is the reactor doing the waiting and
        // not the thread spinning.
        let started = Instant::now();
        let slept: u8 = park_on(async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            9
        });
        assert_eq!(slept, 9);
        assert!(
            started.elapsed() >= Duration::from_millis(25),
            "the sleep did not wait"
        );
    }

    /// A future that answers whether it was polled where a stack frame is:
    /// between its own poll's frame and `above`, an address in a caller's.
    struct OnTheStack {
        above: usize,
    }

    impl Future for OnTheStack {
        type Output = bool;
        // Out of line, so its frame is below its caller's.
        #[inline(never)]
        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<bool> {
            let here = 0u8;
            let below = std::hint::black_box(std::ptr::addr_of!(here)).addr();
            let at = std::ptr::from_ref(&*self).addr();
            Poll::Ready((below..self.above).contains(&at))
        }
    }

    /// Whether [`park_on`] polls what it waits on from the stack of the
    /// frames below this one.
    #[inline(never)]
    fn parks_on_the_stack() -> bool {
        let mark = 0u8;
        let above = std::hint::black_box(std::ptr::addr_of!(mark)).addr();
        assert!(polled_below(above), "the probe can't tell a stack");
        waits_below(above)
    }

    /// The control: the same future, polled on the stack, says so.
    #[inline(never)]
    fn polled_below(above: usize) -> bool {
        let mut here = std::pin::pin!(OnTheStack { above });
        let mut cx = Context::from_waker(Waker::noop());
        here.as_mut().poll(&mut cx) == Poll::Ready(true)
    }

    #[inline(never)]
    fn waits_below(above: usize) -> bool {
        park_on(OnTheStack { above })
    }

    /// **What a thread parks on is not on its stack.** tokio's threads keep
    /// pointers into it, a timer's entry or a `Notified`'s place in a queue,
    /// and order those accesses with locks helgrind can't see. On a stack, the
    /// next frame over it was a race to helgrind (#348): on x86_64 Valgrind
    /// counts the 128 bytes below the stack pointer as still in use, so a frame
    /// that reuses them is never new memory to it. A freed block is.
    #[test]
    fn a_future_a_thread_parks_on_is_not_on_its_stack() {
        assert!(running().is_null(), "the test thread is a task");
        assert!(!parks_on_the_stack(), "the future was on the stack");
    }

    /// [`a_future_a_thread_parks_on_is_not_on_its_stack`], for a task, whose
    /// machine stack is reused by the next task.
    #[test]
    fn a_future_a_task_parks_on_is_not_on_its_stack() {
        let _alone = alone();
        let parked = on_thread(|| {
            assert!(!running().is_null(), "the job is not a task");
            parks_on_the_stack()
        });
        assert_eq!(parked.join(), Some(false), "the future was on the stack");
    }

    /// A thread that parks does not stop another one from running.
    ///
    /// Under the baton this was the whole of the concurrency story and the
    /// test had to be careful about it: the parking thread held the baton, so
    /// the second could only run if the park gave it up. There is no baton
    /// now, and the case is kept because the *property* is still the one
    /// `park_on` exists for — a suspended thread is not a stopped process —
    /// and because a `block_on` that had somehow become blocking of anything
    /// but its own thread would fail here rather than somewhere subtler. The
    /// timeout is what turns a regression into a message instead of a hang.
    #[test]
    fn a_parked_thread_does_not_stop_the_next_one() {
        let _alone = alone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let second = on_thread(move || {
            let _ = tx.send("the second thread ran");
        });
        let arrived = park_on(async { tokio::time::timeout(Duration::from_secs(5), rx).await });
        second.join().expect("the second thread did not finish");
        let arrived = arrived.expect("the parked thread never let the second one run");
        assert_eq!(
            arrived.expect("the second thread dropped its sender"),
            "the second thread ran",
        );
    }

    /// **A burst starts one thread, and the next when that one arrives.**
    ///
    /// The pool's growth rule, on a queue nothing drains: a thread that has
    /// been started but not yet reached [`take`] is invisible to `idle`, so a
    /// rule that only compared the queue with `idle` started a thread for every
    /// push it made before the first one ran. Under load that was the whole of
    /// [`MAX_THREADS`] for a thousand tasks that park.
    #[test]
    fn a_burst_starts_one_thread_until_that_thread_arrives() {
        let mut s = Sched {
            queue: VecDeque::new(),
            idle: 0,
            threads: 0,
            starting: false,
            sleeping: 0,
            waking: 0,
        };
        for _ in 0..1000 {
            s.queue.push_back(());
            s.grow();
        }
        assert_eq!(
            s.threads, 1,
            "a burst of pushes started more than the thread already on its way"
        );

        // The thread arrives, as `take` has it, and takes a task with a backlog behind it.
        s.starting = false;
        s.queue.pop_front();
        assert!(s.grow(), "a backlog with no thread on its way started none");
        assert_eq!(s.threads, 2);
    }

    /// **An idle thread takes the next task, so a queue with one starts none.**
    ///
    /// Comparing the queue's length with `idle` started a thread for every step
    /// of a fan-out wider than the idle count: a 64-step `parallel` of trivial
    /// work ran on 64 threads.
    #[test]
    fn a_queue_with_an_idle_thread_starts_none() {
        let mut s = Sched {
            queue: VecDeque::new(),
            idle: 1,
            threads: 1,
            starting: false,
            sleeping: 0,
            waking: 0,
        };
        for _ in 0..64 {
            s.queue.push_back(());
            assert!(!s.grow(), "a push started a thread while one was idle");
        }
        assert_eq!(s.threads, 1);

        // The idle thread takes a task and blocks in it, so the backlog is now short of a thread.
        s.idle = 0;
        s.queue.pop_front();
        assert!(s.grow(), "a backlog with no idle thread started none");
    }

    /// **A batch wakes one sleeping thread, and that one wakes the next.**
    ///
    /// A broadcast per batch woke all eight here, and on trivial steps most
    /// found the queue empty when they got the lock.
    #[test]
    fn a_batch_wakes_one_thread_and_each_arrival_the_next() {
        let mut s = Sched {
            queue: VecDeque::new(),
            idle: 8,
            threads: 8,
            starting: false,
            sleeping: 8,
            waking: 0,
        };
        s.queue.extend([(); 64]);
        assert!(s.wake(), "a batch with eight threads asleep woke none");
        assert!(
            !s.wake(),
            "a second thread was woken before the first arrived"
        );

        // The woken thread arrives, as `take` has it, and pops with work left.
        s.sleeping -= 1;
        s.waking -= 1;
        s.idle -= 1;
        s.queue.pop_front();
        assert!(s.wake(), "an arrival that left work behind woke nobody");

        // Nothing left: the next arrival wakes no one.
        s.sleeping -= 1;
        s.waking -= 1;
        s.idle -= 1;
        s.queue.clear();
        assert!(!s.wake(), "an empty queue woke a thread");
    }

    /// **An idle thread that's awake takes the work**, so nothing is woken
    /// for it. A thread that has just finished a step is counted idle before
    /// it reaches the lock, and asks again after its pop.
    #[test]
    fn a_batch_wakes_nobody_while_an_idle_thread_is_awake() {
        let mut s = Sched {
            queue: VecDeque::new(),
            idle: 3,
            threads: 3,
            starting: false,
            sleeping: 2,
            waking: 0,
        };
        s.queue.extend([(); 64]);
        assert!(
            !s.wake(),
            "a thread was woken while an idle one was on its way"
        );

        // That thread pops, and the two left are asleep.
        s.idle -= 1;
        s.queue.pop_front();
        assert!(s.wake(), "a pop that left work behind woke nobody");
    }

    /// A job runs off the calling thread, and the next one starts no thread.
    ///
    /// **The assertion used to name a `ThreadId`**: the thread put its own
    /// channel back in the idle vector before signalling, so the next job
    /// landed on the very same thread. It still usually does, and the case no
    /// longer says so — a queue and a condvar hand the next task to *whichever*
    /// idle thread the kernel wakes, and which one that is was never the
    /// property. What is the property is that no thread was **started**, and
    /// that is exact: `arm` counts a finishing thread as available before its
    /// joiner is told the answer is ready, which is the same ordering the
    /// vector gave and the reason it is written that way round.
    /// **A latch wakes its waiter at the mark it's waiting for**, once, and
    /// a step that didn't finish is remembered for the end.
    #[test]
    fn a_latch_wakes_its_waiter_at_the_mark() {
        struct Count(AtomicUsize);
        impl std::task::Wake for Count {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let woken = Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&woken));
        let mut cx = Context::from_waker(&waker);
        let latch = Latch::new(10);
        let mut at_seven = std::pin::pin!(Arrived {
            latch: &latch,
            left: 7
        });
        assert!(at_seven.as_mut().poll(&mut cx).is_pending());
        latch.arrive(true);
        latch.arrive(true);
        assert_eq!(woken.0.load(Ordering::SeqCst), 0, "woken before the mark");
        latch.arrive(false);
        assert_eq!(woken.0.load(Ordering::SeqCst), 1, "not woken at the mark");
        assert!(at_seven.as_mut().poll(&mut cx).is_ready());
        latch.arrive(true);
        assert_eq!(
            woken.0.load(Ordering::SeqCst),
            1,
            "woken again with nobody waiting"
        );
        assert!(
            latch.failed.load(Ordering::SeqCst),
            "a failed step was forgotten"
        );
    }

    #[test]
    fn a_thread_runs_the_job_and_is_reused() {
        let _alone = alone();
        let here = thread::current().id();
        let first = on_thread(move || (thread::current().id(), 6 * 7))
            .join()
            .unwrap();
        assert_eq!(first.1, 42);
        assert_ne!(first.0, here, "the job ran on the calling thread");

        let before = threads();
        let second = on_thread(move || thread::current().id()).join().unwrap();
        assert_ne!(second, here, "the second job ran on the calling thread");
        assert_eq!(
            threads(),
            before,
            "a thread was started for a job an idle one could take"
        );
    }

    /// Four jobs that wait, all of them answering.
    ///
    /// **`four_threads_all_answer` until B9**, and the rename is the slice:
    /// that case asserted `threads() >= 4`, because four jobs in flight *were*
    /// four threads and anything less would have meant one job waiting for
    /// another. Four waiting tasks are now four saved stack pointers and no
    /// particular number of threads, so the assertion turned round — a task
    /// that waits must not cost a thread, and four of them must not start
    /// more than four.
    #[test]
    fn four_jobs_that_wait_all_answer() {
        let _alone = alone();
        let before = threads();
        let jobs: Vec<_> = (0..4u8)
            .map(|n| {
                on_thread(move || {
                    park_on(async {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    });
                    n
                })
            })
            .collect();
        let mut answers: Vec<u8> = jobs.into_iter().map(|j| j.join().unwrap()).collect();
        answers.sort_unstable();
        assert_eq!(answers, [0, 1, 2, 3]);
        assert!(
            threads() - before <= 4,
            "four jobs that wait started {} threads",
            threads() - before,
        );
    }

    /// **A waker that wakes a task from a thread the runtime didn't start,
    /// while the task is still being polled, is a wake and nothing else.**
    ///
    /// A tokio timer firing during the poll that registered it is this case:
    /// the waker reaches the waking thread through a channel helgrind can't
    /// see, finds the task running, and drops its count there. The waking
    /// thread is started before the task is made, so nothing but the waker
    /// orders the two. The poll waits for the wake, so it lands mid-poll every
    /// time.
    #[test]
    fn a_task_woken_mid_poll_from_a_foreign_thread_answers() {
        let _alone = alone();
        let (wakers, waker_rx) = channel::<Waker>();
        let (woken_tx, woken) = channel::<()>();
        let waking = thread::spawn(move || {
            let waker = waker_rx.recv().expect("no waker arrived");
            waker.wake();
            woken_tx.send(()).expect("the task stopped listening");
        });
        let job = on_thread(move || {
            let mut sent = false;
            park_on(std::future::poll_fn(move |cx| {
                if sent {
                    return Poll::Ready(5u8);
                }
                sent = true;
                wakers
                    .send(cx.waker().clone())
                    .expect("the waking thread is gone");
                woken.recv().expect("the waking thread never woke the task");
                Poll::Pending
            }))
        });
        assert_eq!(job.join(), Some(5));
        waking.join().expect("the waking thread panicked");
    }

    #[test]
    fn a_task_handle_names_a_position_and_is_tombstoned() {
        let _alone = alone();
        let (tx, rx) = channel();
        let handle = task_start(move || {
            let _ = tx.send("ran");
        });
        assert!(handle >= 0);
        assert_eq!(rx.recv().unwrap(), "ran");

        assert!(task_join(handle), "the task did not join");
        assert!(!task_is_live(handle), "a joined task is still live");
        assert!(
            !task_join(handle),
            "a second join answered as if it had work to wait for"
        );

        // A handle that names nothing is inert rather than fatal.
        assert!(!task_join(9_999));
        assert!(!task_join(-1));
        assert!(!task_is_live(9_999));

        // Positions, and a tombstone is not reused.
        let a = task_start(|| {});
        let b = task_start(|| {});
        assert_ne!(a, b);
        assert!(task_join(a) && task_join(b));
    }

    /// A task runs **beside** the thread that started it, which is what
    /// `a_task_runs_as_a_thread_and_gives_the_baton_back` became: the task
    /// used to take the run baton first, so it could not start until its
    /// starter had suspended.
    ///
    /// Asserted by having the task wait for a signal the starter only sends
    /// *after* `task_start` has returned. Under the baton this deadlocked;
    /// there is no ordering here that can pass by accident, and a regression
    /// is the five-second timeout rather than a hung suite.
    #[test]
    fn a_task_runs_beside_the_thread_that_started_it() {
        let _alone = alone();
        let (go, wait) = channel::<()>();
        let (done, ran) = channel::<&'static str>();
        let handle = task_start(move || {
            wait.recv()
                .expect("the starter dropped its sender before the task ran");
            let _ = done.send("beside");
        });
        // The task is already running and is blocked on `wait`, which it could
        // not be if starting it had waited for this thread to suspend.
        go.send(()).expect("the task was not running to receive it");
        assert_eq!(
            ran.recv_timeout(Duration::from_secs(5))
                .expect("the task never ran"),
            "beside",
        );
        assert!(task_join(handle));
    }

    /// The number is a decision (§3) rather than a default, so it is asserted
    /// where a reader looking for it will find it.
    #[test]
    fn a_thread_stack_is_the_stated_size() {
        assert_eq!(THREAD_STACK_BYTES, 512 * 1024);
    }

    /// A scheduler thread runs with `PSTATE.DIT` set, which keeps an M3's
    /// pointer prefetcher off. A plain thread starts with it clear, so the bit
    /// has to be set on each one. A CPU without FEAT_DIT can't read the bit,
    /// and its scheduler threads must still run.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn a_scheduler_thread_runs_with_dit_set() {
        let _alone = alone();
        if !crate::host::has_dit() {
            assert_eq!(on_thread(|| 6 * 7).join().unwrap(), 42);
            return;
        }
        assert!(
            !thread::spawn(crate::host::dit_is_set).join().unwrap(),
            "a new thread started with DIT set"
        );
        assert!(
            on_thread(crate::host::dit_is_set).join().unwrap(),
            "a scheduler thread ran with DIT clear"
        );
    }

    /// `Clock.sleepMilliseconds` still waits and still answers nothing, having gone
    /// through the timer wheel instead of `thread::sleep`.
    #[test]
    fn the_sleep_intrinsic_still_sleeps() {
        let started = Instant::now();
        crate::buri_rt_host_clock_sleep_milliseconds(30);
        assert!(started.elapsed() >= Duration::from_millis(25));

        // A duration that is not positive returns at once, exactly as before.
        // A second is a very loose bound and it is the right one: the failure
        // this guards against is the `milliseconds > 0` test going away, and then
        // `-5` widens to a `u64` of eighteen quintillion milliseconds and the
        // process never comes back. A tight bound would buy nothing and would
        // fail on a loaded machine.
        let started = Instant::now();
        crate::buri_rt_host_clock_sleep_milliseconds(0);
        crate::buri_rt_host_clock_sleep_milliseconds(-5);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// `parallel` over four elements: every step run, once, in index order,
    /// told where it is, at the two strides it was given.
    ///
    /// The thunk is written by hand rather than generated, for the reason
    /// `list.rs`'s twin test gives: what an entry does with the index and the
    /// three pointers is a backend's business, and what this file promises is
    /// the walk.
    #[test]
    fn every_task_runs_once_in_index_order() {
        // This case drives the exported entry, which reads the artifact's
        // answer about its own frames — a global, so one case at a time.
        let _alone = alone();
        /// `(calls, indices seen)`. Written through `state`, which the runtime
        /// hands back untouched.
        struct Seen {
            calls: i64,
            order: Vec<u64>,
        }
        unsafe extern "C" fn step(state: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            // SAFETY: the test hands a live `Seen`, an `i64` source element and
            // an `i64` destination slot.
            unsafe {
                let seen = &mut *state.cast::<Seen>();
                seen.calls += 1;
                seen.order.push(index);
                out.cast::<i64>()
                    .write(arg.cast::<i64>().read() * 10 + index as i64);
            }
        }
        let src: [i64; 4] = [1, 2, 3, 4];
        let mut seen = Seen {
            calls: 0,
            order: Vec::new(),
        };
        let mut got = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // SAFETY: `src` covers four `i64`s and both out-pointers are live.
        unsafe {
            buri_rt_host_tasks_parallel(
                src.as_ptr().cast(),
                4,
                step,
                (&raw mut seen).cast(),
                8,
                8,
                &raw mut got,
            );
        }
        assert_eq!(seen.calls, 4, "one step per item, and no more");
        assert_eq!(seen.order, vec![0, 1, 2, 3], "the index is the item's own");
        assert_eq!(got.len, 4);
        // SAFETY: four `i64`s were written there, at the stride asked for.
        let answers: Vec<i64> = (0..4)
            .map(|i| unsafe { got.ptr.add(i * 8).cast::<i64>().read() })
            .collect();
        // Results in the *items'* order, which is what the effect promises and
        // what a fan-out has to keep.
        assert_eq!(answers, vec![10, 21, 32, 43]);
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
    }

    /// The two strides are different, and both are honoured: an `i64` source
    /// read at eight, an `i32` answer written at four.
    #[test]
    fn the_two_strides_are_the_two_element_types() {
        // This case drives the exported entry, which reads the artifact's
        // answer about its own frames — a global, so one case at a time.
        let _alone = alone();
        unsafe extern "C" fn narrow(_: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            // SAFETY: an `i64` in, an `i32` out.
            unsafe {
                out.cast::<i32>()
                    .write((arg.cast::<i64>().read() + index as i64) as i32)
            }
        }
        let src: [i64; 3] = [100, 200, 300];
        let mut got = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // SAFETY: `src` covers three `i64`s and `got` is a live local.
        unsafe {
            buri_rt_host_tasks_parallel(
                src.as_ptr().cast(),
                3,
                narrow,
                std::ptr::null_mut(),
                8,
                4,
                &raw mut got,
            );
        }
        assert_eq!(got.len, 3);
        // SAFETY: three `i32`s were written there.
        let answers: Vec<i32> = (0..3)
            .map(|i| unsafe { got.ptr.add(i * 4).cast::<i32>().read() })
            .collect();
        assert_eq!(answers, vec![100, 201, 302]);
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
    }

    /// An empty list starts no task and allocates nothing — which is what
    /// keeps `parallel(ctx, [], f)` free rather than a null dereference.
    #[test]
    fn no_items_is_no_tasks() {
        // This case drives the exported entry, which reads the artifact's
        // answer about its own frames — a global, so one case at a time.
        let _alone = alone();
        #[expect(
            clippy::unreachable,
            reason = "the case fails if the runtime ever calls it"
        )]
        unsafe extern "C" fn never(_: *mut u8, _: u64, _: *const u8, _: *mut u8) {
            unreachable!("a task ran on an empty list");
        }
        let mut got = BuriList {
            ptr: std::ptr::null_mut(),
            len: 9,
        };
        // SAFETY: the source is empty, so the pointer is never read.
        unsafe {
            buri_rt_host_tasks_parallel(
                std::ptr::null(),
                0,
                never,
                std::ptr::null_mut(),
                8,
                8,
                &raw mut got,
            );
        }
        assert_eq!(got.len, 0);
        assert!(got.ptr.is_null(), "an empty list allocates nothing");
    }

    /// A step that is itself a call site. `parallel` inside `parallel` is the
    /// shape a nested fan-out takes, and today it is a loop inside a loop —
    /// the assertion is that the inner walk does not disturb the outer one's
    /// index or its destination.
    #[test]
    fn a_task_may_itself_run_tasks() {
        // This case drives the exported entry, which reads the artifact's
        // answer about its own frames — a global, so one case at a time.
        let _alone = alone();
        unsafe extern "C" fn inner(_: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            // SAFETY: an `i64` in and an `i64` out.
            unsafe {
                out.cast::<i64>()
                    .write(arg.cast::<i64>().read() + index as i64)
            }
        }
        unsafe extern "C" fn outer(_: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            let src: [i64; 3] = [10, 20, 30];
            let mut nested = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: `src` is live for the length of this call.
            unsafe {
                buri_rt_host_tasks_parallel(
                    src.as_ptr().cast(),
                    3,
                    inner,
                    std::ptr::null_mut(),
                    8,
                    8,
                    &raw mut nested,
                );
            }
            // SAFETY: three `i64`s were just written there, and the block is
            // this call's to free.
            let sum: i64 = (0..3)
                .map(|i| unsafe { nested.ptr.add(i * 8).cast::<i64>().read() })
                .sum();
            // SAFETY: the only reference.
            unsafe { crate::memory::buri_rt_free(nested.ptr) };
            // SAFETY: an `i64` in and an `i64` out.
            unsafe {
                out.cast::<i64>()
                    .write(sum + arg.cast::<i64>().read() + index as i64)
            }
        }
        let src: [i64; 2] = [1000, 2000];
        let mut got = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // SAFETY: `src` covers two `i64`s and `got` is a live local.
        unsafe {
            buri_rt_host_tasks_parallel(
                src.as_ptr().cast(),
                2,
                outer,
                std::ptr::null_mut(),
                8,
                8,
                &raw mut got,
            );
        }
        // The inner walk answers 10 + 21 + 32 = 63 every time.
        // SAFETY: two `i64`s were written there.
        let answers: Vec<i64> = (0..2)
            .map(|i| unsafe { got.ptr.add(i * 8).cast::<i64>().read() })
            .collect();
        assert_eq!(answers, vec![1063, 2064]);
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
    }

    // -----------------------------------------------------------------------
    // The fan-out
    // -----------------------------------------------------------------------

    /// **Two tasks that wait, wait at the same time.** The slice's whole point.
    ///
    /// Asked as a **rendezvous** and not as a stopwatch. Each step says it has
    /// arrived and then waits for the other one, so an answer with nobody
    /// giving up is two tasks that were in flight together — a pair that ran
    /// one after another could not produce it, because the first would be
    /// waiting for a step that has not started.
    ///
    /// The wait goes through [`park_on`], which is the door
    /// `Clock::sleepMilliseconds` waits at (`host.rs`), so what overlaps here is two
    /// *parked* tasks and not two blocked threads. That is B9's sentence about
    /// this case, now asserted rather than implied: what two waiting steps cost
    /// is two saved stacks, so a test that insisted on two threads would be
    /// testing the old price.
    ///
    /// **It used to be a clock**: two 100 ms sleeps under a 190 ms bound. That
    /// bound is a statement about the machine, and the machine can always be
    /// slower than it — it failed in a container held to a core and a half with
    /// the rest of the suite running, where the sleeps did overlap and the
    /// scheduling around them took the other 90 ms. The only clock left is a
    /// **liveness** bound on how long a side waits before giving up, which a
    /// loaded machine makes late rather than wrong.
    ///
    /// **The canary is the second half.** Without it this would pass on a
    /// runtime that ran the two steps one at a time and answered anyway, so the
    /// same steps go through `in_order` and exactly one of them must fail to
    /// meet. Its bound is short and the shortness cannot change its answer: a
    /// step that only runs after this one returns has not arrived yet, however
    /// long this one waits. The concurrent arm's bound is generous for the
    /// opposite reason — there the wait ends when the other task arrives, so
    /// the number is headroom and nothing else.
    ///
    /// D4's acceptance case, and the sibling of
    /// `the_steps_of_one_fan_out_compute_at_the_same_time`: that one is the
    /// same question for steps that **compute**, where the wait is a spin
    /// because a computing step never leaves its thread.
    #[test]
    fn two_tasks_that_wait_overlap() {
        // The fan-out draws on the thread pool, which every other case
        // that reads it takes this lock for.
        let _alone = alone();
        const BOTH: usize = 2;
        /// Headroom for a machine to start the second task, spent only when
        /// there is no second task to start.
        const TOGETHER: Duration = Duration::from_secs(10);
        /// Paid in full by the canary, whose answer no bound can change.
        const APART: Duration = Duration::from_millis(100);

        struct Meeting {
            /// How many steps have said they are here.
            arrived: AtomicUsize,
            /// How many stopped waiting for the other one.
            gave_up: AtomicUsize,
            /// How long a step waits before it does.
            within: Duration,
        }

        unsafe extern "C" fn meet(state: *mut u8, index: u64, _: *const u8, out: *mut u8) {
            // SAFETY: the test hands a live `Meeting` and an `i64` slot.
            let meeting = unsafe { &*state.cast::<Meeting>() };
            meeting.arrived.fetch_add(1, Ordering::SeqCst);
            // The sleep is built inside the future rather than handed to
            // `park_on` ready-made, for `host.rs`'s reason: a `tokio` timer
            // registers where it is constructed, and this thread is in no
            // runtime context until `park_on` enters one.
            let met = park_on(async {
                let deadline = Instant::now() + meeting.within;
                while meeting.arrived.load(Ordering::SeqCst) < BOTH {
                    if Instant::now() >= deadline {
                        return false;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                true
            });
            if !met {
                meeting.gave_up.fetch_add(1, Ordering::SeqCst);
            }
            // SAFETY: an `i64` slot of the answer.
            unsafe { out.cast::<i64>().write(index as i64) }
        }

        fn meeting(within: Duration) -> Meeting {
            Meeting {
                arrived: AtomicUsize::new(0),
                gave_up: AtomicUsize::new(0),
                within,
            }
        }

        let src: [i64; BOTH] = [0, 0];

        // Together: both arrive, neither gives up.
        let together = meeting(TOGETHER);
        // SAFETY: two `i64`s in, two out, and `together` outlives the call.
        let got = unsafe {
            steps_of(
                src.as_ptr().cast(),
                BOTH,
                meet,
                (&raw const together).cast_mut().cast(),
                8,
                8,
                true,
            )
        };
        // SAFETY: two `i64`s were written there.
        let answers = unsafe { i64s(&got, BOTH) };
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
        assert_eq!(answers, vec![0, 1], "the items' order");
        assert_eq!(
            together.gave_up.load(Ordering::SeqCst),
            0,
            "a step waited {TOGETHER:?} for the other one and it never came: two tasks that wait \
             are being run one after another",
        );

        // Apart: the same steps in order, where the first cannot be met.
        let apart = meeting(APART);
        // SAFETY: two `i64`s in, two out, and `apart` outlives the call.
        let got = unsafe {
            steps_of(
                src.as_ptr().cast(),
                BOTH,
                meet,
                (&raw const apart).cast_mut().cast(),
                8,
                8,
                false,
            )
        };
        // SAFETY: two `i64`s were written there.
        let answers = unsafe { i64s(&got, BOTH) };
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
        assert_eq!(answers, vec![0, 1], "the items' order");
        assert_eq!(
            apart.gave_up.load(Ordering::SeqCst),
            1,
            "the same two steps run one after another and somebody was still met, so the \
             rendezvous above is not what proved they overlapped",
        );
    }

    /// The answer is in the **items'** order even when the work is not.
    ///
    /// The steps finish backwards, and they do it **by agreement rather than by
    /// a clock**: each one waits until every step after it has finished before
    /// it finishes itself, so index 3 goes first and index 0 goes last on any
    /// machine. It used to be four sleeps — 80, 60, 40 and 20 ms — which asked
    /// a loaded scheduler to keep four tasks 20 ms apart, and that is the bet
    /// `two_tasks_that_wait_overlap` used to make beside it and lost.
    ///
    /// Both halves are still here. That completion really was out of order, so
    /// the ordering claim is tested rather than accidentally satisfied; and
    /// that the `[B]` is in index order anyway. `gave_up` is the third: it says
    /// the chain was kept, so a runtime that ran the steps one at a time — and
    /// could therefore not arrange any completion order at all — is a sentence
    /// here rather than a hung suite.
    ///
    /// The wait is [`park_on`]'s, so a step holds no thread while it waits for
    /// the one after it, and four steps that all wait need four threads no
    /// more than two do.
    #[test]
    fn a_fan_out_answers_in_the_items_order() {
        // The fan-out draws on the thread pool, which every other case
        // that reads it takes this lock for.
        let _alone = alone();
        const STEPS: usize = 4;
        /// Liveness only: the wait ends when the step after this one finishes.
        const WITHIN: Duration = Duration::from_secs(10);

        /// The indices in the order their steps *finished*, and the chain that
        /// decides that order.
        struct Backwards {
            seen: Mutex<Vec<u64>>,
            finished: AtomicUsize,
            gave_up: AtomicUsize,
        }
        unsafe extern "C" fn backwards(state: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            // SAFETY: the test hands a live `Backwards`, an `i64` element and
            // an `i64` slot.
            let chain = unsafe { &*state.cast::<Backwards>() };
            // How many steps finish before this one: every later index, so the
            // last step waits for nobody and the first waits for all of them.
            let after_me = STEPS - 1 - index as usize;
            // Through `park_on` and its timer, the way `Clock::sleepMilliseconds`
            // waits, so a step that is waiting is parked rather than sitting on
            // a thread. The sleep is built inside the future for `host.rs`'s
            // reason: a `tokio` timer registers where it is constructed.
            let kept = park_on(async {
                let deadline = Instant::now() + WITHIN;
                while chain.finished.load(Ordering::SeqCst) < after_me {
                    // A step that has already given up is one whose turn will
                    // never come, so the rest stop waiting for it: one failure
                    // costs one timeout instead of one each.
                    if Instant::now() >= deadline || chain.gave_up.load(Ordering::SeqCst) > 0 {
                        return false;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                true
            });
            if !kept {
                chain.gave_up.fetch_add(1, Ordering::SeqCst);
            }
            // Recorded before the count is raised, so the step waiting on this
            // one cannot record itself first.
            match chain.seen.lock() {
                Ok(mut seen) => seen.push(index),
                Err(poisoned) => poisoned.into_inner().push(index),
            }
            chain.finished.fetch_add(1, Ordering::SeqCst);
            // SAFETY: an `i64` element and an `i64` slot of the answer.
            unsafe {
                out.cast::<i64>()
                    .write(arg.cast::<i64>().read() * 10 + index as i64)
            }
        }
        let src: [i64; STEPS] = [1, 2, 3, 4];
        let chain = Backwards {
            seen: Mutex::new(Vec::new()),
            finished: AtomicUsize::new(0),
            gave_up: AtomicUsize::new(0),
        };
        // SAFETY: four `i64`s in, four out, and `chain` outlives the call.
        let got = unsafe {
            steps_of(
                src.as_ptr().cast(),
                STEPS,
                backwards,
                (&raw const chain).cast_mut().cast(),
                8,
                8,
                true,
            )
        };
        // SAFETY: four `i64`s were written there.
        let answers = unsafe { i64s(&got, STEPS) };
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
        assert_eq!(answers, vec![10, 21, 32, 43], "the items' order");
        assert_eq!(
            chain.gave_up.load(Ordering::SeqCst),
            0,
            "a step waited {WITHIN:?} for the one after it and it never finished: the four are \
             not in flight together, so the completion order below is not the one this case \
             arranged",
        );
        let seen = match chain.seen.lock() {
            Ok(seen) => seen.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        assert_eq!(
            seen,
            vec![3, 2, 1, 0],
            "the work did not finish out of order"
        );
    }

    /// **Two steps that compute run at the same time.** The case the baton
    /// made impossible, and the one sentence of behaviour G3 changes here.
    ///
    /// Each step spins on a shared counter until every other step has arrived,
    /// then leaves. Under the baton the first step would spin for ever, because
    /// the second cannot enter Buri code until the first has left — so this is
    /// a test that could not have been written before this slice and cannot
    /// pass by accident after it. The timeout is what makes a regression a
    /// message instead of a hung suite.
    #[test]
    fn the_steps_of_one_fan_out_compute_at_the_same_time() {
        let _alone = alone();
        const STEPS: usize = 4;
        struct Rendezvous {
            arrived: AtomicUsize,
            gave_up: AtomicUsize,
        }
        unsafe extern "C" fn meet(state: *mut u8, index: u64, _: *const u8, out: *mut u8) {
            // SAFETY: the test hands a live `Rendezvous` and an `i64` slot.
            unsafe {
                let r = &*state.cast::<Rendezvous>();
                r.arrived.fetch_add(1, Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(10);
                while r.arrived.load(Ordering::SeqCst) < STEPS {
                    if Instant::now() > deadline {
                        r.gave_up.fetch_add(1, Ordering::SeqCst);
                        break;
                    }
                    thread::yield_now();
                }
                out.cast::<i64>().write(index as i64);
            }
        }
        let r = Rendezvous {
            arrived: AtomicUsize::new(0),
            gave_up: AtomicUsize::new(0),
        };
        let src = [0i64; STEPS];
        // SAFETY: `STEPS` `i64`s in and out, and `r` outlives the call.
        let got = unsafe {
            steps_of(
                src.as_ptr().cast(),
                STEPS,
                meet,
                (&raw const r).cast_mut().cast(),
                8,
                8,
                true,
            )
        };
        // SAFETY: `STEPS` `i64`s were written there.
        let answers = unsafe { i64s(&got, STEPS) };
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
        assert_eq!(
            answers,
            (0..STEPS as i64).collect::<Vec<i64>>(),
            "the items' order"
        );
        assert_eq!(
            r.gave_up.load(Ordering::SeqCst),
            0,
            "a step waited ten seconds for another one: the steps are still serialised",
        );
    }

    /// **A block every step of one fan-out counts keeps an exact count.**
    ///
    /// The `Tasks.parallel`-shaped version of
    /// `the_count_of_a_marked_block_is_exact_under_every_thread`: this one
    /// goes through the real scheduler rather than through `thread::scope`, so
    /// what it tests is that the fan-out only ever hands threads *marked*
    /// blocks. Two hundred steps each take and give back a reference to one
    /// block; the count at the end is one, or the fan-out ran on something the
    /// latch had not marked.
    ///
    /// It also counts overlaps outright, which is the assertion that inverted
    /// in this slice: `the_baton_admits_one_step_at_a_time` asserted **zero**
    /// overlaps, and the whole of what the baton bought was that zero. The
    /// number now expected is "more than none", and the count under it is
    /// still exact — which is the trade the mark makes and this case states.
    #[test]
    fn a_shared_counter_survives_a_fan_out() {
        let _alone = alone();
        // `alone()` first, then this; `memory::latch` states the order.
        let _latch = crate::memory::latch();
        const STEPS: usize = 200;
        struct Shared {
            block: usize,
            inside: AtomicUsize,
            entered: AtomicUsize,
            overlaps: AtomicUsize,
        }
        unsafe extern "C" fn touch(state: *mut u8, index: u64, _: *const u8, out: *mut u8) {
            // SAFETY: the test hands a live `Shared`, a live block and a slot.
            unsafe {
                let shared = &*state.cast::<Shared>();
                if shared.inside.fetch_add(1, Ordering::SeqCst) != 0 {
                    shared.overlaps.fetch_add(1, Ordering::SeqCst);
                }
                // The first step in stays in until a second has come in
                // beside it, however long that takes. The caller may run every
                // step itself, and two hundred short steps could all finish on
                // one thread before another got a core; holding the first one
                // here leaves the rest queued, and the pool hands them to
                // another thread, so the overlap is certain rather than likely.
                shared.entered.fetch_add(1, Ordering::SeqCst);
                while shared.entered.load(Ordering::SeqCst) < 2 {
                    thread::yield_now();
                }
                let p = shared.block as *mut u8;
                for _ in 0..50 {
                    crate::memory::buri_rt_incref(p);
                }
                thread::yield_now();
                for _ in 0..50 {
                    crate::memory::buri_rt_decref(p, None);
                }
                shared.inside.fetch_sub(1, Ordering::SeqCst);
                out.cast::<i64>().write(index as i64);
            }
        }

        crate::memory::share_now();
        let p = crate::memory::buri_rt_alloc(32);
        // SAFETY: live, just allocated under the latch.
        assert_eq!(unsafe { crate::memory::count_and_mark(p) }, (1, true));
        let shared = Shared {
            block: p as usize,
            inside: AtomicUsize::new(0),
            entered: AtomicUsize::new(0),
            overlaps: AtomicUsize::new(0),
        };
        let src = vec![0i64; STEPS];
        // SAFETY: `STEPS` `i64`s in and out; `shared` and the block outlive it.
        let got = unsafe {
            steps_of(
                src.as_ptr().cast(),
                STEPS,
                touch,
                (&raw const shared).cast_mut().cast(),
                8,
                8,
                true,
            )
        };
        // SAFETY: `STEPS` `i64`s were written there.
        let answers = unsafe { i64s(&got, STEPS) };
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
        assert_eq!(
            answers,
            (0..STEPS as i64).collect::<Vec<i64>>(),
            "the items' order"
        );
        // SAFETY: `p` is still live at whatever the counts left it.
        let (rc, marked) = unsafe { crate::memory::count_and_mark(p) };
        assert_eq!(
            (rc, marked),
            (1, true),
            "the count did not come back to one: a reference operation was lost",
        );
        assert!(
            shared.overlaps.load(Ordering::SeqCst) > 0,
            "no two steps were ever in Buri code together, so this proved nothing",
        );
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(p) };
        crate::memory::forget_values_may_cross_tasks();
    }

    /// More items than may be in flight: the window slides, and every step
    /// still runs exactly once into its own slot.
    ///
    /// [`IN_FLIGHT`] bounds threads and not the answer, and this is where that
    /// is said out loud — the list is deliberately longer than it.
    #[test]
    fn a_list_longer_than_the_window_still_answers_every_item() {
        // The fan-out draws on the thread pool, which every other case
        // that reads it takes this lock for.
        let _alone = alone();
        unsafe extern "C" fn triple(_: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            // SAFETY: an `i64` in and an `i64` out.
            unsafe {
                out.cast::<i64>()
                    .write(arg.cast::<i64>().read() * 2 + index as i64)
            }
        }
        let n = IN_FLIGHT * 2 + 3;
        assert!(
            n > IN_FLIGHT,
            "the case is only a case while the list outruns the window"
        );
        let src: Vec<i64> = (0..n as i64).collect();
        // SAFETY: `n` `i64`s in and out.
        let got = unsafe {
            steps_of(
                src.as_ptr().cast(),
                n,
                triple,
                std::ptr::null_mut(),
                8,
                8,
                true,
            )
        };
        // SAFETY: `n` `i64`s were written there.
        let answers = unsafe { i64s(&got, n) };
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
        assert_eq!(answers, (0..n as i64).map(|i| i * 3).collect::<Vec<i64>>());
    }

    /// **Fan-outs queued in batches answer every item under load**: four
    /// callers at once, every core already busy, steps that park and wake
    /// themselves, and lists from one item to past the window. A batch that
    /// lost a wake-up hangs here; one that lost a task leaves a wrong slot.
    #[test]
    fn batched_fan_outs_answer_every_item_on_a_loaded_machine() {
        let _alone = alone();
        /// Pending once, waking itself, then ready: a park and a re-queue.
        struct YieldOnce(bool);
        impl Future for YieldOnce {
            type Output = ();
            fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
                if self.0 {
                    return Poll::Ready(());
                }
                self.0 = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
        unsafe extern "C" fn step(_: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            if index.is_multiple_of(3) {
                park_on(YieldOnce(false));
            }
            // SAFETY: an `i64` in and an `i64` out.
            unsafe {
                out.cast::<i64>()
                    .write(arg.cast::<i64>().read() * 2 + index as i64)
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        // The hogs poll it with plain loads, which helgrind doesn't order.
        valgrind::atomic(&*stop);
        let cores = thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
        let hogs: Vec<_> = (0..cores * 2)
            .map(|_| {
                let stop = Arc::clone(&stop);
                thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        std::hint::spin_loop();
                    }
                })
            })
            .collect();
        let callers: Vec<_> = (0..4)
            .map(|caller| {
                thread::spawn(move || {
                    for round in 0..40 {
                        let n = match round % 4 {
                            0 => 1,
                            1 => 7,
                            2 => 64 + caller,
                            _ => {
                                if round == 3 {
                                    IN_FLIGHT * 2 + 1
                                } else {
                                    200
                                }
                            }
                        };
                        let src: Vec<i64> = (0..n as i64).collect();
                        // SAFETY: `n` `i64`s in and out.
                        let got = unsafe {
                            steps_of(
                                src.as_ptr().cast(),
                                n,
                                step,
                                std::ptr::null_mut(),
                                8,
                                8,
                                true,
                            )
                        };
                        // SAFETY: `n` `i64`s were written there.
                        let answers = unsafe { i64s(&got, n) };
                        // SAFETY: the only reference.
                        unsafe { crate::memory::buri_rt_free(got.ptr) };
                        assert_eq!(answers, (0..n as i64).map(|i| i * 3).collect::<Vec<i64>>());
                    }
                })
            })
            .collect();
        let outcomes: Vec<_> = callers.into_iter().map(thread::JoinHandle::join).collect();
        stop.store(true, Ordering::Relaxed);
        for hog in hogs {
            hog.join().unwrap();
        }
        assert!(
            outcomes.iter().all(Result::is_ok),
            "a caller's fan-out answered wrongly"
        );
    }

    /// **Steps that block, more of them than cores, still all run at once.**
    /// The pool starts threads only when none is idle, so this is the case
    /// that rule must still cover: every thread taken by a step that waits
    /// for all the others, with more queued. Each step waits on a barrier, a
    /// blocking wait that holds its thread.
    #[test]
    fn blocking_steps_wider_than_the_machine_all_meet_on_a_loaded_machine() {
        let _alone = alone();
        let cores = thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
        let n = cores * 2 + 3;
        let barrier = std::sync::Barrier::new(n);
        unsafe extern "C" fn meet(state: *mut u8, index: u64, _: *const u8, out: *mut u8) {
            // SAFETY: `state` is the barrier, which outlives the fan-out.
            let barrier = unsafe { &*state.cast::<std::sync::Barrier>() };
            barrier.wait();
            // SAFETY: an `i64` out.
            unsafe { out.cast::<i64>().write(index as i64) }
        }
        let src = vec![0i64; n];
        for _ in 0..3 {
            // SAFETY: `n` `i64`s in and out, and the barrier outlives the call.
            let got = unsafe {
                steps_of(
                    src.as_ptr().cast(),
                    n,
                    meet,
                    (&raw const barrier).cast_mut().cast(),
                    8,
                    8,
                    true,
                )
            };
            // SAFETY: `n` `i64`s were written there.
            let answers = unsafe { i64s(&got, n) };
            // SAFETY: the only reference.
            unsafe { crate::memory::buri_rt_free(got.ptr) };
            assert_eq!(answers, (0..n as i64).collect::<Vec<i64>>());
        }
    }

    /// **A fan-out whose steps hold every thread doesn't starve the next
    /// one.** The first caller's steps block until the second caller's
    /// fan-out has finished, so the second must get threads while the first
    /// holds all it has. A pool that only reused its idle threads would hang.
    #[test]
    fn a_fan_out_holding_every_thread_does_not_starve_the_next_one() {
        let _alone = alone();
        let released = Arc::new(AtomicBool::new(false));
        // The steps poll it with plain loads, and on arm64 its `SeqCst` store
        // is a plain store too, which helgrind doesn't order.
        valgrind::atomic(&*released);
        unsafe extern "C" fn hold(state: *mut u8, index: u64, _: *const u8, out: *mut u8) {
            // SAFETY: `state` is the flag, which outlives the call.
            let released = unsafe { &*state.cast::<AtomicBool>() };
            // A blocking wait: the thread stays taken.
            while !released.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(1));
            }
            // SAFETY: an `i64` out.
            unsafe { out.cast::<i64>().write(index as i64) }
        }
        unsafe extern "C" fn double(_: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            // SAFETY: an `i64` in and an `i64` out.
            unsafe {
                out.cast::<i64>()
                    .write(arg.cast::<i64>().read() * 2 + index as i64)
            }
        }
        let first = {
            let released = Arc::clone(&released);
            thread::spawn(move || {
                let n = 64;
                let src = vec![0i64; n];
                let state = Arc::as_ptr(&released).cast_mut().cast::<u8>();
                // SAFETY: `n` `i64`s in and out; the flag outlives the call.
                let got = unsafe { steps_of(src.as_ptr().cast(), n, hold, state, 8, 8, true) };
                // SAFETY: as above.
                let answers = unsafe { i64s(&got, n) };
                // SAFETY: the only reference.
                unsafe { crate::memory::buri_rt_free(got.ptr) };
                answers
            })
        };
        // Give the first fan-out time to take its threads.
        thread::sleep(Duration::from_millis(20));
        let n = 16;
        let src: Vec<i64> = (0..n as i64).collect();
        // SAFETY: `n` `i64`s in and out.
        let got = unsafe {
            steps_of(
                src.as_ptr().cast(),
                n,
                double,
                std::ptr::null_mut(),
                8,
                8,
                true,
            )
        };
        // SAFETY: as above.
        let answers = unsafe { i64s(&got, n) };
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
        assert_eq!(answers, (0..n as i64).map(|i| i * 3).collect::<Vec<i64>>());
        released.store(true, Ordering::SeqCst);
        assert_eq!(first.join().unwrap(), (0..64).collect::<Vec<i64>>());
    }

    /// A step that is itself a fan-out.
    ///
    /// `a_nested_fan_out_gives_the_baton_up_first` under the baton, where the
    /// giving-up was the point: a thread's body began by taking the baton, so
    /// a nested call that kept it would have been a caller waiting for work
    /// that was waiting for the caller. With no baton the nesting is only
    /// nesting, and the case is kept for the property it always also had —
    /// that a fan-out from a thread answers the same numbers a fan-out from
    /// the process thread does, and leaves the pool usable. `Handoff::join`
    /// has no timeout, so a failure here is still the suite stopping rather
    /// than a message.
    #[test]
    fn a_nested_fan_out_answers_the_same_numbers() {
        // The fan-out draws on the thread pool, which every other case
        // that reads it takes this lock for.
        let _alone = alone();
        unsafe extern "C" fn inner(_: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            // SAFETY: an `i64` in and an `i64` out.
            unsafe {
                out.cast::<i64>()
                    .write(arg.cast::<i64>().read() + index as i64)
            }
        }
        unsafe extern "C" fn outer(_: *mut u8, index: u64, arg: *const u8, out: *mut u8) {
            let src: [i64; 3] = [10, 20, 30];
            // SAFETY: three `i64`s in and out, for the length of this call.
            let nested = unsafe {
                steps_of(
                    src.as_ptr().cast(),
                    3,
                    inner,
                    std::ptr::null_mut(),
                    8,
                    8,
                    true,
                )
            };
            // SAFETY: three `i64`s were just written there.
            let sum: i64 = unsafe { i64s(&nested, 3) }.iter().sum();
            // SAFETY: the only reference.
            unsafe { crate::memory::buri_rt_free(nested.ptr) };
            // SAFETY: an `i64` in and an `i64` out.
            unsafe {
                out.cast::<i64>()
                    .write(sum + arg.cast::<i64>().read() + index as i64)
            }
        }
        let src: [i64; 2] = [1000, 2000];
        // SAFETY: two `i64`s in and out.
        let got = unsafe {
            steps_of(
                src.as_ptr().cast(),
                2,
                outer,
                std::ptr::null_mut(),
                8,
                8,
                true,
            )
        };
        // SAFETY: two `i64`s were written there.
        let answers = unsafe { i64s(&got, 2) };
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
        // The inner walk answers 10 + 21 + 32 = 63 every time, exactly as it
        // does in `a_task_may_itself_run_tasks` — the same nesting, the other
        // arm, the same number.
        assert_eq!(answers, vec![1063, 2064]);
    }

    /// **The data-race fixture, and it fails deterministically without the
    /// mark.**
    ///
    /// The counting cases above are stress tests: a lost update needs two
    /// threads' load-and-store windows to interleave, so on the pre-fix tree
    /// they fail *often* rather than *always* — the numbers are in
    /// `reports/wave8-g3.md`. This one has no window to hit, because what it
    /// exercises is not the count but the **in-place write licence**, and that
    /// is a decision each thread takes on its own and then acts on:
    ///
    ///  * `base` is one heap `Str` with a capacity floor of
    ///    [`crate::memory::BURI_RT_GROWTH_FLOOR`] bytes behind four bytes of
    ///    text, and a count of one, because this thread holds the only
    ///    reference and every step merely borrows it — which is the shape a
    ///    closure's captured value has.
    ///  * Every step concatenates **its own index** onto it. Unmarked, the
    ///    first step to look reads `rc == 1`, takes the in-place path, and
    ///    writes its suffix into the borrowed block — and answers a
    ///    *view over it*. There is no window to hit: a step that reaches the
    ///    concat while the count says one does this, and on the pre-fix tree
    ///    one always does.
    ///  * Marked, `buri_rt_unique_cap` answers `None` whatever the count, so
    ///    every step allocates and nothing is written through.
    ///
    /// The two assertions are the two faces of the same fault: **no answer is
    /// a view over the caller's block**, and **the caller's block still holds
    /// what the caller put in it** — read over the whole capacity, because the
    /// suffix lands at offset four and a test that read only the four bytes it
    /// wrote would miss the write it is looking for. `[G3-RED]` in
    /// `reports/wave8-g3.md` is this case on a tree whose `finish` does not
    /// stamp the mark: it fails on every run, at both assertions.
    #[test]
    fn two_steps_never_append_to_one_buffer_in_place() {
        use crate::value::{BURI_RT_STR_ASCII, BURI_RT_STR_LEN_MASK, BuriStr};
        let _alone = alone();
        let _latch = crate::memory::latch();
        const STEPS: usize = 16;

        /// `(the shared base, the suffix bytes)`, read by every step.
        struct Base {
            base: usize,
            ptr: usize,
            len: u64,
        }
        unsafe extern "C" fn append(state: *mut u8, index: u64, _: *const u8, out: *mut u8) {
            // SAFETY: the test hands a live `Base` and a `BuriStr` slot.
            unsafe {
                let b = &*state.cast::<Base>();
                let digits = b"0123456789abcdef";
                let suffix = &digits[index as usize % 16..][..1];
                // The join takes a count, and the step keeps its borrow.
                crate::memory::buri_rt_incref(b.base as *mut u8);
                crate::buri_rt_str_concat(
                    b.base as *mut u8,
                    b.ptr as *const u8,
                    b.len,
                    std::ptr::null_mut(),
                    suffix.as_ptr(),
                    1 | BURI_RT_STR_ASCII,
                    out.cast::<BuriStr>(),
                );
            }
        }

        crate::memory::share_now();
        // A four-byte `Str` in a block with room to grow, which is what a
        // captured accumulator looks like.
        let base = crate::memory::buri_rt_alloc_zeroed(crate::memory::BURI_RT_GROWTH_FLOOR);
        // SAFETY: `base` is a fresh block of at least four bytes.
        unsafe { std::ptr::copy_nonoverlapping(b"seed".as_ptr(), base, 4) };
        let state = Base {
            base: base as usize,
            ptr: base as usize,
            len: 4 | BURI_RT_STR_ASCII,
        };

        let src = [0i64; STEPS];
        let stride = std::mem::size_of::<BuriStr>();
        // SAFETY: `STEPS` `i64`s in, `STEPS` `BuriStr`s out, and `state` and
        // the block both outlive the call.
        let got = unsafe {
            steps_of(
                src.as_ptr().cast(),
                STEPS,
                append,
                (&raw const state).cast_mut().cast(),
                8,
                stride,
                true,
            )
        };
        // The caller's own block, read back **before** anything is freed. The
        // whole of it: an in-place append writes its suffix at offset four, so
        // a test that read only the four bytes it put there would miss exactly
        // the write it is looking for. The block was zeroed, so "seed" and
        // sixty zero bytes is the untouched picture.
        // SAFETY: `base` is this test's live block of `BURI_RT_GROWTH_FLOOR`.
        let base_after = unsafe {
            std::slice::from_raw_parts(base, crate::memory::BURI_RT_GROWTH_FLOOR as usize).to_vec()
        };
        // And whether any answer is a *view over it*, which is the same fault
        // stated as aliasing rather than as a write.
        let aliased = (0..STEPS)
            .filter(|i| {
                // SAFETY: `STEPS` `BuriStr`s were written there.
                unsafe { got.ptr.add(i * stride).cast::<BuriStr>().read().base == base }
            })
            .count();

        // SAFETY: `STEPS` `BuriStr`s were written there.
        let answers: Vec<String> = (0..STEPS)
            .map(|i| unsafe {
                let s = got.ptr.add(i * stride).cast::<BuriStr>().read();
                let n = (s.len & BURI_RT_STR_LEN_MASK) as usize;
                String::from_utf8_lossy(std::slice::from_raw_parts(s.ptr, n)).into_owned()
            })
            .collect();
        for i in 0..STEPS {
            // SAFETY: each answer owns its block unless the concat aliased.
            unsafe {
                let s = got.ptr.add(i * stride).cast::<BuriStr>().read();
                if !s.base.is_null() && s.base != base {
                    crate::memory::buri_rt_free(s.base);
                }
            }
        }
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(got.ptr) };
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(base) };
        crate::memory::forget_values_may_cross_tasks();

        let mut distinct = answers.clone();
        distinct.sort();
        distinct.dedup();
        let mut untouched = vec![0u8; crate::memory::BURI_RT_GROWTH_FLOOR as usize];
        untouched[..4].copy_from_slice(b"seed");
        assert_eq!(
            aliased, 0,
            "a step answered a view over the buffer it borrowed"
        );
        assert_eq!(
            base_after, untouched,
            "a step wrote through a borrowed buffer"
        );
        assert_eq!(
            distinct.len(),
            STEPS,
            "two steps appended to one buffer: {answers:?}",
        );
    }

    /// **The artifact decides, twice**, and silence on either question is the
    /// sequential answer.
    ///
    /// The only case that touches the two globals, which is why it puts both
    /// back. The observable difference is whether a step runs as a task, on a
    /// stack of its own that any thread may take, and the table it walks is the
    /// whole truth table: a step fans out where the artifact has said *both*
    /// that its threads have frames of their own and that its values may cross
    /// a task boundary, and runs on the caller's thread and stack otherwise.
    /// The caller may run a fanned-out step itself ([`help`]), so the thread
    /// alone doesn't tell the two apart.
    ///
    /// The two are separate rows rather than one because they are separate
    /// facts (§2), and because the "frames yes, marking no" row is the one a
    /// bug would land in: it is a backend that can fan out over blocks nobody
    /// marked, which is a silent aliasing bug. Asserting it stays sequential is
    /// asserting that the gate is a gate.
    #[test]
    fn the_artifact_says_whether_the_steps_may_fan_out() {
        static WHERE: Mutex<Vec<(ThreadId, bool)>> = Mutex::new(Vec::new());
        unsafe extern "C" fn note(_: *mut u8, index: u64, _: *const u8, out: *mut u8) {
            let at = (thread::current().id(), !running().is_null());
            match WHERE.lock() {
                Ok(mut seen) => seen.push(at),
                Err(poisoned) => poisoned.into_inner().push(at),
            }
            // SAFETY: an `i64` slot of the answer.
            unsafe { out.cast::<i64>().write(index as i64) }
        }
        fn ran_on() -> Vec<(ThreadId, bool)> {
            let src: [i64; 4] = [0; 4];
            let mut got = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: four `i64`s in, four out, and `got` is a live local.
            unsafe {
                buri_rt_host_tasks_parallel(
                    src.as_ptr().cast(),
                    4,
                    note,
                    std::ptr::null_mut(),
                    8,
                    8,
                    &raw mut got,
                );
                crate::memory::buri_rt_free(got.ptr);
            }
            let mut seen = match WHERE.lock() {
                Ok(seen) => seen,
                Err(poisoned) => poisoned.into_inner(),
            };
            std::mem::take(&mut *seen)
        }

        let _alone = alone();
        let _latch = crate::memory::latch();
        let me = thread::current().id();
        let here = |seen: &[(ThreadId, bool)]| seen.iter().all(|&(id, task)| id == me && !task);

        assert!(
            !crate::frames_are_per_thread(),
            "the silent answer is the safe one"
        );
        assert!(
            !crate::memory::values_may_cross_tasks(),
            "the silent answer is the safe one"
        );
        assert!(
            here(&ran_on()),
            "neither statement made, and a step left the calling thread"
        );
        // A block made before any fan-out, as a program's values before its
        // first `Tasks.parallel` are.
        let early = crate::memory::buri_rt_alloc(32);
        let marked = || {
            // SAFETY: `early` is live until the end of this test.
            unsafe { crate::memory::count_and_mark(early) }.1
        };

        // Marking without frames: the blocks are safe to share and there is
        // still nowhere for a second thread to put a frame. Sharing never
        // began, so the counts stay plain (buri-lang/buri#243).
        crate::memory::buri_rt_values_may_cross_tasks();
        assert!(
            here(&ran_on()),
            "a shared Buri stack ran a step off the calling thread"
        );
        assert!(!marked(), "sharing began without a fan-out");

        // Frames without marking: **the row a bug lands in.** A backend that
        // can fan out, over blocks nothing marked, must not.
        crate::memory::forget_values_may_cross_tasks();
        crate::buri_rt_frames_are_per_thread();
        let unmarked = ran_on();
        assert!(
            here(&unmarked),
            "steps fanned out over unmarked blocks: {unmarked:?}",
        );

        assert!(!marked(), "sharing began without a fan-out");

        // Both: the steps fan out, and sharing began before they did, so the
        // block made before it is counted atomically too.
        crate::memory::buri_rt_values_may_cross_tasks();
        let fanned = ran_on();
        let early_marked = marked();
        crate::forget_frames_are_per_thread();
        crate::memory::forget_values_may_cross_tasks();
        // SAFETY: the only reference.
        unsafe { crate::memory::buri_rt_free(early) };
        assert!(
            fanned.len() == 4 && fanned.iter().all(|&(_, task)| task),
            "the steps stayed on the calling thread's stack: {fanned:?}"
        );
        assert!(
            early_marked,
            "a block made before the fan-out was still counted plainly"
        );
    }

    // === B9: the switch ===

    /// **A parked task holds no thread**, which is the slice in one
    /// assertion.
    ///
    /// A thousand tasks park at the same time and are then let go. Before B9
    /// each of them was an OS thread for the whole of that wait, so this case
    /// could not have been written: at ten thousand the thread-per-task pool
    /// does not merely cost more, it **fails** — `pthread_create` answers
    /// `EAGAIN` on the 8 192nd thread of this process and `spawn_thread`
    /// turns that into an abort. `reports/wave8-b9.md` has the run.
    ///
    /// **The proof is a count no scheduler can move**: more tasks are parked
    /// at once than [`MAX_THREADS`] lets the pool have, so at least one of them
    /// holds no thread, and every one of them reached the same `PARKED` state.
    /// How many threads the burst started is the scheduler's business, and
    /// under load it was most of the ceiling; it used to be asserted here, as a
    /// ratio, and that was the flake. The growth rule has a case of its own,
    /// `a_burst_starts_one_thread_until_that_thread_arrives`.
    #[test]
    fn a_thousand_parked_tasks_do_not_cost_a_thousand_threads() {
        const N: usize = 1000;
        const { assert!(N > MAX_THREADS) };
        let _alone = alone();
        let before = threads();
        park_n(N);
        assert!(
            threads() - before <= MAX_THREADS,
            "the pool went past its own ceiling"
        );
    }

    /// **A task resumed on a different thread keeps its frames.**
    ///
    /// The red-proof of the machine-stack half, and it is written so that the
    /// migration is *observed* rather than hoped for: every task records the
    /// thread it parked on and the thread it woke on, and the case fails if no
    /// task ever moved.
    ///
    /// **The move is forced, not left to the scheduler.** Tasks that start one
    /// after another can all park on one thread, and that thread then wakes
    /// them all again. So before the gate opens, every thread in the pool is
    /// given a task that holds it without parking, and then the one holder on
    /// a thread no task parked on is let go. A woken task then has no thread
    /// it ran on to go back to: it runs on that freed thread, or on a new one.
    ///
    /// **The freed thread is what makes this work at the pool's ceiling.**
    /// Threads are never retired, so the cases before this one in the same
    /// process can leave [`MAX_THREADS`] behind them. Holding all of them and
    /// counting on the pool to start another left every woken task queued
    /// behind the holders, which were only let go after the joins: a deadlock,
    /// and the 40-minute CI hang of run 37188532971.
    ///
    /// What it then checks is that four kilobytes of frame,
    /// written before the park and read after it, came back byte for byte, and
    /// that the frame was at the same address both times — a task whose stack
    /// had been the thread's would find somebody else's bytes there.
    ///
    /// `[B9-RED]` for this case is a `spawn_task` that hands every task the
    /// same mapping instead of one of its own; on that tree it fails on the
    /// first pair of tasks that overlap, deterministically, because the second
    /// task's frame is written over the first's. The number in
    /// `reports/wave8-b9.md` is from that run.
    #[test]
    fn a_task_resumed_on_another_thread_keeps_its_frames() {
        let _alone = alone();
        const TASKS: usize = 24;
        /// Deep enough that a frame cannot be a register spill, and written
        /// with a value that depends on the task so two tasks' frames differ.
        const WORDS: usize = 512;

        struct Seen {
            parked_on: ThreadId,
            woke_on: ThreadId,
            frame: usize,
            frame_again: usize,
            intact: bool,
        }

        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let arrived = std::sync::Arc::new(AtomicUsize::new(0));
        let parked_threads: std::sync::Arc<Mutex<Vec<ThreadId>>> =
            std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen: std::sync::Arc<Mutex<Vec<Seen>>> = std::sync::Arc::new(Mutex::new(Vec::new()));

        let handles: Vec<i64> = (0..TASKS)
            .map(|i| {
                let gate = std::sync::Arc::clone(&gate);
                let arrived = std::sync::Arc::clone(&arrived);
                let parked_threads = std::sync::Arc::clone(&parked_threads);
                let seen = std::sync::Arc::clone(&seen);
                task_start(move || {
                    let mut frame = [0u64; WORDS];
                    for (n, slot) in frame.iter_mut().enumerate() {
                        *slot = (i as u64) << 32 | n as u64;
                    }
                    let where_before = frame.as_ptr() as usize;
                    let parked_on = thread::current().id();
                    match parked_threads.lock() {
                        Ok(mut p) => p.push(parked_on),
                        Err(poisoned) => poisoned.into_inner().push(parked_on),
                    }
                    arrived.fetch_add(1, Ordering::SeqCst);

                    let _ = park_on(gate.acquire());

                    let intact = frame
                        .iter()
                        .enumerate()
                        .all(|(n, w)| *w == (i as u64) << 32 | n as u64);
                    let mine = Seen {
                        parked_on,
                        woke_on: thread::current().id(),
                        frame: where_before,
                        frame_again: frame.as_ptr() as usize,
                        intact,
                    };
                    match seen.lock() {
                        Ok(mut s) => s.push(mine),
                        Err(poisoned) => poisoned.into_inner().push(mine),
                    }
                })
            })
            .collect();

        // Every task is parked before any of them is let go.
        let deadline = Instant::now() + Duration::from_secs(30);
        while arrived.load(Ordering::SeqCst) < TASKS {
            assert!(
                Instant::now() < deadline,
                "only {} of {TASKS} tasks parked",
                arrived.load(Ordering::SeqCst)
            );
            thread::sleep(Duration::from_millis(2));
        }

        // Then every thread in the pool is held. With every task parked, each
        // thread is idle, so one holder per thread lands on a thread apiece:
        // the pool only starts a thread when no thread is idle. Each holder
        // says which thread it holds, and waits on a channel of its own so it
        // can be let go alone.
        let holders = threads();
        let holding: std::sync::Arc<Mutex<Vec<(usize, ThreadId)>>> =
            std::sync::Arc::new(Mutex::new(Vec::new()));
        let mut releases = Vec::with_capacity(holders);
        let held: Vec<i64> = (0..holders)
            .map(|k| {
                let holding = std::sync::Arc::clone(&holding);
                let (release, released) = channel::<()>();
                releases.push(Some(release));
                task_start(move || {
                    match holding.lock() {
                        Ok(mut h) => h.push((k, thread::current().id())),
                        Err(poisoned) => poisoned.into_inner().push((k, thread::current().id())),
                    }
                    // A blocking wait, not a park: the thread stays taken.
                    let _ = released.recv();
                })
            })
            .collect();
        let holding = loop {
            let now = match holding.lock() {
                Ok(h) => h.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            };
            if now.len() == holders {
                break now;
            }
            assert!(
                Instant::now() < deadline,
                "only {} of {holders} holders started",
                now.len()
            );
            thread::sleep(Duration::from_millis(2));
        };

        // Let go of one holder whose thread no task parked on, so a woken task
        // always has a thread to run on, whether or not the pool may start
        // another. There is none only when every thread had a task park on
        // it, which is at most `TASKS` threads, far below the ceiling, so the
        // pool starts a new thread for the woken tasks instead.
        let parked_threads = match parked_threads.lock() {
            Ok(p) => p.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if let Some((k, _)) = holding.iter().find(|(_, id)| !parked_threads.contains(id)) {
            releases[*k] = None;
        } else {
            assert!(
                threads() < MAX_THREADS,
                "every thread is held and the pool cannot start another"
            );
        }

        // Bounded: a woken task that never runs is a failure, not a hang.
        gate.add_permits(TASKS);
        let woken = Instant::now() + Duration::from_secs(30);
        loop {
            let done = match seen.lock() {
                Ok(s) => s.len(),
                Err(poisoned) => poisoned.into_inner().len(),
            };
            if done == TASKS {
                break;
            }
            assert!(
                Instant::now() < woken,
                "only {done} of {TASKS} woken tasks ran"
            );
            thread::sleep(Duration::from_millis(2));
        }
        for h in handles {
            assert!(task_join(h), "a task did not finish");
        }
        drop(releases);
        for h in held {
            assert!(task_join(h), "a holder did not finish");
        }

        let seen = match seen.lock() {
            Ok(s) => s,
            Err(poisoned) => poisoned.into_inner(),
        };
        assert_eq!(seen.len(), TASKS);
        for (i, s) in seen.iter().enumerate() {
            assert!(s.intact, "task {i}'s frame was not what it left there");
            assert_eq!(
                s.frame, s.frame_again,
                "task {i}'s frame moved across the park"
            );
        }
        assert!(
            seen.iter().any(|s| s.parked_on != s.woke_on),
            "no task changed thread, so this case did not test what it is for",
        );
    }

    /// **A task's Buri data stack is its own, and it is still its own after a
    /// park.**
    ///
    /// The other stack. B7 kept the free list on the thread; a parked task
    /// outlives the thread that started it, so the list moved onto the task
    /// (`memory::stack_list`) and this is what says so: every task acquires a
    /// block, writes its index into the first word and into the last usable
    /// one, parks, wakes somewhere else, and finds both bytes where it left
    /// them. Then the blocks are compared pairwise — **no two live tasks were
    /// handed the same block**, which is `two_threads_do_not_share_a_stack`
    /// restated for the thing that owns a stack now.
    #[test]
    fn a_tasks_buri_stack_is_its_own_across_a_park() {
        use crate::memory::{BURI_RT_STACK_USABLE, buri_rt_stack_acquire, buri_rt_stack_release};
        let _alone = alone();
        const TASKS: usize = 16;

        let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let arrived = std::sync::Arc::new(AtomicUsize::new(0));
        let blocks: std::sync::Arc<Mutex<Vec<(usize, bool)>>> =
            std::sync::Arc::new(Mutex::new(Vec::new()));

        let handles: Vec<i64> = (0..TASKS)
            .map(|i| {
                let gate = std::sync::Arc::clone(&gate);
                let arrived = std::sync::Arc::clone(&arrived);
                let blocks = std::sync::Arc::clone(&blocks);
                task_start(move || {
                    let base = buri_rt_stack_acquire();
                    // SAFETY: a block this task now owns, `BURI_RT_STACK_USABLE`
                    // bytes wide, with a guard above it.
                    unsafe {
                        base.write(i as u8);
                        base.add(BURI_RT_STACK_USABLE - 1).write(i as u8);
                    }
                    arrived.fetch_add(1, Ordering::SeqCst);
                    let _ = park_on(gate.acquire());
                    // SAFETY: the same block; nothing else may have touched it.
                    let kept = unsafe {
                        base.read() == i as u8
                            && base.add(BURI_RT_STACK_USABLE - 1).read() == i as u8
                    };
                    match blocks.lock() {
                        Ok(mut b) => b.push((base as usize, kept)),
                        Err(poisoned) => poisoned.into_inner().push((base as usize, kept)),
                    }
                    // SAFETY: this task's own block, and no entry is inside it.
                    unsafe { buri_rt_stack_release(base) };
                })
            })
            .collect();

        let deadline = Instant::now() + Duration::from_secs(30);
        while arrived.load(Ordering::SeqCst) < TASKS {
            assert!(
                Instant::now() < deadline,
                "only {} of {TASKS} tasks parked",
                arrived.load(Ordering::SeqCst)
            );
            thread::sleep(Duration::from_millis(2));
        }
        gate.add_permits(TASKS);
        for h in handles {
            assert!(task_join(h), "a task did not finish");
        }

        let mut blocks = match blocks.lock() {
            Ok(b) => b,
            Err(poisoned) => poisoned.into_inner(),
        };
        assert_eq!(blocks.len(), TASKS);
        assert!(
            blocks.iter().all(|(_, kept)| *kept),
            "a task's buri stack was written over"
        );
        blocks.sort_unstable();
        let mut addresses: Vec<usize> = blocks.iter().map(|(a, _)| *a).collect();
        addresses.dedup();
        assert_eq!(
            addresses.len(),
            TASKS,
            "two live tasks were handed the same buri stack"
        );
    }

    /// **A task recurses far past what a thread stack could hold**, which is
    /// `reports/wave6-b7b8.md` §5.2 closed.
    ///
    /// That report recorded the asymmetry: the frame-threaded backend gave a
    /// thread 64 MiB of *Buri* stack from `buri_rt_stack_acquire`, while
    /// under LLVM a Buri frame is a machine frame and a thread had
    /// [`THREAD_STACK_BYTES`] — 512 KiB — of thread stack to put it on. A
    /// task's machine stack is now mapped by `memory::buri_rt_task_stack_
    /// acquire` at the same `BURI_RT_STACK_BYTES` as its data stack, so the
    /// two backends have one number.
    ///
    /// Sixty thousand non-tail frames is several megabytes, which is an order
    /// of magnitude past 512 KiB and an order of magnitude short of the
    /// mapping — deep enough that the old number would fault and shallow
    /// enough that the new one is not being probed for its edge, which is what
    /// the guard is for and what `stencil::a_runaway_recursion_on_a_thread_
    /// faults_at_its_own_guard` asks.
    #[test]
    fn a_task_recurses_past_what_a_thread_stack_would_hold() {
        let _alone = alone();
        const DEPTH: u64 = 60_000;

        #[inline(never)]
        fn down(n: u64) -> u64 {
            // A frame with something in it, and a use of the answer afterwards
            // so the call is not a tail call.
            let mut pad = [0u64; 8];
            pad[(n % 8) as usize] = n;
            if n == 0 {
                return pad.iter().sum();
            }
            down(n - 1) + pad.iter().sum::<u64>()
        }

        let answer = on_thread(|| down(DEPTH))
            .join()
            .expect("the task did not finish");
        assert_eq!(answer, (0..=DEPTH).sum::<u64>());
    }

    /// A task's first frames start more than 512 bytes below the top of the
    /// stack it runs on, so Valgrind can walk them.
    ///
    /// Valgrind's arm64 unwinder gives up on any frame within 512 bytes of its
    /// stack's top and reports that frame alone. A race filed against a lone
    /// frame names no caller, so the Races check can't tell whose it is.
    #[test]
    fn a_task_starts_far_enough_below_its_stack_top_to_be_unwound() {
        use crate::memory::BURI_RT_STACK_BYTES;
        let _alone = alone();
        let gap = on_thread(|| {
            let here = std::hint::black_box(0u8);
            let here = std::ptr::addr_of!(here) as usize;
            // SAFETY: the task on this thread is this one, and its stack is
            // set for as long as it runs.
            let base = unsafe { *(*running()).stack.get() } as usize;
            base + BURI_RT_STACK_BYTES - here
        })
        .join()
        .expect("the task did not finish");
        assert!(gap > 512, "the task's frame is {gap} bytes below its top");
    }

    /// The two mappings a task is given are the two the constants name, and
    /// the machine one is writable at both ends of its usable range.
    ///
    /// The guard is **not** written to here — it is `PROT_NONE`, so a test
    /// that touched it would be a signal rather than a failure. What is
    /// asserted is its geometry: the usable range starts a whole guard above
    /// the base and runs to the top, less the room left for Valgrind's
    /// unwinder. That is where a downward-growing stack starts and where
    /// `switch::prepare` puts its frame.
    #[test]
    fn a_task_machine_stack_is_guarded_at_the_end_it_grows_towards() {
        use crate::memory::{
            BURI_RT_STACK_ALIGN, BURI_RT_STACK_BYTES, BURI_RT_STACK_GUARD,
            BURI_RT_STACK_UNWIND_ROOM, BURI_RT_STACK_USABLE, buri_rt_task_stack_acquire,
            buri_rt_task_stack_release,
        };
        let (base, top) = buri_rt_task_stack_acquire();
        assert_eq!(
            top as usize - base as usize,
            BURI_RT_STACK_BYTES - BURI_RT_STACK_UNWIND_ROOM
        );
        assert!((base as usize).is_multiple_of(BURI_RT_STACK_ALIGN));
        assert!(
            (top as usize).is_multiple_of(16),
            "a stack top must be 16-byte aligned"
        );
        // SAFETY: the usable range is `[base + GUARD, top)`, which the mapping
        // left readable and writable.
        unsafe {
            let low = base.add(BURI_RT_STACK_GUARD);
            low.write(0x5a);
            top.sub(1).write(0xa5);
            assert_eq!(low.read(), 0x5a);
            assert_eq!(top.sub(1).read(), 0xa5);
            assert_eq!(
                top as usize - low as usize,
                BURI_RT_STACK_USABLE - BURI_RT_STACK_UNWIND_ROOM
            );
        }
        // SAFETY: nothing is running on it.
        unsafe { buri_rt_task_stack_release(base) };
    }

    // === B9: the benchmark row ===

    /// This process's resident set in kibibytes, or `None` where the platform
    /// will not say.
    ///
    /// **Not `ps -o rss=`**, which is what `memory.rs`'s G6 cases use and what
    /// this was written as first. On a macOS host with a hardened runtime `ps`
    /// answers *"rss: requires entitlement"* on standard error and nothing at
    /// all on standard output, so the probe reads zero and every assertion
    /// built on it passes vacuously. That is a measurement that cannot fail,
    /// which is the one kind this slice must not have.
    ///
    /// So: the kernel's own counter on each platform. `task_info` with
    /// `MACH_TASK_BASIC_INFO` on Darwin — declared here the way `memory.rs`
    /// declares `mmap`, because the dependency set is closed by an exact list
    /// — and the resident field of `/proc/self/statm` on Linux.
    #[cfg(target_os = "macos")]
    fn rss_kib() -> Option<u64> {
        /// `<mach/task_info.h>`'s `mach_task_basic_info`, whose second word is
        /// the only one read. The whole struct is declared because the count
        /// below is its size, and a short one is a write past the end.
        #[repr(C)]
        struct MachTaskBasicInfo {
            virtual_size: u64,
            resident_size: u64,
            resident_size_max: u64,
            user_time: [i32; 2],
            system_time: [i32; 2],
            policy: i32,
            suspend_count: i32,
        }
        unsafe extern "C" {
            fn task_info(target: u32, flavor: u32, out: *mut u32, count: *mut u32) -> i32;
            static mach_task_self_: u32;
        }
        /// `MACH_TASK_BASIC_INFO`.
        const FLAVOR: u32 = 20;
        let mut info = MachTaskBasicInfo {
            virtual_size: 0,
            resident_size: 0,
            resident_size_max: 0,
            user_time: [0; 2],
            system_time: [0; 2],
            policy: 0,
            suspend_count: 0,
        };
        // `MACH_TASK_BASIC_INFO_COUNT`: the struct in `natural_t`s, which is
        // twelve, computed rather than spelled so the two cannot drift.
        let mut count = (size_of::<MachTaskBasicInfo>() / size_of::<u32>()) as u32;
        // SAFETY: a struct of exactly `count` words, and the task port is this
        // process's own.
        let rc = unsafe {
            task_info(
                mach_task_self_,
                FLAVOR,
                (&raw mut info).cast::<u32>(),
                &raw mut count,
            )
        };
        (rc == 0).then_some(info.resident_size / 1024)
    }

    #[cfg(not(target_os = "macos"))]
    fn rss_kib() -> Option<u64> {
        // `/proc/self/statm`: total, resident, shared, … in pages.
        let text = std::fs::read_to_string("/proc/self/statm").ok()?;
        let pages: u64 = text.split_whitespace().nth(1)?.parse().ok()?;
        Some(pages * 4096 / 1024)
    }

    /// The state word of the task a handle names.
    fn task_state(handle: i64) -> u8 {
        match &tasks()[usize::try_from(handle).unwrap()] {
            Slot::Running(h) => h.task.state.load(Ordering::Acquire),
            Slot::Done => FINISHED,
        }
    }

    /// **What `n` parked tasks cost**, printed rather than asserted.
    ///
    /// The design's B9 row asks for one number: the resident set of ten
    /// thousand parked tasks, before and after. This is the harness that
    /// produces it, and it is written against [`task_start`], [`park_on`] and
    /// [`task_join`] alone — the three that are the same functions before and
    /// after the switch — so the two columns of the report's table are two
    /// runs of *this* source rather than two different measurements.
    ///
    /// Every task parks on a semaphore with no permits, which is a wait with
    /// no timer in it: what is being measured is what a task costs while it is
    /// *not* running, and a task woken every few milliseconds by a sleep would
    /// be measuring a scheduler instead. Permits are stored rather than
    /// signalled, so adding `n` of them after the count has arrived cannot lose
    /// a wakeup however late a task reaches its first poll.
    ///
    /// Two cases run this: `a_thousand_parked_tasks_do_not_cost_a_thousand_threads`
    /// at a thousand, and `the_resident_set_of_ten_thousand_parked_tasks` below
    /// at ten thousand. Both are ordinary tests. The second was `#[ignore]`d on
    /// the theory that ten thousand of anything is seconds of wall clock — it is
    /// three tenths of a second and a hundred and sixty megabytes, which the
    /// suite can afford on every edit, and an ignored test proves nothing.
    fn park_n(n: usize) -> (u64, u64, usize) {
        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
        let arrived = std::sync::Arc::new(AtomicUsize::new(0));
        let before = rss_kib().unwrap_or(0);
        let threads_before = threads();

        let mut handles = Vec::with_capacity(n);
        for _ in 0..n {
            let sem = std::sync::Arc::clone(&sem);
            let arrived = std::sync::Arc::clone(&arrived);
            handles.push(task_start(move || {
                arrived.fetch_add(1, Ordering::SeqCst);
                let _ = park_on(sem.acquire());
            }));
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        while arrived.load(Ordering::SeqCst) < n {
            assert!(
                Instant::now() < deadline,
                "only {} of {n} tasks ever parked",
                arrived.load(Ordering::SeqCst)
            );
            thread::sleep(Duration::from_millis(5));
        }
        // Every task is inside `acquire`, and none will come out until the
        // permits below. Waited for rather than slept on: a task that holds its
        // thread instead of parking never gets here.
        while let Some(h) = handles.iter().find(|h| task_state(**h) != PARKED) {
            assert!(
                Instant::now() < deadline,
                "a task never parked, it is in state {}",
                task_state(*h)
            );
            thread::sleep(Duration::from_millis(5));
        }
        let parked = rss_kib().unwrap_or(0);
        let threads_now = threads();

        sem.add_permits(n);
        for h in handles {
            assert!(task_join(h), "a parked task did not finish");
        }
        (before, parked, threads_now - threads_before)
    }

    /// **What a switch costs, and what the stack seam costs**, printed rather
    /// than asserted.
    ///
    /// Two numbers, and they are the two paths this slice put in front of
    /// something that was already there:
    ///
    /// * a **machine-stack switch**, measured as a ping-pong between two
    ///   contexts on one thread, which is the operation that replaced a
    ///   channel send and a thread wake-up;
    /// * `buri_rt_stack_acquire` + `buri_rt_stack_release`, which gained
    ///   `memory::stack_list`'s question — is a task running on this thread? —
    ///   an `#[inline(never)]` call and a null test, once per entry into Buri
    ///   code. G6 measured the pair at 14 ns and the row in
    ///   `reports/wave8-b9.md` is against that.
    ///
    /// **No threshold is asserted** — a suite that failed on a loaded machine's
    /// jitter would be worse than no number at all — but the case is not
    /// `#[ignore]`d for that. What it asserts instead is the property the two
    /// million switches underneath the number are worth having run: that the
    /// contexts on both sides are still stack pointers the ABI would accept
    /// (`switch.rs` §2.1) after all of them. `switch::tests` makes that
    /// statement about one switch; this makes it about a stack that has been
    /// left and re-entered until the numbers settle.
    #[test]
    fn the_cost_of_the_switch_and_the_stack_seam() {
        use std::sync::atomic::AtomicUsize;
        static ONE: Mutex<()> = Mutex::new(());
        static HOME: AtomicUsize = AtomicUsize::new(0);
        static AWAY: AtomicUsize = AtomicUsize::new(0);

        /// Switches back, for ever. The case below stops asking.
        ///
        /// The two statics are read **once**, outside the loop, so that what
        /// the loop times is the switch and not two atomic loads beside it.
        ///
        /// The argument is the stack pointer `switch::plant_return`'s entry pad
        /// was entered with, which this measurement does not want; it is named
        /// rather than dropped because the pad passes it either way.
        extern "C" fn pong(_entry_sp: *mut u8) {
            let home = HOME.load(Ordering::SeqCst) as *const *mut u8;
            let away = AWAY.load(Ordering::SeqCst) as *mut *mut u8;
            if home.is_null() || away.is_null() {
                std::process::abort();
            }
            loop {
                // SAFETY: two words the case owns and keeps alive throughout.
                // `*home` is written by the other side's switch on every round,
                // so it is read volatile for the reason stated there.
                unsafe { switch::buri_rt_task_switch(away, home.read_volatile()) };
            }
        }

        let _one = ONE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        const ROUNDS: usize = 200_000;

        let block = vec![0u8; 256 * 1024];
        let top = ((block.as_ptr() as usize + block.len()) & !15usize) as *mut u8;
        // SAFETY: the top of a live block nothing else is running on.
        let start = unsafe { switch::prepare(top, std::ptr::null_mut()) };
        // The launch pad calls `buri_rt_task_main`, which wants a task; this
        // measurement wants the switch alone, so the frame is pointed at `pong`
        // instead — behind `plant_return`'s own pad, which is the launch pad's
        // stack-alignment half without its task half (`switch.rs` §2.2).
        //
        // **The two saved contexts live in a heap cell and are read back
        // `read_volatile`**, which is not fussiness: they are written by the
        // assembly, through pointers, while the loop below reads them, and a
        // plain local would be one a compiler is entitled to keep in a
        // register across the switch. A stale `away` is a switch into a context
        // that is already running, which is a signal rather than a wrong
        // number. The volatile load is one instruction and it is inside the
        // measurement, so the figure is an upper bound.
        let cell: Box<[*mut u8; 2]> = Box::new([std::ptr::null_mut(), start]);
        let cell = Box::into_raw(cell).cast::<*mut u8>();
        // SAFETY: a live two-word block, and the two halves are distinct.
        let (home, away) = unsafe { (cell, cell.add(1)) };
        HOME.store(home as usize, Ordering::SeqCst);
        AWAY.store(away as usize, Ordering::SeqCst);
        // SAFETY: overwriting the prepared frame's return word.
        unsafe { switch::plant_return(start, pong as *const ()) };

        // **Best of five**, which is not an optimism: what is being measured is
        // a few tens of nanoseconds on a machine that is running other work, so
        // the minimum is the run that was least interrupted and the mean is a
        // measurement of the interruptions.
        fn best_of(reps: usize, mut round: impl FnMut()) -> Duration {
            (0..reps)
                .map(|_| {
                    let began = Instant::now();
                    round();
                    began.elapsed()
                })
                .min()
                .expect("at least one repetition")
        }

        let switches = best_of(5, || {
            for _ in 0..ROUNDS {
                // SAFETY: `home` and `away` are the two words of the live cell;
                // `*away` is the pong's saved context, which nothing else is
                // running.
                unsafe {
                    let there = away.read_volatile();
                    switch::buri_rt_task_switch(home, there);
                }
            }
        });

        let seam = best_of(5, || {
            for _ in 0..ROUNDS {
                let p = crate::memory::buri_rt_stack_acquire();
                // SAFETY: just acquired on this list, nothing inside it.
                unsafe { crate::memory::buri_rt_stack_release(p) };
            }
        });

        println!(
            "B9 switch={:.1} ns/switch ({ROUNDS} round trips, two switches each)  \
             stack_acquire+release={:.1} ns",
            switches.as_nanos() as f64 / (ROUNDS as f64 * 2.0),
            seam.as_nanos() as f64 / ROUNDS as f64,
        );

        // What the loops leave behind. Both words are written by the assembly
        // on every round, so a null one is a ping-pong that never happened and
        // a misaligned one is every frame either side pushes from here on
        // sitting eight bytes off an aligned pointer.
        // SAFETY: the two halves of the live cell, written by the switch.
        let (mine, theirs) = unsafe { (home.read_volatile(), away.read_volatile()) };
        for (whose, sp) in [("this thread's", mine), ("the pong's", theirs)] {
            assert!(
                !sp.is_null(),
                "{whose} context was never saved: the ping-pong did not run"
            );
            assert!(
                (sp as usize).is_multiple_of(16),
                "{whose} saved stack pointer is {sp:?} after {} round trips, which is not \
                 16-byte aligned",
                ROUNDS * 5,
            );
        }
        assert!(
            switches > Duration::ZERO && seam > Duration::ZERO,
            "a measurement of zero is a loop the optimiser removed, not a fast one",
        );
    }

    /// **The design's B9 row, at the size the row names**: what ten thousand
    /// parked tasks cost in resident set, and what they cost in threads.
    ///
    /// The number is printed and no threshold is put on it — a resident set is
    /// a measurement of a machine as much as of a runtime. The **thread** half
    /// is asserted, and it is the one this size is for: at ten thousand,
    /// thread-per-task does not merely cost more, it fails, because
    /// `pthread_create` answers `EAGAIN` on the 8 192nd thread of a process and
    /// `spawn_thread` turns that into an abort. So a green run here is the
    /// statement that ten thousand tasks in flight are not ten thousand
    /// threads, which is the whole of the slice;
    /// `a_thousand_parked_tasks_do_not_cost_a_thousand_threads` is the same
    /// statement one order of magnitude down and under the ratio.
    ///
    /// `BURI_B9_PARKED` sets the size, for a report that wants another one.
    #[test]
    fn the_resident_set_of_ten_thousand_parked_tasks() {
        let _alone = alone();
        let n: usize = std::env::var("BURI_B9_PARKED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(10_000);
        let (before, parked, started) = park_n(n);
        println!(
            "B9 parked={n} rss_before={before} KiB rss_parked={parked} KiB \
             delta={} KiB per_task={} B threads_started={started}",
            parked.saturating_sub(before),
            (parked.saturating_sub(before) * 1024) / (n as u64),
        );
        assert!(
            started <= MAX_THREADS,
            "{n} parked tasks started {started} threads, past the pool's own ceiling of \
             {MAX_THREADS}",
        );
        assert!(
            started * 8 < n,
            "{n} parked tasks started {started} threads: a task that parks is holding a \
             thread, which is the arrangement this slice replaced",
        );
    }

    // -- `core/actor` -------------------------------------------------------
    //
    // The nine entries, driven directly and at the shape a Buri program
    // reaches them in: a one-element `[T]` of eight-byte elements, which is
    // what `core/actor`'s `Carried<T>` guarantees is never empty. Nothing here
    // calls Buri code, because nothing in the actor boundary does — the step is
    // the caller's, and `core/actor::draining` is where it is entered.
    //
    // **The references are counted by hand, exactly as generated code would.**
    // A block handed *to* an entry is still the caller's, and the entry takes
    // a second reference; a block handed *back* carries the entry's reference
    // and the caller is what releases it. So every one of these tests calls
    // [`drop_ref`] once per reference it is holding, and a test that got that
    // wrong would read a freed block under a sanitizer rather than pass.

    /// One block of one eight-byte element, with a distinguishing value in it.
    fn carried(mark: u64) -> BuriList {
        let list = block(1, 8);
        // SAFETY: `block(1, 8)` answers eight writable, aligned payload bytes.
        unsafe { list.ptr.cast::<u64>().write(mark) };
        list
    }

    /// A mailbox with `state` in it, whose eight-byte elements hold no
    /// reference.
    ///
    /// # Safety
    /// `state` names a live block.
    unsafe fn opened(state: &BuriList, bound: i64) -> i64 {
        let none = std::ptr::null();
        // SAFETY: forwarded to the caller's promise.
        unsafe { buri_rt_actor_mailbox_open(state.ptr, state.len, bound, 8, none, None, none) }
    }

    /// What a thread was built with, read back out of a block handed over.
    ///
    /// # Safety
    /// `list` names a live block of at least eight payload bytes.
    unsafe fn mark_of(list: &BuriList) -> u64 {
        // SAFETY: forwarded to the caller's promise.
        unsafe { list.ptr.cast::<u64>().read() }
    }

    /// Give one reference back. `[u64]` holds no counted pointer, so there is
    /// no drop glue to pass.
    fn drop_ref(list: &BuriList) {
        // SAFETY: a live payload pointer this test still holds a count on.
        unsafe { crate::memory::buri_rt_decref(list.ptr, None) };
    }

    fn nothing() -> BuriList {
        BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        }
    }

    /// Every block counted atomically until this drops, which is what a
    /// program's fan-out sets up before an actor's blocks can reach a second
    /// thread. A case that hands a block across threads holds one.
    struct Sharing {
        _alone: MutexGuard<'static, ()>,
        _latch: MutexGuard<'static, ()>,
    }

    fn sharing() -> Sharing {
        // `alone()` first, then the latch; `memory::latch` states the order.
        let _alone = alone();
        let _latch = crate::memory::latch();
        crate::memory::share_now();
        Sharing { _alone, _latch }
    }

    impl Drop for Sharing {
        fn drop(&mut self) {
            crate::memory::forget_values_may_cross_tasks();
        }
    }

    /// A mailbox is a queue: what one sender posted comes back in the order it
    /// posted it, and an empty one answers `.None` rather than waiting.
    #[test]
    fn a_mailbox_hands_messages_back_in_the_order_they_were_posted() {
        let state = carried(0);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 8) };
        drop_ref(&state);
        for mark in 1..=3u64 {
            let message = carried(mark);
            let mut depth = 0i64;
            // SAFETY: a live one-element block, and a writable `i64`.
            let ok = unsafe {
                buri_rt_actor_mailbox_push(actor, message.ptr, message.len, &raw mut depth)
            };
            assert_eq!(ok, crate::BURI_OK);
            assert_eq!(depth, mark as i64, "the depth is the number waiting");
            drop_ref(&message);
        }
        for mark in 1..=3u64 {
            let mut out = nothing();
            // SAFETY: a writable, aligned destination.
            let ok = unsafe { buri_rt_actor_mailbox_pop(actor, &raw mut out) };
            assert_eq!(ok, crate::BURI_OK);
            // SAFETY: the block the runtime handed back, still counted here.
            assert_eq!(unsafe { mark_of(&out) }, mark, "out of order");
            drop_ref(&out);
        }
        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(unsafe { buri_rt_actor_mailbox_pop(actor, &raw mut out) }, 0);
        // SAFETY: a writable, aligned destination.
        let ok = unsafe { buri_rt_actor_mailbox_close(actor, &raw mut out) };
        assert_eq!(ok, crate::BURI_OK);
        drop_ref(&out);
    }

    /// A `stop` that lands after a send posted and before that send's drive
    /// finds the message still waiting. `mailboxRest` hands every such message
    /// back in one list, oldest first, and gives each one's room back.
    ///
    /// In a program only a race between two threads gets here, so this drives
    /// the order directly.
    #[test]
    fn a_stop_before_a_drive_takes_every_message_still_waiting() {
        let state = carried(0);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 2) };
        drop_ref(&state);
        for mark in 1..=2u64 {
            let message = carried(mark);
            let mut depth = 0i64;
            // SAFETY: a live one-element block, and a writable `i64`.
            let ok = unsafe {
                buri_rt_actor_mailbox_push(actor, message.ptr, message.len, &raw mut depth)
            };
            assert_eq!(ok, crate::BURI_OK);
            drop_ref(&message);
        }
        // The mailbox is full, and taking the rest makes room again.
        let mut rest = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_actor_mailbox_rest(actor, &raw mut rest) };
        assert_eq!(rest.len, 2);
        for (i, mark) in (1..=2u64).enumerate() {
            // SAFETY: the block holds `rest.len` descriptors.
            let message = unsafe { rest.ptr.cast::<BuriList>().add(i).read() };
            // SAFETY: a block the runtime handed back, still counted.
            assert_eq!(unsafe { mark_of(&message) }, mark, "out of order");
            drop_ref(&message);
        }
        drop_ref(&rest);
        let third = carried(3);
        let mut depth = 0i64;
        // SAFETY: a live one-element block, and a writable `i64`.
        let ok =
            unsafe { push_within(actor, third.ptr, third.len, &raw mut depth, Duration::ZERO) };
        assert_eq!(ok, crate::BURI_OK, "the rest's room was not given back");
        assert_eq!(depth, 1);
        drop_ref(&third);

        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_close(actor, &raw mut out) },
            crate::BURI_OK
        );
        drop_ref(&out);
        // A closed mailbox still hands back what is in it, and then nothing.
        let mut rest = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_actor_mailbox_rest(actor, &raw mut rest) };
        assert_eq!(rest.len, 1);
        // SAFETY: the block holds one descriptor.
        let message = unsafe { rest.ptr.cast::<BuriList>().read() };
        // SAFETY: a block the runtime handed back, still counted.
        assert_eq!(unsafe { mark_of(&message) }, 3);
        drop_ref(&message);
        drop_ref(&rest);
        let mut empty = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_actor_mailbox_rest(actor, &raw mut empty) };
        assert_eq!(empty.len, 0);
        assert!(empty.ptr.is_null());
    }

    /// **A bounded mailbox actually blocks.**
    ///
    /// The acceptance case for the bound, and it is here rather than in Buri
    /// because `core/actor::sendMessage` deliberately never reaches this wait —
    /// it runs the mailbox down before it answers, so a single-task program
    /// cannot see it. What can is a second thread posting into an actor
    /// somebody else drives, which is what this drives directly.
    ///
    /// **Bounded at both ends.** The "it is still waiting" half is a deadline
    /// of its own, so a post that wrongly succeeded fails this test instead of
    /// passing it; and the "it finished" half has a deadline too, so a post
    /// that never woke is a failure rather than a hang.
    #[test]
    fn a_full_mailbox_makes_a_post_wait_for_room() {
        let _sharing = sharing();
        let state = carried(0);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 1) };
        drop_ref(&state);

        let first = carried(1);
        let mut depth = 0i64;
        // SAFETY: a live one-element block, and a writable `i64`.
        let ok = unsafe { buri_rt_actor_mailbox_push(actor, first.ptr, first.len, &raw mut depth) };
        assert_eq!(ok, crate::BURI_OK);
        drop_ref(&first);

        let (posted, arrived) = channel();
        let waiter = thread::spawn(move || {
            let second = carried(2);
            let mut depth = 0i64;
            // SAFETY: a live one-element block, and a writable `i64`.
            let ok = unsafe {
                buri_rt_actor_mailbox_push(actor, second.ptr, second.len, &raw mut depth)
            };
            drop_ref(&second);
            posted.send((ok, depth)).ok();
        });

        // Still waiting: the mailbox holds its one message and nothing has
        // taken it, so the post cannot have been accepted.
        assert!(
            arrived.recv_timeout(Duration::from_millis(150)).is_err(),
            "a post into a full mailbox did not wait"
        );

        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_pop(actor, &raw mut out) },
            crate::BURI_OK
        );
        // SAFETY: the block the runtime handed back, still counted here.
        assert_eq!(unsafe { mark_of(&out) }, 1);
        drop_ref(&out);

        let (ok, depth) = arrived
            .recv_timeout(Duration::from_secs(5))
            .expect("the post never woke after the room was given back");
        assert_eq!(ok, crate::BURI_OK);
        assert_eq!(depth, 1);
        waiter.join().expect("the posting thread panicked");

        // The second message, and then the state, so the actor holds nothing
        // when the test ends.
        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_pop(actor, &raw mut out) },
            crate::BURI_OK
        );
        drop_ref(&out);
        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_close(actor, &raw mut out) },
            crate::BURI_OK
        );
        drop_ref(&out);
    }

    /// How long a bounded wait may take before the bound is what failed.
    ///
    /// Two orders of magnitude above the deadlines the two cases below set, so
    /// a loaded machine is not a failing one — the same number and the same
    /// argument as `http.rs`'s.
    const SOON: Duration = Duration::from_secs(5);

    /// **A post into a mailbox nobody will ever drain ends at the deadline.**
    ///
    /// The other half of `a_full_mailbox_makes_a_post_wait_for_room`, and the
    /// half the tls-hang doctrine is about: that test pops the message and
    /// proves the wait *ends when it should*, and this one never pops and
    /// proves it ends **at all**. Two actors each posting into the other's full
    /// mailbox is the shape in a program, and neither of them is at fault, so
    /// nothing in `core/actor` can be relied on to break it.
    ///
    /// Without [`ACTOR_DEADLINE`] this case does not fail — it hangs, until the
    /// job timeout kills the run without naming it, which is the outcome this
    /// repository has built the most machinery against.
    #[test]
    fn a_post_into_a_mailbox_nobody_drains_ends_at_the_deadline() {
        let state = carried(0);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 1) };
        drop_ref(&state);

        let first = carried(1);
        let mut depth = 0i64;
        // SAFETY: a live one-element block, and a writable `i64`.
        let ok = unsafe { buri_rt_actor_mailbox_push(actor, first.ptr, first.len, &raw mut depth) };
        assert_eq!(ok, crate::BURI_OK, "the first post filled the mailbox");
        drop_ref(&first);

        // And now nothing pops. The one permit is spent and no `mailboxPop`
        // will give it back.
        let second = carried(2);
        let started = Instant::now();
        // SAFETY: a live one-element block, and a writable `i64`.
        let answer = unsafe {
            push_within(
                actor,
                second.ptr,
                second.len,
                &raw mut depth,
                Duration::from_millis(80),
            )
        };
        let waited = started.elapsed();
        assert_eq!(answer, TIMED_OUT, "a mailbox nobody drains accepted a post");
        assert!(
            waited >= Duration::from_millis(60),
            "{waited:?} is not a wait at all"
        );
        assert!(waited < SOON, "the post waited {waited:?}");
        // The block was not taken, so this side still owns it — which is the
        // half of the answer that keeps a deadline from being a leak.
        drop_ref(&second);

        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_pop(actor, &raw mut out) },
            crate::BURI_OK
        );
        drop_ref(&out);
        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_close(actor, &raw mut out) },
            crate::BURI_OK
        );
        drop_ref(&out);
    }

    /// **A `stop` under a step that never ends gives the deadline up, not the
    /// process.**
    ///
    /// `stateTake` holds the baton for as long as the step runs, and a step is
    /// arbitrary Buri code — so a handler that loops for ever used to make
    /// `mailboxClose` wait for ever with it. The close still does everything
    /// that does not need the step: the mailbox is closed, every waiting post
    /// is answered, and `stateTake` refuses from here on. What it answers is
    /// `.None`, which is what a *second* close answers, and a step that does
    /// finish later gets its state back from `statePut`, for its own `onStop`.
    ///
    /// The close comes from another thread: one from the holder's own is a
    /// step stopping its own actor, which doesn't wait at all.
    #[test]
    fn a_close_under_a_step_that_never_ends_gives_up_at_the_deadline() {
        let state = carried(7);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 4) };
        drop_ref(&state);

        // A step begins and never puts the state back.
        let mut held = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_state_take(actor, &raw mut held) },
            crate::BURI_OK
        );

        let (answer, waited) = thread::spawn(move || {
            let mut out = nothing();
            let started = Instant::now();
            // SAFETY: a writable, aligned destination.
            let answer = unsafe { close_within(actor, &raw mut out, Duration::from_millis(80)) };
            (answer, started.elapsed())
        })
        .join()
        .unwrap();
        assert_eq!(
            answer, 0,
            "a close under a live step answered with a state it does not have"
        );
        assert!(
            waited >= Duration::from_millis(60),
            "{waited:?} is not a wait at all"
        );
        assert!(waited < SOON, "the close waited {waited:?}");

        // Closed all the same: the half of a `stop` that does not need the step
        // happened, so nothing may step this actor again.
        let mut refused = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_state_take(actor, &raw mut refused) },
            STOPPED
        );
        // The step finishes after all, and nothing takes its state back.
        let mut unput = nothing();
        assert_eq!(
            // SAFETY: a live one-element block, and a writable, aligned destination.
            unsafe { buri_rt_actor_state_put(actor, held.ptr, held.len, &raw mut unput) },
            crate::BURI_OK,
            "a state nothing waits for was kept"
        );
        assert_eq!(unput.len, 1);
        drop_ref(&unput);
        drop_ref(&held);
    }

    /// **A take says why it got no state**: [`WOULD_DEADLOCK`] at once for the
    /// caller's own step, and [`TIMED_OUT`] for another thread's step that
    /// outlasts the deadline.
    ///
    /// These are the two answers `core/actor::sendMessage` hands a program as
    /// `.WouldDeadlock` and `.TimedOut`. The deadline is the test's own, so the
    /// timeout takes eighty milliseconds rather than thirty seconds.
    #[test]
    fn a_take_answers_would_deadlock_for_itself_and_timed_out_for_a_step_that_outlasts_it() {
        let state = carried(5);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 4) };
        drop_ref(&state);

        let mut held = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_state_take(actor, &raw mut held) },
            crate::BURI_OK
        );

        let mut again = nothing();
        let started = Instant::now();
        // SAFETY: a writable, aligned destination.
        let answer = unsafe { take_within(actor, &raw mut again, Duration::from_secs(20)) };
        assert_eq!(
            answer, WOULD_DEADLOCK,
            "the holder's own take was not refused"
        );
        assert!(started.elapsed() < SOON, "the holder's own take waited");

        let other = thread::spawn(move || {
            let mut got = nothing();
            let started = Instant::now();
            // SAFETY: a writable, aligned destination.
            let answer = unsafe { take_within(actor, &raw mut got, Duration::from_millis(80)) };
            (answer, started.elapsed())
        });
        let (answer, waited) = other.join().unwrap();
        assert_eq!(
            answer, TIMED_OUT,
            "a take behind a step that outlasted it was not a timeout"
        );
        assert!(
            waited >= Duration::from_millis(60),
            "{waited:?} is not a wait at all"
        );
        assert!(waited < SOON, "the take waited {waited:?}");

        let mut unput = nothing();
        assert_eq!(
            // SAFETY: a live one-element block, and a writable, aligned destination.
            unsafe { buri_rt_actor_state_put(actor, held.ptr, held.len, &raw mut unput) },
            0,
            "a state the actor keeps was handed back"
        );
        drop_ref(&held);
        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_close(actor, &raw mut out) },
            crate::BURI_OK
        );
        drop_ref(&out);
    }

    /// **A take from a second thread waits for the step the first is running,
    /// and a stop answers one still waiting at once** (buri-lang/buri#205).
    ///
    /// The first half is the fix: the waiting take gets the state the step put
    /// back, rather than `.None` the moment it found the state out. The second
    /// is the path a program cannot time: a take queued behind a step that never
    /// ends is answered when the stop closes the baton, not at its own thirty
    /// seconds.
    #[test]
    fn a_take_waits_for_a_step_on_another_thread_and_a_stop_answers_it() {
        let _sharing = sharing();
        let state = carried(3);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 4) };
        drop_ref(&state);

        let mut held = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_state_take(actor, &raw mut held) },
            crate::BURI_OK
        );
        let taking = || {
            thread::spawn(move || {
                let mut got = nothing();
                // SAFETY: a writable, aligned destination.
                let answer = unsafe { buri_rt_actor_state_take(actor, &raw mut got) };
                if answer != crate::BURI_OK {
                    return None;
                }
                // SAFETY: the block the runtime handed back, still counted here.
                let mark = unsafe { mark_of(&got) };
                drop_ref(&got);
                Some(mark)
            })
        };

        let first = taking();
        thread::sleep(Duration::from_millis(50));
        assert!(
            !first.is_finished(),
            "a take answered while another thread held the state"
        );
        let mut unput = nothing();
        assert_eq!(
            // SAFETY: a live one-element block, and a writable, aligned destination.
            unsafe { buri_rt_actor_state_put(actor, held.ptr, held.len, &raw mut unput) },
            0,
            "a state the actor keeps was handed back"
        );
        drop_ref(&held);
        assert_eq!(
            first.join().unwrap(),
            Some(3),
            "the waiting take did not get the state back"
        );

        // The first taker never puts the state back, so this one waits behind a
        // step that never ends — until the stop.
        let second = taking();
        thread::sleep(Duration::from_millis(50));
        assert!(
            !second.is_finished(),
            "a take answered while another thread held the state"
        );
        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        let closed = unsafe { close_within(actor, &raw mut out, Duration::from_millis(80)) };
        assert_eq!(
            closed, 0,
            "a close under a live step answered with a state it does not have"
        );
        let started = Instant::now();
        while !second.is_finished() {
            assert!(
                started.elapsed() < SOON,
                "the stop left a waiting take waiting"
            );
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            second.join().unwrap(),
            None,
            "a take after the stop got a state"
        );
    }

    /// A `stop` while the mailbox is full does not leave the poster waiting:
    /// closing the room answers it `.None`, which `core/actor` reads as
    /// `.Err(.Stopped)`.
    #[test]
    fn closing_a_full_mailbox_answers_the_post_that_was_waiting() {
        let state = carried(0);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 1) };
        drop_ref(&state);
        let first = carried(1);
        let mut depth = 0i64;
        // SAFETY: a live one-element block, and a writable `i64`.
        unsafe { buri_rt_actor_mailbox_push(actor, first.ptr, first.len, &raw mut depth) };
        drop_ref(&first);

        let (posted, arrived) = channel();
        let waiter = thread::spawn(move || {
            let second = carried(2);
            let mut depth = 0i64;
            // SAFETY: a live one-element block, and a writable `i64`.
            let ok = unsafe {
                buri_rt_actor_mailbox_push(actor, second.ptr, second.len, &raw mut depth)
            };
            drop_ref(&second);
            posted.send(ok).ok();
        });
        assert!(arrived.recv_timeout(Duration::from_millis(150)).is_err());

        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_close(actor, &raw mut out) },
            crate::BURI_OK
        );
        // SAFETY: the block the runtime handed back is the state.
        assert_eq!(unsafe { mark_of(&out) }, 0);
        drop_ref(&out);

        assert_eq!(
            arrived
                .recv_timeout(Duration::from_secs(5))
                .expect("the post never woke"),
            0,
            "a post into a closed mailbox is `.None`"
        );
        waiter.join().expect("the posting thread panicked");
        // The message the closed mailbox never took is still the poster's, and
        // the poster released it: nothing here holds a second reference to it.
        let mut left = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_pop(actor, &raw mut left) },
            crate::BURI_OK
        );
        drop_ref(&left);
    }

    /// The state comes out once and goes back once, and a closed actor hands
    /// its final state to exactly one `mailboxClose`.
    #[test]
    fn an_actor_answers_its_final_state_once() {
        let state = carried(7);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 4) };
        drop_ref(&state);

        let mut held = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_state_take(actor, &raw mut held) },
            crate::BURI_OK
        );
        // SAFETY: the block the runtime handed back, still counted here.
        assert_eq!(unsafe { mark_of(&held) }, 7);
        // A second take by the holder finds the baton gone, and does not wait
        // for it.
        let mut again = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_state_take(actor, &raw mut again) },
            WOULD_DEADLOCK
        );

        let next = carried(8);
        let mut unput = nothing();
        assert_eq!(
            // SAFETY: a live one-element block, and a writable, aligned destination.
            unsafe { buri_rt_actor_state_put(actor, next.ptr, next.len, &raw mut unput) },
            0,
            "a state the actor keeps was handed back"
        );
        drop_ref(&next);
        drop_ref(&held);

        let mut out = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_close(actor, &raw mut out) },
            crate::BURI_OK
        );
        // SAFETY: the block the runtime handed back is what `statePut` stored.
        assert_eq!(
            unsafe { mark_of(&out) },
            8,
            "the close answers the *final* state"
        );
        drop_ref(&out);

        // Once. A second close is `.None`, which is what makes `onStop` run
        // exactly once without `core/actor` having to remember.
        let mut twice = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_close(actor, &raw mut twice) },
            0
        );
        // A post after it is `.None` too, and does not take the block.
        let late = carried(9);
        let mut depth = 0i64;
        // SAFETY: a live one-element block, and a writable `i64`.
        assert_eq!(
            unsafe { buri_rt_actor_mailbox_push(actor, late.ptr, late.len, &raw mut depth) },
            0
        );
        drop_ref(&late);
    }

    /// A `stop` that races a step waits for it: the close does not answer
    /// until the state is back, which is "`stop` lets the current message
    /// finish" enforced by the runtime rather than asked of the caller.
    #[test]
    fn a_close_waits_for_the_step_in_flight() {
        let _sharing = sharing();
        let state = carried(1);
        // SAFETY: a live one-element block.
        let actor = unsafe { opened(&state, 4) };
        drop_ref(&state);
        let mut held = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_state_take(actor, &raw mut held) },
            crate::BURI_OK
        );

        let (closed, arrived) = channel();
        let closer = thread::spawn(move || {
            let mut out = nothing();
            // SAFETY: a writable, aligned destination.
            let ok = unsafe { buri_rt_actor_mailbox_close(actor, &raw mut out) };
            if ok != crate::BURI_OK {
                closed.send((ok, 0u64)).ok();
                return;
            }
            // SAFETY: the block the runtime handed back, still counted here.
            let mark = unsafe { mark_of(&out) };
            drop_ref(&out);
            closed.send((ok, mark)).ok();
        });
        assert!(
            arrived.recv_timeout(Duration::from_millis(150)).is_err(),
            "a close answered while a step held the state"
        );

        let next = carried(2);
        let mut unput = nothing();
        assert_eq!(
            // SAFETY: a live one-element block, and a writable, aligned destination.
            unsafe { buri_rt_actor_state_put(actor, next.ptr, next.len, &raw mut unput) },
            0,
            "a state a close waits for was handed back"
        );
        drop_ref(&next);
        drop_ref(&held);

        let (ok, mark) = arrived
            .recv_timeout(Duration::from_secs(5))
            .expect("the close never woke after the state came back");
        assert_eq!(ok, crate::BURI_OK);
        assert_eq!(
            mark, 2,
            "the close answers what the step left, not what it started with"
        );
        closer.join().expect("the closing thread panicked");
    }

    /// A reply is answered once, read once, and its slot comes back at a new
    /// generation — so the handle that was just spent names nothing.
    #[test]
    fn a_reply_is_answered_once_and_its_handle_expires() {
        let _alone = replying_alone();
        let slot = buri_rt_actor_reply_open();
        let mut out = nothing();
        let value = carried(42);
        let mut ack = 0i64;
        // SAFETY: a live one-element block, and a writable `i64`.
        assert_eq!(
            unsafe { buri_rt_actor_reply_put(slot, value.ptr, value.len, &raw mut ack) },
            crate::BURI_OK
        );
        drop_ref(&value);
        // A second answer is refused rather than overwriting the first.
        let other = carried(43);
        // SAFETY: a live one-element block, and a writable `i64`.
        assert_eq!(
            unsafe { buri_rt_actor_reply_put(slot, other.ptr, other.len, &raw mut ack) },
            0
        );
        drop_ref(&other);

        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_reply_take(slot, &raw mut out) },
            crate::BURI_OK
        );
        // SAFETY: the block the runtime handed back, still counted here.
        assert_eq!(unsafe { mark_of(&out) }, 42);
        drop_ref(&out);

        // Spent, and the slot is reusable — but not through the old handle.
        // SAFETY: a writable, aligned destination.
        assert_eq!(unsafe { buri_rt_actor_reply_take(slot, &raw mut out) }, 0);
        let fresh = buri_rt_actor_reply_open();
        assert_ne!(fresh, slot, "a reused slot answers a new handle");
        let late = carried(1);
        // SAFETY: a live one-element block, and a writable `i64`.
        assert_eq!(
            unsafe { buri_rt_actor_reply_put(slot, late.ptr, late.len, &raw mut ack) },
            0,
            "the spent handle names nothing"
        );
        // SAFETY: a live one-element block, and a writable `i64`.
        assert_eq!(
            unsafe { buri_rt_actor_reply_put(fresh, late.ptr, late.len, &raw mut ack) },
            crate::BURI_OK
        );
        drop_ref(&late);
        let mut back = nothing();
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_reply_take(fresh, &raw mut back) },
            crate::BURI_OK
        );
        drop_ref(&back);
    }

    /// **A slot nobody answered comes back too, and the handle that named it
    /// stops naming anything.**
    ///
    /// One `sendMessage` opens one slot and takes it once, so a take that found
    /// no answer is a sender giving up rather than a sender that will come
    /// back. A slot left `Waiting` sat in the table for the life of the
    /// process, which is one leaked entry per message an actor never got to.
    /// And the step that finally runs afterwards must not write into whatever
    /// ask the index belongs to by then, which is what the generation does.
    #[test]
    fn a_slot_nobody_answered_comes_back_and_its_handle_expires() {
        let _alone = replying_alone();
        let slot = buri_rt_actor_reply_open();
        let mut out = nothing();
        // Nothing in it, and the take says so — but it spends the slot.
        // SAFETY: a writable, aligned destination.
        assert_eq!(unsafe { buri_rt_actor_reply_take(slot, &raw mut out) }, 0);

        // The index is back: the next open takes it, at a handle of its own.
        let fresh = buri_rt_actor_reply_open();
        assert_eq!(
            fresh & (REPLY_INDEX_MASK as i64),
            slot & (REPLY_INDEX_MASK as i64),
            "the abandoned slot was not given back"
        );
        assert_ne!(fresh, slot, "a reused slot answers a new handle");

        // The late answer names nothing, so the ask that owns the index now
        // keeps waiting rather than reading somebody else's value.
        let late = carried(7);
        let mut ack = 0i64;
        // SAFETY: a live one-element block, and a writable `i64`.
        assert_eq!(
            unsafe { buri_rt_actor_reply_put(slot, late.ptr, late.len, &raw mut ack) },
            0,
            "a late answer landed in a slot that had already been given back"
        );
        drop_ref(&late);

        // And the fresh handle still works.
        let value = carried(9);
        // SAFETY: a live one-element block, and a writable `i64`.
        assert_eq!(
            unsafe { buri_rt_actor_reply_put(fresh, value.ptr, value.len, &raw mut ack) },
            crate::BURI_OK
        );
        drop_ref(&value);
        // SAFETY: a writable, aligned destination.
        assert_eq!(
            unsafe { buri_rt_actor_reply_take(fresh, &raw mut out) },
            crate::BURI_OK
        );
        // SAFETY: the block the runtime handed back, still counted here.
        assert_eq!(unsafe { mark_of(&out) }, 9);
        drop_ref(&out);
    }

    /// A handle that names nothing answers `.None` from every entry rather
    /// than aborting: it cannot arise from a program, and a runtime that
    /// aborted on it would report a toolchain bug as a program error.
    #[test]
    fn a_handle_that_names_nothing_is_answered_and_not_aborted() {
        let mut list = nothing();
        let mut number = 0i64;
        let held = carried(1);
        for handle in [-1i64, i64::MAX] {
            // SAFETY: writable destinations, and a live one-element block.
            unsafe {
                assert_eq!(buri_rt_actor_mailbox_pop(handle, &raw mut list), 0);
                assert_eq!(buri_rt_actor_mailbox_close(handle, &raw mut list), 0);
                assert_eq!(buri_rt_actor_state_take(handle, &raw mut list), 0);
                assert_eq!(
                    buri_rt_actor_state_put(handle, held.ptr, held.len, &raw mut list),
                    0
                );
                assert_eq!(
                    buri_rt_actor_mailbox_push(handle, held.ptr, held.len, &raw mut number),
                    0
                );
                assert_eq!(buri_rt_actor_reply_take(handle, &raw mut list), 0);
                assert_eq!(
                    buri_rt_actor_reply_put(handle, held.ptr, held.len, &raw mut number),
                    0
                );
                // The scope table is the same rule, one table over.
                assert_eq!(
                    buri_rt_tasks_scope_push(handle, held.ptr, held.len, &raw mut number),
                    0
                );
                assert_eq!(buri_rt_tasks_scope_enter(handle), 0);
            }
            // The task a scope that is not there holds is none: an empty block.
            let mut task = nothing();
            // SAFETY: a writable, aligned destination.
            unsafe { buri_rt_tasks_scope_task_at(handle, 0, &raw mut task) };
            assert_eq!(task.len, 0, "a scope that is not there held a task");
            // The round is the one entry that answers a block on every path, so
            // it is asked for on its own and released here.
            let mut round = nothing();
            // SAFETY: a writable, aligned destination.
            unsafe { buri_rt_tasks_scope_round(handle, &raw mut round) };
            assert_eq!(round.len, 0, "a scope that is not there cut a round");
            drop_ref(&round);
        }
        drop_ref(&held);
    }

    // --- the scope table ------------------------------------------------------
    //
    // `core/tasks`'s six entries, driven the way the module drives them. The
    // scheduling itself is Buri's — the runtime queues a task, hands it back and
    // never enters one — so what these cases ask is the queue's own questions:
    // what comes back, in what order, how many times, and who is allowed to be
    // the drain.

    /// A scope is a queue: the tasks come back in the order they were spawned,
    /// each of them once, and the round after them is empty.
    #[test]
    fn a_scope_hands_its_tasks_back_in_the_order_they_were_spawned() {
        let scope = buri_rt_tasks_scope_open();
        for mark in 1..=3u64 {
            let task = carried(mark);
            let mut waiting = 0i64;
            // SAFETY: a live one-element block, and a writable `i64`.
            let ok =
                unsafe { buri_rt_tasks_scope_push(scope, task.ptr, task.len, &raw mut waiting) };
            assert_eq!(ok, crate::BURI_OK);
            assert_eq!(waiting, mark as i64, "the answer is the number waiting");
            drop_ref(&task);
        }

        let mut round = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_round(scope, &raw mut round) };
        assert_eq!(round.len, 3, "three spawns are a round of three");
        // SAFETY: the block just handed back holds three `i64`s.
        assert_eq!(unsafe { i64s(&round, 3) }, vec![0, 1, 2], "a round is 0..n");
        drop_ref(&round);

        for mark in 1..=3u64 {
            let mut out = nothing();
            let at = (mark - 1) as i64;
            // SAFETY: a writable, aligned destination.
            unsafe { buri_rt_tasks_scope_task_at(scope, at, &raw mut out) };
            assert_eq!(out.len, 1);
            // SAFETY: the block the runtime handed back, still counted here.
            assert_eq!(unsafe { mark_of(&out) }, mark, "out of order");
            drop_ref(&out);
            // And once: the reference `scopePush` took was given away above, so
            // a second take answering the block would be a task run twice.
            let mut twice = nothing();
            // SAFETY: a writable, aligned destination.
            unsafe { buri_rt_tasks_scope_task_at(scope, at, &raw mut twice) };
            assert_eq!(twice.len, 0, "a task was handed back twice");
        }

        // An index past the round is nothing, not a fault.
        for at in [3, -1] {
            let mut past = nothing();
            // SAFETY: a writable, aligned destination.
            unsafe { buri_rt_tasks_scope_task_at(scope, at, &raw mut past) };
            assert_eq!(past.len, 0, "a task outside the round was handed back");
        }

        // Everything waiting went into the round, so the next one ends the
        // drain.
        let mut after = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_round(scope, &raw mut after) };
        assert_eq!(
            after.len, 0,
            "a scope with nothing in it cut a round anyway"
        );
        drop_ref(&after);
    }

    /// A scope nothing was spawned into cuts an empty round, which is what ends
    /// `core/tasks::draining` before it runs anything at all.
    #[test]
    fn a_scope_that_was_never_spawned_into_cuts_an_empty_round() {
        let scope = buri_rt_tasks_scope_open();
        let mut round = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_round(scope, &raw mut round) };
        assert_eq!(round.len, 0);
        drop_ref(&round);
    }

    /// A task queued while a round is running is the *next* round, which is what
    /// makes "a task spawned by a task is waited for" true.
    #[test]
    fn a_task_spawned_during_a_round_is_the_next_round() {
        let scope = buri_rt_tasks_scope_open();
        let first = carried(11);
        let mut waiting = 0i64;
        // SAFETY: a live one-element block, and a writable `i64`.
        unsafe { buri_rt_tasks_scope_push(scope, first.ptr, first.len, &raw mut waiting) };
        drop_ref(&first);

        let mut round = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_round(scope, &raw mut round) };
        assert_eq!(round.len, 1);
        drop_ref(&round);

        // The round is cut and its one task is still in it: this is the moment
        // a running task spawns.
        let second = carried(22);
        // SAFETY: a live one-element block, and a writable `i64`.
        unsafe { buri_rt_tasks_scope_push(scope, second.ptr, second.len, &raw mut waiting) };
        assert_eq!(waiting, 1, "the new task is waiting, not in the round");
        drop_ref(&second);

        let mut held = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_task_at(scope, 0, &raw mut held) };
        assert_eq!(held.len, 1);
        // SAFETY: the block the runtime handed back, still counted here.
        assert_eq!(unsafe { mark_of(&held) }, 11, "the round kept its own task");
        drop_ref(&held);

        let mut next = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_round(scope, &raw mut next) };
        assert_eq!(
            next.len, 1,
            "the task spawned during the round was left behind"
        );
        drop_ref(&next);
        let mut late = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_task_at(scope, 0, &raw mut late) };
        assert_eq!(late.len, 1);
        // SAFETY: the block the runtime handed back, still counted here.
        assert_eq!(unsafe { mark_of(&late) }, 22);
        drop_ref(&late);
    }

    /// **One drain at a time, and an empty round is what gives it up.**
    ///
    /// `scopeOpen` answers a scope whose opener is already the drain, which is
    /// what keeps a `spawn` inside a body from running its task before the body
    /// has finished. A round with something in it keeps the drain, and only the
    /// empty one that ends `core/tasks::draining` lets it go, so a spawn after
    /// that finds no drain and becomes it.
    #[test]
    fn a_scope_has_one_drain_until_a_round_comes_back_empty() {
        let scope = buri_rt_tasks_scope_open();
        // The opener is the drain, so a second caller is not.
        assert_eq!(buri_rt_tasks_scope_enter(scope), 0);

        let task = carried(7);
        let mut waiting = 0i64;
        // SAFETY: a live one-element block, and a writable `i64`.
        unsafe { buri_rt_tasks_scope_push(scope, task.ptr, task.len, &raw mut waiting) };
        drop_ref(&task);
        let mut round = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_round(scope, &raw mut round) };
        assert_eq!(round.len, 1);
        drop_ref(&round);
        // A round with a task in it keeps the drain.
        assert_eq!(buri_rt_tasks_scope_enter(scope), 0);
        let mut held = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_task_at(scope, 0, &raw mut held) };
        assert_eq!(held.len, 1);
        drop_ref(&held);

        let mut empty = nothing();
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_tasks_scope_round(scope, &raw mut empty) };
        assert_eq!(empty.len, 0);
        drop_ref(&empty);
        // The empty round gave the drain up, so the next caller becomes it.
        assert_eq!(buri_rt_tasks_scope_enter(scope), 1);
        assert_eq!(buri_rt_tasks_scope_enter(scope), 0);
    }
}
