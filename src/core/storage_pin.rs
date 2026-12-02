use crate::core::backoff::Backoff;
use std::sync::atomic::{AtomicUsize, Ordering};

const CLOSED: usize = 1;
const PIN: usize = 2;

/// A reader count that can be closed for a storage replacement only when idle.
pub(crate) struct StoragePin(AtomicUsize);

impl StoragePin {
    pub(crate) const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }

    #[inline]
    pub(crate) fn pin(&self) -> StoragePinGuard<'_> {
        if !self.try_pin() {
            self.pin_slow();
        }
        StoragePinGuard(self)
    }

    #[inline]
    fn try_pin(&self) -> bool {
        let state = self.0.load(Ordering::Relaxed);
        if state & CLOSED != 0 {
            return false;
        }
        if state > usize::MAX - PIN {
            std::process::abort();
        }
        self.0
            .compare_exchange_weak(state, state + PIN, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    #[cold]
    fn pin_slow(&self) {
        let backoff = Backoff::short();
        loop {
            if self.try_pin() {
                return;
            }
            backoff.snooze();
        }
    }

    #[inline]
    pub(crate) fn unpin(&self) {
        self.0.fetch_sub(PIN, Ordering::Release);
    }

    pub(crate) fn try_close(&self) -> Option<StorageFreeze<'_>> {
        self.0
            .compare_exchange(0, CLOSED, Ordering::SeqCst, Ordering::Relaxed)
            .ok()
            .map(|_| StorageFreeze(self))
    }
}

pub(crate) struct StoragePinGuard<'a>(&'a StoragePin);

impl Drop for StoragePinGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        self.0.unpin();
    }
}

pub(crate) struct StorageFreeze<'a>(&'a StoragePin);

impl Drop for StorageFreeze<'_> {
    fn drop(&mut self) {
        // Pins cannot modify the closed state.
        self.0.0.store(0, Ordering::Release);
    }
}
