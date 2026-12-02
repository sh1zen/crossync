use crate::sync::Backoff;
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
use crossbeam_utils::CachePadded;
use std::cell::UnsafeCell;
use std::fmt;
use std::mem::MaybeUninit;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};

// The high bit opens reader admission. The low bit marks an active writer.
// The last reader reaches zero only after a writer closes admission.
const READERS_ADMITTED: usize = 1 << (usize::BITS - 1);
const WRITER_LOCKED: usize = 1;
const ONE_READER: usize = 2;
const READER_FLAGS: usize = READERS_ADMITTED | WRITER_LOCKED;
const READER_COUNT: usize = !READER_FLAGS;
const UNLOCKED: usize = READERS_ADMITTED;
const WRITER_WAITING: usize = 0;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
const PAYLOAD_DISTANCE: usize = 64;
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
const PAYLOAD_DISTANCE: usize = size_of::<CachePadded<AtomicUsize>>();
const STATE_PADDING: usize = PAYLOAD_DISTANCE - size_of::<AtomicUsize>();

/// An inline reader-writer lock for short critical sections.
///
/// A waiting writer can close admission to new readers. Acquiring another
/// guard while holding one can therefore deadlock, even for nested reads
/// when a writer is waiting. The lock makes no FIFO guarantee.
#[repr(C)]
pub struct SpinCell<T> {
    state: AtomicUsize,
    // Separate the state from its payload without rounding up every cell.
    _padding: MaybeUninit<[u8; STATE_PADDING]>,
    val: UnsafeCell<T>,
}

// Only a successful Acquire CAS admits a guard. A writer can enter only with
// no active readers, and a reader can enter only while admission is open.
// Reader releases and reservation updates are RMWs, so the acquiring CAS can
// synchronize with earlier releases through the state word's release sequences.
// Guards borrow the cell and release one acquisition on drop.
unsafe impl<T: Send> Send for SpinCell<T> {}
unsafe impl<T: Send + Sync> Sync for SpinCell<T> {}

impl<T> SpinCell<T> {
    /// Creates an unlocked cell owning the given value.
    #[inline]
    pub const fn new(val: T) -> Self {
        Self {
            state: AtomicUsize::new(UNLOCKED),
            _padding: MaybeUninit::uninit(),
            val: UnsafeCell::new(val),
        }
    }

    /// Returns 1. A cell owns its value directly and has one owner.
    pub fn get_ref_count(&self) -> usize {
        1
    }

    /// Returns the number of active shared locks (readers).
    pub fn get_shared_locked(&self) -> usize {
        (self.state.load(Ordering::Acquire) & READER_COUNT) / ONE_READER
    }

    /// Returns true if a writer holds the lock.
    #[inline]
    pub fn is_locked_exclusive(&self) -> bool {
        self.state.load(Ordering::Relaxed) & WRITER_LOCKED != 0
    }

    /// Returns true if at least one reader holds the lock.
    #[inline]
    pub fn is_locked_shared(&self) -> bool {
        self.state.load(Ordering::Relaxed) & READER_COUNT != 0
    }

    /// Returns true if the lock is held or reserved by a waiting writer.
    pub fn is_locked(&self) -> bool {
        self.state.load(Ordering::Relaxed) != UNLOCKED
    }

    /// Acquires the exclusive lock.
    #[inline]
    pub fn lock_exclusive(&self) -> ExclusiveGuard<'_, T> {
        if let Err(observed) = self.state.compare_exchange_weak(
            UNLOCKED,
            WRITER_LOCKED,
            Ordering::Acquire,
            Ordering::Relaxed,
        ) {
            lock_exclusive_slow(&self.state, observed);
        }
        ExclusiveGuard { lock: self }
    }

    /// Releases the exclusive lock.
    ///
    /// # Safety
    /// The caller owns the exclusive acquisition and will not use or drop its guard again.
    ///
    /// ```compile_fail
    /// let cell = crossync::lock_free::SpinCell::new(1);
    /// let guard = cell.lock_exclusive();
    /// cell.unlock_exclusive();
    /// ```
    #[inline]
    pub unsafe fn unlock_exclusive(&self) {
        // Clear the reservation too. Other writers poll and can reserve again.
        self.state.store(UNLOCKED, Ordering::Release);
    }

    /// Acquires a shared lock.
    #[inline]
    pub fn lock_shared(&self) -> SharedGuard<'_, T> {
        // Readers can use the current count directly under shared load.
        let observed = self.state.load(Ordering::Relaxed);
        if can_add_reader(observed) {
            match self.state.compare_exchange_weak(
                observed,
                observed + ONE_READER,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return SharedGuard { lock: self },
                Err(current) => lock_shared_slow(&self.state, current),
            }
        } else {
            lock_shared_slow(&self.state, observed);
        }
        SharedGuard { lock: self }
    }

    /// Releases one shared lock.
    ///
    /// # Safety
    /// The caller owns one shared acquisition and will not use or drop its guard again.
    #[inline]
    pub unsafe fn unlock_shared(&self) {
        if self.state.fetch_sub(ONE_READER, Ordering::Release) == ONE_READER {
            reopen_reader_admission(&self.state);
        }
    }

    /// Releases all shared locks.
    ///
    /// # Safety
    /// The caller owns every shared acquisition at the instant of release.
    /// The corresponding guards and references must no longer be used, and
    /// the guards must not be dropped.
    #[inline]
    pub unsafe fn unlock_all_shared(&self) {
        self.state.fetch_and(READER_FLAGS, Ordering::Release);
    }
}

#[inline]
fn can_add_reader(state: usize) -> bool {
    // Every open state is negative, and -2 is the open state at capacity.
    (state as isize) < -(ONE_READER as isize)
}

#[cold]
fn reopen_reader_admission(state: &AtomicUsize) {
    // A writer can acquire from the waiting-only state before this CAS.
    // Reopen admission only if that transition has not happened.
    let _ = state.compare_exchange(
        WRITER_WAITING,
        UNLOCKED,
        Ordering::Release,
        Ordering::Relaxed,
    );
}

#[cold]
fn lock_exclusive_slow(state: &AtomicUsize, mut observed: usize) {
    let backoff = Backoff::new();
    loop {
        if observed & !READERS_ADMITTED == 0 {
            match state.compare_exchange_weak(
                observed,
                WRITER_LOCKED,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(current) => observed = current,
            }
        } else if observed & READERS_ADMITTED != 0 {
            // Register independently of reader-count changes. A release can
            // race this update, in which case we recheck the returned state.
            observed = state.fetch_and(!READERS_ADMITTED, Ordering::Relaxed) & !READERS_ADMITTED;
        } else {
            backoff.snooze();
            observed = state.load(Ordering::Relaxed);
        }
    }
}

#[cold]
fn lock_shared_slow(state: &AtomicUsize, mut observed: usize) {
    let blocked = Backoff::new();
    let retry = blocked.with_same_limits();
    loop {
        // A full count must also wait so incrementing cannot carry into a flag.
        if can_add_reader(observed) {
            match state.compare_exchange_weak(
                observed,
                observed + ONE_READER,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(_) => {
                    // Give other readers a chance to complete their own atomic
                    // updates before we request exclusive access to this line again.
                    retry.spin();
                    observed = state.load(Ordering::Relaxed);
                }
            }
        } else {
            blocked.snooze();
            observed = state.load(Ordering::Relaxed);
        }
    }
}

/// Exclusive lock guard
pub struct ExclusiveGuard<'a, T> {
    lock: &'a SpinCell<T>,
}

impl<'a, T> Deref for ExclusiveGuard<'a, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &Self::Target {
        unsafe { &*self.lock.val.get() }
    }
}

impl<'a, T> DerefMut for ExclusiveGuard<'a, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { &mut *self.lock.val.get() }
    }
}

impl<'a, T> Drop for ExclusiveGuard<'a, T> {
    #[inline]
    fn drop(&mut self) {
        unsafe {
            self.lock.unlock_exclusive();
        }
    }
}

/// Shared lock guard
#[derive(Debug)]
pub struct SharedGuard<'a, T> {
    lock: &'a SpinCell<T>,
}

impl<'a, T> Deref for SharedGuard<'a, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &Self::Target {
        unsafe { &*self.lock.val.get() }
    }
}

impl<'a, T> Drop for SharedGuard<'a, T> {
    #[inline]
    fn drop(&mut self) {
        unsafe {
            self.lock.unlock_shared();
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for SpinCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.load(Ordering::Acquire);
        f.debug_struct("SpinLockCell")
            .field("state", &format_args!("\"{state:b}\""))
            .field("exclusive_locked", &(state & WRITER_LOCKED != 0))
            .field("readers_count", &((state & READER_COUNT) / ONE_READER))
            .field("readers_parked", &false)
            .field("writers_parked", &(state & READER_FLAGS == 0))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{Ordering, READER_FLAGS, SpinCell};
    use std::mem;
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn reader_admission_stops_at_count_limit() {
        use super::{
            ONE_READER, READER_COUNT, UNLOCKED, WRITER_LOCKED, WRITER_WAITING, can_add_reader,
        };

        assert!(can_add_reader(UNLOCKED));
        assert!(can_add_reader(UNLOCKED | (READER_COUNT - ONE_READER)));
        assert!(!can_add_reader(UNLOCKED | READER_COUNT));
        assert!(!can_add_reader(WRITER_LOCKED));
        assert!(!can_add_reader(WRITER_WAITING));
    }

    #[test]
    fn shared_release_preserves_a_waiting_writer() {
        for bulk in [false, true] {
            check_waiting_writer(bulk);
        }
    }

    fn check_waiting_writer(bulk: bool) {
        let cell = Arc::new(SpinCell::new(0usize));
        let first = cell.lock_shared();
        let second = cell.lock_shared();
        let (finished, received) = mpsc::channel();
        let writer_cell = Arc::clone(&cell);
        let writer = thread::spawn(move || {
            *writer_cell.lock_exclusive() = 42;
            finished.send(()).unwrap();
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while cell.state.load(Ordering::Relaxed) & READER_FLAGS != 0 {
            assert!(Instant::now() < deadline, "writer did not reserve the lock");
            thread::yield_now();
        }

        if bulk {
            mem::forget(first);
            mem::forget(second);
            // Only the two forgotten acquisitions can hold the shared lock here.
            unsafe { cell.unlock_all_shared() };
        } else {
            drop(first);
            drop(second);
        }

        received.recv_timeout(Duration::from_secs(5)).unwrap();
        writer.join().unwrap();
        assert!(!cell.is_locked());
        assert_eq!(*cell.lock_shared(), 42);
    }
}
