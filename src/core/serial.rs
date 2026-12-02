#[cfg(not(windows))]
use crate::core::futex::{Futex, futex_wait, futex_wake_all};
#[cfg(windows)]
use crate::core::futex::{wait_u64, wake_u64};
use crate::sync::Backoff;
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::{fmt, marker::PhantomData};

const COUNT: u64 = (1 << 30) - 1;
const WRITE: u64 = 1 << 30;
const WAIT: u64 = 1 << 31;
// The all-ones owner token is reserved and never assigned to a thread.
const SHORT_WRITE: u64 = ((u32::MAX as u64) << 32) | WRITE;
pub(crate) const MAX_SHORT_BYTES: usize = 64;

/// Read aliases stay on their acquiring thread; writers never alias readers.
/// Read guards may only leave that thread when the guarded T is Sync.
/// Ownership, count and waiter registration share one CAS word so a last
/// foreign guard drop cannot race a reentrant acquisition or lose a wakeup.
pub(crate) struct SerialMutex {
    state: AtomicU64,
    #[cfg(not(windows))]
    wake: Futex,
}
pub(crate) struct SerialGuard<'a> {
    lock: &'a SerialMutex,
    owner: u32,
    read: bool,
}

/// The owner token for a sequence of synchronous operations on one thread.
pub(crate) struct SerialOwner(u64, PhantomData<*mut ()>);

impl SerialOwner {
    #[inline]
    pub(crate) fn current() -> Self {
        Self(thread_owner(), PhantomData)
    }

    #[inline]
    pub(crate) fn id(&self) -> u32 {
        (self.0 >> 32) as u32
    }
}

struct ScopedGuard<'a, const READ: bool>(&'a SerialMutex, u32);

impl<const READ: bool> Drop for ScopedGuard<'_, READ> {
    #[inline]
    fn drop(&mut self) {
        if READ {
            self.0.unlock_read(self.1);
        } else {
            self.0.unlock_write();
        }
    }
}

mod scoped;

pub(crate) use scoped::ScopedSerialMutex;

pub(crate) struct ShortWrite<'a>(&'a SerialMutex);

impl Drop for ShortWrite<'_> {
    #[inline]
    fn drop(&mut self) {
        // Contenders never register a waiter on SHORT_WRITE.
        self.0.state.store(0, Ordering::Release);
    }
}

impl<'a> ShortWrite<'a> {
    #[cold]
    pub(crate) fn promote(self) -> SerialGuard<'a> {
        let owner = thread_owner();
        let lock = self.0;
        // Short writes cannot have registered waiters. Transfer the hold
        // without publishing an unlocked state.
        std::mem::forget(self);
        lock.state.store(owner | WRITE, Ordering::Relaxed);
        SerialGuard {
            lock,
            owner: 0,
            read: false,
        }
    }
}

#[inline]
fn thread_owner() -> u64 {
    thread_local! {
        static OWNER: Cell<u64> = const { Cell::new(0) };
    }
    OWNER.with(|owner| {
        let id = owner.get();
        if id != 0 { id } else { initialize_owner(owner) }
    })
}

#[cold]
fn initialize_owner(owner: &Cell<u64>) -> u64 {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    // Never reuse an owner id, including after thread termination.
    if id >= u32::MAX as usize {
        std::process::abort();
    }
    let id = (id as u64) << 32;
    owner.set(id);
    id
}

impl SerialMutex {
    pub(crate) const fn new() -> Self {
        Self {
            state: AtomicU64::new(0),
            #[cfg(not(windows))]
            wake: Futex::new(0),
        }
    }
    #[inline]
    pub(crate) fn read_guard(&self) -> SerialGuard<'_> {
        let owner = self.lock_read();
        SerialGuard {
            lock: self,
            owner,
            read: true,
        }
    }
    #[inline]
    pub(crate) fn write_guard(&self) -> SerialGuard<'_> {
        self.lock_write();
        SerialGuard {
            lock: self,
            owner: 0,
            read: false,
        }
    }

    /// The operation must finish quickly and must not call user code.
    #[inline]
    pub(crate) fn with_short_write<R>(&self, f: impl FnOnce() -> R) -> R {
        if let Some(_guard) = self.try_short_write() {
            f()
        } else {
            let _guard = self.write_guard();
            f()
        }
    }

    #[inline]
    pub(crate) fn try_short_write(&self) -> Option<ShortWrite<'_>> {
        self.state
            .compare_exchange(0, SHORT_WRITE, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| ShortWrite(self))
    }

    /// Replaces an initialized value whose accesses all use this lock.
    #[inline(always)]
    pub(crate) unsafe fn replace<T>(&self, value: *mut T, new: T) -> T {
        if size_of::<T>() > MAX_SHORT_BYTES
            || self
                .state
                .compare_exchange(0, SHORT_WRITE, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
        {
            return unsafe { self.replace_slow(value, new) };
        }
        // Pointer replacement neither calls user code nor drops either value.
        let old = unsafe { value.replace(new) };
        self.state.store(0, Ordering::Release);
        old
    }

    #[cold]
    unsafe fn replace_slow<T>(&self, value: *mut T, new: T) -> T {
        let _guard = self.write_guard();
        unsafe { value.replace(new) }
    }
    pub(crate) fn try_write_guard(&self) -> Option<SerialGuard<'_>> {
        self.try_write_state(thread_owner() | WRITE)
    }

    #[inline]
    pub(crate) fn try_write_guard_without_callback(&self) -> Option<SerialGuard<'_>> {
        self.try_write_state(WRITE)
    }

    #[inline]
    fn try_write_state(&self, desired: u64) -> Option<SerialGuard<'_>> {
        if self
            .state
            .compare_exchange(0, desired, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            Some(SerialGuard {
                lock: self,
                owner: 0,
                read: false,
            })
        } else {
            None
        }
    }
    #[inline]
    pub(crate) fn lock_read(&self) -> u32 {
        self.lock(true)
    }
    #[inline]
    pub(crate) fn lock_write(&self) {
        self.lock(false);
    }

    /// Orders slot admission with an independent storage gate. The gate can
    /// reclaim payload storage after it closes and observes all slots idle.
    #[inline]
    pub(crate) fn lock_for_storage<const READ: bool>(&self) -> u32 {
        self.lock_ordered(READ, Ordering::SeqCst)
    }

    pub(crate) fn is_active_for_storage(&self) -> bool {
        self.state.load(Ordering::SeqCst) != 0
    }

    #[inline]
    fn lock(&self, read: bool) -> u32 {
        self.lock_ordered(read, Ordering::Acquire)
    }

    #[inline]
    fn lock_ordered(&self, read: bool, ordering: Ordering) -> u32 {
        self.lock_owned(thread_owner(), read, ordering)
    }

    #[inline]
    pub(crate) fn with_owner<const READ: bool, R>(
        &self,
        owner: &SerialOwner,
        operation: impl FnOnce() -> R,
    ) -> R {
        let token = self.lock_owned(owner.0, READ, Ordering::SeqCst);
        let _guard = ScopedGuard::<READ>(self, token);
        operation()
    }

    #[inline]
    fn lock_owned(&self, owner: u64, read: bool, ordering: Ordering) -> u32 {
        let desired = owner | if read { 1 } else { WRITE };
        if self
            .state
            .compare_exchange(0, desired, ordering, Ordering::Relaxed)
            .is_ok()
        {
            return (owner >> 32) as u32;
        }
        self.lock_slow_ordered(owner, read, desired, ordering);
        (owner >> 32) as u32
    }
    #[cold]
    fn lock_slow_ordered(&self, owner: u64, read: bool, desired: u64, ordering: Ordering) {
        let backoff = Backoff::new();
        loop {
            // Snapshot before waiter registration, so an intervening unlock
            // either invalidates the state CAS or changes the futex sequence.
            #[cfg(not(windows))]
            let sequence = self.wake.load(Ordering::Acquire);
            let state = self.state.load(Ordering::Relaxed);
            let next = if state == 0 {
                desired
            } else if state & !(u32::MAX as u64) == owner {
                assert!(
                    read && state & WRITE == 0,
                    "conflicting reentrant Atomic access"
                );
                assert!(state & COUNT != COUNT, "Atomic reader count overflow");
                state + 1
            } else {
                // Keep the short-contention spin budget and give the owner
                // one scheduler yield before registering for a wake.
                // These acquisitions do one copy or replacement before a
                // release store. They cannot have a registered waiter.
                if !backoff.has_yielded() || state == SHORT_WRITE {
                    backoff.snooze();
                    continue;
                }
                let parked = state | WAIT;
                if self
                    .state
                    .compare_exchange(state, parked, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                {
                    #[cfg(not(windows))]
                    futex_wait(&self.wake, sequence);
                    // If another owner has already released since registration,
                    // either the word differs or the current hold carries WAIT.
                    #[cfg(windows)]
                    wait_u64(&self.state, parked);
                    backoff.reset();
                }
                continue;
            };
            if self
                .state
                .compare_exchange_weak(state, next, ordering, Ordering::Relaxed)
                .is_ok()
            {
                return;
            }
        }
    }
    #[inline]
    pub(crate) fn unlock_read(&self, owner: u32) {
        // The acquisition token gives a cheap uncontended last-reader CAS.
        // A registered waiter or another reader changes this exact word and
        // falls back to the counted release, preserving all waiter flags.
        let expected = ((owner as u64) << 32) | 1;
        if let Err(state) =
            self.state
                .compare_exchange(expected, 0, Ordering::Release, Ordering::Relaxed)
        {
            self.unlock_read_slow(state);
        }
    }

    #[cold]
    fn unlock_read_slow(&self, mut state: u64) {
        loop {
            debug_assert!(state & WRITE == 0 && state & COUNT != 0);
            let last = state & COUNT == 1;
            let next = if last { 0 } else { state - 1 };
            match self.state.compare_exchange_weak(
                state,
                next,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    if last && state & WAIT != 0 {
                        self.notify();
                    }
                    return;
                }
                Err(current) => state = current,
            }
        }
    }
    #[inline]
    pub(crate) fn unlock_write(&self) {
        let state = self.state.swap(0, Ordering::Release);
        debug_assert!(state & WRITE != 0);
        if state & WAIT != 0 {
            self.notify();
        }
    }
    #[inline]
    pub(crate) fn is_read_locked(&self) -> bool {
        self.state.load(Ordering::Relaxed) & COUNT != 0
    }
    #[inline]
    pub(crate) fn is_write_locked(&self) -> bool {
        self.state.load(Ordering::Relaxed) & WRITE != 0
    }
    pub(crate) fn owned_by_current_thread(&self) -> bool {
        self.state.load(Ordering::Relaxed) & !(u32::MAX as u64) == thread_owner()
    }
    #[cold]
    fn notify(&self) {
        #[cfg(not(windows))]
        {
            self.wake.fetch_add(1, Ordering::Release);
            futex_wake_all(&self.wake);
        }
        #[cfg(windows)]
        wake_u64(&self.state);
    }
}
impl SerialGuard<'_> {
    pub(crate) fn owner_token(&self) -> u32 {
        self.owner
    }
}

impl<'a> SerialGuard<'a> {
    pub(crate) fn into_write(self) -> &'a SerialMutex {
        debug_assert!(!self.read);
        let lock = self.lock;
        std::mem::forget(self);
        lock
    }
}
impl Drop for SerialGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        if self.read {
            self.lock.unlock_read(self.owner);
        } else {
            self.lock.unlock_write();
        }
    }
}
impl fmt::Debug for SerialMutex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SerialMutex")
            .field("state", &self.state.load(Ordering::Relaxed))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{SerialMutex, WAIT};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn registered_waiters_progress_after_a_transferred_writer_releases() {
        const WAITERS: usize = 4;
        let lock = Arc::new(SerialMutex::new());
        let writer = lock.write_guard();
        let (done_tx, done_rx) = mpsc::channel();
        let waiters: Vec<_> = (0..WAITERS)
            .map(|index| {
                let lock = Arc::clone(&lock);
                let done = done_tx.clone();
                thread::spawn(move || {
                    let guard = if index % 2 == 0 {
                        lock.read_guard()
                    } else {
                        lock.write_guard()
                    };
                    drop(guard);
                    done.send(()).unwrap();
                })
            })
            .collect();
        drop(done_tx);

        let started = Instant::now();
        while lock.state.load(Ordering::Acquire) & WAIT == 0 {
            assert!(started.elapsed() < Duration::from_secs(5));
            thread::yield_now();
        }
        thread::scope(|scope| {
            scope.spawn(move || drop(writer));
        });

        for _ in 0..WAITERS {
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        for waiter in waiters {
            waiter.join().unwrap();
        }
        assert!(lock.try_write_guard().is_some());
    }
}
