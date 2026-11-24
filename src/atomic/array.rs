use crate::core::serial::SerialMutex;
use crate::sync::{Backoff, RawMutex, WatchGuardMut, WatchGuardRef};
use crossbeam_utils::CachePadded;
use std::cell::UnsafeCell;
use std::fmt;
use std::iter::FromIterator;
use std::mem::{MaybeUninit, needs_drop, size_of};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering, fence};

/// Default capacity for the array
const DEFAULT_ARRAY_CAP: usize = 32;
const LARGE_VALUE_MIN_SIZE: usize = 1024;

/// Slot state flags (u32 for memory efficiency and cache usage)
const EMPTY: usize = 0;
const WRITE: usize = 1;

/// Represents a single slot in the array.
struct Slot<T> {
    value: UnsafeCell<MaybeUninit<T>>,
    state: AtomicUsize,
    lock: SerialMutex,
}

impl<T> Slot<T> {
    /// Wait until this slot is written, with fast-path check and backoff spin
    #[inline(always)]
    fn wait_write(&self) {
        if self.state.load(Ordering::Acquire) & WRITE != 0 {
            return;
        }
        let backoff = Backoff::new();
        while self.state.load(Ordering::Acquire) & WRITE == 0 {
            backoff.snooze();
        }
    }
}

impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        if *self.state.get_mut() & WRITE != 0 {
            *self.state.get_mut() = EMPTY;
            unsafe {
                self.value.get_mut().assume_init_drop();
            }
        }
    }
}

/// Internal structure representing the array
struct ArrayStorage<T> {
    slots: *mut Slot<T>,
    capacity: usize,
    // Published with the storage. Refreshed with the final length on detach.
    initialized: usize,
}

impl<T> ArrayStorage<T> {
    const LARGE_VALUES: bool = size_of::<T>() >= LARGE_VALUE_MIN_SIZE;

    // Large allocations start uninitialized. Before exposing the storage,
    // callers must initialize the live prefix and the spare slot metadata.
    fn allocate(capacity: usize) -> Self {
        use std::alloc::{Layout, alloc, alloc_zeroed, handle_alloc_error};

        assert!(capacity > 0, "Capacity must be greater than 0");
        let layout = Layout::array::<Slot<T>>(capacity).expect("Failed to create layout");
        // Zero is the empty state and initializes both words of SerialMutex.
        let slots = unsafe {
            if Self::LARGE_VALUES {
                alloc(layout)
            } else {
                alloc_zeroed(layout)
            }
        }
        .cast::<Slot<T>>();
        if slots.is_null() {
            handle_alloc_error(layout);
        }
        Self {
            slots,
            capacity,
            initialized: 0,
        }
    }

    fn initialize_spare_slots(&mut self) {
        if Self::LARGE_VALUES {
            for index in self.initialized..self.capacity {
                // The payload admits uninitialized bytes. Write only metadata.
                unsafe {
                    let slot = self.slots.add(index);
                    (&raw mut (*slot).state).write(AtomicUsize::new(EMPTY));
                    (&raw mut (*slot).lock).write(SerialMutex::new());
                }
            }
        }
    }

    fn new(capacity: usize) -> Self {
        let mut storage = Self::allocate(capacity);
        storage.initialize_spare_slots();
        storage
    }

    fn populated(capacity: usize, values: impl IntoIterator<Item = T>) -> Self {
        let mut storage = Self::allocate(capacity);
        for value in values.into_iter().take(capacity) {
            // Track each initialized slot before invoking the iterator again.
            unsafe {
                let slot = storage.slots.add(storage.initialized);
                // UnsafeCell and MaybeUninit preserve the layout of T.
                (&raw mut (*slot).value)
                    .cast::<MaybeUninit<T>>()
                    .write(MaybeUninit::new(value));
                (&raw mut (*slot).state).write(AtomicUsize::new(WRITE));
                if Self::LARGE_VALUES {
                    (&raw mut (*slot).lock).write(SerialMutex::new());
                }
            }
            storage.initialized += 1;
        }
        storage.initialize_spare_slots();
        storage
    }

    // The caller holds a storage pin and has sampled its live length.
    #[inline]
    unsafe fn visit_slots(&self, len: usize, mut visit: impl FnMut(&Slot<T>)) {
        let slots = unsafe { std::slice::from_raw_parts(self.slots, len) };
        let (published, appended) = slots.split_at(self.initialized.min(len));
        for slot in published {
            visit(slot);
        }
        for slot in appended {
            slot.wait_write();
            visit(slot);
        }
    }
}

impl<T> Drop for ArrayStorage<T> {
    fn drop(&mut self) {
        let len = if needs_drop::<T>() {
            self.initialized
        } else {
            0
        };
        // Vec drops the prefix and releases the allocation even on unwind.
        unsafe { drop(Vec::from_raw_parts(self.slots, len, self.capacity)) }
    }
}

struct InnerArray<T> {
    storage: UnsafeCell<ArrayStorage<T>>,
    tail: CachePadded<AtomicUsize>,
    len: CachePadded<AtomicUsize>,
    coord_lock: RawMutex,
    ref_count: CachePadded<AtomicUsize>,
}

struct ArrayCoordGuard<'a> {
    lock: &'a RawMutex,
    exclusive: bool,
}

impl<'a> ArrayCoordGuard<'a> {
    fn shared(lock: &'a RawMutex) -> Self {
        lock.lock_shared();
        Self {
            lock,
            exclusive: false,
        }
    }
}

impl Drop for ArrayCoordGuard<'_> {
    fn drop(&mut self) {
        if self.exclusive {
            self.lock.unlock_exclusive();
        } else {
            self.lock.unlock_shared();
        }
    }
}

/// Thread-safe atomic array wrapper
#[repr(transparent)]
pub struct AtomicArray<T> {
    inner: *const InnerArray<T>,
}

// Slot read groups serialize !Sync interior mutation between threads. Every
// returned guard also pins storage through its entire unlock and futex wake.
unsafe impl<T: Send> Send for AtomicArray<T> {}
unsafe impl<T: Send> Sync for AtomicArray<T> {}

impl<T> AtomicArray<T> {
    /// Create new array with default capacity
    #[inline]
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_ARRAY_CAP)
    }

    /// Create new array with specific capacity
    pub fn with_capacity(capacity: usize) -> Self {
        Self::from_storage(ArrayStorage::new(capacity))
    }

    fn from_storage(storage: ArrayStorage<T>) -> Self {
        let len = storage.initialized;
        let inner = InnerArray {
            storage: UnsafeCell::new(storage),
            tail: CachePadded::new(AtomicUsize::new(len)),
            len: CachePadded::new(AtomicUsize::new(len)),
            coord_lock: RawMutex::new(),
            ref_count: CachePadded::new(AtomicUsize::new(1)),
        };

        Self {
            inner: Box::into_raw(Box::new(inner)),
        }
    }

    /// Initialize array with given capacity and initializer function
    pub fn init_with<F: FnMut() -> T>(cap: usize, initializer: F) -> Self {
        Self::from_values(cap, std::iter::repeat_with(initializer))
    }

    fn from_values(capacity: usize, values: impl IntoIterator<Item = T>) -> Self {
        Self::from_storage(ArrayStorage::populated(capacity, values))
    }

    #[inline(always)]
    fn inner(&self) -> &InnerArray<T> {
        unsafe { &*self.inner }
    }

    #[inline(always)]
    unsafe fn storage(inner: &InnerArray<T>) -> &ArrayStorage<T> {
        unsafe { &*inner.storage.get() }
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.inner().len.load(Ordering::Relaxed)
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline(always)]
    pub fn capacity(&self) -> usize {
        let inner = self.inner();
        let _coord = ArrayCoordGuard::shared(&inner.coord_lock);
        unsafe { Self::storage(inner).capacity }
    }

    /// Push a new element (fast path)
    #[inline]
    pub fn push(&self, value: T) -> Result<(), T> {
        let inner = self.inner();
        let _coord = ArrayCoordGuard::shared(&inner.coord_lock);
        let storage = unsafe { Self::storage(inner) };
        let tail = inner.tail.load(Ordering::Relaxed);
        if tail >= storage.capacity {
            return Err(value);
        }

        if inner
            .tail
            .compare_exchange(tail, tail + 1, Ordering::Release, Ordering::Acquire)
            .is_ok()
        {
            unsafe {
                let slot = &*storage.slots.add(tail);
                ptr::write(slot.value.get(), MaybeUninit::new(value));
                inner.len.fetch_add(1, Ordering::Relaxed);
                slot.state.store(WRITE, Ordering::Release);
            }
            return Ok(());
        }

        self.push_slow(inner, value)
    }

    /// Slow path push using backoff
    #[cold]
    fn push_slow(&self, inner: &InnerArray<T>, value: T) -> Result<(), T> {
        let backoff = Backoff::new();
        let mut tail = inner.tail.load(Ordering::Relaxed);
        let storage = unsafe { Self::storage(inner) };

        loop {
            if tail >= storage.capacity {
                return Err(value);
            }
            match inner
                .tail
                .compare_exchange(tail, tail + 1, Ordering::Release, Ordering::Acquire)
            {
                Ok(_) => {
                    unsafe {
                        let slot = &*storage.slots.add(tail);
                        ptr::write(slot.value.get(), MaybeUninit::new(value));
                        inner.len.fetch_add(1, Ordering::Relaxed);
                        slot.state.store(WRITE, Ordering::Release);
                    }
                    return Ok(());
                }
                Err(t) => {
                    tail = t;
                    backoff.snooze();
                }
            }
        }
    }

    /// Access element by index (shared)
    #[inline]
    pub fn get(&self, index: usize) -> Option<WatchGuardRef<'_, T>> {
        let inner = self.inner();
        let coord = ArrayCoordGuard::shared(&inner.coord_lock);
        let storage = unsafe { Self::storage(inner) };
        let len = inner.len.load(Ordering::Relaxed);
        if index >= len {
            return None;
        }

        let slot = unsafe { &*storage.slots.add(index) };
        slot.wait_write();
        unsafe {
            let owner = slot.lock.lock_read();
            let guard =
                WatchGuardRef::serial((*slot.value.get()).assume_init_ref(), &slot.lock, owner)
                    .protect(&inner.coord_lock);
            std::mem::forget(coord);
            Some(guard)
        }
    }

    /// Executes a closure while holding a shared guard on the element at `index`.
    #[inline]
    pub fn with<R>(&self, index: usize, f: impl FnOnce(&T) -> R) -> Option<R> {
        self.get(index).map(|guard| f(&guard))
    }

    /// Access element by index (mutable/exclusive)
    #[inline]
    pub fn get_mut(&self, index: usize) -> Option<WatchGuardMut<'_, T>> {
        let inner = self.inner();
        let coord = ArrayCoordGuard::shared(&inner.coord_lock);
        let storage = unsafe { Self::storage(inner) };
        let len = inner.len.load(Ordering::Relaxed);
        if index >= len {
            return None;
        }

        let slot = unsafe { &*storage.slots.add(index) };
        slot.wait_write();
        unsafe {
            slot.lock.lock_write();
            let guard = WatchGuardMut::serial((*slot.value.get()).assume_init_mut(), &slot.lock)
                .protect(&inner.coord_lock);
            std::mem::forget(coord);
            Some(guard)
        }
    }

    /// Executes a closure while holding an exclusive guard on the element at `index`.
    #[inline]
    pub fn with_mut<R>(&self, index: usize, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        self.get_mut(index).map(|mut guard| f(&mut guard))
    }

    /// Reset array with new capacity and initializer
    pub fn reset_with(
        &self,
        new_cap: usize,
        initializer: impl FnMut() -> T,
    ) -> Result<usize, usize> {
        // Build first: unwinding leaves the existing array and all guards valid.
        let mut replacement = ArrayStorage::populated(new_cap, std::iter::repeat_with(initializer));
        let inner = self.inner();
        let backoff = Backoff::new();
        let _coord = loop {
            if let Some(guard) = inner.coord_lock.try_exclusive_guard() {
                break guard;
            }
            // Never close the reader gate while waiting for returned guards:
            // their owners must still be able to finish other array accesses.
            let inspect = ArrayCoordGuard::shared(&inner.coord_lock);
            let old = unsafe { Self::storage(inner) };
            for i in 0..old.capacity {
                assert!(
                    !unsafe { (*old.slots.add(i)).lock.owned_by_current_thread() },
                    "reset while holding an AtomicArray guard"
                );
            }
            drop(inspect);
            backoff.snooze();
        };
        unsafe {
            ptr::swap(inner.storage.get(), &mut replacement);
        }
        inner.tail.store(new_cap, Ordering::Relaxed);
        replacement.initialized = inner.len.swap(new_cap, Ordering::Relaxed);
        // Release coordination before dropping old user values. Destructors
        // may call back into this array and must see the new valid storage.
        drop(_coord);
        drop(replacement);
        Ok(new_cap)
    }

    /// Convert to a vector (requires Clone).
    pub fn as_vec(&self) -> Vec<T>
    where
        T: Clone,
    {
        // On unwind, the slot guard and storage pin drop before the clones.
        let mut out = Vec::new();
        let inner = self.inner();
        let _coord = ArrayCoordGuard::shared(&inner.coord_lock);
        let storage = unsafe { Self::storage(inner) };
        let len = inner.len.load(Ordering::Relaxed);
        out.reserve_exact(len);

        unsafe {
            storage.visit_slots(len, |slot| {
                let _slot_guard = slot.lock.read_guard();
                out.push((*slot.value.get()).assume_init_ref().clone());
            });
        }
        out
    }

    /// Apply shared function to each element
    #[inline]
    pub fn for_each<F>(&self, mut f: F)
    where
        F: FnMut(&T),
    {
        let inner = self.inner();
        let _coord = ArrayCoordGuard::shared(&inner.coord_lock);
        let storage = unsafe { Self::storage(inner) };
        let len = inner.len.load(Ordering::Relaxed);
        unsafe {
            storage.visit_slots(len, |slot| {
                let _slot_guard = slot.lock.read_guard();
                f((*slot.value.get()).assume_init_ref());
            });
        }
    }

    /// Apply exclusive mutable function to each element
    #[inline]
    pub fn for_each_mut<F>(&self, mut f: F)
    where
        F: FnMut(&mut T),
    {
        let inner = self.inner();
        let _coord = ArrayCoordGuard::shared(&inner.coord_lock);
        let storage = unsafe { Self::storage(inner) };
        let len = inner.len.load(Ordering::Relaxed);
        unsafe {
            storage.visit_slots(len, |slot| {
                let _slot_guard = slot.lock.write_guard();
                f((*slot.value.get()).assume_init_mut());
            });
        }
    }

    /// Split indices into chunks for parallel processing
    #[inline]
    pub fn chunk_indices(&self, num_chunks: usize) -> Vec<(usize, usize)> {
        let len = self.len();
        if len == 0 || num_chunks == 0 {
            return vec![];
        }

        let chunk_size = len.div_ceil(num_chunks);
        let mut chunks = Vec::with_capacity(len.div_ceil(chunk_size));
        for start in (0..len).step_by(chunk_size) {
            let end = start.saturating_add(chunk_size).min(len);
            chunks.push((start, end));
        }
        chunks
    }
}

impl<T> Clone for AtomicArray<T> {
    #[inline]
    fn clone(&self) -> Self {
        crate::core::increment_ref_count(&self.inner().ref_count);
        Self { inner: self.inner }
    }
}

impl<T> Drop for AtomicArray<T> {
    fn drop(&mut self) {
        let inner = self.inner();
        if inner.ref_count.fetch_sub(1, Ordering::Release) != 1 {
            return;
        }
        fence(Ordering::Acquire);
        unsafe {
            let mut boxed = Box::from_raw(self.inner.cast_mut());
            // All concurrent pushes finish before the final handle drops.
            boxed.storage.get_mut().initialized = *boxed.len.get_mut();
        }
    }
}

impl<T> FromIterator<T> for AtomicArray<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let values: Vec<T> = iter.into_iter().collect();
        Self::from_values(values.len().max(DEFAULT_ARRAY_CAP), values)
    }
}

impl<T> Default for AtomicArray<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: fmt::Debug> fmt::Debug for AtomicArray<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AtomicArray")
            .field("len", &self.len())
            .field("capacity", &self.capacity())
            .finish()
    }
}
