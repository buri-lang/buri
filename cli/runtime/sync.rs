//! The runtime's `Mutex` and `Condvar`: `std`'s, which helgrind can't see,
//! because they are a futex rather than a pthread call.
//!
//! With the `valgrind` feature, each lock and unlock is reported to helgrind
//! as one (`valgrind.rs`), so it orders what threads do under a lock and sees
//! lock-order inversions. Without it these are `std`'s types themselves.

#[cfg(not(feature = "valgrind"))]
pub use posix::{Condvar, Mutex, MutexGuard};

#[cfg(not(feature = "valgrind"))]
mod posix {
    use std::cell::UnsafeCell;
    use std::ffi::c_void;
    use std::ops::{Deref, DerefMut};
    use std::sync::atomic::{AtomicPtr, Ordering};
    use std::sync::{LockResult, TryLockError, TryLockResult};
    use std::time::Duration;

    /// Enough space for `pthread_mutex_t` on macOS (64B) and Linux x86_64/arm64 (40/48B).
    const MUTEX_BYTES: usize = 64;
    /// Enough space for `pthread_cond_t` on macOS (48B) and Linux x86_64/arm64 (48B).
    const COND_BYTES: usize = 64;
    const CLOCK_REALTIME: i32 = 0;
    #[cfg(target_os = "macos")]
    const ETIMEDOUT: i32 = 60;
    #[cfg(target_os = "linux")]
    const ETIMEDOUT: i32 = 110;

    #[repr(C)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }

    unsafe extern "C" {
        fn calloc(count: usize, size: usize) -> *mut c_void;
        fn free(ptr: *mut c_void);
        fn pthread_mutex_init(mutex: *mut c_void, attr: *const c_void) -> i32;
        fn pthread_mutex_destroy(mutex: *mut c_void) -> i32;
        fn pthread_mutex_lock(mutex: *mut c_void) -> i32;
        fn pthread_mutex_trylock(mutex: *mut c_void) -> i32;
        fn pthread_mutex_unlock(mutex: *mut c_void) -> i32;
        fn pthread_cond_init(cond: *mut c_void, attr: *const c_void) -> i32;
        fn pthread_cond_destroy(cond: *mut c_void) -> i32;
        fn pthread_cond_wait(cond: *mut c_void, mutex: *mut c_void) -> i32;
        fn pthread_cond_timedwait(
            cond: *mut c_void,
            mutex: *mut c_void,
            abstime: *const Timespec,
        ) -> i32;
        fn pthread_cond_signal(cond: *mut c_void) -> i32;
        fn pthread_cond_broadcast(cond: *mut c_void) -> i32;
        fn clock_gettime(clock_id: i32, tp: *mut Timespec) -> i32;
    }

    /// Returned by [`Condvar::wait_timeout`].
    pub struct WaitTimeoutResult(bool);

    impl WaitTimeoutResult {
        #[allow(dead_code)]
        pub fn timed_out(&self) -> bool {
            self.0
        }
    }

    /// Movable, `const`-constructible POSIX mutex backed by a lazily `calloc`ed
    /// `pthread_mutex_t`, avoiding `std::sync`'s `OnceBox` -> `handle_alloc_error`
    /// -> `std::backtrace_rs` dependency chain.
    pub struct Mutex<T: ?Sized> {
        raw: AtomicPtr<c_void>,
        data: UnsafeCell<T>,
    }

    // SAFETY: `Mutex<T>` synchronizes all access to `data`.
    unsafe impl<T: ?Sized + Send> Send for Mutex<T> {}
    // SAFETY: `Mutex<T>` synchronizes all access to `data`.
    unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}

    pub struct MutexGuard<'a, T: ?Sized> {
        lock: &'a Mutex<T>,
        raw: *mut c_void,
    }

    // SAFETY: `MutexGuard` is only `Sync` when `T: Sync`, matching `std::sync::MutexGuard`.
    unsafe impl<T: ?Sized + Sync> Sync for MutexGuard<'_, T> {}

    impl<T> Mutex<T> {
        pub const fn new(value: T) -> Self {
            Self {
                raw: AtomicPtr::new(std::ptr::null_mut()),
                data: UnsafeCell::new(value),
            }
        }
    }

    impl<T: ?Sized> Mutex<T> {
        fn get_raw(&self) -> *mut c_void {
            let p = self.raw.load(Ordering::Acquire);
            if !p.is_null() {
                return p;
            }
            // SAFETY: allocates zeroed storage for `pthread_mutex_t`.
            let fresh = unsafe { calloc(1, MUTEX_BYTES) };
            if fresh.is_null() {
                crate::abort::buri_rt_abort_oom(MUTEX_BYTES as u64);
            }
            // SAFETY: `fresh` is freshly allocated and valid for `MUTEX_BYTES`.
            unsafe { pthread_mutex_init(fresh, std::ptr::null()) };
            match self.raw.compare_exchange(
                std::ptr::null_mut(),
                fresh,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => fresh,
                Err(existing) => {
                    // SAFETY: `fresh` was never published to another thread.
                    unsafe {
                        pthread_mutex_destroy(fresh);
                        free(fresh);
                    }
                    existing
                }
            }
        }

        pub fn lock(&self) -> LockResult<MutexGuard<'_, T>> {
            let raw = self.get_raw();
            // SAFETY: `raw` is an initialized `pthread_mutex_t`.
            unsafe { pthread_mutex_lock(raw) };
            Ok(MutexGuard { lock: self, raw })
        }

        pub fn try_lock(&self) -> TryLockResult<MutexGuard<'_, T>> {
            let raw = self.get_raw();
            // SAFETY: `raw` is an initialized `pthread_mutex_t`.
            if unsafe { pthread_mutex_trylock(raw) } == 0 {
                Ok(MutexGuard { lock: self, raw })
            } else {
                Err(TryLockError::WouldBlock)
            }
        }
    }

    impl<T: ?Sized> Drop for Mutex<T> {
        fn drop(&mut self) {
            let raw = *self.raw.get_mut();
            if !raw.is_null() {
                // SAFETY: `&mut self` guarantees exclusive ownership at drop.
                unsafe {
                    pthread_mutex_destroy(raw);
                    free(raw);
                }
            }
        }
    }

    impl<T: ?Sized> Deref for MutexGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            // SAFETY: the mutex is held by this guard.
            unsafe { &*self.lock.data.get() }
        }
    }

    impl<T: ?Sized> DerefMut for MutexGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            // SAFETY: the mutex is held exclusively by this guard.
            unsafe { &mut *self.lock.data.get() }
        }
    }

    impl<T: ?Sized> Drop for MutexGuard<'_, T> {
        fn drop(&mut self) {
            // SAFETY: this guard holds `self.raw`.
            unsafe { pthread_mutex_unlock(self.raw) };
        }
    }

    /// Movable, `const`-constructible POSIX condvar backed by a lazily `calloc`ed
    /// `pthread_cond_t`.
    pub struct Condvar {
        raw: AtomicPtr<c_void>,
    }

    // SAFETY: `pthread_cond_t` is thread-safe once initialized.
    unsafe impl Send for Condvar {}
    // SAFETY: `pthread_cond_t` is thread-safe once initialized.
    unsafe impl Sync for Condvar {}

    impl Condvar {
        pub const fn new() -> Self {
            Self {
                raw: AtomicPtr::new(std::ptr::null_mut()),
            }
        }

        fn get_raw(&self) -> *mut c_void {
            let p = self.raw.load(Ordering::Acquire);
            if !p.is_null() {
                return p;
            }
            // SAFETY: allocates zeroed storage for `pthread_cond_t`.
            let fresh = unsafe { calloc(1, COND_BYTES) };
            if fresh.is_null() {
                crate::abort::buri_rt_abort_oom(COND_BYTES as u64);
            }
            // SAFETY: `fresh` is freshly allocated and valid for `COND_BYTES`.
            unsafe { pthread_cond_init(fresh, std::ptr::null()) };
            match self.raw.compare_exchange(
                std::ptr::null_mut(),
                fresh,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => fresh,
                Err(existing) => {
                    // SAFETY: `fresh` was never published to another thread.
                    unsafe {
                        pthread_cond_destroy(fresh);
                        free(fresh);
                    }
                    existing
                }
            }
        }

        pub fn wait<'a, T>(&self, guard: MutexGuard<'a, T>) -> LockResult<MutexGuard<'a, T>> {
            let raw = self.get_raw();
            // SAFETY: `raw` is an initialized condvar and `guard.raw` is locked by this thread.
            unsafe { pthread_cond_wait(raw, guard.raw) };
            Ok(guard)
        }

        #[allow(dead_code)]
        pub fn wait_timeout<'a, T>(
            &self,
            guard: MutexGuard<'a, T>,
            timeout: Duration,
        ) -> LockResult<(MutexGuard<'a, T>, WaitTimeoutResult)> {
            let raw = self.get_raw();
            let mut ts = Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: `ts` is a valid writable `Timespec`.
            unsafe { clock_gettime(CLOCK_REALTIME, &raw mut ts) };
            let add_secs = i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX);
            let total_nsec = ts.tv_nsec.saturating_add(i64::from(timeout.subsec_nanos()));
            let (carry, nsec) = if total_nsec >= 1_000_000_000 {
                (1, total_nsec.saturating_sub(1_000_000_000))
            } else {
                (0, total_nsec)
            };
            ts.tv_nsec = nsec;
            ts.tv_sec = ts.tv_sec.saturating_add(add_secs).saturating_add(carry);
            // SAFETY: `raw`, `guard.raw`, and `ts` are valid.
            let rc = unsafe { pthread_cond_timedwait(raw, guard.raw, &raw const ts) };
            Ok((guard, WaitTimeoutResult(rc == ETIMEDOUT)))
        }

        #[allow(dead_code)]
        pub fn notify_one(&self) {
            let raw = self.raw.load(Ordering::Acquire);
            if !raw.is_null() {
                // SAFETY: `raw` is an initialized condvar.
                unsafe { pthread_cond_signal(raw) };
            }
        }

        pub fn notify_all(&self) {
            let raw = self.raw.load(Ordering::Acquire);
            if !raw.is_null() {
                // SAFETY: `raw` is an initialized condvar.
                unsafe { pthread_cond_broadcast(raw) };
            }
        }
    }

    impl Default for Condvar {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for Condvar {
        fn drop(&mut self) {
            let raw = *self.raw.get_mut();
            if !raw.is_null() {
                // SAFETY: `&mut self` guarantees exclusive ownership at drop.
                unsafe {
                    pthread_cond_destroy(raw);
                    free(raw);
                }
            }
        }
    }
}

#[cfg(feature = "valgrind")]
pub use reported::{Condvar, Mutex, MutexGuard, close};

/// Nothing to wait for: only helgrind minds a lock held at exit.
#[cfg(not(feature = "valgrind"))]
#[inline]
pub fn close() {}

/// Keeps `guard`'s lock from every other thread until the process exits.
/// Called after [`close`], on the way to an exit.
#[cfg(not(feature = "valgrind"))]
pub fn keep_to_the_exit<T: ?Sized>(guard: MutexGuard<'_, T>) {
    std::mem::forget(guard);
}

/// [`close`] already keeps every other thread from taking a lock, so the
/// guard goes back: helgrind reports a lock held at the exit.
#[cfg(feature = "valgrind")]
pub fn keep_to_the_exit<T: ?Sized>(guard: MutexGuard<'_, T>) {
    drop(guard);
}

#[cfg(feature = "valgrind")]
mod reported {
    use crate::allocator::valgrind;
    use std::ops::{Deref, DerefMut};
    use std::sync::{LockResult, PoisonError, TryLockError, TryLockResult, WaitTimeoutResult};
    use std::time::Duration;

    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

    /// Whether a thread has started to exit the process.
    static CLOSING: AtomicBool = AtomicBool::new(false);
    /// Guards out, on every thread.
    static HELD: AtomicUsize = AtomicUsize::new(0);

    #[cfg(not(miri))]
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
    }

    #[cfg(not(miri))]
    extern "C" fn close_at_exit() {
        close();
    }

    /// Registers [`close`] to run at normal process exit so background worker
    /// threads (such as `rt::thread_loop`) are never killed while holding a
    /// tracked lock when `main` returns normally.
    fn arm_exit() {
        #[cfg(not(miri))]
        if !CLOSING.load(SeqCst) {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                // SAFETY: `close_at_exit` is an `extern "C" fn()` taking no
                // arguments and returning normally, which is `atexit`'s contract.
                unsafe { atexit(close_at_exit) };
            });
        }
    }

    thread_local! {
        static HELD_HERE: Cell<usize> = const { Cell::new(0) };
        static CLOSER: Cell<bool> = const { Cell::new(false) };
    }

    /// Wait for every other thread's critical sections to end, then keep any
    /// thread holding no lock from taking one, so the exit after this kills
    /// no thread that holds one. Helgrind reports each such thread.
    ///
    /// A second thread to exit leaves it to the first.
    ///
    /// This and [`counted`] and [`leave`] are `#[inline(never)]` for
    /// `rt::poll_in_reactor`'s reason: inlined into a caller that a task
    /// switch moves between threads, they'd use the old thread's
    /// thread-locals.
    #[inline(never)]
    pub fn close() {
        if CLOSER.get() {
            return;
        }
        if CLOSING.swap(true, SeqCst) {
            HELD.fetch_sub(HELD_HERE.get(), SeqCst);
            HELD_HERE.set(0);
            wait_for_the_exit();
        }
        CLOSER.set(true);
        while HELD.load(SeqCst) != HELD_HERE.get() {
            std::thread::yield_now();
        }
    }

    #[cfg(test)]
    pub fn closing() -> bool {
        CLOSING.load(SeqCst)
    }

    fn wait_for_the_exit() -> ! {
        loop {
            std::thread::park();
        }
    }

    /// `inner`, counted as held. Once the process is closing, a thread that
    /// held nothing gives it back and waits for the exit instead.
    fn enter<G>(inner: G) -> G {
        if !counted() {
            drop(inner);
            wait_for_the_exit();
        }
        inner
    }

    /// Counts one more guard as held, or answers false where this thread
    /// must not take it.
    #[inline(never)]
    fn counted() -> bool {
        HELD.fetch_add(1, SeqCst);
        if CLOSING.load(SeqCst) && !CLOSER.get() && HELD_HERE.get() == 0 {
            HELD.fetch_sub(1, SeqCst);
            return false;
        }
        HELD_HERE.set(HELD_HERE.get().saturating_add(1));
        true
    }

    #[inline(never)]
    fn leave() {
        HELD_HERE.set(HELD_HERE.get().saturating_sub(1));
        HELD.fetch_sub(1, SeqCst);
    }

    /// `std::sync::Mutex`, whose locking helgrind is told about.
    pub struct Mutex<T: ?Sized>(std::sync::Mutex<T>);

    /// Its guard, which tells helgrind of the unlock before it happens.
    pub struct MutexGuard<'a, T: ?Sized> {
        inner: Option<std::sync::MutexGuard<'a, T>>,
        lock: usize,
    }

    impl<T> Mutex<T> {
        pub const fn new(value: T) -> Mutex<T> {
            Mutex(std::sync::Mutex::new(value))
        }
    }

    impl<T: ?Sized> Mutex<T> {
        fn address(&self) -> usize {
            std::ptr::from_ref(self).cast::<u8>().addr()
        }

        pub fn lock(&self) -> LockResult<MutexGuard<'_, T>> {
            arm_exit();
            let lock = self.address();
            let taken = |inner| {
                let inner = enter(inner);
                if valgrind::helgrind() {
                    valgrind::acquired(lock);
                }
                MutexGuard {
                    inner: Some(inner),
                    lock,
                }
            };
            match self.0.lock() {
                Ok(inner) => Ok(taken(inner)),
                Err(poisoned) => Err(PoisonError::new(taken(poisoned.into_inner()))),
            }
        }

        pub fn try_lock(&self) -> TryLockResult<MutexGuard<'_, T>> {
            arm_exit();
            let lock = self.address();
            let taken = |inner| {
                let inner = enter(inner);
                if valgrind::helgrind() {
                    valgrind::acquired(lock);
                }
                MutexGuard {
                    inner: Some(inner),
                    lock,
                }
            };
            match self.0.try_lock() {
                Ok(inner) => Ok(taken(inner)),
                Err(TryLockError::Poisoned(poisoned)) => Err(TryLockError::Poisoned(
                    PoisonError::new(taken(poisoned.into_inner())),
                )),
                Err(TryLockError::WouldBlock) => Err(TryLockError::WouldBlock),
            }
        }
    }

    impl<'a, T: ?Sized> MutexGuard<'a, T> {
        /// The `std` guard, with helgrind told the lock is about to go.
        fn release(mut self) -> std::sync::MutexGuard<'a, T> {
            if valgrind::helgrind() {
                valgrind::released(self.lock);
            }
            leave();
            match self.inner.take() {
                Some(inner) => inner,
                // Taken only here and in `drop`, which this skips.
                None => unreachable_guard(),
            }
        }
    }

    #[cold]
    fn unreachable_guard() -> ! {
        crate::abort::die(&[b"a mutex guard was released twice"])
    }

    impl<T: ?Sized> Deref for MutexGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            match &self.inner {
                Some(inner) => inner,
                None => unreachable_guard(),
            }
        }
    }

    impl<T: ?Sized> DerefMut for MutexGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            match &mut self.inner {
                Some(inner) => inner,
                None => unreachable_guard(),
            }
        }
    }

    impl<T: ?Sized> Drop for MutexGuard<'_, T> {
        fn drop(&mut self) {
            if let Some(inner) = self.inner.take() {
                if valgrind::helgrind() {
                    valgrind::released(self.lock);
                }
                drop(inner);
                leave();
            }
        }
    }

    /// `std::sync::Condvar`, whose waits release and take the lock as
    /// helgrind sees it.
    pub struct Condvar(std::sync::Condvar);

    impl Condvar {
        pub const fn new() -> Condvar {
            Condvar(std::sync::Condvar::new())
        }

        pub fn wait<'a, T>(&self, guard: MutexGuard<'a, T>) -> LockResult<MutexGuard<'a, T>> {
            let lock = guard.lock;
            let back = |inner| {
                let inner = enter(inner);
                if valgrind::helgrind() {
                    valgrind::acquired(lock);
                }
                MutexGuard {
                    inner: Some(inner),
                    lock,
                }
            };
            match self.0.wait(guard.release()) {
                Ok(inner) => Ok(back(inner)),
                Err(poisoned) => Err(PoisonError::new(back(poisoned.into_inner()))),
            }
        }

        pub fn wait_timeout<'a, T>(
            &self,
            guard: MutexGuard<'a, T>,
            timeout: Duration,
        ) -> LockResult<(MutexGuard<'a, T>, WaitTimeoutResult)> {
            let lock = guard.lock;
            let back = |(inner, result)| {
                let inner = enter(inner);
                if valgrind::helgrind() {
                    valgrind::acquired(lock);
                }
                (
                    MutexGuard {
                        inner: Some(inner),
                        lock,
                    },
                    result,
                )
            };
            match self.0.wait_timeout(guard.release(), timeout) {
                Ok(pair) => Ok(back(pair)),
                Err(poisoned) => Err(PoisonError::new(back(poisoned.into_inner()))),
            }
        }

        pub fn notify_one(&self) {
            self.0.notify_one();
        }

        pub fn notify_all(&self) {
            self.0.notify_all();
        }
    }

    impl Default for Condvar {
        fn default() -> Self {
            Self::new()
        }
    }
}

/// Set as a thread is about to block on I/O that may never end, so a test
/// knows when to exit under it.
#[cfg(all(test, feature = "valgrind"))]
pub static BLOCKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
#[cfg(feature = "valgrind")]
pub mod tests {
    use super::Mutex;
    use std::sync::atomic::Ordering::SeqCst;

    /// Whether this process is the copy [`exit_of`] started.
    pub fn in_the_child() -> bool {
        std::env::var_os("BURI_RT_TEST_ABORT_CHILD").is_some()
    }

    /// Waits for another thread to block on I/O, then aborts.
    pub fn abort_once_blocked() -> ! {
        while !super::BLOCKING.load(SeqCst) {
            std::thread::yield_now();
        }
        crate::abort::die(&[b"stopped"])
    }

    /// The exit code and standard error of this test binary running the test
    /// `name` alone as [`in_the_child`], whose input never ends and whose
    /// output is never read. A child still running after 30 seconds hung.
    pub fn exit_of(name: &str) -> (Option<i32>, String) {
        use std::io::Read as _;
        use std::process::{Command, Stdio};
        let mut child = Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", name, "--test-threads=1", "--nocapture"])
            .env("BURI_RT_TEST_ABORT_CHILD", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the test binary runs");
        let (_input, _output) = (child.stdin.take(), child.stdout.take());
        let mut stderr = child.stderr.take().expect("a piped stderr");
        let (done, read) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            let _ = done.send(text);
        });
        let Ok(text) = read.recv_timeout(std::time::Duration::from_secs(30)) else {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the child never exited");
        };
        (child.wait().expect("the child exits").code(), text)
    }

    /// **An abort waits for a lock another thread holds**, so the exit never
    /// kills a thread inside a critical section, which helgrind reports as
    /// "Exiting thread still holds 1 lock" (#311).
    #[test]
    fn an_abort_waits_for_a_lock_another_thread_holds() {
        if in_the_child() {
            static HELD: Mutex<()> = Mutex::new(());
            let (ready, wait) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let guard = HELD.lock();
                ready.send(()).unwrap();
                while !super::reported::closing() {
                    std::thread::yield_now();
                }
                eprintln!("released");
                drop(guard);
            });
            wait.recv().unwrap();
            crate::abort::die(&[b"stopped"]);
        }
        let (code, stderr) = exit_of("sync::tests::an_abort_waits_for_a_lock_another_thread_holds");
        assert_eq!(code, Some(70), "{stderr}");
        assert!(
            stderr.contains("stopped\nreleased\n"),
            "the abort didn't wait for the lock:\n{stderr}"
        );
    }

    /// **A normal exit waits for a lock another thread holds**, so returning
    /// from `main` never kills a background worker thread inside a critical
    /// section, which helgrind reports as "Exiting thread still holds 1 lock".
    #[test]
    fn a_normal_exit_waits_for_a_lock_another_thread_holds() {
        if in_the_child() {
            static HELD: Mutex<()> = Mutex::new(());
            let (ready, wait) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let guard = HELD.lock();
                ready.send(()).unwrap();
                while !super::reported::closing() {
                    std::thread::yield_now();
                }
                eprintln!("released");
                drop(guard);
            });
            wait.recv().unwrap();
            return;
        }
        let (code, stderr) =
            exit_of("sync::tests::a_normal_exit_waits_for_a_lock_another_thread_holds");
        assert_eq!(code, Some(0), "{stderr}");
        assert!(
            stderr.contains("released\n"),
            "a normal exit didn't wait for the lock:\n{stderr}"
        );
    }

    /// **Running out of stack waits for a lock another thread holds**, as an
    /// abort does, and gives back the locks its flush took, so helgrind sees
    /// no thread holding one at the exit.
    #[test]
    fn running_out_of_stack_waits_for_a_lock_another_thread_holds() {
        if in_the_child() {
            static HELD: Mutex<()> = Mutex::new(());
            #[allow(unconditional_recursion)]
            fn deep(n: u64) -> u64 {
                std::hint::black_box(deep(std::hint::black_box(n) + 1)) ^ n
            }
            crate::overflow::arm();
            let (ready, wait) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let guard = HELD.lock();
                ready.send(()).unwrap();
                while !super::reported::closing() {
                    std::thread::yield_now();
                }
                eprintln!("released");
                drop(guard);
            });
            wait.recv().unwrap();
            std::process::exit(deep(0) as i32);
        }
        let (code, stderr) =
            exit_of("sync::tests::running_out_of_stack_waits_for_a_lock_another_thread_holds");
        assert_eq!(code, Some(70), "{stderr}");
        assert!(
            stderr.contains("released\nabort: stack exhausted\n"),
            "running out of stack didn't wait for the lock:\n{stderr}"
        );
    }

    /// **An abort ends a program another thread of which waits for input**
    /// that never comes.
    #[test]
    fn an_abort_ends_a_read_of_input_that_never_ends() {
        if in_the_child() {
            std::thread::spawn(|| {
                let mut line = crate::value::BuriStr::empty();
                // SAFETY: a live, aligned destination.
                unsafe { crate::host::buri_rt_host_stdin_read_line(&raw mut line) };
            });
            abort_once_blocked();
        }
        let (code, stderr) = exit_of("sync::tests::an_abort_ends_a_read_of_input_that_never_ends");
        assert_eq!(code, Some(70), "{stderr}");
        assert!(stderr.contains("stopped\n"), "{stderr}");
    }

    /// **An exit ends a program another thread of which writes to output
    /// nobody reads.** This exit skips the flush an abort does first, which
    /// would wait its turn behind that write: the writer started after it.
    #[test]
    fn an_exit_ends_a_write_nobody_reads() {
        if in_the_child() {
            std::thread::spawn(|| {
                let text = vec![b'x'; 1 << 20];
                // SAFETY: a live view of `text`.
                unsafe {
                    crate::host::buri_rt_host_stdout_print(
                        std::ptr::null_mut(),
                        text.as_ptr(),
                        text.len() as u64,
                    )
                };
            });
            while !super::BLOCKING.load(SeqCst) {
                std::thread::yield_now();
            }
            eprintln!("stopped");
            super::close();
            std::process::exit(1);
        }
        let (code, stderr) = exit_of("sync::tests::an_exit_ends_a_write_nobody_reads");
        assert_eq!(code, Some(1), "{stderr}");
        assert!(stderr.contains("stopped\n"), "{stderr}");
    }
}
