#[cfg(not(windows))]
use crate::core::futex::{Futex, futex_wait, futex_wake, futex_wake_all};
#[cfg(windows)]
use crate::core::futex::{wait_usize, wake_usize};
use crate::core::smutex::SGuard;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[repr(C)]
pub struct SCondVar {
    pub(crate) waiters: AtomicUsize,
    pub(crate) to_wake: AtomicUsize,
    #[cfg(not(windows))]
    futex: Futex,
}

impl SCondVar {
    #[inline]
    pub const fn new() -> Self {
        Self {
            waiters: AtomicUsize::new(0),
            to_wake: AtomicUsize::new(0),
            #[cfg(not(windows))]
            futex: Futex::new(0),
        }
    }

    pub fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if condition() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::yield_now();
        }
    }

    pub fn wait_for_waiters(&self, count: usize, timeout: Duration) -> bool {
        Self::wait_until(timeout, || self.waiters.load(Ordering::Acquire) >= count)
    }

    pub(crate) fn wait<'a>(&self, guard: SGuard<'a>) -> SGuard<'a> {
        let mutex = guard.m;
        let is_group = guard.is_group;
        std::mem::forget(guard);

        // Register as waiter
        self.waiters.fetch_add(1, Ordering::SeqCst);

        if is_group {
            mutex.raw_unlock_group();
        } else {
            mutex.raw_unlock();
        }

        loop {
            #[cfg(not(windows))]
            let futex_val = self.futex.load(Ordering::Acquire);

            // Try to consume a wake token
            let mut to_wake = self.to_wake.load(Ordering::Acquire);
            while to_wake > 0 {
                match self.to_wake.compare_exchange_weak(
                    to_wake,
                    to_wake - 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        // Successfully consumed a token, we can wake
                        self.waiters.fetch_sub(1, Ordering::SeqCst);
                        return if is_group {
                            mutex.lock_group()
                        } else {
                            mutex.lock()
                        };
                    }
                    Err(new_val) => to_wake = new_val,
                }
            }

            // Windows can wait on the whole token counter. If a racing
            // waiter already consumed the new token, it is still correct to
            // sleep because there is no unclaimed notification.
            #[cfg(windows)]
            wait_usize(&self.to_wake, 0);
            #[cfg(not(windows))]
            futex_wait(&self.futex, futex_val);
        }
    }

    #[inline]
    pub fn notify_one(&self) {
        if self.waiters.load(Ordering::SeqCst) > 0 {
            self.notify_waiters(1, false);
        }
    }

    pub fn notify_all(&self) {
        let waiters = self.waiters.load(Ordering::SeqCst);
        if waiters > 0 {
            self.notify_waiters(waiters, true);
        }
    }

    #[cold]
    fn notify_waiters(&self, count: usize, all: bool) {
        self.to_wake.fetch_add(count, Ordering::Release);
        #[cfg(windows)]
        wake_usize(&self.to_wake, all);
        #[cfg(not(windows))]
        {
            self.futex.fetch_add(1, Ordering::Release);
            if all {
                futex_wake_all(&self.futex);
            } else {
                futex_wake(&self.futex);
            }
        }
    }
}
