//! Whole-program work, spread over the cores the machine already has.
//!
//! It is at the top level for the reason the other top-level modules are: both
//! `build` and `compiler` need it and neither owns it. `build::actions` hashes
//! one codegen unit at a time and `compiler::middle::lower` lowers one function
//! at a time, and those are the two places where an incremental rebuild spends
//! its time on work that is `O(repoSize)` by construction — a content-addressed
//! `codegen` key cannot be computed without the program it names.
//!
//! # What this is allowed to change, and what it is not
//!
//! **Nothing about the answer.** [`map`] returns results in input order, and it
//! is only usable where the per-item function is a pure function of the item:
//! `Fn` rather than `FnMut`, `Sync` rather than `Send`, so a closure carrying
//! mutable state does not compile. Build output is compared byte for byte
//! (`two_checkouts_of_one_tree_build_identical_bytes`), and a pass whose output
//! depended on how the work was divided would be a pass that had to be measured
//! rather than trusted.
//!
//! **Not whether the work happens.** A worker that could not be started, or one
//! that did not finish, leaves its items to be computed here, in order, on the
//! calling thread. There is no path on which an item is skipped: a missing
//! result is recomputed rather than defaulted, so a panic-free fallback cannot
//! turn into a silently short answer — and a short answer is exactly the shape
//! that would corrupt a `link` key.
//!
//! # Helpers kept for the life of the process
//!
//! A build makes hundreds of [`map`] calls and a test build runs thousands of
//! helper threads' worth of them, so each call borrows helpers that live as
//! long as the process rather than starting threads of its own
//! (`map_items_with`). [`pool`] starts its own workers: `buri build` and
//! `buri test` hand it jobs that are not a pure function of an index, once a
//! command, and its workers live only as long as that call.

use std::sync::atomic::{AtomicUsize, Ordering};

/// The stack a worker gets.
///
/// The same reservation the toolchain's own main thread takes, and for the same
/// reason: every stage after parsing walks a tree by recursion, and a worker
/// running one of those stages needs the room the parser's depth bound was
/// chosen against. It is address space rather than memory — pages are committed
/// as they are touched — so a pass that recurses three deep pays for three.
pub const STACK: usize = 256 * 1024 * 1024;

/// How many workers to divide `len` items between.
///
/// Never more than there are items, so a program with four codegen units does
/// not start ten threads to leave six of them with nothing.
/// Under this many items the calling thread does the work itself: starting a
/// thread is tens of microseconds, and these functions are also called for a
/// package with three source files.
const WORTH_IT: usize = 4;

pub fn width(len: usize) -> usize {
    if len < WORTH_IT {
        return 1;
    }
    cores().clamp(1, len)
}

/// The cores whole-program work spreads over: all of them, or `BURI_THREADS`
/// where it's set. `BURI_THREADS=1` keeps that work on one thread, so a
/// profile's instruction counts hold still under load (design/PERFORMANCE.md §8).
pub fn cores() -> usize {
    static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CORES.get_or_init(|| {
        threads().unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |c| c.get()))
    })
}

/// `BURI_THREADS`, where it's set to a count.
fn threads() -> Option<usize> {
    static SET: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *SET.get_or_init(|| {
        std::env::var("BURI_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
    })
}

/// Whether `BURI_THREADS=1` asked for one thread. Threads running at once
/// interleave by the clock, even under callgrind, which moves a counted build's
/// cache misses from run to run (`design/PERFORMANCE.md` §6.82).
pub fn one_thread() -> bool {
    threads() == Some(1)
}

/// Runs `f` once fewer than [`cores`] calls of this are running in the whole
/// process.
///
/// It's for work that holds much memory while it runs, such as optimizing one
/// LLVM module. `buri build` builds programs side by side and each spreads its
/// units over every core, so without it a dozen programs would hold a dozen
/// cores' worth of modules each. The cores were busy either way, so it costs
/// no processor time.
pub fn on_a_core<R>(f: impl FnOnce() -> R) -> R {
    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            let mut on = on_cores();
            on.0 = on.0.saturating_sub(1);
            FREED.notify_one();
        }
    }
    let mut on = on_cores();
    while on.0 >= cores() {
        on = FREED
            .wait(on)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    on.0 = on.0.saturating_add(1);
    on.1 = on.1.max(on.0);
    drop(on);
    let _running = Running;
    f()
}

/// The [`on_a_core`] calls running, and the most there have been at once.
static ON_CORES: std::sync::Mutex<(usize, usize)> = std::sync::Mutex::new((0, 0));
static FREED: std::sync::Condvar = std::sync::Condvar::new();

fn on_cores() -> std::sync::MutexGuard<'static, (usize, usize)> {
    ON_CORES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The most [`on_a_core`] calls that have run at once.
pub fn most_on_cores() -> usize {
    on_cores().1
}

/// Frees `value` on a thread of its own.
///
/// The whole-program values a build produces are large — a monomorphized
/// program and a checked module set are tens of milliseconds of `free` at a
/// hundred thousand lines — and by the time they are dropped the answer the
/// command was asked for already exists. The work still happens; it stops
/// happening between the answer and the prompt.
///
/// One outstanding drop at a time. A `buri test --watch` loop hands one of
/// these over per pass, and the previous one is waited for first, so the
/// arrangement can never hold more than two programs at once — which is what
/// makes this a *deferred* free rather than a leak with a thread attached.
pub fn discard<T: Send + 'static>(value: T) {
    static PREVIOUS: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> =
        std::sync::Mutex::new(None);
    let mut slot = PREVIOUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(previous) = slot.take() {
        let _ = previous.join();
    }
    // With no thread to be had, the value was moved into the closure that could
    // not be started, so it has already been dropped where it stood.
    *slot = std::thread::Builder::new()
        .name("buri-discard".into())
        .spawn(move || drop(value))
        .ok();
}

/// Lets go of `value` without freeing it, in a process that ends once the
/// command answers.
///
/// The system takes the whole heap back at exit, so freeing a whole-program
/// value first is work nobody sees: 1–3% of the `other` profile row on a large
/// repository. `BURI_FREE_AT_EXIT=1` frees it anyway, for a leak checker run
/// over the toolchain itself.
pub fn leave<T>(value: T) {
    if std::env::var_os("BURI_FREE_AT_EXIT").is_some() {
        crate::profile::work(crate::profile::Work::ValuesFreedAtExit, 1);
        drop(value);
    } else {
        std::mem::forget(value);
    }
}

/// `f` over `0..len`, in parallel, with the results in index order.
pub fn map<R, F>(len: usize, f: F) -> Vec<R>
where
    R: Send,
    F: Fn(usize) -> R + Sync,
{
    map_items_with(&vec![(); len], || (), |(), i, ()| f(i))
}

/// The same, where each worker needs a scratch table of its own.
pub fn map_with<S, R, I, F>(len: usize, init: I, f: F) -> Vec<R>
where
    R: Send,
    I: Fn() -> S + Sync,
    F: Fn(&mut S, usize) -> R + Sync,
{
    map_items_with(&vec![(); len], init, |state, i, ()| f(state, i))
}

/// `f` over each of `items` and its index, in parallel, with the results in
/// index order.
pub fn map_items<T, R, F>(items: &[T], f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    map_items_with(items, || (), |(), i, item| f(i, item))
}

/// `f` over each of `items` and its index, in parallel, with each result
/// handed to `fold` in index order.
///
/// On one thread each result is folded as soon as it is made, while what `f`
/// wrote is still in the cache. Collecting every result first wrote each into
/// memory nothing had touched, and the fold then read it back from there.
pub fn fold_items<T, R, F, G>(items: &[T], f: F, mut fold: G)
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
    G: FnMut(R),
{
    if width(items.len()) <= 1 {
        items
            .iter()
            .enumerate()
            .for_each(|(i, item)| fold(f(i, item)));
    } else {
        crate::profile::work(crate::profile::Work::ResultsHeldForAFold, items.len());
        map_items(items, f).into_iter().for_each(fold);
    }
}

/// The same, where each worker needs a scratch table of its own.
///
/// `init` runs once per worker rather than once per item, because the tables
/// this exists for — a `Layouts` memo, a type interner — are worth building for
/// a few hundred items and are not worth building for one. It is a *scratch*
/// table by contract: `f` may read and write it, and the result of `f` may not
/// depend on which items came before, because how the items are divided between
/// workers is not fixed. A memo table satisfies that; a running total does not.
///
/// Items are taken one at a time from a shared cursor rather than dealt out in
/// contiguous blocks, because the items are codegen units and functions and
/// those differ in size by two orders of magnitude — a block of the wrong ones
/// leaves one worker running long after the rest have finished.
pub fn map_items_with<T, S, R, I, F>(items: &[T], init: I, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    I: Fn() -> S + Sync,
    F: Fn(&mut S, usize, &T) -> R + Sync,
{
    let len = items.len();
    let width = width(len);
    if width <= 1 {
        let mut state = init();
        return items
            .iter()
            .enumerate()
            .map(|(i, item)| f(&mut state, i, item))
            .collect();
    }
    let job = Job {
        items,
        init: &init,
        f: &f,
        next: AtomicUsize::new(0),
        phase: crate::profile::current(),
        tally: crate::profile::tally(),
        done: std::sync::Mutex::new(Vec::new()),
        state: std::marker::PhantomData,
    };
    {
        // The calling thread takes items beside the helpers. However it
        // leaves, by returning or by unwinding, `_lent` takes the job back and
        // waits for every helper still inside it first: they borrow `items`,
        // `init` and `f` from this frame.
        let _lent = HELPERS.lend(&job, width.saturating_sub(1));
        job.take_items();
    }
    let mut slots: Vec<Option<R>> = Vec::with_capacity(len);
    slots.resize_with(len, || None);
    for (i, value) in job
        .done
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        #[expect(
            clippy::indexing_slicing,
            reason = "a thread takes only indices below `len`, and `slots` holds `len`"
        )]
        let slot = &mut slots[i];
        *slot = Some(value);
    }
    // Every index that has no result — because a helper did not return — is
    // computed here. This is what makes the fallback a slower path rather than
    // a different answer.
    let mut out = Vec::with_capacity(len);
    let mut spare: Option<S> = None;
    for (i, (slot, item)) in slots.into_iter().zip(items).enumerate() {
        out.push(match slot {
            Some(value) => value,
            None => {
                let state = spare.get_or_insert_with(&init);
                f(state, i, item)
            }
        });
    }
    out
}

/// One [`map_items_with`] call, as its calling thread and its helpers see it.
struct Job<'a, T, S, R, I, F> {
    items: &'a [T],
    init: &'a I,
    f: &'a F,
    /// The next index nobody has taken.
    next: AtomicUsize,
    phase: Option<crate::profile::Phase>,
    tally: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// What each thread made, handed over as it leaves the job.
    done: std::sync::Mutex<Vec<(usize, R)>>,
    /// The scratch table each thread builds with `init`.
    state: std::marker::PhantomData<fn() -> S>,
}

impl<T, S, R, I, F> Job<'_, T, S, R, I, F>
where
    T: Sync,
    R: Send,
    I: Fn() -> S + Sync,
    F: Fn(&mut S, usize, &T) -> R + Sync,
{
    /// Takes items off the shared cursor until there are none, with a scratch
    /// table of this thread's own, built once it has an item to use it on.
    fn take_items(&self) {
        let mut done: Vec<(usize, R)> = Vec::new();
        let mut state: Option<S> = None;
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = self.items.get(i) else {
                break;
            };
            let state = state.get_or_insert_with(self.init);
            done.push((i, (self.f)(state, i, item)));
        }
        if !done.is_empty() {
            self.done
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .append(&mut done);
        }
    }

    /// [`take_items`](Self::take_items) on a helper, in the phase and tally of
    /// the thread that made the job. A helper that panics hands back nothing,
    /// and the calling thread computes what it had taken.
    ///
    /// # Safety
    ///
    /// `job` points at a live `Job` of exactly this type.
    unsafe fn help(job: *const ()) {
        // SAFETY: the caller's contract.
        let job = unsafe { &*job.cast::<Self>() };
        let _phase = crate::profile::adopt(job.phase);
        crate::profile::tallied(std::sync::Arc::clone(&job.tally), || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.take_items()));
        });
    }
}

/// The threads that help [`map_items_with`] calls, started as the calls first
/// want them and kept for the life of the process.
///
/// A build makes hundreds of these calls and a test build thousands of threads'
/// worth of them. Each thread started with a [`STACK`]-sized stack cost about
/// 400k instructions, most of them in the kernel, so starting them afresh for
/// every call cost one to two billion instructions a build. There are at most
/// [`cores`] of them, less the calling thread, which always takes items itself.
/// So a call another call holds the helpers from still finishes, on its own
/// thread, and a call made from inside a helper's item can never wait on a
/// helper waiting on it.
struct Helpers {
    state: std::sync::Mutex<HelperState>,
    /// A job was lent.
    lent: std::sync::Condvar,
    /// A helper left a job.
    left: std::sync::Condvar,
}

struct HelperState {
    jobs: Vec<Lent>,
    /// Ids for [`Lent`].
    next: u64,
    /// Helpers started, and those waiting for a job or about to.
    started: usize,
    idle: usize,
}

/// A job lent to the helpers: the address of a [`Job`], the function that runs
/// it, how many more helpers it wants, and how many are inside it.
struct Lent {
    id: u64,
    job: *const (),
    run: unsafe fn(*const ()),
    wanted: usize,
    inside: usize,
}

// SAFETY: `job` points at a `Job` whose fields are `Sync`, and it is read only
// while the thread that lent it is waiting for it in `Lending::drop`.
unsafe impl Send for Lent {}

static HELPERS: Helpers = Helpers {
    state: std::sync::Mutex::new(HelperState {
        jobs: Vec::new(),
        next: 0,
        started: 0,
        idle: 0,
    }),
    lent: std::sync::Condvar::new(),
    left: std::sync::Condvar::new(),
};

/// A job [`Helpers::lend`] lent. Dropping it takes the job back.
struct Lending {
    id: u64,
}

impl Helpers {
    fn lock(&self) -> std::sync::MutexGuard<'_, HelperState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Offers `job` to up to `wanted` helpers, starting helpers until the jobs
    /// lent want no more than are idle, or there are [`cores`] less one.
    fn lend<T, S, R, I, F>(&'static self, job: &Job<'_, T, S, R, I, F>, wanted: usize) -> Lending
    where
        T: Sync,
        R: Send,
        I: Fn() -> S + Sync,
        F: Fn(&mut S, usize, &T) -> R + Sync,
    {
        let mut state = self.lock();
        state.next = state.next.wrapping_add(1);
        let id = state.next;
        state.jobs.push(Lent {
            id,
            job: std::ptr::from_ref(job).cast(),
            run: Job::<T, S, R, I, F>::help,
            wanted,
            inside: 0,
        });
        let unclaimed: usize = state.jobs.iter().map(|j| j.wanted).sum();
        let room = cores().saturating_sub(1).saturating_sub(state.started);
        let start = unclaimed.saturating_sub(state.idle).min(room);
        // Started under the lock, which a new helper waits on before it looks
        // for a job. At most [`cores`] less one start in a process. No thread
        // to be had is a machine problem: the helpers that are running take
        // the items, and the calling thread the rest.
        let started = (0..start)
            .filter(|_| {
                std::thread::Builder::new()
                    .name("buri-worker".into())
                    .stack_size(STACK)
                    .spawn(|| HELPERS.serve())
                    .is_ok()
            })
            .count();
        crate::profile::work(crate::profile::Work::HelperThreadsStarted, started);
        state.started = state.started.saturating_add(started);
        state.idle = state.idle.saturating_add(started);
        drop(state);
        for _ in 0..wanted {
            self.lent.notify_one();
        }
        Lending { id }
    }

    /// A helper's life: take a lent job that wants one, run it, and again.
    fn serve(&self) {
        let mut state = self.lock();
        loop {
            let found = state.jobs.iter_mut().find(|j| j.wanted > 0).map(|j| {
                j.wanted = j.wanted.saturating_sub(1);
                j.inside = j.inside.saturating_add(1);
                (j.id, j.job, j.run)
            });
            let Some((id, job, run)) = found else {
                state = self
                    .lent
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            };
            state.idle = state.idle.saturating_sub(1);
            drop(state);
            // SAFETY: `run` is the `help` of the type `job` points at, and the
            // job stays where it is until `inside` is back to 0 below.
            unsafe { run(job) };
            state = self.lock();
            state.idle = state.idle.saturating_add(1);
            // The job is still lent: `Lending::drop` keeps it while anyone is
            // inside.
            state
                .jobs
                .iter_mut()
                .filter(|j| j.id == id)
                .for_each(|j| j.inside = j.inside.saturating_sub(1));
            self.left.notify_all();
        }
    }
}

impl Drop for Lending {
    /// Wants no more helpers for the job, waits for those inside it to leave,
    /// and forgets it.
    fn drop(&mut self) {
        let mut state = HELPERS.lock();
        state
            .jobs
            .iter_mut()
            .filter(|j| j.id == self.id)
            .for_each(|j| j.wanted = 0);
        while state
            .jobs
            .iter()
            .filter(|j| j.id == self.id)
            .any(|j| j.inside > 0)
        {
            state = HELPERS
                .left
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        state.jobs.retain(|j| j.id != self.id);
    }
}

/// How much memory this machine has, in bytes, where it can say.
pub fn memory_bytes() -> Option<u64> {
    unsafe extern "C" {
        fn sysconf(name: i32) -> i64;
    }
    #[cfg(target_os = "macos")]
    const PHYS_PAGES: i32 = 200;
    #[cfg(target_os = "macos")]
    const PAGE_SIZE: i32 = 29;
    #[cfg(not(target_os = "macos"))]
    const PHYS_PAGES: i32 = 85;
    #[cfg(not(target_os = "macos"))]
    const PAGE_SIZE: i32 = 30;
    // SAFETY: `sysconf` reads a system constant and touches no memory of ours.
    let (pages, size) = unsafe { (sysconf(PHYS_PAGES), sysconf(PAGE_SIZE)) };
    let pages = u64::try_from(pages).ok()?;
    let size = u64::try_from(size).ok()?;
    pages.checked_mul(size).filter(|&bytes| bytes > 0)
}

/// A queue of jobs and the workers that take them, for work that is not a pure
/// function of an index: `buri test` checks, builds and runs its suites on one.
///
/// A job may queue more jobs. A *heavy* job makes a whole program, and is
/// queued with the bytes it is expected to hold. A worker takes one only while
/// the heavy jobs already holding a program leave that much of the pool's
/// budget, and takes the next light job meanwhile. A heavy job larger than the
/// whole budget still runs, alone, rather than never. It holds its program from
/// the moment it is taken until it drops the [`Held`] its worker hands it,
/// which is usually long before it finishes: a suite emits or links, lets go of
/// its program, and only then runs.
///
/// The budget applies when a job is taken rather than when it is queued, so
/// queueing never waits. That is what lets a job queue heavy jobs while it
/// holds a program itself: a queue that waited could fill with jobs waiting
/// for room that only they would free.
pub struct Queue<J> {
    state: std::sync::Mutex<QueueState<J>>,
    ready: std::sync::Condvar,
    budget: u64,
    width: std::sync::Arc<Width>,
}

struct QueueState<J> {
    /// Each job with the bytes it holds, `0` for a light one.
    jobs: std::collections::VecDeque<(J, u64)>,
    /// Light jobs that run what is already built, taken only when no job in
    /// `jobs` can be ([`Queue::push_later`]): by rank, highest first, and in
    /// the order queued within a rank.
    later: std::collections::BTreeMap<(std::cmp::Reverse<u64>, u64), J>,
    /// How many jobs [`Queue::push_later`] has queued, which orders a rank.
    queued_later: u64,
    /// The bytes the heavy jobs holding a program are expected to hold.
    held: u64,
    /// How many heavy jobs hold a program.
    holding: usize,
    /// The most there have been at once, and the most bytes they were
    /// expected to hold ([`Queue::most_held`]).
    most: (usize, u64),
    closed: bool,
}

/// What a [`Held`] tells when it is dropped.
trait Release {
    fn release(&self, bytes: u64);
}

impl<J> Release for Queue<J> {
    fn release(&self, bytes: u64) {
        let mut state = self.lock();
        state.held = state.held.saturating_sub(bytes);
        state.holding = state.holding.saturating_sub(1);
        drop(state);
        self.ready.notify_all();
    }
}

/// A heavy job's claim on the pool's budget. Dropping it says the job no longer
/// holds its program, and gives its bytes back. A light job's claims nothing.
#[must_use = "dropping it at once lets another program in while this one is still held"]
pub struct Held<'a> {
    room: Option<(&'a dyn Release, u64)>,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some((room, bytes)) = self.room {
            room.release(bytes);
        }
    }
}

impl<J> Queue<J> {
    fn lock(&self) -> std::sync::MutexGuard<'_, QueueState<J>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queues a job behind the others. `bytes` is what a heavy job is expected
    /// to hold, and `0` makes the job light.
    pub fn push(&self, job: J, bytes: u64) {
        self.lock().jobs.push_back((job, bytes));
        self.ready.notify_one();
    }

    /// Queues a light job that runs something already built, such as a test
    /// binary. It is taken only when no job [`Queue::push`] queued can be, so
    /// everything waiting to be built is built — and linked — first, and the
    /// runs fill the workers the builds leave idle. A higher `rank` goes
    /// ahead of the runs queued with a lower one, and behind those queued
    /// with its own.
    pub fn push_later(&self, job: J, rank: u64) {
        let mut state = self.lock();
        let order = state.queued_later;
        state.queued_later = order.saturating_add(1);
        state.later.insert((std::cmp::Reverse(rank), order), job);
        drop(state);
        self.ready.notify_one();
    }

    /// The first job a worker may start: the first light one, or the first
    /// heavy one the budget has room for, whichever is queued first; and only
    /// when there is neither, the highest-ranked run.
    fn take(&self) -> Option<(J, Held<'_>)> {
        self.take_or(true)
    }

    /// The job [`Queue::take`] would start, without waiting for one: `None`
    /// when there is none to start now.
    fn take_now(&self) -> Option<(J, Held<'_>)> {
        self.take_or(false)
    }

    fn take_or(&self, wait: bool) -> Option<(J, Held<'_>)> {
        let mut state = self.lock();
        loop {
            let held = state.held;
            let fits =
                |bytes: u64| bytes == 0 || held == 0 || held.saturating_add(bytes) <= self.budget;
            let at = state.jobs.iter().position(|(_, bytes)| fits(*bytes));
            if let Some((job, bytes)) = at.and_then(|at| state.jobs.remove(at)) {
                state.held = state.held.saturating_add(bytes);
                if bytes > 0 {
                    state.holding = state.holding.saturating_add(1);
                    let (programs, most) = state.most;
                    state.most = (programs.max(state.holding), most.max(state.held));
                }
                let room: &dyn Release = self;
                return Some((
                    job,
                    Held {
                        room: (bytes > 0).then_some((room, bytes)),
                    },
                ));
            }
            if let Some((_, job)) = state.later.pop_first() {
                return Some((job, Held { room: None }));
            }
            if state.closed || !wait {
                return None;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// The most heavy jobs that have held a program at once, and the most
    /// bytes the ones holding one have been expected to hold between them.
    pub fn most_held(&self) -> (usize, u64) {
        self.lock().most
    }

    fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
        self.width.close();
    }
}

/// How many of a [`pool`]'s jobs count against its width: each job a worker
/// has taken, or is waiting to take, less those [`aside_while_idle`] has found
/// waiting with nothing to run.
struct Width {
    limit: usize,
    state: std::sync::Mutex<WidthState>,
    freed: std::sync::Condvar,
}

struct WidthState {
    counted: usize,
    /// The places [`aside_while_idle`] has set aside.
    aside: usize,
    closed: bool,
}

impl Width {
    fn lock(&self) -> std::sync::MutexGuard<'_, WidthState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A place among the counted jobs, once there's room for one; `None`
    /// once the pool is closed. A `spare` worker gets one only while a place
    /// is set aside: it's there to run jobs in the place of one that waits.
    fn enter(self: &std::sync::Arc<Self>, spare: bool) -> Option<std::sync::Arc<Place>> {
        let mut state = self.lock();
        while !state.closed && !(state.counted < self.limit && (!spare || state.aside > 0)) {
            state = self
                .freed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if state.closed {
            return None;
        }
        state.counted = state.counted.saturating_add(1);
        Some(std::sync::Arc::new(Place {
            width: std::sync::Arc::clone(self),
            counted: std::sync::atomic::AtomicBool::new(true),
        }))
    }

    /// Whether the worker whose job just ended keeps `place` for its next job
    /// rather than handing it back and waiting for one again: while the count
    /// is within the width, and for a spare only while a place is still set
    /// aside. So which worker takes the next job doesn't depend on which
    /// thread wakes first. One worker runs the jobs one after another, as one
    /// thread would, and a spare gives way once the job it stood in for runs
    /// again. A job's place is counted again by the time it ends: its
    /// [`Aside`] has dropped.
    fn keep(&self, spare: bool) -> bool {
        let state = self.lock();
        state.counted <= self.limit && (!spare || state.aside > 0)
    }

    fn close(&self) {
        self.lock().closed = true;
        self.freed.notify_all();
    }
}

/// One worker's place in its pool's width, counted or set aside.
struct Place {
    width: std::sync::Arc<Width>,
    /// Changed only under `width`'s lock.
    counted: std::sync::atomic::AtomicBool,
}

impl Place {
    /// Counts this place against the width again, or stops counting it and
    /// lets a waiting worker in. A place counted again may leave more jobs
    /// running than the width for a while: nothing stops a process that has
    /// woken, so the next job waits until the count is back under it.
    fn count(&self, counted: bool) {
        let mut state = self.width.lock();
        if self.counted.swap(counted, Ordering::Relaxed) == counted {
            return;
        }
        if counted {
            state.counted = state.counted.saturating_add(1);
            state.aside = state.aside.saturating_sub(1);
        } else {
            state.counted = state.counted.saturating_sub(1);
            state.aside = state.aside.saturating_add(1);
            // A spare waits for this as well as for room.
            self.width.freed.notify_all();
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // Counted again first, so it leaves the count rather than the aside.
        self.count(true);
        let mut state = self.width.lock();
        state.counted = state.counted.saturating_sub(1);
        self.width.freed.notify_all();
    }
}

thread_local! {
    /// The place of the [`pool`] job running on this thread, if one is.
    static PLACE: std::cell::RefCell<Option<std::sync::Arc<Place>>> =
        const { std::cell::RefCell::new(None) };
}

/// How often [`aside_while_idle`] looks at its process.
const LOOK: std::time::Duration = std::time::Duration::from_millis(100);

/// How many looks in a row must find no thread of the process runnable before
/// its job is set aside: a second.
const QUIET_LOOKS: u32 = 10;

/// While the answer lives, the [`pool`] job on this thread stops counting
/// against the pool's width whenever process `pid` has had no thread runnable
/// for a second, and counts again as soon as one is.
///
/// It's for a job that does nothing but wait on a process, such as a test
/// waiting out a thirty-second deadline. The place it held lets another job
/// start, so the machine isn't left a core short while it waits. Nothing
/// about the waiting process changes; it only stops holding the next job
/// back. It looks for a runnable thread rather than processor time, because
/// on macOS a busy thread that never yields can leave its time unread for
/// seconds, and it's runnable throughout.
///
/// One thread looks at every watched process, and sleeps while there is none,
/// so a run of many short processes starts no thread per process and wakes
/// once a look rather than once a look per process.
///
/// Outside a pool job it does nothing.
#[must_use = "dropping it at once stops the watch"]
pub fn aside_while_idle(pid: u32) -> Aside {
    let place = PLACE.with(|p| p.borrow().clone());
    let id = place.map(|place| {
        static WATCHER: std::sync::Once = std::sync::Once::new();
        WATCHER.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("buri-idle".into())
                .stack_size(64 * 1024)
                .spawn(watch);
        });
        let mut watched = watched();
        watched.next = watched.next.wrapping_add(1);
        let id = watched.next;
        watched.all.push(Watched {
            id,
            pid,
            place,
            quiet: 0,
        });
        drop(watched);
        WATCHING.added.notify_one();
        id
    });
    Aside { id }
}

/// The processes [`aside_while_idle`] watches, and word that one was added.
struct Watching {
    watched: std::sync::Mutex<WatchedAll>,
    added: std::sync::Condvar,
}

struct WatchedAll {
    /// The last id handed out.
    next: u64,
    all: Vec<Watched>,
}

/// One watched process: its job's place, and how many looks in a row have
/// found it with no thread runnable.
struct Watched {
    id: u64,
    pid: u32,
    place: std::sync::Arc<Place>,
    quiet: u32,
}

static WATCHING: Watching = Watching {
    watched: std::sync::Mutex::new(WatchedAll {
        next: 0,
        all: Vec::new(),
    }),
    added: std::sync::Condvar::new(),
};

fn watched() -> std::sync::MutexGuard<'static, WatchedAll> {
    WATCHING
        .watched
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The watching thread: every [`LOOK`], each watched process is looked at and
/// its job's place counted or set aside. A process is looked at without the
/// lock held, and only a watch still there afterwards is changed, under it,
/// so a watch that ended meanwhile keeps the count its end gave it.
fn watch() {
    let mut all = watched();
    let mut looked = std::time::Instant::now();
    loop {
        if all.all.is_empty() {
            all = WATCHING
                .added
                .wait(all)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            looked = std::time::Instant::now();
            continue;
        }
        let waited = looked.elapsed();
        if waited < LOOK {
            all = WATCHING
                .added
                .wait_timeout(all, LOOK.saturating_sub(waited))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
            continue;
        }
        looked = std::time::Instant::now();
        let pids: Vec<(u64, u32)> = all.all.iter().map(|w| (w.id, w.pid)).collect();
        drop(all);
        let runs: Vec<(u64, bool)> = pids.iter().map(|&(id, pid)| (id, os::runs(pid))).collect();
        all = watched();
        for (id, runs) in runs {
            for w in all.all.iter_mut().filter(|w| w.id == id) {
                w.quiet = if runs { 0 } else { w.quiet.saturating_add(1) };
                w.place.count(w.quiet < QUIET_LOOKS);
            }
        }
    }
}

/// [`aside_while_idle`]'s watch. Dropping it ends the watch and counts the
/// job's place again.
pub struct Aside {
    id: Option<u64>,
}

impl Drop for Aside {
    fn drop(&mut self) {
        let ended = self.id.and_then(|id| {
            let mut all = watched();
            let at = all.all.iter().position(|w| w.id == id);
            at.map(|at| all.all.swap_remove(at))
        });
        let _ = ended.map(|w| w.place.count(true));
    }
}

/// Whether a process has a thread on a core or waiting for one. A process
/// that is gone, or one the system won't say about, has none.
#[cfg(target_os = "macos")]
mod os {
    /// `PROC_PIDTASKINFO`'s `proc_taskinfo`, in `<sys/proc_info.h>`'s order.
    #[repr(C)]
    #[derive(Default)]
    struct TaskInfo {
        sizes_and_times: [u64; 6],
        counts: [i32; 10],
        numrunning: i32,
        priority: i32,
    }

    unsafe extern "C" {
        fn proc_pidinfo(
            pid: i32,
            flavor: i32,
            arg: u64,
            buffer: *mut std::ffi::c_void,
            size: i32,
        ) -> i32;
    }

    pub fn runs(pid: u32) -> bool {
        const PROC_PIDTASKINFO: i32 = 4;
        const SIZE: i32 = std::mem::size_of::<TaskInfo>() as i32;
        let mut info = TaskInfo::default();
        let buffer: *mut TaskInfo = &mut info;
        // SAFETY: the kernel writes at most `SIZE` bytes, a `proc_taskinfo`,
        // into `info`. A call that fails writes nothing, and the zero left
        // there reads as no thread running.
        let _ = unsafe {
            proc_pidinfo(
                i32::try_from(pid).unwrap_or(-1),
                PROC_PIDTASKINFO,
                0,
                buffer.cast(),
                SIZE,
            )
        };
        info.numrunning > 0
    }
}

#[cfg(not(target_os = "macos"))]
mod os {
    /// Whether any of `/proc/<pid>/task/*/stat` is in state `R` or `D`. The
    /// state follows the name's closing bracket, and a name may hold one.
    pub fn runs(pid: u32) -> bool {
        std::fs::read_dir(format!("/proc/{pid}/task"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|thread| {
                std::fs::read_to_string(thread.path().join("stat"))
                    .ok()
                    .and_then(|stat| {
                        stat.rsplit_once(')')
                            .and_then(|(_, after)| after.split_whitespace().next())
                            .map(|state| matches!(state, "R" | "D"))
                    })
                    .unwrap_or(false)
            })
    }
}

/// Starts `width` workers running `work`, and hands `drive` the queue and the
/// results. Returns once `drive` does and the workers have stopped, or `None`
/// at once when the machine has no thread for any worker.
///
/// The heavy jobs holding a program at once are expected to hold at most
/// `budget` bytes between them. It limits nothing else: a job that has dropped
/// its [`Held`] leaves its worker free to run beside the others, so `width`
/// jobs can always be in flight. So can more, while some of them are set aside
/// waiting on an idle process ([`aside_while_idle`]).
///
/// `work` hands its result back by returning it, and may hand more back on the
/// way with the [`Tell`] it is given. A job that panics hands back its panic,
/// which [`Results::recv`] raises again on `drive`'s thread, so `drive` never
/// waits for a result that will not come.
///
/// Under [`one_thread`], a pool one job wide starts no worker: `drive`'s
/// thread runs each job when it waits for a result, in the order a worker
/// would have taken them.
pub fn pool<J, R, T>(
    width: usize,
    budget: u64,
    work: impl Fn(J, Held<'_>, &Queue<J>, &Tell<'_, R>) -> R + Sync,
    drive: impl FnOnce(&Queue<J>, &Results<'_, R>) -> T,
) -> Option<T>
where
    J: Send,
    R: Send,
{
    let queue = Queue {
        state: std::sync::Mutex::new(QueueState {
            jobs: std::collections::VecDeque::new(),
            later: std::collections::BTreeMap::new(),
            queued_later: 0,
            held: 0,
            holding: 0,
            most: (0, 0),
            closed: false,
        }),
        ready: std::sync::Condvar::new(),
        budget,
        width: std::sync::Arc::new(Width {
            limit: width.max(1),
            state: std::sync::Mutex::new(WidthState {
                counted: 0,
                aside: 0,
                closed: false,
            }),
            freed: std::sync::Condvar::new(),
        }),
    };
    let results = Results {
        inbox: std::sync::Mutex::new(std::collections::VecDeque::new()),
        arrived: std::sync::Condvar::new(),
        inline: std::sync::OnceLock::new(),
    };
    let phase = crate::profile::current();
    if width <= 1 && one_thread() {
        let next = || {
            let Some((job, held)) = queue.take_now() else {
                return false;
            };
            let _phase = crate::profile::adopt(phase);
            let tell = Tell { results: &results };
            results.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || work(job, held, &queue, &tell),
            )));
            true
        };
        let _ = results.inline.set(&next);
        let _closing = Closing(&queue);
        return Some(drive(&queue, &results));
    }
    let tally = crate::profile::tally();
    std::thread::scope(|scope| {
        // A worker the machine has no thread for leaves its jobs to the ones
        // that started. Twice the width, so each job set aside while it waits
        // ([`aside_while_idle`]) has a spare worker to take the next job in
        // its place. The first `width` to start aren't spares.
        let mut started = 0;
        for _ in 0..width.max(1).saturating_mul(2) {
            let spare = started >= width.max(1);
            let (queue, work, results) = (&queue, &work, &results);
            let tally = tally.clone();
            let spawned = std::thread::Builder::new()
                .name("buri-job".into())
                .stack_size(STACK)
                .spawn_scoped(scope, move || {
                    let _phase = crate::profile::adopt(phase);
                    crate::profile::tallied(tally, || {
                        let tell = Tell { results };
                        let mut kept = None;
                        loop {
                            let place = match kept.take() {
                                Some(place) => place,
                                None => match queue.width.enter(spare) {
                                    Some(place) => place,
                                    None => break,
                                },
                            };
                            let Some((job, held)) = queue.take() else {
                                break;
                            };
                            PLACE.with(|p| *p.borrow_mut() = Some(std::sync::Arc::clone(&place)));
                            // A job that panics drops its `Held` as it
                            // unwinds.
                            results.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                || work(job, held, queue, &tell),
                            )));
                            PLACE.with(|p| p.borrow_mut().take());
                            kept = queue.width.keep(spare).then_some(place);
                        }
                    });
                })
                .is_ok();
            started = started.saturating_add(usize::from(spawned));
        }
        // Closed on the way out however `drive` leaves. If it panicked, the
        // workers would otherwise wait on the queue and the scope on them.
        let _closing = Closing(&queue);
        (started > 0).then(|| drive(&queue, &results))
    })
}

struct Closing<'q, J>(&'q Queue<J>);

impl<J> Drop for Closing<'_, J> {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// The results of a [`pool`]'s jobs, in the order they were handed back.
pub struct Results<'a, R> {
    inbox: std::sync::Mutex<std::collections::VecDeque<std::thread::Result<R>>>,
    arrived: std::sync::Condvar,
    /// Under [`one_thread`], runs the next job on the thread that waits for a
    /// result, and says whether there was one.
    inline: std::sync::OnceLock<&'a (dyn Fn() -> bool + Sync)>,
}

impl<R> Results<'_, R> {
    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::VecDeque<std::thread::Result<R>>> {
        self.inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The next result, waiting for one. A job that panicked raises its panic
    /// here.
    pub fn recv(&self) -> R {
        let mut inbox = self.lock();
        loop {
            if let Some(next) = inbox.pop_front() {
                return next.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            }
            if let Some(next) = self.inline.get() {
                drop(inbox);
                let ran = next();
                inbox = self.lock();
                if ran {
                    continue;
                }
            }
            inbox = self
                .arrived
                .wait(inbox)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn send(&self, result: std::thread::Result<R>) {
        self.lock().push_back(result);
        self.arrived.notify_one();
    }
}

/// How a job hands back a result before its last one.
pub struct Tell<'r, R> {
    results: &'r Results<'r, R>,
}

impl<R> Tell<'_, R> {
    /// Hands `result` to `drive` now, ahead of anything this job queues next.
    pub fn tell(&self, result: R) {
        self.results.send(Ok(result));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The order of the results is the order of the indices, whatever order the
    /// work happened in. Everything else here rests on that: a `codegen` key
    /// list that came back shuffled would name each unit's object with another
    /// unit's key.
    #[test]
    fn results_come_back_in_index_order() {
        let out = map(1000, |i| i * 2);
        assert_eq!(out.len(), 1000);
        for (i, value) in out.iter().enumerate() {
            assert_eq!(*value, i * 2);
        }
    }

    /// A call made from inside another's item finishes, even with every
    /// helper busy: the thread that makes a call always takes its items too.
    #[test]
    fn a_call_inside_an_item_finishes() {
        let out = map(64, |i| map(64, |j| i * j).iter().sum::<usize>());
        let expected: Vec<usize> = (0..64).map(|i| i * (0..64).sum::<usize>()).collect();
        assert_eq!(out, expected);
    }

    /// Calls from many threads at once share the helpers, and each gets its
    /// own answer.
    #[test]
    fn calls_from_many_threads_get_their_own_answers() {
        std::thread::scope(|scope| {
            let calls: Vec<_> = (0..16)
                .map(|t| scope.spawn(move || map(500, |i| i * t)))
                .collect();
            for (t, call) in calls.into_iter().enumerate() {
                let out = call.join().unwrap();
                assert!(out.iter().enumerate().all(|(i, v)| *v == i * t), "{t}");
            }
        });
    }

    /// The degenerate widths, which are the ones a small repository takes.
    #[test]
    fn no_items_and_one_item_are_answers_rather_than_special_cases() {
        assert!(map(0, |i: usize| i).is_empty());
        assert_eq!(map(1, |i| i + 7), vec![7]);
        assert_eq!(width(0), 1);
        assert_eq!(width(1), 1);
        assert!(width(2) <= 2);
    }

    /// A counted region counts the workers it starts: the same work spread
    /// over them costs about what it costs on one thread. Where nothing
    /// counts, both read 0.
    #[test]
    fn a_counted_region_counts_its_workers() {
        let spin = |i: usize| (0..200_000u64).fold(i as u64, |a, k| std::hint::black_box(a ^ k));
        let (_, alone) = crate::profile::counted(|| (0..16).map(spin).collect::<Vec<_>>());
        let (_, spread) = crate::profile::counted(|| map(16, spin));
        if alone == 0 {
            return;
        }
        let ratio = spread as f64 / alone as f64;
        assert!(
            (0.8..1.5).contains(&ratio),
            "{spread} instructions spread against {alone} alone"
        );
    }

    /// A `drive` that panics still closes the queue, so the workers stop and
    /// the panic reaches the caller instead of the process waiting for ever.
    #[test]
    fn a_panicking_drive_stops_the_workers() {
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(|| {
                pool(
                    4,
                    0,
                    |job: u8, _, _, _| job,
                    |_: &Queue<u8>, _| panic!("drive failed"),
                )
            });
            let _ = done.send(outcome.is_err());
        });
        // A safety net only: a pool that never closes never answers.
        let panicked = finished.recv_timeout(std::time::Duration::from_secs(60));
        assert_eq!(panicked, Ok(true));
    }

    /// With no job set aside, one worker runs every job of a pool one wide,
    /// whichever thread wakes first. Each thread keeps its own free blocks
    /// (`buri::allocator`), so jobs passed between two workers lay memory out
    /// differently from run to run, and the counted goals' cache misses with
    /// it.
    #[test]
    fn one_worker_runs_every_job_of_a_pool_one_wide() {
        const JOBS: usize = 2000;
        let threads = pool(
            1,
            0,
            |_: u8, _, _, _| std::thread::current().id(),
            |queue: &Queue<u8>, results| {
                (0..JOBS)
                    .map(|_| {
                        queue.push(0, 0);
                        results.recv()
                    })
                    .collect::<Vec<_>>()
            },
        )
        .unwrap();
        assert_eq!(threads.len(), JOBS);
        assert!(threads.iter().all(|t| *t == threads[0]), "{threads:?}");
    }

    /// A job that panics raises its panic in `drive`, which would otherwise
    /// wait for ever for the result it was owed.
    #[test]
    fn a_panicking_job_raises_its_panic_in_drive() {
        let outcome = std::panic::catch_unwind(|| {
            pool(
                2,
                0,
                |_: u8, _, _, _: &Tell<'_, u8>| -> u8 { std::panic::panic_any("job failed") },
                |queue: &Queue<u8>, results| {
                    queue.push(1, 0);
                    results.recv()
                },
            )
        });
        let payload = outcome.err().map(|p| p.downcast_ref::<&str>().copied());
        assert_eq!(payload, Some(Some("job failed")));
    }
}
