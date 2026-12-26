//! The global allocator of the toolchain and of every program it compiles:
//! blocks of up to 4 KiB come from per-thread pages of one size class each,
//! everything else from the system allocator.
//!
//! The compiler is millions of small allocations, and so is a program that
//! builds a tree. Here a thread allocates and frees its own blocks with no
//! atomic operation at all, and successive allocations of a size sit next to
//! each other in one page.
//!
//! - **Size classes** are 16-byte steps to 128 bytes, then four to each
//!   doubling. Rust's `dealloc` passes the layout, so a block needs no header:
//!   its class is recomputed from the size.
//! - **Memory** is one address range reserved at first use and cut into 32 KiB
//!   pages. A page belongs to one heap and one class, and its header at the
//!   page's start holds its free list.
//! - **A heap** is one per thread, with a list of pages per class that may have
//!   room. It allocates from the first until that one is spent.
//! - **A free on the owning thread** pushes onto the page's list. A spent page
//!   gets room again this way and goes back on the heap's list.
//! - **A free on any other thread** pushes onto the page's remote stack with a
//!   compare-and-swap. The owner takes the whole stack with one swap, so there is
//!   no ABA. The first such free also queues the page on its heap, which is how
//!   a spent page's owner learns it has room again.
//! - **A page with no block out** goes to a shared pool, and any heap takes it
//!   from there for any class. Each remote free bumps a count on the page, so
//!   the owner knows when the last block is back.
//! - **A thread that exits** leaves its heap on an abandoned list, and the next
//!   new thread adopts it whole. `buri build` and `buri test` start fresh job
//!   workers each command, and this is how their memory comes back.
//! - **While a thread has no heap** (starting, exiting, or the range is used
//!   up) its small blocks come from the system. Those lie outside the range,
//!   which is how `dealloc` tells them apart.
//! - **`trim`** gives all but 8 MB of the pool back to the system. `buri lsp`
//!   calls it whenever no request is waiting, the watch loops after each pass,
//!   and a compiled program before it waits.
//! - **`decay`** is a compiled program's clock, ticked on each sweep of its
//!   block cache. Every `WINDOW` ticks, the pages past the 8 MB that no heap
//!   took during them go back, unless the pool grew. A program that frees and
//!   builds again in bursts reuses its pages instead of faulting them in again.
//!
//! Nothing here allocates or takes a `Mutex`: the pool and the abandoned list
//! are behind spin locks, and a heap is never freed.
#![allow(
    clippy::arithmetic_side_effects,
    reason = "sizes are at most `MAX_SMALL`, and offsets are bounded by the reserved range"
)]
#![allow(
    clippy::indexing_slicing,
    reason = "a class is below `CLASSES` by construction in `class`"
)]

use std::alloc::{GlobalAlloc, Layout};
use std::cell::Cell;
use std::ptr::{self, null_mut};
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize};

const STEP: usize = 16;
/// 16-byte steps up to here, then four classes to each doubling.
const LINEAR: usize = 128;
const MAX_SMALL_SHIFT: u32 = 12;
const MAX_SMALL: usize = 1 << MAX_SMALL_SHIFT;
/// The largest block a size class holds, so the largest that comes from a page.
pub const LARGEST_CLASS: usize = MAX_SMALL;
const CLASSES: usize = LINEAR / STEP + 4 * (MAX_SMALL_SHIFT - LINEAR.trailing_zeros()) as usize;
/// Each class's block size.
const SIZES: [usize; CLASSES] = {
    let mut sizes = [0; CLASSES];
    let mut c = 0;
    while c < CLASSES {
        sizes[c] = if c < LINEAR / STEP {
            (c + 1) * STEP
        } else {
            let k = c - LINEAR / STEP;
            let e = LINEAR.trailing_zeros() as usize + k / 4;
            (1 << e) + ((k % 4 + 1) << (e - 2))
        };
        c += 1;
    }
    sizes
};

const PAGE: usize = 32 << 10;
/// The page header's share of each page: two cache lines.
const HEADER: usize = 256;
/// Address space, not memory: pages are committed as they're touched.
/// Under Miri we back the range with a smaller aligned Rust allocation so the
/// full slab/page/pool/decay implementation is checked without `mmap`.
#[cfg(not(miri))]
const RANGE: usize = 32 << 30;
#[cfg(miri)]
const RANGE: usize = 128 * PAGE;

/// `BASE` before the range is reserved, and after reserving failed. Both are at
/// or above 2^63, so no real pointer is ever within `RANGE` of them.
const UNRESERVED: usize = 1 << 63;
const NO_RANGE: usize = UNRESERVED | PAGE;

static BASE: AtomicPtr<u8> = AtomicPtr::new(ptr::without_provenance_mut(UNRESERVED));
static NEXT_PAGE: AtomicUsize = AtomicUsize::new(0);

static ABANDONED_LOCK: AtomicBool = AtomicBool::new(false);
static ABANDONED: AtomicPtr<Heap> = AtomicPtr::new(null_mut());

/// Pages with no block out, for any heap and class, newest first, linked
/// through `next` and back through `prev`. `trim` and `decay` give all but
/// `KEEP` of them back to the system and onto `RELEASED`, oldest first.
static POOL_LOCK: AtomicBool = AtomicBool::new(false);
static POOL: AtomicPtr<Page> = AtomicPtr::new(null_mut());
/// The pool's oldest page while it has any.
static POOL_TAIL: AtomicPtr<Page> = AtomicPtr::new(null_mut());
static POOLED: AtomicUsize = AtomicUsize::new(0);
const KEEP: usize = KEEP_BYTES / PAGE;
#[cfg(not(miri))]
const KEEP_BYTES: usize = 8 << 20;
#[cfg(miri)]
const KEEP_BYTES: usize = 4 * PAGE;

/// Ticks of [`decay`]: a window ends at each multiple of [`WINDOW`].
static TICKS: AtomicUsize = AtomicUsize::new(0);
/// How many ticks of [`decay`] one window lasts.
const WINDOW: usize = 32;
/// The pool's pages when the window started, and the fewest it has held since.
static START: AtomicUsize = AtomicUsize::new(0);
static LOW: AtomicUsize = AtomicUsize::new(0);

/// Whether a block cache grew since the window started: the program is
/// freeing, as when the pool grows. See [`freeing`].
static FREEING: AtomicBool = AtomicBool::new(false);

/// Pages given back to the system, and released pages taken again, over the
/// whole run, for [`pages_released_and_reused`].
static RELEASES: AtomicUsize = AtomicUsize::new(0);
static REUSES: AtomicUsize = AtomicUsize::new(0);

/// A stack of released pages' indices. A released page's own bytes may be
/// gone, so the stack can't live in its header.
static RELEASED: [AtomicU32; RANGE / PAGE] = {
    // SAFETY: zero is a valid `AtomicU32`.
    unsafe { std::mem::zeroed() }
};
static RELEASED_TOP: AtomicUsize = AtomicUsize::new(0);

/// The toolchain's installed allocator, and the type this file's tests use.
pub struct Allocator;

/// A compiled program's installed allocator: [`Allocator`], for code whose
/// stack frames move between threads.
///
/// A task that parks can wake on another thread, and the frames on its stack
/// carry on there. The compiler reads the thread pointer once per function and
/// keeps it, so a frame that reached [`HEAP`] before the move would reach the
/// old thread's heap after it, and both threads would take blocks off one free
/// list. Here every lookup is a call of its own ([`this_heap`]).
pub struct TaskAllocator;

#[repr(C, align(128))]
struct Page {
    // The owner's line.
    free: *mut u8,
    /// Blocks from here to `end` have never been handed out.
    bump: *mut u8,
    end: *mut u8,
    /// The heap's list for this class, or the pool's.
    next: *mut Page,
    prev: *mut Page,
    owner: *mut Heap,
    class: usize,
    /// Blocks handed out, less those freed here and the remote frees counted so far.
    used: usize,
    /// Off the heap's list, with no room as of the last look.
    spent: bool,
    remote: PageRemote,
}

/// The line other threads write.
#[repr(C, align(128))]
struct PageRemote {
    blocks: AtomicPtr<u8>,
    /// On the heap's `queued` stack, or about to be.
    queued: AtomicBool,
    next_queued: AtomicPtr<Page>,
    /// Remote frees not yet subtracted from `used`.
    freed: AtomicUsize,
}

const _: () = assert!(size_of::<Page>() <= HEADER && HEADER.is_multiple_of(STEP));

#[repr(C, align(128))]
struct Heap {
    pages: [*mut Page; CLASSES],
    next_abandoned: *mut Heap,
    /// Pages that other threads freed into since the owner last looked.
    queued: Queued,
}

#[repr(C, align(128))]
struct Queued(AtomicPtr<Page>);

/// A heap with no pages, which no page names as its owner. A thread that
/// points at one finds no block on the fast paths, so `take` reaches `refill`,
/// which tells the two apart, and `give` sends every block elsewhere.
struct Empty(Heap);

// SAFETY: nothing writes an empty heap.
unsafe impl Sync for Empty {}

const fn empty() -> Empty {
    Empty(Heap {
        pages: [null_mut(); CLASSES],
        next_abandoned: null_mut(),
        queued: Queued(AtomicPtr::new(null_mut())),
    })
}

static UNSTARTED_HEAP: Empty = empty();
static SYSTEM_HEAP: Empty = empty();

/// A thread that hasn't allocated a small block yet.
const UNSTARTED: *mut Heap = (&raw const UNSTARTED_HEAP.0).cast_mut();
/// A thread whose small blocks come from the system for now.
const SYSTEM: *mut Heap = (&raw const SYSTEM_HEAP.0).cast_mut();

thread_local! {
    /// `UNSTARTED` until the thread's first small allocation, then its heap or `SYSTEM`.
    static HEAP: Cell<*mut Heap> = const { Cell::new(UNSTARTED) };
    /// A copy of [`HEAP`] its user keeps beside its own thread-local, which
    /// [`exit_drop`] points at the system, or null ([`Allocator::mirror`]).
    static MIRROR: Cell<*const Cell<HeapRef>> = const { Cell::new(ptr::null()) };
}

/// [`HEAP`] again, where a thread-local read is a call: in a pthread key read
/// inline. Null until the thread's first small allocation.
#[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
static HEAP_SLOT: slot::Slot = slot::Slot::new();

/// Points the calling thread at `heap`.
fn set_heap(heap: *mut Heap) {
    let _ = HEAP.try_with(|h| h.set(heap));
    #[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
    HEAP_SLOT.set(heap.cast());
}

/// A pthread key read straight from the thread's own data, which
/// `tpidrro_el0` points at, so reading it calls nothing.
///
/// The read assumes key `k`'s value sits `k` words into that data, as Go's
/// runtime does. [`Slot::set`] checks that once, and [`Slot::get`] reads null
/// on every thread if it doesn't hold.
#[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
pub(crate) mod slot {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};

    unsafe extern "C" {
        fn pthread_key_create(
            key: *mut usize,
            destructor: Option<unsafe extern "C" fn(*mut c_void)>,
        ) -> i32;
        fn pthread_setspecific(key: usize, value: *const c_void) -> i32;
    }

    pub(crate) struct Slot {
        /// `0` = uninitialized, `1` = initializing, `2` = unavailable, `k + 3` = live key `k`.
        key: AtomicUsize,
        /// The key's byte offset into the thread's data, or zero while there
        /// is no checked key. Key zero is the C library's own, so no key made
        /// here is.
        offset: AtomicUsize,
    }

    /// The word `offset` bytes into this thread's data.
    #[inline(always)]
    fn read(offset: usize) -> *const c_void {
        let base: usize;
        // SAFETY: reads a register.
        unsafe {
            core::arch::asm!(
                "mrs {}, tpidrro_el0",
                out(reg) base,
                options(nomem, nostack, preserves_flags)
            );
        }
        // SAFETY: the thread's data holds every key's value, and `offset` is a
        // key's.
        unsafe {
            ((base & !7) as *const u8)
                .add(offset)
                .cast::<*const c_void>()
                .read()
        }
    }

    impl Slot {
        pub(crate) const fn new() -> Self {
            Slot {
                key: AtomicUsize::new(0),
                offset: AtomicUsize::new(0),
            }
        }

        /// This thread's value, or null.
        #[inline(always)]
        pub(crate) fn get(&self) -> *const c_void {
            let offset = self.offset.load(Ordering::Relaxed);
            if offset == 0 {
                return std::ptr::null();
            }
            read(offset)
        }

        /// Sets this thread's value, allocating nothing.
        pub(crate) fn set(&self, value: *const c_void) {
            const UNINIT: usize = 0;
            const INIT: usize = 1;
            const NONE: usize = 2;
            let state = loop {
                match self.key.load(Ordering::Acquire) {
                    UNINIT => {
                        if self
                            .key
                            .compare_exchange(UNINIT, INIT, Ordering::Acquire, Ordering::Relaxed)
                            .is_ok()
                        {
                            let mut key = 0;
                            // SAFETY: `key` is writable, and a key with no destructor needs none.
                            let ok = unsafe { pthread_key_create(&mut key, None) } == 0 && key != 0;
                            let next = if ok {
                                let probe = (&raw const self.offset).cast::<c_void>();
                                // SAFETY: `key` was just made.
                                unsafe { pthread_setspecific(key, probe) };
                                let seen = read(key * 8);
                                // SAFETY: as above.
                                unsafe { pthread_setspecific(key, std::ptr::null()) };
                                if seen == probe {
                                    self.offset.store(key * 8, Ordering::Relaxed);
                                    key + 3
                                } else {
                                    NONE
                                }
                            } else {
                                NONE
                            };
                            self.key.store(next, Ordering::Release);
                            break next;
                        }
                    }
                    INIT => core::hint::spin_loop(),
                    done => break done,
                }
            };
            if state >= 3 {
                // SAFETY: `state - 3` is a live key.
                unsafe { pthread_setspecific(state - 3, value) };
            }
        }
    }
}

/// Hands the thread's heap to the abandoned list when the thread exits, via a
/// POSIX `pthread_key_create` destructor (avoiding `std`'s TLS destructor list).
static EXIT_KEY: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn exit_drop(_val: *mut std::ffi::c_void) {
    let heap = HEAP.try_with(Cell::get).unwrap_or(SYSTEM);
    set_heap(SYSTEM);
    let _ = MIRROR.try_with(|m| {
        let copy = m.get();
        if !copy.is_null() {
            // SAFETY: `mirror`'s caller promised the copy for the thread's life.
            unsafe { (*copy).set(HeapRef(SYSTEM)) };
        }
    });
    if heap != SYSTEM && heap != UNSTARTED {
        let _held = lock(&ABANDONED_LOCK);
        // SAFETY: the heap left this thread above, and the lock is held.
        unsafe { (*heap).next_abandoned = ABANDONED.load(Relaxed) };
        ABANDONED.store(heap, Relaxed);
    }
}

fn register_exit_hook() -> bool {
    use std::ffi::c_void;
    #[cfg(target_os = "macos")]
    type PthreadKey = usize;
    #[cfg(not(target_os = "macos"))]
    type PthreadKey = u32;
    unsafe extern "C" {
        fn pthread_key_create(
            key: *mut PthreadKey,
            destructor: Option<unsafe extern "C" fn(*mut c_void)>,
        ) -> i32;
        fn pthread_setspecific(key: PthreadKey, value: *const c_void) -> i32;
    }
    const UNINIT: usize = 0;
    const INIT: usize = 1;
    const NONE: usize = 2;
    let key: PthreadKey = loop {
        match EXIT_KEY.load(Acquire) {
            UNINIT => {
                if EXIT_KEY
                    .compare_exchange(UNINIT, INIT, Acquire, Relaxed)
                    .is_ok()
                {
                    let mut k: PthreadKey = 0;
                    // SAFETY: `k` is writable and `exit_drop` is a valid destructor.
                    let next = if unsafe { pthread_key_create(&raw mut k, Some(exit_drop)) } == 0 {
                        (k as usize).wrapping_add(3)
                    } else {
                        NONE
                    };
                    EXIT_KEY.store(next, Release);
                    if next >= 3 {
                        break next.wrapping_sub(3) as PthreadKey;
                    }
                    return false;
                }
            }
            INIT => core::hint::spin_loop(),
            NONE => return false,
            v => break v.wrapping_sub(3) as PthreadKey,
        }
    };
    // SAFETY: `key` is a live pthread key; any non-null sentinel triggers `exit_drop` at thread exit.
    unsafe { pthread_setspecific(key, ptr::without_provenance::<c_void>(1)) == 0 }
}

/// A spin lock's guard. Helgrind sees neither the lock's plain release store
/// nor the order it gives, so under helgrind the flag isn't checked and each
/// release is a hand-off to the next taker.
struct Held(&'static AtomicBool);

impl Drop for Held {
    fn drop(&mut self) {
        valgrind::happens_before(self.0);
        self.0.store(false, Release);
    }
}

fn lock(flag: &'static AtomicBool) -> Held {
    valgrind::atomic(flag);
    while flag
        .compare_exchange_weak(false, true, Acquire, Relaxed)
        .is_err()
    {
        std::thread::yield_now();
    }
    valgrind::happens_after(flag);
    Held(flag)
}

/// The class of each size, by the 16-byte steps it spans: every class's size
/// is a multiple of `STEP`, so a load finds it.
const CLASS_OF: [u8; MAX_SMALL / STEP + 1] = {
    let mut of = [0; MAX_SMALL / STEP + 1];
    let (mut k, mut c) = (1, 0);
    while k < of.len() {
        if SIZES[c] < k * STEP {
            c += 1;
        }
        of[k] = c as u8;
        k += 1;
    }
    of
};

#[inline]
fn class(layout: Layout) -> Option<usize> {
    if layout.size() > MAX_SMALL || layout.align() > STEP {
        return None;
    }
    CLASS_OF
        .get(layout.size().div_ceil(STEP))
        .map(|&c| c as usize)
}

#[inline]
fn class_layout(c: usize) -> Layout {
    let size = SIZES.get(c).copied().unwrap_or(STEP);
    // SAFETY: a multiple of 16 no larger than `MAX_SMALL`, at a power-of-two alignment.
    unsafe { Layout::from_size_align_unchecked(size, STEP) }
}

/// The page holding `p`, if `p` is in the range.
#[inline]
fn page_of(p: *mut u8) -> Option<*mut Page> {
    let offset = p.addr().wrapping_sub(BASE.load(Relaxed).addr());
    (offset < RANGE).then(|| p.map_addr(|a| a & !(PAGE - 1)).cast::<Page>())
}

#[cfg(all(any(target_os = "macos", target_os = "linux"), not(miri)))]
fn reserve() -> *mut u8 {
    use std::ffi::c_void;
    // `c_void`, as `memory.rs` declares them in the runtime.
    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }
    const PROT_READ_WRITE: i32 = 1 | 2;
    #[cfg(target_os = "macos")]
    const FLAGS: i32 = 0x0002 | 0x1000 | 0x0040; // MAP_PRIVATE | MAP_ANON | MAP_NORESERVE
    #[cfg(target_os = "linux")]
    const FLAGS: i32 = 0x02 | 0x20 | 0x4000; // MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE

    // One page more than the range, so the range can start on a page boundary.
    // SAFETY: a fresh anonymous mapping, at an address of the kernel's choosing.
    let p = unsafe { mmap(null_mut(), RANGE + PAGE, PROT_READ_WRITE, FLAGS, -1, 0) }.cast::<u8>();
    let base = if p.addr() == usize::MAX {
        ptr::without_provenance_mut(NO_RANGE)
    } else {
        os::reserved(p, RANGE + PAGE);
        p.wrapping_add(p.addr().wrapping_neg() % PAGE)
    };
    let unreserved = ptr::without_provenance_mut(UNRESERVED);
    match BASE.compare_exchange(unreserved, base, Relaxed, Relaxed) {
        Ok(_) => base,
        Err(theirs) => {
            if base.addr() != NO_RANGE {
                // SAFETY: the mapping made above, which nothing else has seen.
                unsafe { munmap(p.cast(), RANGE + PAGE) };
            }
            theirs
        }
    }
}

#[cfg(miri)]
fn reserve() -> *mut u8 {
    let layout = match Layout::from_size_align(RANGE, PAGE) {
        Ok(l) => l,
        Err(_) => return ptr::without_provenance_mut(NO_RANGE),
    };
    // SAFETY: `RANGE` and `PAGE` are non-zero powers of two.
    let p = unsafe { std::alloc::alloc_zeroed(layout) };
    let base = if p.is_null() {
        ptr::without_provenance_mut(NO_RANGE)
    } else {
        p
    };
    let unreserved = ptr::without_provenance_mut(UNRESERVED);
    match BASE.compare_exchange(unreserved, base, Relaxed, Relaxed) {
        Ok(_) => base,
        Err(theirs) => {
            if !p.is_null() {
                // SAFETY: `p` was allocated above with `layout` and never published.
                unsafe { std::alloc::dealloc(p, layout) };
            }
            theirs
        }
    }
}

#[cfg(all(not(any(target_os = "macos", target_os = "linux")), not(miri)))]
fn reserve() -> *mut u8 {
    let unreserved = ptr::without_provenance_mut(UNRESERVED);
    let none = ptr::without_provenance_mut(NO_RANGE);
    match BASE.compare_exchange(unreserved, none, Relaxed, Relaxed) {
        Ok(_) => none,
        Err(theirs) => theirs,
    }
}

/// A fresh page of class `c` for `heap`, or null when the range is unavailable
/// or used up.
#[cold]
fn new_page(heap: *mut Heap, c: usize) -> *mut Page {
    let (pooled, released) = {
        let _held = lock(&POOL_LOCK);
        let page = POOL.load(Relaxed);
        if !page.is_null() {
            // SAFETY: a pooled page, owned by the pool, and the lock is held.
            POOL.store(unsafe { (*page).next }, Relaxed);
            let pooled = POOLED.load(Relaxed) - 1;
            POOLED.store(pooled, Relaxed);
            LOW.store(LOW.load(Relaxed).min(pooled), Relaxed);
            (page, None)
        } else {
            let top = RELEASED_TOP.load(Relaxed);
            if top == 0 {
                (null_mut(), None)
            } else {
                RELEASED_TOP.store(top - 1, Relaxed);
                REUSES.store(REUSES.load(Relaxed) + 1, Relaxed);
                (
                    null_mut(),
                    RELEASED
                        .get(top - 1)
                        .map(|slot| slot.load(Relaxed) as usize),
                )
            }
        }
    };
    let page = if !pooled.is_null() {
        pooled.cast::<u8>()
    } else {
        let mut base = BASE.load(Relaxed);
        if base.addr() == UNRESERVED {
            base = reserve();
        }
        if base.addr() == NO_RANGE {
            return null_mut();
        }
        let index = match released {
            Some(index) => index,
            None => NEXT_PAGE.fetch_add(1, Relaxed),
        };
        if index >= RANGE / PAGE {
            return null_mut();
        }
        // SAFETY: `index` is below the range's page count, so the page lies inside the mapping.
        let page = unsafe { base.add(index * PAGE) };
        if released.is_some() {
            os::reuse(page);
        } else if index % os::DUMPED == 0 {
            os::used(page);
        }
        page
    };
    let slot_size = SIZES.get(c).copied().unwrap_or(STEP);
    let blocks = (PAGE - HEADER) / slot_size;
    // SAFETY: the page is fresh and ours, and the header fits before its first block.
    unsafe {
        page.cast::<Page>().write(Page {
            free: null_mut(),
            bump: page.add(HEADER),
            end: page.add(HEADER + blocks * slot_size),
            next: null_mut(),
            prev: null_mut(),
            owner: heap,
            class: c,
            used: 0,
            spent: false,
            remote: PageRemote {
                blocks: AtomicPtr::new(null_mut()),
                queued: AtomicBool::new(false),
                next_queued: AtomicPtr::new(null_mut()),
                freed: AtomicUsize::new(0),
            },
        });
    }
    page.cast()
}

/// The calling thread's heap: `UNSTARTED` until its first small allocation,
/// then its heap or `SYSTEM`.
///
/// Where `FRAMES_MOVE`, through [`heap_here`], a call no caller can see into.
/// The caller may be a frame on a task's stack, and the thread under it may
/// change at any call it makes. A thread-local read inline is a read of the
/// thread pointer, which the compiler is entitled to take once per function and
/// keep across those calls.
#[inline(always)]
fn this_heap<const FRAMES_MOVE: bool>() -> *mut Heap {
    if FRAMES_MOVE {
        heap_here()
    } else {
        heap_inline()
    }
}

/// [`this_heap`], out of line.
#[inline(never)]
fn heap_here() -> *mut Heap {
    heap_inline()
}

/// The calling thread's heap, read where the frame stands.
///
/// On macOS arm64 it comes from [`HEAP_SLOT`], whose null reads as
/// `UNSTARTED`. So does a thread whose key can't be read, which is why
/// [`start_thread`] looks at [`HEAP`] before it starts anything.
#[inline(always)]
fn heap_inline() -> *mut Heap {
    #[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
    {
        let heap = HEAP_SLOT.get().cast_mut().cast::<Heap>();
        if heap.is_null() {
            return UNSTARTED;
        }
        heap
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64", not(miri))))]
    HEAP.try_with(Cell::get).unwrap_or(SYSTEM)
}

/// The calling thread's heap, adopted or made, or `SYSTEM`.
///
/// Out of line, so its thread-local reads happen in its own frame
/// ([`this_heap`]).
#[cold]
#[inline(never)]
fn start_thread() -> *mut Heap {
    let heap = HEAP.try_with(Cell::get).unwrap_or(SYSTEM);
    if heap != UNSTARTED {
        return heap;
    }
    // Registering the exit hook may allocate, and that allocation comes from the system.
    set_heap(SYSTEM);
    // For good: a tool sees system blocks one by one, and pages as one mapping.
    if valgrind::reroutes() {
        return SYSTEM;
    }
    if !register_exit_hook() {
        return SYSTEM;
    }
    let adopted = {
        let _held = lock(&ABANDONED_LOCK);
        let heap = ABANDONED.load(Relaxed);
        if !heap.is_null() {
            // SAFETY: an abandoned heap, owned by the list, and the lock is held.
            ABANDONED.store(unsafe { (*heap).next_abandoned }, Relaxed);
        }
        heap
    };
    let heap = if adopted.is_null() {
        // SAFETY: a non-zero size; the heap is written in full before it's used.
        let fresh = unsafe { raw_sys_alloc(Layout::new::<Heap>(), false) }.cast::<Heap>();
        if fresh.is_null() {
            return SYSTEM;
        }
        // SAFETY: just allocated with this type's layout.
        unsafe {
            fresh.write(Heap {
                pages: [null_mut(); CLASSES],
                next_abandoned: null_mut(),
                queued: Queued(AtomicPtr::new(null_mut())),
            });
        }
        fresh
    } else {
        adopted
    };
    set_heap(heap);
    heap
}

/// Puts a spent page back on its heap's list, second, so the page being
/// allocated from stays first.
///
/// # Safety
/// `heap` is the calling thread's, and owns `page`.
unsafe fn revive(heap: *mut Heap, page: *mut Page) {
    // SAFETY: both are this thread's.
    unsafe {
        (*page).spent = false;
        // SAFETY: `(*page).class < CLASSES`.
        let head = (*heap).pages.get_unchecked_mut((*page).class);
        if head.is_null() {
            *head = page;
            return;
        }
        let after = (**head).next;
        (*page).prev = *head;
        (*page).next = after;
        if !after.is_null() {
            (*after).prev = page;
        }
        (**head).next = page;
    }
}

/// Takes `page` off its heap's list.
///
/// # Safety
/// `heap` is the calling thread's, and owns `page`, which is on the list.
unsafe fn unlink(heap: *mut Heap, page: *mut Page) {
    // SAFETY: both are this thread's.
    unsafe {
        let (prev, next) = ((*page).prev, (*page).next);
        if prev.is_null() {
            // SAFETY: `(*page).class < CLASSES`.
            *(*heap).pages.get_unchecked_mut((*page).class) = next;
        } else {
            (*prev).next = next;
        }
        if !next.is_null() {
            (*next).prev = prev;
        }
        (*page).prev = null_mut();
        (*page).next = null_mut();
    }
}

/// Hands a page with no block out to the pool, unless it's the page being
/// allocated from or a remote free has queued it, in which case `drain` will
/// look again.
///
/// # Safety
/// `heap` is the calling thread's, and owns `page`, whose `used` is zero.
#[cold]
unsafe fn retire(heap: *mut Heap, page: *mut Page) {
    // SAFETY: both are this thread's, and no block of `page` is out, so no
    // other thread can touch it once it's off the queue.
    unsafe {
        if (*heap).pages.get((*page).class).copied() == Some(page)
            || (*page).remote.queued.load(Acquire)
        {
            return;
        }
        if !(*page).spent {
            unlink(heap, page);
        }
        let _held = lock(&POOL_LOCK);
        let head = POOL.load(Relaxed);
        (*page).next = head;
        if head.is_null() {
            POOL_TAIL.store(page, Relaxed);
        } else {
            (*head).prev = page;
        }
        POOL.store(page, Relaxed);
        POOLED.store(POOLED.load(Relaxed) + 1, Relaxed);
    }
}

/// A heap of its own for one kind of work on one thread: what [`Lane::run`]
/// allocates comes from the lane's pages, not the thread's.
///
/// Blocks that outlive a burst of work pin the pages they sit in, and a page
/// goes back to the system only once it is empty. A language server that keeps
/// a few blocks for each file it opens, made amid the analysis of that file,
/// ends up holding the analysis's pages for those few blocks. Running the
/// analysis in a lane keeps its pages apart from the thread's own, so what the
/// thread keeps is packed together and what the analysis frees empties whole
/// pages.
///
/// A block freed outside the lane that made it goes back as a free from
/// another thread does, and the other way round. A lane dropped is a heap
/// abandoned: the next thread that starts adopts it, pages and all.
pub struct Lane(*mut Heap);

impl Lane {
    /// A lane with no pages yet, or none at all when the thread has no heap of
    /// its own (it is starting or exiting, or a Valgrind tool runs this), in
    /// which case [`Lane::run`] just runs.
    pub fn new() -> Lane {
        let here = heap_inline();
        if here == UNSTARTED && start_thread() == SYSTEM || here == SYSTEM {
            return Lane(SYSTEM);
        }
        // SAFETY: a non-zero size; the heap is written in full before it's used.
        let fresh = unsafe { raw_sys_alloc(Layout::new::<Heap>(), false) }.cast::<Heap>();
        if fresh.is_null() {
            return Lane(SYSTEM);
        }
        // SAFETY: just allocated with this type's layout.
        unsafe {
            fresh.write(Heap {
                pages: [null_mut(); CLASSES],
                next_abandoned: null_mut(),
                queued: Queued(AtomicPtr::new(null_mut())),
            });
        }
        Lane(fresh)
    }

    /// Runs `work` with this lane as the thread's heap.
    ///
    /// The thread's own heap comes back when `work` returns or unwinds. A
    /// lane runs on the thread that made it and on no other, and not inside
    /// itself: `&mut` is what holds both.
    pub fn run<R>(&mut self, work: impl FnOnce() -> R) -> R {
        struct Back(*mut Heap);
        impl Drop for Back {
            fn drop(&mut self) {
                set_heap(self.0);
            }
        }
        let here = heap_inline();
        if self.0 == SYSTEM || here == SYSTEM || here == UNSTARTED {
            return work();
        }
        let _back = Back(here);
        // The outermost lane's: a lane run inside another still has the
        // thread's own heap as its home.
        let outer = HOME.get();
        let _home = Home(outer);
        if outer.is_null() {
            HOME.set(here);
        }
        set_heap(self.0);
        work()
    }

    /// A lane that is no heap at all: [`Lane::run`] just runs. For the moment
    /// a lane is lent out.
    pub const fn none() -> Lane {
        Lane(SYSTEM)
    }
}

/// Runs `work` on the thread's own heap when the thread is in a [`Lane`], and
/// just runs it otherwise: for what the work makes to keep after the lane's
/// work is done, so that it sits with the rest of what the thread keeps.
pub fn at_home<R>(work: impl FnOnce() -> R) -> R {
    let home = HOME.get();
    let lane = heap_inline();
    if home.is_null() || lane == home {
        return work();
    }
    struct Back(*mut Heap);
    impl Drop for Back {
        fn drop(&mut self) {
            set_heap(self.0);
        }
    }
    let _back = Back(lane);
    set_heap(home);
    work()
}

/// Puts the home a [`Lane::run`] replaced back.
struct Home(*mut Heap);

impl Drop for Home {
    fn drop(&mut self) {
        HOME.set(self.0);
    }
}

thread_local! {
    /// The heap the thread runs on outside the [`Lane`] it is in, or null.
    static HOME: Cell<*mut Heap> = const { Cell::new(null_mut()) };
}

impl Default for Lane {
    fn default() -> Lane {
        Lane::new()
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        if self.0 == SYSTEM {
            return;
        }
        let _held = lock(&ABANDONED_LOCK);
        // SAFETY: the lane's heap, which no thread runs on once the lane is gone.
        unsafe { (*self.0).next_abandoned = ABANDONED.load(Relaxed) };
        ABANDONED.store(self.0, Relaxed);
    }
}

/// Gives the pool's pages past the first `KEEP` back to the system.
///
/// For a process about to sit idle, such as `buri lsp` between requests or a
/// compiled program about to wait. A build doesn't call it: its pages are
/// about to be reused or the process is about to exit, and releasing them cost
/// it 1–2%.
///
/// It reads the pool's size under the pool's lock, like every other reader: a
/// wait costs far more than the lock.
pub fn trim() {
    if !os::RELEASES {
        return;
    }
    let excess = {
        let _held = lock(&POOL_LOCK);
        detach_oldest(POOLED.load(Relaxed).saturating_sub(KEEP))
    };
    release(excess);
}

/// One tick of the pool's clock. Each [`WINDOW`] ticks, unless the pool grew
/// in them, gives back the pages past the first `KEEP` that no heap took.
///
/// A compiled program ticks it on each sweep of its block cache, so the clock
/// counts allocator work, not time, and a run decays the same way every time.
/// Pages a heap takes within a window stay, and so does everything while the
/// pool grows, which is a program freeing a structure, however long that
/// takes. When each sweep gave back every page past `KEEP`, a program that
/// frees a tree and builds another faulted the pages in again, and one that
/// frees a 1.5 GB tree page by page (`deriv`) took 19% longer, one `madvise`
/// a page. What stays past `KEEP` is never more than the program once had
/// live, since the pool is used before any new page. A program that frees a
/// lot and then runs small gives it back within two windows, and one that
/// waits gives it back then ([`trim`]).
///
/// Each thread's sweeps tick the one clock, so a tick is one atomic add: two
/// threads ticking at once both count, and only the one whose tick ends the
/// window looks at the pool.
pub fn decay() {
    let ticks = TICKS.fetch_add(1, Relaxed).wrapping_add(1);
    if !ticks.is_multiple_of(WINDOW) {
        return;
    }
    let excess = {
        let _held = lock(&POOL_LOCK);
        let pooled = POOLED.load(Relaxed);
        let freeing = FREEING.swap(false, Relaxed);
        let unused = if pooled > START.load(Relaxed) || freeing {
            0
        } else {
            LOW.load(Relaxed).saturating_sub(KEEP)
        };
        let excess = detach_oldest(unused);
        let pooled = POOLED.load(Relaxed);
        START.store(pooled, Relaxed);
        LOW.store(pooled, Relaxed);
        excess
    };
    release(excess);
}

/// Tells [`decay`] the program is freeing into a block cache, which keeps
/// the pool as a growing pool does: the blocks go back to their pages later,
/// and the next structure is built from them.
pub fn freeing() {
    FREEING.store(true, Relaxed);
}

/// Takes the pool's `n` oldest pages off it, linked oldest first through
/// `prev`. The caller holds the pool's lock, and leaves at least one page.
fn detach_oldest(n: usize) -> *mut Page {
    if n == 0 {
        return null_mut();
    }
    let first = POOL_TAIL.load(Relaxed);
    let mut last = first;
    // SAFETY: pooled pages, and the caller holds the lock. At least one page
    // stays, so each of the `n` has a newer one.
    unsafe {
        for _ in 1..n {
            last = (*last).prev;
        }
        let tail = std::mem::replace(&mut (*last).prev, null_mut());
        (*tail).next = null_mut();
        POOL_TAIL.store(tail, Relaxed);
    }
    let pooled = POOLED.load(Relaxed) - n;
    POOLED.store(pooled, Relaxed);
    LOW.store(LOW.load(Relaxed).min(pooled), Relaxed);
    first
}

/// Gives each page of a run [`detach_oldest`] took back to the system, onto
/// `RELEASED`.
fn release(mut excess: *mut Page) {
    while !excess.is_null() {
        // SAFETY: detached from the pool, so these pages are this call's.
        let next = unsafe { (*excess).prev };
        let index = (excess.addr() - BASE.load(Relaxed).addr()) / PAGE;
        os::release(excess.cast());
        {
            let _held = lock(&POOL_LOCK);
            let top = RELEASED_TOP.load(Relaxed);
            if let Some(slot) = RELEASED.get(top) {
                slot.store(index as u32, Relaxed);
                RELEASED_TOP.store(top + 1, Relaxed);
            }
            RELEASES.store(RELEASES.load(Relaxed) + 1, Relaxed);
        }
        excess = next;
    }
}

/// How many pages have gone back to the system, and how many of those were
/// taken again, each one faulted in again, so far in this run.
pub fn pages_released_and_reused() -> (u64, u64) {
    (RELEASES.load(Relaxed) as u64, REUSES.load(Relaxed) as u64)
}

/// Giving a page's memory back to the system, and taking it again.
#[cfg(all(any(target_os = "macos", target_os = "linux"), not(miri)))]
mod os {
    use super::PAGE;

    unsafe extern "C" {
        fn madvise(addr: *mut u8, len: usize, advice: i32) -> i32;
    }

    pub const RELEASES: bool = true;

    /// `MADV_FREE_REUSABLE`, what the system allocator uses: the page leaves
    /// the footprint now, and the kernel takes it when it wants it.
    #[cfg(target_os = "macos")]
    const RELEASE: i32 = 7;
    /// `MADV_DONTNEED`: the page leaves RSS now and reads as zeros after.
    #[cfg(target_os = "linux")]
    const RELEASE: i32 = 4;

    pub fn release(page: *mut u8) {
        // SAFETY: a whole page of the range that no block is in.
        unsafe { madvise(page, PAGE, RELEASE) };
    }

    /// `MADV_FREE_REUSE`, so the page counts in the footprint again.
    #[cfg(target_os = "macos")]
    pub fn reuse(page: *mut u8) {
        // SAFETY: a whole page of the range, released earlier.
        unsafe { madvise(page, PAGE, 8) };
    }

    #[cfg(target_os = "linux")]
    pub fn reuse(_page: *mut u8) {}

    /// Pages [`used`] marks at a time.
    pub const DUMPED: usize = 64;

    /// `MADV_DONTDUMP` over the whole range. A core holds every readable
    /// mapping, and `systemd-coredump` ignores `ulimit -c`, so without this
    /// each crash wrote all 32 GiB.
    #[cfg(target_os = "linux")]
    pub fn reserved(range: *mut u8, len: usize) {
        // SAFETY: the mapping `reserve` just made, whole.
        unsafe { madvise(range, len, 16) };
    }

    /// `MADV_DODUMP` over the [`DUMPED`] pages from `page`, the first of them
    /// handed out, so a core still holds the heap a program used.
    #[cfg(target_os = "linux")]
    pub fn used(page: *mut u8) {
        // SAFETY: the range's page count is a multiple of `DUMPED`, so these
        // pages lie inside the mapping.
        unsafe { madvise(page, DUMPED * PAGE, 17) };
    }

    #[cfg(target_os = "macos")]
    pub fn reserved(_range: *mut u8, _len: usize) {}

    #[cfg(target_os = "macos")]
    pub fn used(_page: *mut u8) {}
}

#[cfg(miri)]
mod os {
    pub const RELEASES: bool = true;
    pub const DUMPED: usize = 64;
    pub fn release(_page: *mut u8) {}
    pub fn reuse(_page: *mut u8) {}
    pub fn used(_page: *mut u8) {}
}

#[cfg(all(not(any(target_os = "macos", target_os = "linux")), not(miri)))]
mod os {
    pub const RELEASES: bool = false;
    pub const DUMPED: usize = 64;
    pub fn release(_page: *mut u8) {}
    pub fn reuse(_page: *mut u8) {}
    pub fn used(_page: *mut u8) {}
}

/// What Valgrind's tools are told, and how this allocator steps aside for them.
#[path = "valgrind.rs"]
pub mod valgrind;

/// Direct POSIX libc allocation, bypassing `std::alloc::System` so Linux ELF
/// links do not pull `libstd`'s `.eh_frame` -> `rust_eh_personality` -> `gimli`.
#[inline]
unsafe fn raw_sys_alloc(layout: Layout, zeroed: bool) -> *mut u8 {
    use core::ffi::c_void;
    unsafe extern "C" {
        fn malloc(size: usize) -> *mut c_void;
        fn calloc(count: usize, size: usize) -> *mut c_void;
        fn posix_memalign(memptr: *mut *mut c_void, align: usize, size: usize) -> i32;
    }
    let size = layout.size();
    let align = layout.align();
    if align <= STEP {
        // SAFETY: `malloc`/`calloc` return 16-byte aligned memory on 64-bit macOS & Linux.
        let p = unsafe {
            if zeroed {
                calloc(1, size)
            } else {
                malloc(size)
            }
        };
        return p.cast::<u8>();
    }
    let mut out: *mut c_void = null_mut();
    let req_align = align.max(size_of::<usize>());
    // SAFETY: `req_align` is a power of two multiple of `sizeof(void*)`.
    if unsafe { posix_memalign(&raw mut out, req_align, size) } != 0 {
        return null_mut();
    }
    let p = out.cast::<u8>();
    if zeroed && !p.is_null() {
        // SAFETY: `p` is freshly allocated with `size` writable bytes.
        unsafe { ptr::write_bytes(p, 0, size) };
    }
    p
}

#[inline]
unsafe fn raw_sys_dealloc(p: *mut u8) {
    use core::ffi::c_void;
    unsafe extern "C" {
        fn free(ptr: *mut c_void);
    }
    // SAFETY: `p` came from `raw_sys_alloc` / `raw_sys_realloc`.
    unsafe { free(p.cast()) };
}

#[inline]
unsafe fn raw_sys_realloc(p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    use core::ffi::c_void;
    unsafe extern "C" {
        fn realloc(ptr: *mut c_void, size: usize) -> *mut c_void;
    }
    if layout.align() <= STEP {
        // SAFETY: `p` came from `malloc`/`calloc`/`realloc`.
        return unsafe { realloc(p.cast(), new_size) }.cast::<u8>();
    }
    let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
        return null_mut();
    };
    // SAFETY: `new_layout` is valid.
    let q = unsafe { raw_sys_alloc(new_layout, false) };
    if !q.is_null() {
        let keep = layout.size().min(new_size);
        // SAFETY: `p` and `q` are disjoint allocations of at least `keep` bytes.
        unsafe {
            ptr::copy_nonoverlapping(p, q, keep);
            raw_sys_dealloc(p);
        }
    }
    q
}

/// Direct system allocation, or on musl an annotated block for `chunk`, of which
/// the caller asked for `size` bytes, when memcheck or helgrind runs this.
///
/// Out of line where it annotates, so `alloc` and `dealloc` stay small enough
/// to inline into the cache's sweep.
///
/// # Safety
/// `chunk` has a non-zero size.
#[cfg_attr(
    all(feature = "valgrind", target_env = "musl", not(test)),
    inline(never)
)]
#[cfg_attr(not(all(feature = "valgrind", target_env = "musl", not(test))), inline)]
unsafe fn system_alloc(chunk: Layout, size: usize, zeroed: bool) -> *mut u8 {
    if valgrind::MUSL && valgrind::memcheck() {
        // SAFETY: forwarded.
        return unsafe { valgrind::alloc(chunk, size, zeroed) };
    }
    // SAFETY: forwarded.
    let p = unsafe { raw_sys_alloc(chunk, zeroed) };
    if valgrind::MUSL && !p.is_null() && valgrind::helgrind() {
        valgrind::fresh(p, chunk.size());
    }
    p
}

/// Gives back a block [`system_alloc`] made for `chunk`.
///
/// # Safety
/// `p` came from [`system_alloc`] for `chunk`.
#[cfg_attr(
    all(feature = "valgrind", target_env = "musl", not(test)),
    inline(never)
)]
#[cfg_attr(not(all(feature = "valgrind", target_env = "musl", not(test))), inline)]
unsafe fn system_dealloc(p: *mut u8, chunk: Layout) {
    if valgrind::annotating() {
        // SAFETY: forwarded.
        return unsafe { valgrind::dealloc(p, chunk) };
    }
    // SAFETY: forwarded.
    unsafe { raw_sys_dealloc(p) }
}

impl Allocator {
    /// A block of class `c`, of which the caller asked for `size` bytes, when
    /// the first page on the list has nothing free. The thread's first small
    /// allocation starts its heap here, and a thread on `SYSTEM` comes here
    /// for every one.
    #[cold]
    #[inline(never)]
    unsafe fn refill(mut heap: *mut Heap, c: usize, size: usize) -> *mut u8 {
        if heap == UNSTARTED {
            heap = start_thread();
        }
        if heap == SYSTEM {
            // SAFETY: a non-zero size.
            return unsafe { system_alloc(class_layout(c), size, false) };
        }
        let mut drained = false;
        loop {
            // SAFETY: this thread's heap and its pages, used by no other thread
            // except through the atomics.
            unsafe {
                // SAFETY: `c < CLASSES`.
                let page = *(*heap).pages.get_unchecked(c);
                if page.is_null() {
                    if drained {
                        break;
                    }
                    drained = true;
                    Self::drain(heap);
                    continue;
                }
                let p = &mut *page;
                if p.bump < p.end {
                    let block = p.bump;
                    // SAFETY: `c < CLASSES`.
                    p.bump = block.add(*SIZES.get_unchecked(c));
                    p.used += 1;
                    return block;
                }
                if !p.remote.blocks.load(Relaxed).is_null() {
                    let block = p.remote.blocks.swap(null_mut(), Acquire);
                    // Each block was pushed with its link written, released by the push.
                    p.free = block.cast::<*mut u8>().read();
                    p.used = p.used - p.remote.freed.swap(0, Acquire) + 1;
                    return block;
                }
                p.spent = true;
                unlink(heap, page);
            }
        }
        let page = new_page(heap, c);
        if page.is_null() {
            // SAFETY: a non-zero size; `c < CLASSES`.
            let sz = unsafe { *SIZES.get_unchecked(c) };
            return unsafe { system_alloc(class_layout(c), sz, false) };
        }
        // SAFETY: a fresh page, which has room for at least one block, and `c < CLASSES`.
        unsafe {
            *(*heap).pages.get_unchecked_mut(c) = page;
            let block = (*page).bump;
            (*page).bump = block.add(*SIZES.get_unchecked(c));
            (*page).used = 1;
            block
        }
    }

    /// Takes the pages other threads have freed into back onto the lists.
    #[cold]
    unsafe fn drain(heap: *mut Heap) {
        // SAFETY: this thread's heap; a queued page is one of its own.
        unsafe {
            let mut page = (*heap).queued.0.swap(null_mut(), Acquire);
            while !page.is_null() {
                let next = (*page).remote.next_queued.load(Relaxed);
                // After reading `next`: a free that sees this may queue the page again.
                (*page).remote.queued.store(false, Release);
                (*page).used -= (*page).remote.freed.swap(0, Acquire);
                if (*page).used == 0 {
                    retire(heap, page);
                } else if (*page).spent {
                    revive(heap, page);
                }
                page = next;
            }
        }
    }
}

// The allocator's four operations, for either of the two installed types: what
// `FRAMES_MOVE` changes is only how each finds the calling thread's heap
// (`this_heap`).
impl Allocator {
    // `take` and `give` call nothing but in tail position, so where the thread
    // pointer is read inline (`this_heap`) their fast paths need no frame.

    #[inline]
    unsafe fn take<const FRAMES_MOVE: bool>(layout: Layout) -> *mut u8 {
        let Some(c) = class(layout) else {
            // SAFETY: the caller's contract, passed through.
            return unsafe { Self::take_large(layout) };
        };
        let heap = this_heap::<FRAMES_MOVE>();
        // SAFETY: this thread's heap, or an empty one.
        let block = unsafe { first_page_block(heap, c) };
        if !block.is_null() {
            return block;
        }
        // SAFETY: as above.
        unsafe { Self::refill(heap, c, layout.size()) }
    }

    /// A block past the size classes, from the system.
    ///
    /// # Safety
    /// `layout` has a non-zero size.
    #[inline(never)]
    unsafe fn take_large(layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed through.
        unsafe { system_alloc(layout, layout.size(), false) }
    }

    #[inline]
    unsafe fn give<const FRAMES_MOVE: bool>(p: *mut u8, layout: Layout) {
        let Some(c) = class(layout) else {
            // SAFETY: the caller's contract, passed through.
            return unsafe { system_dealloc(p, layout) };
        };
        let Some(page) = page_of(p) else {
            // SAFETY: a small block outside the range came from the system at its class's layout.
            return unsafe { system_dealloc(p, class_layout(c)) };
        };
        // SAFETY: `p` is a free block of `page`.
        unsafe { give_to(this_heap::<FRAMES_MOVE>(), page, p) }
    }

    /// Frees `p` into `page`, which another thread's heap owns.
    ///
    /// # Safety
    /// `p` is a free block of `page`, and the calling thread doesn't own `page`.
    #[inline(never)]
    unsafe fn give_remote(p: *mut u8, page: *mut Page) {
        // SAFETY: the caller's contract; another thread reaches `page` only through its atomics.
        unsafe {
            let remote = &(*page).remote;
            let mut head = remote.blocks.load(Relaxed);
            loop {
                p.cast::<*mut u8>().write(head);
                match remote
                    .blocks
                    .compare_exchange_weak(head, p, Release, Relaxed)
                {
                    Ok(_) => break,
                    Err(now) => head = now,
                }
            }
            if !remote.queued.load(Relaxed) && !remote.queued.swap(true, AcqRel) {
                let queued = &(*(*page).owner).queued.0;
                let mut top = queued.load(Relaxed);
                loop {
                    remote.next_queued.store(top, Relaxed);
                    match queued.compare_exchange_weak(top, page, Release, Relaxed) {
                        Ok(_) => break,
                        Err(now) => top = now,
                    }
                }
            }
            // Last: once the owner counts this, nothing here touches the page again.
            remote.freed.fetch_add(1, Release);
        }
    }

    /// The calling thread's heap, read where the frame stands, for
    /// [`Allocator::take_first`] and [`Allocator::give_each`]. A frame that
    /// may move between threads must not keep it across a call.
    #[inline(always)]
    pub fn heap() -> HeapRef {
        HeapRef(heap_inline())
    }

    /// Sets `copy` to the calling thread's heap, and to the system when the
    /// thread exits, so a caller with a thread-local of its own finds the heap
    /// there rather than with a second lookup. A heap that starts later
    /// leaves `copy` unstarted ([`HeapRef::started`]), and the caller mirrors
    /// again then.
    ///
    /// # Safety
    /// `copy` lasts as long as the calling thread, and no other thread uses it.
    pub unsafe fn mirror(copy: *const Cell<HeapRef>) {
        if MIRROR.try_with(|m| m.set(copy)).is_ok() {
            let heap = HEAP.try_with(Cell::get).unwrap_or(SYSTEM);
            // SAFETY: the caller's contract.
            unsafe { (*copy).set(HeapRef(heap)) };
        }
    }

    /// The block [`GlobalAlloc::alloc`] would give for `size` bytes at
    /// 16-byte alignment, if the first page of its class on `heap` has one,
    /// and null otherwise, where `alloc` itself goes on to find one. A size
    /// past the largest class is null too.
    ///
    /// # Safety
    /// `size` is at least 1, and `heap` is the calling thread's.
    #[inline(always)]
    pub unsafe fn take_first(heap: HeapRef, size: usize) -> *mut u8 {
        match CLASS_OF.get(size.div_ceil(STEP)) {
            // SAFETY: the caller's contract, and `c` is a class.
            Some(&c) => unsafe { first_page_block(heap.0, c as usize) },
            None => null_mut(),
        }
    }

    /// [`GlobalAlloc::dealloc`] of each block `next` yields until it yields
    /// null, every one of `size` bytes at 16-byte alignment.
    ///
    /// For a free list of one size: the class, the range and the heap are
    /// looked up once for the lot rather than once a block.
    ///
    /// # Safety
    /// Each block is one [`GlobalAlloc::alloc`] gave for `size` bytes at
    /// 16-byte alignment, and `heap` is the calling thread's.
    #[inline(always)]
    pub unsafe fn give_each(heap: HeapRef, size: usize, mut next: impl FnMut() -> *mut u8) {
        // SAFETY: the caller's contract makes this a valid layout.
        let layout = unsafe { Layout::from_size_align_unchecked(size, STEP) };
        let Some(c) = class(layout) else {
            loop {
                let p = next();
                if p.is_null() {
                    return;
                }
                // SAFETY: the caller's contract, passed through.
                unsafe { system_dealloc(p, layout) };
            }
        };
        // Once: the range is reserved at most once, before any block in it
        // is handed out.
        let base = BASE.load(Relaxed).addr();
        loop {
            let p = next();
            if p.is_null() {
                return;
            }
            if p.addr().wrapping_sub(base) >= RANGE {
                // SAFETY: as in `give`.
                unsafe { system_dealloc(p, class_layout(c)) };
                continue;
            }
            // SAFETY: `p` is a free block of the page it lies in.
            unsafe { give_to(heap.0, p.map_addr(|a| a & !(PAGE - 1)).cast::<Page>(), p) };
        }
    }

    #[inline]
    unsafe fn take_zeroed<const FRAMES_MOVE: bool>(layout: Layout) -> *mut u8 {
        if class(layout).is_none() {
            // SAFETY: the caller's contract, passed through.
            return unsafe { system_alloc(layout, layout.size(), true) };
        }
        // SAFETY: the caller's contract.
        let p = unsafe { Self::take::<FRAMES_MOVE>(layout) };
        if !p.is_null() {
            // SAFETY: `p` holds at least `layout.size()` bytes.
            unsafe { p.write_bytes(0, layout.size()) };
        }
        p
    }

    #[inline]
    unsafe fn resize<const FRAMES_MOVE: bool>(
        p: *mut u8,
        layout: Layout,
        new_size: usize,
    ) -> *mut u8 {
        // SAFETY: the caller's contract makes this a valid layout.
        let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        match (class(layout), class(new)) {
            // A block holds its whole class, wherever it came from.
            (Some(a), Some(b)) if a == b => {
                if valgrind::annotating() {
                    valgrind::resize(p, class_layout(a), layout.size(), new_size);
                }
                p
            }
            // SAFETY: the caller's contract, passed through.
            (None, None) if !valgrind::annotating() && !valgrind::freshening() => unsafe {
                raw_sys_realloc(p, layout, new_size)
            },
            _ => {
                // SAFETY: the caller's contract.
                let q = unsafe { Self::take::<FRAMES_MOVE>(new) };
                if !q.is_null() {
                    // SAFETY: both blocks hold the smaller size, and they're distinct.
                    unsafe {
                        ptr::copy_nonoverlapping(p, q, layout.size().min(new_size));
                        Self::give::<FRAMES_MOVE>(p, layout);
                    }
                }
                q
            }
        }
    }
}

/// A block from the first page of class `c` on `heap`: off its free list, or
/// off its bump, or null where it has neither.
///
/// # Safety
/// `heap` is the calling thread's, or an empty one, and `c` is below `CLASSES`.
#[inline(always)]
unsafe fn first_page_block(heap: *mut Heap, c: usize) -> *mut u8 {
    // SAFETY: the caller's contract; the list holds free blocks of class `c`.
    unsafe {
        // SAFETY: `c < CLASSES`.
        let page = *(*heap).pages.get_unchecked(c);
        if !page.is_null() {
            let block = (*page).free;
            if !block.is_null() {
                (*page).free = block.cast::<*mut u8>().read();
                (*page).used += 1;
                return block;
            }
            // A fresh page's blocks come off its bump, here rather than in
            // `refill`: a program that builds a tree takes most of its
            // blocks this way, and the call cost more than the bump.
            let block = (*page).bump;
            if block < (*page).end {
                (*page).bump = block.add(*SIZES.get_unchecked(c));
                (*page).used += 1;
                return block;
            }
        }
    }
    null_mut()
}

/// Frees `p` into `page`, on `heap`'s list if `heap` owns it and through its
/// remote stack otherwise.
///
/// # Safety
/// `p` is a free block of `page`, and `heap` is the calling thread's.
#[inline(always)]
unsafe fn give_to(heap: *mut Heap, page: *mut Page, p: *mut u8) {
    // SAFETY: the caller's contract; `page`'s `owner` never changes.
    unsafe {
        if (*page).owner == heap {
            p.cast::<*mut u8>().write((*page).free);
            (*page).free = p;
            (*page).used -= 1;
            if (*page).used == 0 {
                // The page being allocated from stays, so a block that comes
                // and goes alone there calls nothing.
                // SAFETY: `(*page).class < CLASSES`.
                if *(*heap).pages.get_unchecked((*page).class) != page {
                    retire(heap, page);
                }
            } else if (*page).spent {
                revive(heap, page);
            }
            return;
        }
        Allocator::give_remote(p, page);
    }
}

/// A thread's heap, as [`Allocator::heap`] found it.
#[derive(Clone, Copy)]
pub struct HeapRef(*mut Heap);

impl HeapRef {
    /// No heap, which [`Allocator::take_first`] must never be given. All
    /// zero, so a thread-local that starts with it needs no copying in.
    pub const NONE: HeapRef = HeapRef(null_mut());

    /// [`HeapRef::NONE`].
    pub fn is_none(self) -> bool {
        self.0.is_null()
    }

    /// Neither [`HeapRef::NONE`] nor the heap of a thread that hasn't
    /// allocated a small block yet.
    pub fn started(self) -> bool {
        !self.0.is_null() && self.0 != UNSTARTED
    }
}

/// Both installed types are the same allocator; `$frames_move` is how each
/// finds the calling thread's heap ([`this_heap`]).
macro_rules! installed {
    ($ty:ty, $frames_move:literal) => {
        // SAFETY: a block of class `c` is `SIZES[c]` bytes at 16-byte alignment,
        // from a page in the range or from the system, and is handed out once
        // until it's freed again. A block in the range goes back to its page; one
        // outside it goes back to the system with the layout it was allocated with.
        unsafe impl GlobalAlloc for $ty {
            #[inline]
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                // SAFETY: the caller's contract, passed through.
                unsafe { Allocator::take::<$frames_move>(layout) }
            }

            #[inline]
            unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
                // SAFETY: the caller's contract, passed through.
                unsafe { Allocator::give::<$frames_move>(p, layout) }
            }

            #[inline]
            unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
                // SAFETY: the caller's contract, passed through.
                unsafe { Allocator::take_zeroed::<$frames_move>(layout) }
            }

            #[inline]
            unsafe fn realloc(&self, p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
                // SAFETY: the caller's contract, passed through.
                unsafe { Allocator::resize::<$frames_move>(p, layout, new_size) }
            }
        }
    };
}

installed!(Allocator, false);
installed!(TaskAllocator, true);

// Run by the runtime's own test binaries (`buri-rt-tests` and
// `float_parity`'s featureless build). The `buri` crate, which includes this
// file as its global allocator, sets `buri_cli` (`cli/build.rs`) so that its
// unit-test binary doesn't compile and run the same tests a second time.
// Two attributes, because clippy's `allow-unwrap-in-tests` looks for a plain
// `#[cfg(test)]`.
#[cfg(test)]
#[cfg(not(buri_cli))]
mod tests {
    use super::*;
    // Two lines: `buri` (2021) and `buri-rt-tests` (2024) both build this
    // file, and their `cargo fmt` styles sort one braced list differently.
    use std::sync::mpsc;
    use std::sync::{Mutex, MutexGuard};

    /// One test at a time: they share the pool and the page counter. Nothing
    /// else in this binary uses `Allocator`, whose global is the system's.
    fn serial() -> MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        ONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, 8).unwrap()
    }

    /// Fills a block with a pattern naming its seed, so a block handed out
    /// twice or overwritten by a list link shows up as a mismatch.
    unsafe fn fill(p: *mut u8, size: usize, seed: usize) {
        for i in 0..size {
            unsafe { p.add(i).write(seed.wrapping_mul(31).wrapping_add(i) as u8) };
        }
    }

    unsafe fn check(p: *mut u8, size: usize, seed: usize) {
        for i in 0..size {
            assert_eq!(
                unsafe { p.add(i).read() },
                seed.wrapping_mul(31).wrapping_add(i) as u8
            );
        }
    }

    struct Block(*mut u8, usize, usize);
    unsafe impl Send for Block {}

    #[derive(Clone, Copy)]
    struct Ptr(*mut u8);
    unsafe impl Send for Ptr {}
    unsafe impl Sync for Ptr {}

    /// Mostly small, sometimes past `MAX_SMALL`, and often right at a boundary.
    fn size(seed: usize) -> usize {
        let x = seed.wrapping_mul(2_654_435_761) % 1000;
        match x {
            0..=699 => 1 + x % 128,
            700..=899 => 1 + x * 7 % MAX_SMALL,
            900..=969 => SIZES[x % CLASSES] + x % 3 - 1,
            _ => MAX_SMALL + 1 + x * 13 % 8000,
        }
    }

    #[test]
    fn blocks_freed_on_other_threads_are_reused_intact() {
        let _one = serial();
        freed_on_other_threads(&Allocator);
    }

    /// The same, through the type a compiled program installs.
    #[test]
    fn blocks_a_task_allocator_freed_on_other_threads_are_reused_intact() {
        let _one = serial();
        freed_on_other_threads(&TaskAllocator);
    }

    fn freed_on_other_threads<A: GlobalAlloc + Sync>(a: &A) {
        const THREADS: usize = if cfg!(miri) { 2 } else { 16 };
        const PER_THREAD: usize = if cfg!(miri) { 8 } else { 60_000 };
        const ROUNDS: usize = if cfg!(miri) { 2 } else { 4 };
        // Each round's threads adopt the heaps the last round's left behind.
        for round in 0..ROUNDS {
            let (senders, receivers): (Vec<_>, Vec<_>) =
                (0..THREADS).map(|_| mpsc::channel::<Block>()).unzip();
            std::thread::scope(|s| {
                for (t, rx) in receivers.into_iter().enumerate() {
                    let senders = senders.clone();
                    s.spawn(move || {
                        let mut kept = Vec::new();
                        for i in 0..PER_THREAD {
                            let seed = round * 1_000_003 + t * PER_THREAD + i;
                            let n = size(seed);
                            let p = unsafe { a.alloc(layout(n)) };
                            assert!(!p.is_null());
                            assert_eq!(p as usize % 8, 0);
                            unsafe { fill(p, n, seed) };
                            match seed % 4 {
                                // Freed by another thread.
                                0 | 1 => senders[(t + 1 + seed % (THREADS - 1)) % THREADS]
                                    .send(Block(p, n, seed))
                                    .unwrap(),
                                // Freed here, now.
                                2 => unsafe {
                                    check(p, n, seed);
                                    a.dealloc(p, layout(n));
                                },
                                // Grown or shrunk, and freed here at the end.
                                _ => {
                                    let to = size(seed + 7);
                                    let q = unsafe { a.realloc(p, layout(n), to) };
                                    assert!(!q.is_null());
                                    unsafe { check(q, n.min(to), seed) };
                                    unsafe { fill(q, to, seed + 1) };
                                    kept.push(Block(q, to, seed + 1));
                                }
                            }
                            while let Ok(Block(p, n, seed)) = rx.try_recv() {
                                unsafe { check(p, n, seed) };
                                unsafe { a.dealloc(p, layout(n)) };
                            }
                        }
                        for Block(p, n, seed) in kept {
                            unsafe { check(p, n, seed) };
                            unsafe { a.dealloc(p, layout(n)) };
                        }
                        drop(senders);
                        // The rest, once every thread is done sending.
                        for Block(p, n, seed) in rx {
                            unsafe { check(p, n, seed) };
                            unsafe { a.dealloc(p, layout(n)) };
                        }
                    });
                }
                drop(senders);
            });
        }
    }

    #[test]
    fn a_spent_page_freed_into_from_another_thread_is_used_again() {
        let _one = serial();
        // Fill whole pages of one class on one thread, free them all on
        // another, then allocate as many again: no new page should be needed.
        const PAGES: usize = if cfg!(miri) { 2 } else { 4 };
        const N: usize = PAGES * PAGE / 48;
        std::thread::scope(|s| {
            s.spawn(|| {
                let blocks: Vec<Ptr> = (0..N)
                    .map(|_| Ptr(unsafe { Allocator.alloc(layout(48)) }))
                    .collect();
                std::thread::scope(|s| {
                    s.spawn(|| {
                        for &Ptr(p) in &blocks {
                            unsafe { Allocator.dealloc(p, layout(48)) };
                        }
                    });
                });
                let before = NEXT_PAGE.load(Relaxed);
                let again: Vec<Ptr> = (0..N)
                    .map(|_| Ptr(unsafe { Allocator.alloc(layout(48)) }))
                    .collect();
                let mut sorted: Vec<usize> = again.iter().map(|p| p.0.addr()).collect();
                sorted.sort_unstable();
                sorted.dedup();
                assert_eq!(sorted.len(), N);
                assert_eq!(NEXT_PAGE.load(Relaxed), before);
                for Ptr(p) in again {
                    unsafe { Allocator.dealloc(p, layout(48)) };
                }
            });
        });
    }

    #[test]
    fn a_page_emptied_by_remote_frees_serves_another_class() {
        let _one = serial();
        const PAGES: usize = if cfg!(miri) { 4 } else { 16 };
        const OTHER_PAGES: usize = if cfg!(miri) { 2 } else { 8 };
        const N: usize = PAGES * PAGE / 48;
        std::thread::scope(|s| {
            s.spawn(|| {
                let blocks: Vec<Ptr> = (0..N)
                    .map(|_| Ptr(unsafe { Allocator.alloc(layout(48)) }))
                    .collect();
                std::thread::scope(|s| {
                    s.spawn(|| {
                        for &Ptr(p) in &blocks {
                            unsafe { Allocator.dealloc(p, layout(48)) };
                        }
                    });
                });
                // The first allocation to find its list empty drains the queue
                // and pools the emptied pages.
                let before = NEXT_PAGE.load(Relaxed);
                let other: Vec<Ptr> = (0..OTHER_PAGES * PAGE / 1000)
                    .map(|_| Ptr(unsafe { Allocator.alloc(layout(1000)) }))
                    .collect();
                assert_eq!(NEXT_PAGE.load(Relaxed), before);
                for Ptr(p) in other {
                    unsafe { Allocator.dealloc(p, layout(1000)) };
                }
            });
        });
    }

    #[test]
    fn trimmed_pages_are_released_and_used_again() {
        let _one = serial();
        let extra = if cfg!(miri) { 6 } else { 64 };
        let min_released = if cfg!(miri) { 3 } else { 32 };
        let check_len = if cfg!(miri) { 64 } else { 1000 };
        let n = (KEEP + extra) * PAGE / 1024;
        std::thread::scope(|s| {
            s.spawn(|| {
                let blocks: Vec<Ptr> = (0..n)
                    .map(|_| Ptr(unsafe { Allocator.alloc(layout(1000)) }))
                    .collect();
                for &Ptr(p) in &blocks {
                    unsafe { Allocator.dealloc(p, layout(1000)) };
                }
                assert!(POOLED.load(Relaxed) > KEEP);
                let released = RELEASED_TOP.load(Relaxed);
                trim();
                assert_eq!(POOLED.load(Relaxed), KEEP);
                assert!(RELEASED_TOP.load(Relaxed) >= released + min_released);
                // Every page comes back from the pool or the released stack.
                let before = NEXT_PAGE.load(Relaxed);
                let again: Vec<Ptr> = (0..n)
                    .map(|_| Ptr(unsafe { Allocator.alloc(layout(1000)) }))
                    .collect();
                assert_eq!(NEXT_PAGE.load(Relaxed), before);
                for (i, &Ptr(p)) in again.iter().enumerate() {
                    unsafe { fill(p, check_len, i) };
                }
                for (i, &Ptr(p)) in again.iter().enumerate() {
                    unsafe { check(p, check_len, i) };
                    unsafe { Allocator.dealloc(p, layout(1000)) };
                }
            });
        });
    }

    /// At the end of each window of `decay` ticks, unless the pool grew, the
    /// pages past `KEEP` that no heap took during it go back, and the rest
    /// stay.
    #[test]
    fn pooled_pages_go_back_after_a_window_no_heap_took_them_in() {
        let _one = serial();
        let per_page = PAGE / 1024;
        let extra = if cfg!(miri) { 16 } else { 64 };
        let min_grown = if cfg!(miri) { 8 } else { 32 };
        let take_pages = if cfg!(miri) { 6 } else { 16 };
        let min_diff = if cfg!(miri) { 2 } else { 8 };
        std::thread::scope(|s| {
            s.spawn(|| {
                let alloc = |pages: usize| -> Vec<Ptr> {
                    (0..pages * per_page)
                        .map(|_| Ptr(unsafe { Allocator.alloc(layout(1000)) }))
                        .collect()
                };
                let free = |blocks: Vec<Ptr>| {
                    for Ptr(p) in blocks {
                        unsafe { Allocator.dealloc(p, layout(1000)) };
                    }
                };
                let window = || {
                    for _ in 0..WINDOW {
                        decay();
                    }
                };
                trim();
                TICKS.store(0, Relaxed);
                window();
                free(alloc(KEEP + extra));
                let grown = POOLED.load(Relaxed);
                assert!(grown > KEEP + min_grown);
                let released = RELEASES.load(Relaxed);
                // The pool grew in this window, so nothing goes.
                window();
                assert_eq!(POOLED.load(Relaxed), grown);
                assert_eq!(RELEASES.load(Relaxed), released);
                let taken = alloc(take_pages);
                let low = POOLED.load(Relaxed);
                free(taken);
                let back = POOLED.load(Relaxed);
                assert!(low + min_diff < back);
                // Only the pages no heap took go.
                window();
                assert_eq!(POOLED.load(Relaxed), KEEP + back - low);
                assert_eq!(RELEASES.load(Relaxed), released + low - KEEP);
                window();
                assert_eq!(POOLED.load(Relaxed), KEEP);
            });
        });
    }

    #[test]
    fn every_size_fits_its_class_and_no_smaller_one() {
        for n in 1..=MAX_SMALL {
            let c = class(layout(n)).unwrap();
            assert!(SIZES[c] >= n && SIZES[c].is_multiple_of(STEP), "{n}");
            assert!(c == 0 || SIZES[c - 1] < n, "{n}");
        }
        assert_eq!(SIZES[CLASSES - 1], MAX_SMALL);
        assert_eq!(class(layout(MAX_SMALL + 1)), None);
    }

    #[test]
    fn zeroed_blocks_are_zero_after_reuse() {
        let _one = serial();
        for n in [1, 15, 16, 17, 100, MAX_SMALL, MAX_SMALL + 1] {
            let p = unsafe { Allocator.alloc(layout(n)) };
            unsafe { p.write_bytes(0xAB, n) };
            unsafe { Allocator.dealloc(p, layout(n)) };
            let q = unsafe { Allocator.alloc_zeroed(layout(n)) };
            assert!((0..n).all(|i| unsafe { q.add(i).read() } == 0));
            unsafe { Allocator.dealloc(q, layout(n)) };
        }
    }

    #[test]
    fn over_aligned_blocks_come_from_the_system_aligned() {
        let _one = serial();
        let l = Layout::from_size_align(24, 64).unwrap();
        let p = unsafe { Allocator.alloc(l) };
        assert_eq!(p as usize % 64, 0);
        unsafe { Allocator.dealloc(p, l) };
    }

    #[test]
    fn a_new_thread_starts_its_heap_and_a_system_thread_uses_the_system() {
        let _one = serial();
        std::thread::spawn(|| {
            assert_eq!(HEAP.with(Cell::get), UNSTARTED);
            assert_eq!(heap_inline(), UNSTARTED);
            let p = unsafe { Allocator.alloc(layout(40)) };
            assert!(page_of(p).is_some());
            let heap = HEAP.with(Cell::get);
            assert!(heap != UNSTARTED && heap != SYSTEM);
            assert_eq!(heap_inline(), heap);
            unsafe { Allocator.dealloc(p, layout(40)) };

            // As after the thread's exit hook has run, until the heap goes back
            // for the hook to hand on.
            set_heap(SYSTEM);
            let q = unsafe { Allocator.alloc(layout(40)) };
            assert!(!q.is_null() && page_of(q).is_none());
            unsafe { fill(q, 40, 7) };
            unsafe { check(q, 40, 7) };
            unsafe { Allocator.dealloc(q, layout(40)) };
            set_heap(heap);
        })
        .join()
        .unwrap();
    }

    /// The heap that owns the page `p` is on.
    fn owner(p: *mut u8) -> *mut Heap {
        unsafe { (*page_of(p).unwrap()).owner }
    }

    #[test]
    fn what_a_lane_makes_sits_apart_from_what_the_thread_keeps() {
        let _one = serial();
        std::thread::spawn(|| {
            let mine = unsafe { Allocator.alloc(layout(48)) };
            let home = heap_inline();
            let mut lane = Lane::new();
            let (made, kept) = lane.run(|| {
                let made = unsafe { Allocator.alloc(layout(48)) };
                let kept = at_home(|| unsafe { Allocator.alloc(layout(48)) });
                (made, kept)
            });
            assert_eq!(heap_inline(), home);
            assert_eq!(owner(mine), home);
            assert_eq!(owner(kept), home);
            assert_ne!(owner(made), home);
            assert_ne!(page_of(made), page_of(mine));
            // Outside a lane, `at_home` is just a call.
            let plain = at_home(|| unsafe { Allocator.alloc(layout(48)) });
            assert_eq!(owner(plain), home);
            for p in [mine, made, kept, plain] {
                unsafe { Allocator.dealloc(p, layout(48)) };
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_lane_inside_a_lane_still_keeps_at_the_threads_home() {
        let _one = serial();
        std::thread::spawn(|| {
            let (mut outer, mut inner) = (Lane::new(), Lane::new());
            // Read once the thread has started: `Lane::new` starts it.
            let home = heap_inline();
            let kept =
                outer.run(|| inner.run(|| at_home(|| unsafe { Allocator.alloc(layout(48)) })));
            assert_eq!(owner(kept), home);
            assert_eq!(heap_inline(), home);
            unsafe { Allocator.dealloc(kept, layout(48)) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn blocks_a_lane_made_and_the_thread_freed_are_used_again() {
        let _one = serial();
        const N: usize = if cfg!(miri) { 64 } else { 4 * PAGE / 48 };
        std::thread::spawn(|| {
            let mut lane = Lane::new();
            let blocks: Vec<Ptr> = lane.run(|| {
                (0..N)
                    .map(|i| {
                        let p = unsafe { Allocator.alloc(layout(48)) };
                        unsafe { fill(p, 48, i) };
                        Ptr(p)
                    })
                    .collect()
            });
            for (i, &Ptr(p)) in blocks.iter().enumerate() {
                unsafe { check(p, 48, i) };
                unsafe { Allocator.dealloc(p, layout(48)) };
            }
            let before = NEXT_PAGE.load(Relaxed);
            let again: Vec<Ptr> = lane.run(|| {
                (0..N)
                    .map(|_| Ptr(unsafe { Allocator.alloc(layout(48)) }))
                    .collect()
            });
            assert_eq!(NEXT_PAGE.load(Relaxed), before);
            // A lane dropped with blocks still out: they stay intact and free
            // as any other block does.
            drop(lane);
            for (i, &Ptr(p)) in again.iter().enumerate() {
                unsafe { fill(p, 48, i) };
            }
            std::thread::spawn(|| {
                let adopted = unsafe { Allocator.alloc(layout(48)) };
                unsafe { Allocator.dealloc(adopted, layout(48)) };
            })
            .join()
            .unwrap();
            for (i, &Ptr(p)) in again.iter().enumerate() {
                unsafe { check(p, 48, i) };
                unsafe { Allocator.dealloc(p, layout(48)) };
            }
        })
        .join()
        .unwrap();
    }
}
