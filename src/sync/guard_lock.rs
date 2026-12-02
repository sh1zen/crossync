use crate::core::serial::SerialMutex;
use crate::sync::RawMutexState;
use std::ptr::NonNull;

#[derive(Clone, Copy, Debug)]
enum SharedLock {
    Raw,
    Serial(u32),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct GuardLock {
    lock: NonNull<()>,
    kind: SharedLock,
}

impl GuardLock {
    #[inline]
    pub(super) fn shared(lock: &RawMutexState) -> Self {
        Self {
            lock: NonNull::from(lock).cast(),
            kind: SharedLock::Raw,
        }
    }
    #[inline]
    pub(super) fn serial_read(lock: &SerialMutex, owner: u32) -> Self {
        Self {
            lock: NonNull::from(lock).cast(),
            kind: SharedLock::Serial(owner),
        }
    }
    #[inline]
    pub(super) unsafe fn is_locked(self) -> bool {
        unsafe {
            match self.kind {
                SharedLock::Raw => self
                    .lock
                    .cast::<RawMutexState>()
                    .as_ref()
                    .is_locked_shared(),
                SharedLock::Serial(_) => self.lock.cast::<SerialMutex>().as_ref().is_read_locked(),
            }
        }
    }
    #[inline]
    pub(super) unsafe fn unlock(self) {
        unsafe {
            match self.kind {
                SharedLock::Raw => self.lock.cast::<RawMutexState>().as_ref().unlock_shared(),
                SharedLock::Serial(owner) => {
                    self.lock.cast::<SerialMutex>().as_ref().unlock_read(owner)
                }
            }
        }
    }
}
