use crate::core::futex::{Futex, futex_wait, futex_wake_all};
use crate::sync::Backoff;
use crossbeam_utils::CachePadded;
use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

/// Bitmask-based sync state representation.
type State = usize;

/// Mutex state flags (bitwise layout):
///
/// - UNLOCKED (0): Mutex is completely unlocked
/// - READERS_PARKED: There are readers waiting
/// - WRITERS_PARKED: There are writers waiting
/// - ONE_READER (0b0100): Reader count starts at bit 2 (<< 2)
/// - ONE_WRITER: Special case where all bits but parked flags are set,
///   uniquely identifies writer lock.
const UNLOCKED: State = 0;
const READERS_PARKED: State = 0b0001;
const WRITERS_PARKED: State = 0b0010;
const ONE_READER: State = 0b0100;
const ONE_WRITER: State = !(READERS_PARKED | WRITERS_PARKED);

#[inline(always)]
fn can_add_reader(state: State) -> bool {
    // Leave room for one more reader without reaching the writer sentinel.
    state < ONE_WRITER - ONE_READER && state & WRITERS_PARKED == 0
}

/// Returns true if the state represents an exclusive writer lock
#[inline]
fn is_writer_locked(state: State) -> bool {
    (state & ONE_WRITER) == ONE_WRITER
}

/// Extracts the number of active readers from the state bits
#[inline]
fn readers_count(state: State) -> usize {
    if is_writer_locked(state) {
        0
    } else {
        (state & ONE_WRITER) >> 2
    }
}

/// Lock state stored at a stable address by its owner.
#[repr(C)]
pub(crate) struct RawMutexState {
    words: LockWords,
}

#[repr(C)]
struct LockWords {
    state: AtomicUsize,
    wait: OnceLock<WaitStorage>,
}

const EMBEDDED_WAIT: usize = 1;
const _: () = assert!(align_of::<WaitSequences>() > EMBEDDED_WAIT);

// Keep the wait-storage ownership bit in the aligned pointer so each hot
// lock header only pays for one pointer in addition to OnceLock's state.
struct WaitStorage(AtomicPtr<WaitSequences>);

impl WaitStorage {
    fn boxed() -> Self {
        Self(AtomicPtr::new(Box::into_raw(
            Box::new(WaitSequences::new()),
        )))
    }

    fn embedded(wait: *mut WaitSequences) -> Self {
        Self(AtomicPtr::new(wait.map_addr(|addr| addr | EMBEDDED_WAIT)))
    }

    #[inline]
    fn sequences(&self) -> &WaitSequences {
        let wait = self.0.load(Ordering::Relaxed);
        // OnceLock publishes the pointer and the owning lock keeps its
        // allocation live. Embedded storage borrows a sibling field.
        unsafe { &*wait.map_addr(|addr| addr & !EMBEDDED_WAIT) }
    }
}

impl Drop for WaitStorage {
    fn drop(&mut self) {
        let wait = *self.0.get_mut();
        if wait.addr() & EMBEDDED_WAIT == 0 {
            // The boxed constructor transfers its allocation to this pointer.
            drop(unsafe { Box::from_raw(wait) });
        }
    }
}

#[repr(C)]
struct WaitSequences {
    readers_futex: CachePadded<Futex>,
    writers_futex: CachePadded<Futex>,
}

impl WaitSequences {
    const fn new() -> Self {
        Self {
            readers_futex: CachePadded::new(Futex::new(0)),
            writers_futex: CachePadded::new(Futex::new(0)),
        }
    }
}

#[inline]
fn wake_waiters(sequence: &Futex) {
    sequence.fetch_add(1, Ordering::Release);
    futex_wake_all(sequence);
}

#[repr(C)]
struct InnerMutex {
    core: CachePadded<RawMutexState>,
    wait: WaitSequences,
    ref_count: CachePadded<AtomicUsize>,
}

/// Public sync interface
#[repr(transparent)]
pub(crate) struct RawMutex {
    ptr: *const InnerMutex,
}

/// Owns one acquisition, including while unwinding user code.
pub(crate) struct RawGuard<'a> {
    lock: &'a RawMutexState,
    exclusive: bool,
}

impl Drop for RawGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        if self.exclusive {
            self.lock.unlock_exclusive();
        } else {
            self.lock.unlock_shared();
        }
    }
}

// The sync can be safely sent across threads and shared concurrently
unsafe impl Send for RawMutex {}
unsafe impl Sync for RawMutex {}

impl std::panic::UnwindSafe for RawMutex {}
impl std::panic::RefUnwindSafe for RawMutex {}

impl RawMutex {
    /// Creates a new `Mutex` instance (initial ref_count = 1)
    pub(crate) fn new() -> Self {
        let ptr = Box::into_raw(Box::new(InnerMutex {
            core: CachePadded::new(RawMutexState::new()),
            wait: WaitSequences::new(),
            ref_count: CachePadded::new(AtomicUsize::new(1)),
        }));
        // Both fields now have stable addresses. The embedded pointer never
        // escapes the owning allocation and is set before publishing ptr.
        unsafe {
            let wait = WaitStorage::embedded(&raw mut (*ptr).wait);
            let core = &(*ptr).core;
            assert!(core.words.wait.set(wait).is_ok());
        }
        Self { ptr }
    }

    /// Returns a shared reference to the internal sync data
    #[inline(always)]
    fn inner(&self) -> &InnerMutex {
        unsafe { &*self.ptr }
    }

    /// Returns the current reference count
    pub(crate) fn get_ref_count(&self) -> usize {
        self.inner().ref_count.load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn core(&self) -> &RawMutexState {
        &self.inner().core
    }
}

impl std::ops::Deref for RawMutex {
    type Target = RawMutexState;

    #[inline]
    fn deref(&self) -> &RawMutexState {
        self.core()
    }
}

impl RawMutexState {
    pub(crate) const fn new() -> Self {
        Self {
            words: LockWords {
                state: AtomicUsize::new(UNLOCKED),
                wait: OnceLock::new(),
            },
        }
    }

    #[inline]
    fn prepare_wait_sequences(&self) -> &WaitSequences {
        self.words.wait.get_or_init(WaitStorage::boxed).sequences()
    }

    #[inline]
    fn wait_sequences(&self) -> &WaitSequences {
        // A parked bit follows initialization. Synchronize through the
        // OnceLock because registration uses a relaxed state transition.
        self.words.wait.wait().sequences()
    }

    #[inline]
    pub(crate) fn shared_guard(&self) -> RawGuard<'_> {
        self.lock_shared();
        RawGuard {
            lock: self,
            exclusive: false,
        }
    }

    #[inline]
    pub(crate) fn exclusive_guard(&self) -> RawGuard<'_> {
        self.lock_exclusive();
        RawGuard {
            lock: self,
            exclusive: true,
        }
    }

    #[inline]
    pub(crate) fn try_exclusive_guard(&self) -> Option<RawGuard<'_>> {
        if self.try_lock_exclusive() {
            Some(RawGuard {
                lock: self,
                exclusive: true,
            })
        } else {
            None
        }
    }
    /// Returns the number of active shared locks (readers)
    pub(crate) fn get_shared_locked(&self) -> usize {
        readers_count(self.words.state.load(Ordering::Acquire))
    }

    /// Returns true if the sync is locked in exclusive (writer) mode
    #[inline]
    pub(crate) fn is_locked_exclusive(&self) -> bool {
        is_writer_locked(self.words.state.load(Ordering::Acquire))
    }

    /// Returns true if there are active readers holding the lock
    #[inline]
    pub(crate) fn is_locked_shared(&self) -> bool {
        let s = self.words.state.load(Ordering::Acquire);
        !is_writer_locked(s) && readers_count(s) > 0
    }

    /// Returns true if the sync is locked in any mode
    pub(crate) fn is_locked(&self) -> bool {
        self.words.state.load(Ordering::Acquire) != UNLOCKED
    }

    /// Attempts to acquire an exclusive (writer) lock without blocking
    #[inline]
    pub(crate) fn try_lock_exclusive(&self) -> bool {
        self.words
            .state
            .compare_exchange(UNLOCKED, ONE_WRITER, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    /// Acquires the exclusive (writer) lock, blocking if necessary
    #[inline]
    pub(crate) fn lock_exclusive(&self) {
        if self
            .words
            .state
            .compare_exchange(UNLOCKED, ONE_WRITER, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            self.lock_exclusive_slow();
        }
    }

    /// Releases the exclusive lock. Wakes waiting threads if necessary.
    #[inline]
    pub(crate) fn unlock_exclusive(&self) {
        if self
            .words
            .state
            .compare_exchange(ONE_WRITER, UNLOCKED, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            self.unlock_exclusive_slow();
        }
    }

    /// Slow path: handles contention during exclusive lock acquisition
    #[cold]
    fn lock_exclusive_slow(&self) {
        let backoff = Backoff::new();
        let mut state = self.words.state.load(Ordering::Relaxed);

        loop {
            while state & ONE_WRITER == 0 {
                let new_state = (state & READERS_PARKED) | ONE_WRITER;
                match self.words.state.compare_exchange_weak(
                    state,
                    new_state,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return,
                    Err(e) => state = e,
                }
            }

            if state & WRITERS_PARKED == 0 && !backoff.is_completed() {
                backoff.snooze();
                continue;
            }
            // Publish the queue before a release can see the parked bit.
            let writers_futex = &self.prepare_wait_sequences().writers_futex;
            if state & WRITERS_PARKED == 0 {
                if let Err(e) = self.words.state.compare_exchange_weak(
                    state,
                    state | WRITERS_PARKED,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    state = e;
                    continue;
                }
            }

            // Wait for a futex signal (i.e., writer release)
            loop {
                let w_key = writers_futex.load(Ordering::Acquire);

                let state = self.words.state.load(Ordering::Acquire);
                if (state & ONE_WRITER == 0) || (state & WRITERS_PARKED == 0) {
                    break;
                }

                futex_wait(writers_futex, w_key);
            }

            backoff.reset();
            state = self.words.state.load(Ordering::Relaxed);
        }
    }

    /// Slow path: handles release of exclusive lock when threads are waiting
    #[cold]
    fn unlock_exclusive_slow(&self) {
        let mut state = self.words.state.load(Ordering::Relaxed);
        let parked = loop {
            let parked = state & (READERS_PARKED | WRITERS_PARKED);
            let next_state = if parked & WRITERS_PARKED != 0 {
                parked
            } else {
                UNLOCKED
            };
            match self.words.state.compare_exchange_weak(
                state,
                next_state,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => break parked,
                Err(current) => state = current,
            }
        };

        if parked & WRITERS_PARKED != 0 {
            // The parked-writer bit is boolean, not a waiter count.
            // Wake every currently parked writer so none are stranded if the winner clears it.
            wake_waiters(&self.wait_sequences().writers_futex);
        }

        if parked & READERS_PARKED != 0 && parked & WRITERS_PARKED == 0 {
            // Wake all waiting readers
            wake_waiters(&self.wait_sequences().readers_futex);
        }
    }

    /// Attempts to acquire a shared (reader) lock without blocking
    #[inline]
    pub(crate) fn try_lock_shared(&self) -> bool {
        match self.try_lock_shared_fast() {
            Ok(()) => true,
            Err(state) => self.try_lock_shared_slow(state),
        }
    }

    /// The first reader can acquire without loading the state separately.
    #[inline(always)]
    fn try_lock_shared_fast(&self) -> Result<(), State> {
        self.words
            .state
            .compare_exchange(UNLOCKED, ONE_READER, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| ())
    }

    /// Slow path: tries harder to acquire a shared lock under contention
    #[cold]
    fn try_lock_shared_slow(&self, mut state: State) -> bool {
        while can_add_reader(state) {
            match self.words.state.compare_exchange_weak(
                state,
                state + ONE_READER,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(e) => state = e,
            }
        }

        false
    }

    /// Acquires a shared (reader) lock, blocking if necessary
    #[inline]
    pub(crate) fn lock_shared(&self) {
        if let Err(state) = self.try_lock_shared_fast() {
            self.lock_shared_slow(state);
        }
    }

    /// Releases a shared (reader) lock
    #[inline]
    pub(crate) fn unlock_shared(&self) {
        let prev_state = self.words.state.fetch_sub(ONE_READER, Ordering::Release);

        // The parked-writer bit is boolean, not a waiter count.
        // Wake every currently parked writer so none are stranded behind a stale bit.
        if prev_state & !READERS_PARKED == (ONE_READER | WRITERS_PARKED) {
            self.wake_writers();
        }
    }

    #[cold]
    fn wake_writers(&self) {
        wake_waiters(&self.wait_sequences().writers_futex);
    }

    /// Acquires a shared lock with full contention handling (slow path)
    #[cold]
    fn lock_shared_slow(&self, mut state: State) {
        let backoff = Backoff::new();

        loop {
            while can_add_reader(state) {
                match self.words.state.compare_exchange_weak(
                    state,
                    state + ONE_READER,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return,
                    Err(current) => state = current,
                }
            }

            if state & READERS_PARKED == 0 && !backoff.is_completed() {
                backoff.snooze();
                state = self.words.state.load(Ordering::Relaxed);
                continue;
            }
            // Publish the queue before a release can see the parked bit.
            let readers_futex = &self.prepare_wait_sequences().readers_futex;
            if state & READERS_PARKED == 0 {
                if let Err(current) = self.words.state.compare_exchange_weak(
                    state,
                    state | READERS_PARKED,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    state = current;
                    continue;
                }
            }

            // Wait for a writer to release
            let w_key = readers_futex.load(Ordering::Acquire);

            // An intervening writer release can clear the registration we
            // observed above. A new writer must see a fresh registration
            // before we can wait for it to wake us.
            state = self.words.state.load(Ordering::Acquire);
            if state & READERS_PARKED == 0
                || (state & ONE_WRITER != ONE_WRITER && state & WRITERS_PARKED == 0)
            {
                backoff.reset();
                continue;
            }

            futex_wait(readers_futex, w_key);

            // After waking, always retry from the top
            backoff.reset();
            state = self.words.state.load(Ordering::Relaxed);
        }
    }

    /// Releases all held shared locks at once (bulk reader release)
    pub(crate) fn unlock_all_shared(&self) {
        loop {
            let state = self.words.state.load(Ordering::Acquire);
            let count = readers_count(state);
            if count == 0 {
                return;
            }

            let readers_to_remove = ONE_READER.wrapping_mul(count);
            let new_state = state.wrapping_sub(readers_to_remove);

            debug_assert!(
                !is_writer_locked(new_state),
                "unlock_all_shared resulted in writer lock set"
            );
            debug_assert!(
                readers_count(new_state) == 0,
                "unlock_all_shared didn't remove all readers"
            );

            if self
                .words
                .state
                .compare_exchange(state, new_state, Ordering::Release, Ordering::Relaxed)
                .is_ok()
            {
                if readers_count(new_state) == 0 && (state & WRITERS_PARKED != 0) {
                    wake_waiters(&self.wait_sequences().writers_futex);
                }
                break;
            }
        }
    }

    /// Downgrades a writer lock to a reader lock without releasing ownership
    pub(crate) fn downgrade(&self) {
        let mut state = self.words.state.load(Ordering::Relaxed);

        loop {
            let new_state = (state & !ONE_WRITER) + ONE_READER;
            match self.words.state.compare_exchange(
                state,
                new_state,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    if state & READERS_PARKED != 0 {
                        wake_waiters(&self.wait_sequences().readers_futex);
                    }
                    break;
                }
                Err(s) => state = s,
            }
        }
    }
}

// Clone increases the internal reference count
impl Clone for RawMutex {
    fn clone(&self) -> Self {
        crate::core::increment_ref_count(&self.inner().ref_count);
        RawMutex { ptr: self.ptr }
    }
}

// Drop decreases the reference count and deallocates if this is the last owner
impl Drop for RawMutex {
    fn drop(&mut self) {
        if self.inner().ref_count.fetch_sub(1, Ordering::Release) == 1 {
            atomic::fence(Ordering::Acquire);
            let ptr = self.ptr as *mut InnerMutex;
            unsafe { drop(Box::from_raw(ptr)) };
        }
    }
}

// Support for Mutex::default()
impl Default for RawMutex {
    fn default() -> Self {
        Self::new()
    }
}

// Implements Debug formatting for inspecting internal state
impl fmt::Debug for RawMutex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.core().words.state.load(Ordering::Acquire);
        let readers = readers_count(state);

        f.debug_struct("Mutex")
            .field("state", &format!("{:b}", state))
            .field("exclusive_locked", &self.is_locked_exclusive())
            .field("readers_count", &readers)
            .field("readers_parked", &(state & READERS_PARKED != 0))
            .field("writers_parked", &(state & WRITERS_PARKED != 0))
            .field("ref_count", &self.inner().ref_count.load(Ordering::Acquire))
            .finish()
    }
}

#[cfg(test)]
mod wait_storage_tests {
    use super::{EMBEDDED_WAIT, Ordering, READERS_PARKED, RawMutex, RawMutexState, WRITERS_PARKED};
    use std::sync::{Arc, Barrier, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn eager_wait_sequences_live_in_the_raw_mutex_allocation() {
        let lock = RawMutex::new();
        let wait = lock.core().words.wait.get().unwrap();
        assert_eq!(
            wait.0.load(Ordering::Relaxed).addr() & EMBEDDED_WAIT,
            EMBEDDED_WAIT
        );
        assert!(std::ptr::eq(
            lock.core().wait_sequences(),
            &lock.inner().wait
        ));
    }

    #[test]
    fn simultaneous_first_parks_share_queues_through_downgrade_and_drop() {
        let lock = Arc::new(RawMutexState::new());
        let owner = lock.exclusive_guard();
        assert!(lock.words.wait.get().is_none());

        let (completed, results) = mpsc::channel();
        let start = Arc::new(Barrier::new(5));
        let workers: Vec<_> = (0..4)
            .map(|index| {
                let lock = Arc::clone(&lock);
                let completed = completed.clone();
                let start = Arc::clone(&start);
                thread::spawn(move || {
                    start.wait();
                    let guard = if index % 2 == 0 {
                        lock.shared_guard()
                    } else {
                        lock.exclusive_guard()
                    };
                    let sequences = std::ptr::from_ref(lock.wait_sequences()).addr();
                    drop(guard);
                    let _ = completed.send(sequences);
                })
            })
            .collect();
        start.wait();

        let both = READERS_PARKED | WRITERS_PARKED;
        let deadline = Instant::now() + Duration::from_secs(5);
        while lock.words.state.load(Ordering::Acquire) & both != both {
            assert!(
                Instant::now() < deadline,
                "both waiter classes must register"
            );
            thread::yield_now();
        }
        let wait = lock.words.wait.wait();
        assert_eq!(wait.0.load(Ordering::Relaxed).addr() & EMBEDDED_WAIT, 0);
        let sequences = std::ptr::from_ref(lock.wait_sequences()).addr();
        // The original writer acquisition is converted into a shared one.
        std::mem::forget(owner);
        lock.downgrade();
        lock.unlock_shared();

        for _ in 0..4 {
            assert_eq!(
                results.recv_timeout(Duration::from_secs(5)).unwrap(),
                sequences
            );
        }
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(Arc::strong_count(&lock), 1);
        drop(lock);
    }
}
