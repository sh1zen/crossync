use super::ADMISSION_SLOW;
use crate::core::futex::{Futex, futex_wait, futex_wake_all};
use crate::core::serial::{SerialMutex, SerialOwner};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const IDLE: usize = 0;
const WAITING: usize = 1;
const EXCLUSIVE: usize = 2;

/// Announces the one element currently borrowed by a traversal. Points still
/// acquire their own slot locks, and only wait for a matching announcement.
pub(super) struct Cursor {
    state: AtomicUsize,
    owner: AtomicU32,
    wake: Futex,
}

impl Cursor {
    pub(super) const fn new() -> Self {
        Self {
            state: AtomicUsize::new(IDLE),
            owner: AtomicU32::new(0),
            wake: Futex::new(0),
        }
    }

    pub(super) fn try_start<'a>(
        &'a self,
        owner: &'a SerialOwner,
        published: &'a AtomicUsize,
        append: &'a SerialMutex,
    ) -> Option<Traversal<'a>> {
        if published.load(Ordering::Relaxed) & ADMISSION_SLOW != 0 {
            return None;
        }
        let _append = append.write_guard();
        let len = published.load(Ordering::Relaxed);
        if len & ADMISSION_SLOW != 0 {
            return None;
        }
        self.owner.store(owner.id(), Ordering::Relaxed);
        // Enable checks in indexed accesses before announcing the first slot.
        // Append serializes changes to the flag with changes to the length.
        published.store(len | ADMISSION_SLOW, Ordering::SeqCst);
        Some(Traversal {
            cursor: self,
            owner,
            published,
            append,
        })
    }

    #[inline]
    pub(super) fn permits<const READ: bool>(&self, index: usize, owner: u32) -> bool {
        let state = self.state.load(Ordering::SeqCst);
        state >> 2 != index + 1
            || (READ && state & EXCLUSIVE == 0 && self.owner.load(Ordering::Relaxed) == owner)
    }

    pub(super) fn active_on(&self, owner: u32) -> bool {
        self.state.load(Ordering::Acquire) >> 2 != 0 && self.owner.load(Ordering::Relaxed) == owner
    }

    #[cold]
    pub(super) fn wait<const READ: bool>(&self, index: usize, owner: u32) {
        loop {
            let sequence = self.wake.load(Ordering::Acquire);
            let state = self.state.load(Ordering::Acquire);
            if state >> 2 != index + 1 {
                return;
            }
            if self.owner.load(Ordering::Relaxed) == owner {
                assert!(
                    READ && state & EXCLUSIVE == 0,
                    "conflicting reentrant Atomic access"
                );
                return;
            }
            let waiting = state | WAITING;
            if self
                .state
                .compare_exchange(state, waiting, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                futex_wait(&self.wake, sequence);
            }
        }
    }

    #[inline]
    fn publish(&self, state: usize) {
        if self.state.swap(state, Ordering::SeqCst) & WAITING != 0 {
            self.notify();
        }
    }

    #[cold]
    fn notify(&self) {
        self.wake.fetch_add(1, Ordering::Release);
        futex_wake_all(&self.wake);
    }
}

pub(super) struct Traversal<'a> {
    cursor: &'a Cursor,
    owner: &'a SerialOwner,
    published: &'a AtomicUsize,
    append: &'a SerialMutex,
}

impl Traversal<'_> {
    #[inline]
    pub(super) fn visit<const READ: bool>(
        &self,
        index: usize,
        slot: &SerialMutex,
        visit: impl FnOnce(),
    ) {
        // Slot table layouts bound the index, leaving two bits for the flags.
        let index = (index + 1) << 2;
        self.cursor
            .publish(if READ { index } else { index | EXCLUSIVE });
        // An indexed access either sees our announcement after its slot CAS,
        // or we see its slot lock here. The release that erased the previous
        // announcement also makes the completed callback's writes visible.
        if !slot.is_active_for_storage() {
            visit();
        } else {
            self.cursor.publish(IDLE);
            slot.with_owner::<READ, _>(self.owner, visit);
        }
    }
}

impl Drop for Traversal<'_> {
    #[inline]
    fn drop(&mut self) {
        self.cursor.publish(IDLE);
        let _append = self.append.write_guard();
        let published = self.published.load(Ordering::Relaxed);
        self.published
            .store(published & !ADMISSION_SLOW, Ordering::SeqCst);
    }
}
