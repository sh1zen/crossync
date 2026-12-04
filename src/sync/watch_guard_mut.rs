use crate::core::serial::SerialMutex;
use crate::core::storage_pin::StoragePin;
use crate::sync::RawMutexState;
use std::any::{Any, TypeId};
use std::fmt::{Debug, Formatter};
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::num::NonZeroUsize;
use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;

const SERIAL_TAG: usize = 1;
const _: () = {
    assert!(align_of::<RawMutexState>() >= 2);
    assert!(align_of::<SerialMutex>() >= 2);
};

/// Exclusive access to a value until the guard is dropped.
#[must_use = "if unused the Mutex will immediately unlock"]
pub struct WatchGuardMut<'a, T: ?Sized> {
    data: *mut T,
    // Both backend pointers are aligned. The low bit identifies SerialMutex,
    // leaving a word free for the optional array storage pin.
    lock: NonNull<()>,
    protection: *const StoragePin,
    marker: PhantomData<&'a mut T>,
}

unsafe impl<T: ?Sized + Sync> Sync for WatchGuardMut<'_, T> {}
unsafe impl<T: ?Sized + Send> Send for WatchGuardMut<'_, T> {}

impl<'mutex, T: ?Sized> WatchGuardMut<'mutex, T> {
    // The caller already holds the writer and keeps the initialized value alive.
    #[inline]
    pub(crate) fn new(ptr: *mut T, lock: &'mutex RawMutexState) -> Self {
        let lock = NonNull::from(lock).cast::<()>();
        // The original reference is aligned. The assertion above reserves
        // its low bit, including after erasing the pointer's type.
        unsafe { std::hint::assert_unchecked(lock.addr().get() & SERIAL_TAG == 0) };
        Self {
            data: ptr,
            lock,
            protection: std::ptr::null(),
            marker: PhantomData,
        }
    }

    #[inline]
    pub(crate) fn serial(ptr: *mut T, lock: &'mutex SerialMutex) -> Self {
        let lock = NonNull::from(lock)
            .cast()
            .map_addr(|addr| NonZeroUsize::new(addr.get() | SERIAL_TAG).unwrap());
        Self {
            data: ptr,
            lock,
            protection: std::ptr::null(),
            marker: PhantomData,
        }
    }

    #[inline]
    pub(crate) fn protect(mut self, pin: &'mutex StoragePin) -> Self {
        debug_assert!(self.serial_lock().is_some());
        self.protection = pin;
        self
    }

    pub fn is_locked(&self) -> bool {
        if let Some(lock) = self.serial_lock() {
            lock.is_write_locked()
        } else {
            unsafe {
                self.lock
                    .cast::<RawMutexState>()
                    .as_ref()
                    .is_locked_exclusive()
            }
        }
    }

    #[inline]
    fn serial_lock(&self) -> Option<&SerialMutex> {
        if self.lock.addr().get() & SERIAL_TAG == 0 {
            return None;
        }
        let lock = self.lock.as_ptr().map_addr(|addr| addr & !SERIAL_TAG);
        // The serial constructor tags a borrowed, aligned SerialMutex.
        Some(unsafe { &*lock.cast::<SerialMutex>() })
    }
}

impl<'mutex, T: Sized> WatchGuardMut<'mutex, T> {
    /// Converts an exclusive guard over a `Box<dyn Any>` into a guard over its
    /// payload. A type mismatch returns the original guard.
    ///
    /// # Safety
    /// The input guard must retain exclusive access to the boxed value and
    /// keep it alive for the lifetime of the returned guard.
    pub unsafe fn downcast<U: Any>(
        this: WatchGuardMut<'mutex, T>,
    ) -> Result<WatchGuardMut<'mutex, U>, WatchGuardMut<'mutex, T>>
    where
        T: Any + 'mutex,
        U: Any + 'mutex,
    {
        let this = ManuallyDrop::new(this);
        // First, check if the stored type is a pointer to Box<dyn Any>.
        // This ensures that we are only attempting a downcast if the inner value is a Box<dyn Any>.
        if TypeId::of::<*mut Box<dyn Any>>() != this.data.type_id() {
            return Err(ManuallyDrop::into_inner(this));
        }
        // SAFETY: At this point, we assume that `self.data` is actually a `*const Box<dyn Any>`.
        // Dereferencing a raw pointer is unsafe, so the caller must guarantee the invariant:
        // The underlying data was originally created as `Box<dyn Any>`.
        let data = this.data as *mut Box<dyn Any>;

        // SAFETY: Now we dereference the Box to access the inner value.
        // This is critically unsafe and works only if `data` truly points to a valid `Box<dyn Any>`.
        let dyn_any_ref: &mut dyn Any = unsafe { &mut **data };

        if TypeId::of::<U>() == (&*dyn_any_ref).type_id() {
            // SAFETY: We are casting from `dyn Any` to `U`.
            // Safe only because we just checked that the type IDs match.
            let u_ptr = unsafe { &mut *(dyn_any_ref as *mut dyn Any as *mut U) };

            Ok(WatchGuardMut {
                data: u_ptr,
                lock: this.lock,
                protection: this.protection,
                marker: PhantomData,
            })
        } else {
            Err(ManuallyDrop::into_inner(this))
        }
    }
}

impl<T: ?Sized> Deref for WatchGuardMut<'_, T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        debug_assert!(self.is_locked());
        unsafe { &*self.data }
    }
}

impl<T: ?Sized> DerefMut for WatchGuardMut<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        debug_assert!(self.is_locked());
        unsafe { &mut *self.data }
    }
}

impl<T: ?Sized> Drop for WatchGuardMut<'_, T> {
    #[inline]
    fn drop(&mut self) {
        if let Some(lock) = self.serial_lock() {
            lock.unlock_write();
            // The slot and its futex can be freed after the pin is released.
            if !self.protection.is_null() {
                unsafe { (*self.protection).unpin() };
            }
        } else {
            unsafe {
                self.lock
                    .cast::<RawMutexState>()
                    .as_ref()
                    .unlock_exclusive()
            };
        }
    }
}

impl<'a, T, U> PartialEq<U> for WatchGuardMut<'a, T>
where
    T: PartialEq<U> + ?Sized,
{
    fn eq(&self, other: &U) -> bool {
        unsafe { &*self.data == other }
    }
}

impl<'a, T: Debug> Debug for WatchGuardMut<'a, T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let lock = self
            .serial_lock()
            .map_or(self.lock.as_ptr().cast_const(), |lock| {
                std::ptr::from_ref(lock).cast()
            });
        f.debug_struct("WatchGuardMut")
            .field("data", &self.data)
            .field("lock", &lock)
            .finish()
    }
}
