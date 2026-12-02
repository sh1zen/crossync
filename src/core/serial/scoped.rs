use super::MAX_SHORT_BYTES;
#[cfg(not(windows))]
use crate::core::futex::{Futex, futex_wait, futex_wake_all};
#[cfg(windows)]
use crate::core::futex::{wait_usize, wake_usize};
use crate::sync::Backoff;
use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicUsize, Ordering};

const SHORT: usize = 1;
const WRITE: usize = 2;
const WAIT: usize = 4;
const FLAGS: usize = SHORT | WRITE | WAIT;

/// Serial lock for synchronous callbacks. Nested reads borrow the outer hold.
pub(crate) struct ScopedSerialMutex {
    state: AtomicUsize,
    #[cfg(not(windows))]
    wake: Futex,
}

pub(crate) struct Hold<'a>(&'a ScopedSerialMutex, PhantomData<*mut ()>);
struct ShortHold<'a>(&'a ScopedSerialMutex);

impl Drop for Hold<'_> {
    #[inline]
    fn drop(&mut self) {
        if self.0.state.swap(0, Ordering::Release) & WAIT != 0 {
            self.0.notify();
        }
    }
}

impl Drop for ShortHold<'_> {
    #[inline]
    fn drop(&mut self) {
        // Contenders cannot register a waiter on SHORT.
        self.0.state.store(0, Ordering::Release);
    }
}

impl<'a> ShortHold<'a> {
    #[cold]
    fn promote(self) -> Hold<'a> {
        let owner = owner();
        let lock = self.0;
        // The short hold has no registered waiters. Publish the owner so
        // contenders can park during longer work and reentry is detected.
        std::mem::forget(self);
        lock.state.store(owner | WRITE, Ordering::Relaxed);
        Hold(lock, PhantomData)
    }
}

#[inline]
fn owner() -> usize {
    #[repr(C, align(8))]
    struct Owner(Cell<u8>);

    thread_local! {
        static OWNER: Owner = const { Owner(Cell::new(0)) };
    }
    // The aligned address is unique among live threads. A hold cannot
    // outlive the callback or move to another thread.
    OWNER.with(|owner| std::ptr::from_ref(owner).addr())
}

impl ScopedSerialMutex {
    pub(crate) const fn new() -> Self {
        Self {
            state: AtomicUsize::new(0),
            #[cfg(not(windows))]
            wake: Futex::new(0),
        }
    }

    #[inline]
    pub(crate) fn with_read<R>(&self, f: impl FnOnce() -> R) -> R {
        let owner = owner();
        let state = self.state.load(Ordering::Relaxed);
        let _hold = if state == 0 {
            Some(self.lock(owner))
        } else if state & !WAIT == owner {
            None
        } else {
            Some(self.lock_contended(owner))
        };
        f()
    }

    #[inline]
    pub(crate) fn write_guard(&self) -> Hold<'_> {
        self.lock(owner() | WRITE)
    }

    /// The operation must finish quickly and must not call user code.
    #[inline]
    pub(crate) fn with_short_read<R>(&self, f: impl FnOnce() -> R) -> R {
        match self.try_lock_short() {
            Ok(()) => {
                let _hold = ShortHold(self);
                f()
            }
            Err(state) => {
                let owner = owner();
                let _hold = (state & !WAIT != owner).then(|| self.lock_contended(owner));
                f()
            }
        }
    }

    /// The operation must finish quickly and must not call user code.
    #[inline]
    pub(crate) fn with_short_write<R>(&self, f: impl FnOnce() -> R) -> R {
        if self.try_lock_short().is_ok() {
            let _hold = ShortHold(self);
            f()
        } else {
            let _hold = self.lock_contended(owner() | WRITE);
            f()
        }
    }

    /// Runs a bounded operation with a brief retry for overlapping short holds.
    #[inline]
    pub(crate) fn with_retrying_short_write<R>(&self, f: impl FnOnce() -> R) -> R {
        let state = match self.try_lock_short() {
            Ok(()) => {
                let _hold = ShortHold(self);
                return f();
            }
            Err(state) => state,
        };
        self.with_contended_short_write(state, f)
    }

    #[cold]
    fn with_contended_short_write<R>(&self, mut state: usize, f: impl FnOnce() -> R) -> R {
        // Competing bounded writers can often use the same cheap release.
        // Switch to the owner-tracked path for longer holds and parking.
        for _ in 0..4 {
            if state != SHORT {
                break;
            }
            std::hint::spin_loop();
            state = self.state.load(Ordering::Relaxed);
            if state != 0 {
                continue;
            }
            match self.try_lock_short() {
                Ok(()) => {
                    let _hold = ShortHold(self);
                    return f();
                }
                Err(current) => state = current,
            }
        }
        let _hold = self.lock_contended(owner() | WRITE);
        f()
    }

    /// Tries a bounded write and keeps the lock if more work is required.
    #[inline]
    pub(crate) fn with_short_write_or<R, I>(
        &self,
        input: I,
        short: impl FnOnce(I) -> Result<R, I>,
        long: impl FnOnce(I) -> R,
    ) -> R {
        if self.try_lock_short().is_ok() {
            let hold = ShortHold(self);
            match short(input) {
                Ok(result) => result,
                Err(input) => {
                    let _hold = hold.promote();
                    long(input)
                }
            }
        } else {
            let _hold = self.lock_contended(owner() | WRITE);
            long(input)
        }
    }

    /// The pointer must address an initialized value protected by this lock.
    #[inline]
    pub(crate) unsafe fn copy_value<T: Copy>(&self, value: *const T) -> T {
        if size_of::<T>() <= MAX_SHORT_BYTES {
            self.with_short_read(|| unsafe { value.read() })
        } else {
            self.with_read(|| unsafe { value.read() })
        }
    }

    /// The pointer must address an initialized value protected by this lock.
    #[inline]
    pub(crate) unsafe fn replace<T>(&self, value: *mut T, new: T) -> T {
        if size_of::<T>() <= MAX_SHORT_BYTES {
            self.with_short_write(|| unsafe { value.replace(new) })
        } else {
            let _hold = self.write_guard();
            unsafe { value.replace(new) }
        }
    }

    #[inline]
    fn lock(&self, desired: usize) -> Hold<'_> {
        if self
            .state
            .compare_exchange(0, desired, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return self.lock_contended(desired);
        }
        Hold(self, PhantomData)
    }

    #[cold]
    fn lock_contended(&self, desired: usize) -> Hold<'_> {
        let backoff = Backoff::new();
        let owner = desired & !FLAGS;
        loop {
            // An intervening release invalidates registration or changes
            // the futex sequence before the waiter can go to sleep.
            #[cfg(not(windows))]
            let sequence = self.wake.load(Ordering::Acquire);
            let state = self.state.load(Ordering::Relaxed);
            if state == 0 {
                if self
                    .state
                    .compare_exchange_weak(0, desired, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
                {
                    return Hold(self, PhantomData);
                }
                continue;
            }
            if state & !FLAGS == owner {
                panic!("conflicting reentrant Atomic access");
            }
            if state == SHORT || !backoff.has_yielded() {
                backoff.snooze();
                continue;
            }
            let parked = state | WAIT;
            if state == parked
                || self
                    .state
                    .compare_exchange(state, parked, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                #[cfg(not(windows))]
                futex_wait(&self.wake, sequence);
                #[cfg(windows)]
                wait_usize(&self.state, parked);
                backoff.reset();
            }
        }
    }

    #[inline]
    fn try_lock_short(&self) -> Result<(), usize> {
        self.state
            .compare_exchange(0, SHORT, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| ())
    }

    #[cold]
    fn notify(&self) {
        #[cfg(not(windows))]
        {
            self.wake.fetch_add(1, Ordering::Release);
            futex_wake_all(&self.wake);
        }
        #[cfg(windows)]
        wake_usize(&self.state, true);
    }
}

#[cfg(test)]
mod tests {
    use super::{ScopedSerialMutex, WAIT, owner};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn scoped_read_unwind_keeps_the_outer_read_until_it_releases_waiters() {
        let lock = Arc::new(ScopedSerialMutex::new());
        let (done_tx, done_rx) = mpsc::channel();
        let waiter = lock.with_read(|| {
            let waiter = {
                let lock = Arc::clone(&lock);
                thread::spawn(move || {
                    let _hold = lock.write_guard();
                    done_tx.send(()).unwrap();
                })
            };

            let start = Instant::now();
            while lock.state.load(Ordering::Acquire) & WAIT == 0 {
                assert!(start.elapsed() < Duration::from_secs(5));
                thread::yield_now();
            }
            let unwind = catch_unwind(AssertUnwindSafe(|| {
                lock.with_read(|| panic!("nested read panicked"));
            }));
            assert!(unwind.is_err());
            assert_eq!(lock.state.load(Ordering::Relaxed), owner() | WAIT);
            assert!(matches!(done_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
            waiter
        });
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        waiter.join().unwrap();
    }

    #[test]
    fn promoted_write_rejects_reentry_and_unlocks_on_unwind() {
        let lock = ScopedSerialMutex::new();
        let error = catch_unwind(AssertUnwindSafe(|| {
            lock.with_short_write_or((), Err, |()| {
                lock.with_read(|| panic!("conflicting read acquired the lock"))
            });
        }))
        .unwrap_err();

        assert_eq!(
            error.downcast_ref::<&str>().copied(),
            Some("conflicting reentrant Atomic access")
        );
        lock.with_short_read(|| assert_eq!(lock.state.load(Ordering::Relaxed), super::SHORT));
    }
}
