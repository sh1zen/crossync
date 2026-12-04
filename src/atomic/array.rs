use super::{CollectionAllocation, HeaderSlot};
use crate::core::serial::{SerialGuard, SerialMutex, SerialOwner};
use crate::core::storage_pin::{StorageFreeze, StoragePin, StoragePinGuard};
use crate::sync::{Backoff, WatchGuardMut, WatchGuardRef};
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
use crossbeam_utils::CachePadded;
use std::fmt;
use std::iter::FromIterator;
use std::mem::{ManuallyDrop, MaybeUninit, needs_drop};
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering, fence};
use std::{alloc::Layout, cell::UnsafeCell};

mod cursor;
use cursor::Cursor;

/// Default capacity for the array
const DEFAULT_ARRAY_CAP: usize = 32;
const MAX_INLINE_APPEND_BYTES: usize = 4096;
const MAX_INLINE_PAYLOAD_BYTES: usize = 1024;
const MAX_RESET_SPARE_BYTES: usize = 4096;
// Slot table layouts bound capacities below this bit.
const RESET_SPARE_READY: usize = 1 << (usize::BITS - 1);
// Slot table lengths leave two bits free. The sign bit sends indexed access
// to the slow path during either a traversal or a storage replacement.
const ADMISSION_SLOW: usize = 1 << (usize::BITS - 1);
const STORAGE_CLOSED: usize = 1 << (usize::BITS - 2);
const ADMISSION_FLAGS: usize = ADMISSION_SLOW | STORAGE_CLOSED;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
const CACHE_LINE: usize = 64;
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
const CACHE_LINE: usize = size_of::<CachePadded<AtomicUsize>>();
/// A table with stable lock addresses, allocated when access first needs it.
struct SlotLocks {
    ptr: AtomicPtr<SerialMutex>,
    capacity: usize,
}

// Align the lock table so blocks of disjoint slots can occupy entire cache lines.
struct SlotTable {
    ptr: *mut SerialMutex,
    capacity: usize,
}

impl SlotTable {
    #[inline]
    fn layout(capacity: usize) -> Layout {
        Layout::array::<SerialMutex>(capacity)
            .and_then(|layout| layout.align_to(CACHE_LINE))
            .expect("capacity is too large")
    }

    fn new(capacity: usize) -> Self {
        debug_assert!(capacity != 0);
        let allocation = CollectionAllocation::new(Self::layout(capacity));
        let ptr = allocation.into_raw().cast::<SerialMutex>().as_ptr();
        // SerialMutex::new cannot unwind. Every slot is initialized before
        // the allocation can be published or handed to SlotTable::drop.
        for index in 0..capacity {
            unsafe { ptr.add(index).write(SerialMutex::new()) };
        }
        Self { ptr, capacity }
    }

    fn into_ptr(self) -> *mut SerialMutex {
        ManuallyDrop::new(self).ptr
    }
}

impl Drop for SlotTable {
    fn drop(&mut self) {
        let _allocation = CollectionAllocation {
            // The table owns the allocation returned by its constructor.
            ptr: unsafe { ptr::NonNull::new_unchecked(self.ptr.cast()) },
            layout: Self::layout(self.capacity),
        };
        unsafe { ptr::drop_in_place(ptr::slice_from_raw_parts_mut(self.ptr, self.capacity)) };
    }
}

impl SlotLocks {
    #[inline]
    fn new(capacity: usize) -> Self {
        SlotTable::layout(capacity);
        Self::unallocated(capacity)
    }

    const fn unallocated(capacity: usize) -> Self {
        Self {
            ptr: AtomicPtr::new(ptr::null_mut()),
            capacity,
        }
    }

    #[inline]
    fn prefix(&self, len: usize) -> &[SerialMutex] {
        if len == 0 {
            return &[];
        }
        debug_assert!(len <= self.capacity);
        let locks = self.table();
        // The table is immutable and stays allocated until this owner drops.
        unsafe { std::slice::from_raw_parts(locks, len) }
    }

    #[inline]
    fn table(&self) -> *mut SerialMutex {
        let mut locks = self.ptr.load(Ordering::Acquire);
        if locks.is_null() {
            locks = self.init();
        }
        locks
    }

    #[inline]
    fn at(&self, index: usize) -> &SerialMutex {
        assert!(index < self.capacity);
        unsafe { &*self.table().add(index) }
    }

    #[cold]
    fn init(&self) -> *mut SerialMutex {
        let locks = self.allocate();
        match self.ptr.compare_exchange(
            ptr::null_mut(),
            locks.ptr,
            Ordering::SeqCst,
            Ordering::Acquire,
        ) {
            Ok(_) => locks.into_ptr(),
            Err(existing) => existing,
        }
    }

    fn allocate(&self) -> SlotTable {
        SlotTable::new(self.capacity)
    }

    fn initialized_prefix(&self, len: usize) -> &[SerialMutex] {
        let locks = self.ptr.load(Ordering::SeqCst);
        if locks.is_null() {
            return &[];
        }
        debug_assert!(len <= self.capacity);
        unsafe { std::slice::from_raw_parts(locks, len) }
    }

    #[cold]
    fn drop_table(&self, ptr: *mut SerialMutex) {
        drop(SlotTable {
            ptr,
            capacity: self.capacity,
        });
    }
}

impl Drop for SlotLocks {
    #[inline]
    fn drop(&mut self) {
        let locks = *self.ptr.get_mut();
        if !locks.is_null() {
            self.drop_table(locks);
        }
    }
}

/// Internal structure representing the array
#[repr(C)]
struct ArrayStorage<T> {
    values: *mut UnsafeCell<T>,
    capacity: usize,
    allocation_capacity: usize,
    // The live length is in InnerArray. Update this count on detach for Drop.
    initialized: usize,
    overflow: SlotLocks,
}

impl<T> ArrayStorage<T> {
    fn from_values(values: Vec<T>, capacity: usize, stable_capacity: usize) -> Self {
        debug_assert!(values.len() <= capacity && capacity <= values.capacity());
        let overflow = SlotLocks::new(capacity.saturating_sub(stable_capacity));
        let mut values = ManuallyDrop::new(values);
        Self {
            values: values.as_mut_ptr().cast(),
            capacity,
            allocation_capacity: values.capacity(),
            initialized: values.len(),
            overflow,
        }
    }

    fn populated(
        capacity: usize,
        stable_capacity: usize,
        values: impl IntoIterator<Item = T>,
    ) -> Self {
        assert!(capacity > 0, "Capacity must be greater than 0");
        if size_of::<T>() == 0 {
            // Vec reserves no bytes for a ZST, but its slot table must fit.
            Layout::array::<SerialMutex>(capacity).expect("capacity is too large");
        }
        let mut prefix = Vec::with_capacity(capacity);
        prefix.extend(values.into_iter().take(capacity));
        Self::from_values(prefix, capacity, stable_capacity)
    }

    // The caller protects this generation and acquired its published length.
    #[inline]
    unsafe fn initialized_values(&self, len: usize) -> &[UnsafeCell<T>] {
        unsafe { std::slice::from_raw_parts(self.values, len) }
    }
}

impl<T> Drop for ArrayStorage<T> {
    fn drop(&mut self) {
        let len = if needs_drop::<T>() {
            self.initialized
        } else {
            0
        };
        if self.allocation_capacity == 0 {
            // The original payload is part of the handle allocation, which
            // remains live through reset and the last handle's destruction.
            unsafe {
                ptr::drop_in_place(ptr::slice_from_raw_parts_mut(self.values.cast::<T>(), len))
            };
            return;
        }
        // Vec drops the prefix and releases the allocation even on unwind.
        unsafe {
            drop(Vec::from_raw_parts(
                self.values.cast::<T>(),
                len,
                self.allocation_capacity,
            ))
        }
    }
}

#[repr(C)]
struct InnerArray<T> {
    append: SerialMutex,
    allocation: Layout,
    // Keep the append lock away from the published metadata without needing
    // an over-aligned allocation for the handle.
    cursor: Cursor,
    // At most one detached allocation with the original slot capacity.
    reset_spare: UnsafeCell<MaybeUninit<AtomicPtr<T>>>,
    _padding: MaybeUninit<
        [u8; CACHE_LINE
            - size_of::<SerialMutex>()
            - size_of::<Layout>()
            - size_of::<Cursor>()
            - size_of::<AtomicPtr<()>>()],
    >,
    published: AtomicUsize,
    slots: SlotLocks,
    storage: UnsafeCell<ArrayStorage<T>>,
    capacity: AtomicUsize,
    pin: StoragePin,
    ref_count: AtomicUsize,
}

impl<T> InnerArray<T> {
    // The caller has observed RESET_SPARE_READY or holds the append lock
    // and knows an earlier reset published the initialized atomic pointer.
    #[inline]
    unsafe fn reset_spare(&self) -> &AtomicPtr<T> {
        unsafe { (&*self.reset_spare.get()).assume_init_ref() }
    }

    // A non-null pointer uniquely owns a detached allocation with the
    // layout of T and the original capacity. It holds no live values.
    #[inline]
    unsafe fn owned_reset_spare(&self, pointer: *mut T) -> Option<Vec<T>> {
        ptr::NonNull::new(pointer)
            .map(|pointer| unsafe { Vec::from_raw_parts(pointer.as_ptr(), 0, self.slots.capacity) })
    }
}

struct FrozenArray<'a> {
    published: &'a AtomicUsize,
    len: usize,
    _pin: StorageFreeze<'a>,
    _append: SerialGuard<'a>,
}

impl Drop for FrozenArray<'_> {
    #[inline]
    fn drop(&mut self) {
        // Open stable-slot admission before releasing the append lock.
        self.published.store(self.len, Ordering::Release);
    }
}

struct PinnedSlots<'a, T> {
    inner: &'a InnerArray<T>,
    values: &'a [UnsafeCell<T>],
    stable: &'a [SerialMutex],
    overflow: &'a [SerialMutex],
}

impl<T> PinnedSlots<'_, T> {
    // Each callback holds just the lock for its value.
    #[inline]
    fn visit<const READ: bool>(&self, mut visit: impl FnMut(*mut T)) {
        if self.values.is_empty() {
            return;
        }
        let owner = SerialOwner::current();
        let cursor = &self.inner.cursor;
        if let Some(traversal) = cursor.try_start(&owner, &self.inner.published, &self.inner.append)
        {
            self.walk(|index, value, lock| traversal.visit::<READ>(index, lock, || visit(value)));
        } else {
            self.walk(|index, value, lock| {
                loop {
                    let visited = lock.with_owner::<READ, _>(&owner, || {
                        if cursor.permits::<READ>(index, owner.id()) {
                            visit(value);
                            true
                        } else {
                            false
                        }
                    });
                    if visited {
                        break;
                    }
                    cursor.wait::<READ>(index, owner.id());
                }
            });
        }
    }

    #[inline]
    fn walk(&self, mut visit: impl FnMut(usize, *mut T, &SerialMutex)) {
        let (stable, overflow) = self.values.split_at(self.stable.len());
        let mut index = 0;
        for (values, locks) in [(stable, self.stable), (overflow, self.overflow)] {
            for (value, lock) in values.iter().zip(locks) {
                visit(index, value.get(), lock);
                index += 1;
            }
        }
    }
}

/// Thread-safe atomic array wrapper
#[repr(transparent)]
pub struct AtomicArray<T> {
    inner: *const InnerArray<T>,
}

// Slot read groups serialize !Sync interior mutation between threads. Stable
// slot locks inhibit reset directly. Overflow guards pin their generation.
unsafe impl<T: Send> Send for AtomicArray<T> {}
unsafe impl<T: Send> Sync for AtomicArray<T> {}

impl<T> AtomicArray<T> {
    // Capacities are nonzero. Only these element types can publish a spare.
    const CAN_REUSE_RESET_PAYLOAD: bool =
        !needs_drop::<T>() && size_of::<T>() > 0 && size_of::<T>() <= MAX_RESET_SPARE_BYTES;

    /// Create new array with default capacity
    #[inline]
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_ARRAY_CAP)
    }

    /// Create new array with specific capacity
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        assert!(capacity > 0, "Capacity must be greater than 0");
        let slots = SlotLocks::new(capacity);
        let values_layout =
            Layout::array::<UnsafeCell<T>>(capacity).expect("capacity is too large");
        let header_layout = Layout::new::<InnerArray<T>>();
        let inline = Self::fits_inline(capacity);
        let (layout, offset) = if inline {
            let (layout, offset) = header_layout
                .extend(values_layout)
                .expect("capacity is too large");
            (layout.pad_to_align(), offset)
        } else {
            (header_layout, 0)
        };
        let header = if inline {
            CollectionAllocation::new(layout)
        } else {
            CollectionAllocation::take_header(HeaderSlot::Array, layout)
        };
        let (values, allocation_capacity) = if inline {
            (unsafe { header.ptr.as_ptr().add(offset) }, 0)
        } else {
            // The payload contains no values yet. ArrayStorage will release
            // it using the same capacity and the layout of T.
            (
                CollectionAllocation::new(values_layout).into_raw().as_ptr(),
                capacity,
            )
        };
        let storage = ArrayStorage {
            values: values.cast(),
            capacity,
            allocation_capacity,
            initialized: 0,
            overflow: SlotLocks::unallocated(0),
        };
        let inner = header.into_raw().cast::<InnerArray<T>>().as_ptr();
        unsafe { inner.write(Self::make_inner(storage, slots, layout)) };
        Self { inner }
    }

    #[inline]
    fn fits_inline(capacity: usize) -> bool {
        // Reset can release separate payloads immediately. Limit the bytes
        // that can stay attached to an owner after replacing its storage.
        capacity
            <= MAX_INLINE_PAYLOAD_BYTES
                .checked_div(size_of::<T>())
                .unwrap_or(usize::MAX)
    }

    #[inline]
    fn from_storage(storage: ArrayStorage<T>) -> Self {
        let slots = SlotLocks::new(storage.capacity);
        let layout = Layout::new::<InnerArray<T>>();
        let inner = CollectionAllocation::take_header(HeaderSlot::Array, layout)
            .into_raw()
            .cast::<InnerArray<T>>()
            .as_ptr();
        unsafe { inner.write(Self::make_inner(storage, slots, layout)) };
        Self { inner }
    }

    #[inline]
    fn make_inner(storage: ArrayStorage<T>, slots: SlotLocks, allocation: Layout) -> InnerArray<T> {
        let len = storage.initialized;
        let capacity = storage.capacity;
        InnerArray {
            append: SerialMutex::new(),
            allocation,
            cursor: Cursor::new(),
            reset_spare: UnsafeCell::new(MaybeUninit::uninit()),
            _padding: MaybeUninit::uninit(),
            published: AtomicUsize::new(len),
            slots,
            storage: UnsafeCell::new(storage),
            capacity: AtomicUsize::new(capacity),
            pin: StoragePin::new(),
            ref_count: AtomicUsize::new(1),
        }
    }

    /// Initialize array with given capacity and initializer function
    pub fn init_with<F: FnMut() -> T>(cap: usize, mut initializer: F) -> Self {
        if !Self::fits_inline(cap) {
            return Self::from_storage(ArrayStorage::populated(
                cap,
                cap,
                std::iter::repeat_with(initializer),
            ));
        }
        let array = Self::with_capacity(cap);
        // No handle has escaped. Track the live prefix during initialization
        // when an unwind must run the initialized elements' destructors.
        let inner = unsafe { &mut *array.inner.cast_mut() };
        let values = inner.storage.get_mut().values;
        let len = inner.published.get_mut();
        for index in 0..cap {
            let value = initializer();
            unsafe { values.add(index).write(UnsafeCell::new(value)) };
            if needs_drop::<T>() {
                *len = index + 1;
            }
        }
        *len = cap;
        array
    }

    #[inline(always)]
    fn inner(&self) -> &InnerArray<T> {
        unsafe { &*self.inner }
    }

    #[inline(always)]
    unsafe fn storage(inner: &InnerArray<T>) -> &ArrayStorage<T> {
        // The caller holds an admitted stable slot lock, a pin or the append lock.
        unsafe { &*inner.storage.get() }
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.inner().published.load(Ordering::Relaxed) & !ADMISSION_FLAGS
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline(always)]
    pub fn capacity(&self) -> usize {
        let capacity = self.inner().capacity.load(Ordering::Relaxed);
        if Self::CAN_REUSE_RESET_PAYLOAD {
            capacity & !RESET_SPARE_READY
        } else {
            capacity
        }
    }

    /// Appends a value, returning it if the array is full.
    #[inline]
    pub fn push(&self, value: T) -> Result<(), T> {
        let inner = self.inner();
        if size_of::<T>() <= MAX_INLINE_APPEND_BYTES {
            return inner.append.with_short_write(|| Self::append(inner, value));
        }
        let _append = inner.append.write_guard();
        Self::append(inner, value)
    }

    #[inline]
    fn append(inner: &InnerArray<T>, value: T) -> Result<(), T> {
        let storage = unsafe { Self::storage(inner) };
        let published = inner.published.load(Ordering::Relaxed);
        let len = published & !ADMISSION_FLAGS;
        if len == storage.capacity {
            return Err(value);
        }

        // The append lock grants exclusive access to the next spare slot.
        // Readers observe the payload after the length publish.
        unsafe { storage.values.add(len).write(UnsafeCell::new(value)) };
        inner.published.store(published + 1, Ordering::Release);
        Ok(())
    }

    /// Access element by index (shared)
    #[inline]
    pub fn get(&self, index: usize) -> Option<WatchGuardRef<'_, T>> {
        let inner = self.inner();
        if index < inner.slots.capacity {
            let (value, lock, owner) = Self::acquire_stable::<true>(inner, index)?;
            return Some(WatchGuardRef::serial(unsafe { &*value }, lock, owner));
        }
        if index >= (inner.published.load(Ordering::Acquire) & !ADMISSION_FLAGS) {
            return None;
        }
        let (value, lock, owner, held) = Self::acquire_overflow::<true>(inner, index)?;
        let guard = WatchGuardRef::serial(unsafe { &*value }, lock, owner).protect(&inner.pin);
        std::mem::forget(held);
        Some(guard)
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
        if index < inner.slots.capacity {
            let (value, lock, _) = Self::acquire_stable::<false>(inner, index)?;
            return Some(WatchGuardMut::serial(value, lock));
        }
        if index >= (inner.published.load(Ordering::Acquire) & !ADMISSION_FLAGS) {
            return None;
        }
        let (value, lock, _, held) = Self::acquire_overflow::<false>(inner, index)?;
        let guard = WatchGuardMut::serial(value, lock).protect(&inner.pin);
        std::mem::forget(held);
        Some(guard)
    }

    #[inline]
    fn acquire_stable<const READ: bool>(
        inner: &InnerArray<T>,
        index: usize,
    ) -> Option<(*mut T, &SerialMutex, u32)> {
        let mut table = inner.slots.ptr.load(Ordering::Acquire);
        if table.is_null() {
            table = Self::stable_table_for_index(inner, index)?;
        }
        // The caller checked the fixed capacity. Published tables survive reset.
        let lock = unsafe { &*table.add(index) };
        let owner = lock.lock_for_storage::<READ>();
        // Reset and traversal either see this slot lock or send this access
        // through admission. The sign bit marks both cases.
        let published = inner.published.load(Ordering::SeqCst);
        if (published as isize) > (index as isize) {
            let storage = unsafe { Self::storage(inner) };
            let value = unsafe { (*storage.values.add(index)).get() };
            return Some((value, lock, owner));
        }
        Self::retry_stable::<READ>(inner, index, lock, owner, published)
    }

    #[cold]
    fn stable_table_for_index(inner: &InnerArray<T>, index: usize) -> Option<*mut SerialMutex> {
        if index >= (inner.published.load(Ordering::Acquire) & !ADMISSION_FLAGS) {
            return None;
        }
        Some(Self::init_stable_table(inner))
    }

    #[cold]
    fn retry_stable<'a, const READ: bool>(
        inner: &'a InnerArray<T>,
        index: usize,
        lock: &'a SerialMutex,
        mut owner: u32,
        mut published: usize,
    ) -> Option<(*mut T, &'a SerialMutex, u32)> {
        loop {
            let closed = published & STORAGE_CLOSED != 0;
            let in_bounds = index < (published & !ADMISSION_FLAGS);
            if !closed
                && in_bounds
                && (published & ADMISSION_SLOW == 0 || inner.cursor.permits::<READ>(index, owner))
            {
                let storage = unsafe { Self::storage(inner) };
                let value = unsafe { (*storage.values.add(index)).get() };
                return Some((value, lock, owner));
            }
            Self::release_index::<READ>(lock, owner);
            if closed {
                Self::wait_for_publication(inner);
            } else if !in_bounds {
                return None;
            } else {
                inner.cursor.wait::<READ>(index, owner);
            }
            owner = lock.lock_for_storage::<READ>();
            published = inner.published.load(Ordering::SeqCst);
        }
    }

    #[cold]
    fn init_stable_table(inner: &InnerArray<T>) -> *mut SerialMutex {
        let locks = inner.slots.allocate();
        let _append = inner.append.write_guard();
        let table = inner.slots.ptr.load(Ordering::Acquire);
        if !table.is_null() {
            return table;
        }
        // After taking the append lock, reset and scalar snapshots can rely
        // on an absent table remaining absent for the duration of the hold.
        let table = locks.into_ptr();
        inner.slots.ptr.store(table, Ordering::Release);
        table
    }

    #[cold]
    fn wait_for_publication(inner: &InnerArray<T>) {
        let backoff = Backoff::short();
        while inner.published.load(Ordering::Relaxed) & STORAGE_CLOSED != 0 {
            backoff.snooze();
        }
    }

    #[cold]
    fn acquire_overflow<const READ: bool>(
        inner: &InnerArray<T>,
        index: usize,
    ) -> Option<(*mut T, &SerialMutex, u32, StoragePinGuard<'_>)> {
        let held = inner.pin.pin();
        let storage = unsafe { Self::storage(inner) };
        if index >= (inner.published.load(Ordering::Acquire) & !ADMISSION_FLAGS) {
            return None;
        }
        let offset = index - inner.slots.capacity;
        let lock = storage.overflow.at(offset);
        let owner = loop {
            let owner = lock.lock_for_storage::<READ>();
            if inner.published.load(Ordering::SeqCst) & ADMISSION_SLOW == 0
                || inner.cursor.permits::<READ>(index, owner)
            {
                break owner;
            }
            Self::release_index::<READ>(lock, owner);
            inner.cursor.wait::<READ>(index, owner);
        };
        let value = unsafe { (*storage.values.add(index)).get() };
        Some((value, lock, owner, held))
    }

    #[inline]
    fn release_index<const READ: bool>(lock: &SerialMutex, owner: u32) {
        if READ {
            lock.unlock_read(owner);
        } else {
            lock.unlock_write();
        }
    }

    fn try_freeze(inner: &InnerArray<T>, future_len: usize) -> Option<FrozenArray<'_>> {
        let append = inner.append.try_write_guard_without_callback()?;
        let pin = inner.pin.try_close()?;
        let len = inner.published.load(Ordering::Relaxed);
        let freeze = FrozenArray {
            published: &inner.published,
            len,
            _pin: pin,
            _append: append,
        };
        let limit = len.max(future_len).min(inner.slots.capacity);
        let locks = inner.slots.initialized_prefix(limit);
        if !locks.is_empty() {
            inner
                .published
                .store(len | ADMISSION_FLAGS, Ordering::SeqCst);
            if locks.iter().any(SerialMutex::is_active_for_storage) {
                return None;
            }
        }
        Some(freeze)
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
        let inner = self.inner();
        let stable_capacity = inner.slots.capacity;
        let spare_eligible = Self::CAN_REUSE_RESET_PAYLOAD
            && MAX_RESET_SPARE_BYTES
                .checked_div(size_of::<T>())
                .is_some_and(|limit| stable_capacity <= limit);
        let spare = if spare_eligible
            && new_cap == stable_capacity
            && inner.capacity.load(Ordering::Acquire) & RESET_SPARE_READY != 0
        {
            let pointer = unsafe { inner.reset_spare() }.swap(ptr::null_mut(), Ordering::Acquire);
            // The exchange removes the spare before the initializer can reenter.
            unsafe { inner.owned_reset_spare(pointer) }
        } else {
            None
        };
        let mut replacement = if let Some(mut prefix) = spare {
            prefix.extend(std::iter::repeat_with(initializer).take(new_cap));
            ArrayStorage::from_values(prefix, new_cap, stable_capacity)
        } else {
            ArrayStorage::populated(
                new_cap,
                stable_capacity,
                std::iter::repeat_with(initializer),
            )
        };
        let mut freeze = if let Some(freeze) = Self::try_freeze(inner, new_cap) {
            freeze
        } else {
            assert!(
                !inner.cursor.active_on(SerialOwner::current().id()),
                "reset while holding an AtomicArray guard"
            );
            // Never close the reader gate while waiting for returned guards:
            // their owners must still be able to finish other array accesses.
            let inspect = inner.pin.pin();
            let old = unsafe { Self::storage(inner) };
            let len = inner.published.load(Ordering::Acquire) & !ADMISSION_FLAGS;
            let locks = inner.slots.initialized_prefix(len.min(stable_capacity));
            let overflow = old
                .overflow
                .initialized_prefix(len.saturating_sub(stable_capacity));
            for lock in locks.iter().chain(overflow) {
                assert!(
                    !lock.owned_by_current_thread(),
                    "reset while holding an AtomicArray guard"
                );
            }
            drop(inspect);
            // This thread starts no new slot accesses after the check.
            let backoff = Backoff::short();
            loop {
                if let Some(freeze) = Self::try_freeze(inner, new_cap) {
                    break freeze;
                }
                backoff.snooze();
            }
        };
        unsafe {
            ptr::swap(inner.storage.get(), &mut replacement);
        }
        if needs_drop::<T>() {
            replacement.initialized = freeze.len;
        }
        let mut spare_flag = 0;
        let retired = if spare_eligible {
            spare_flag = inner.capacity.load(Ordering::Relaxed) & RESET_SPARE_READY;
            let next: *mut T = if new_cap == stable_capacity
                && replacement.allocation_capacity == stable_capacity
            {
                replacement.allocation_capacity = 0;
                std::mem::replace(&mut replacement.values, ptr::NonNull::dangling().as_ptr()).cast()
            } else {
                ptr::null_mut()
            };
            if spare_flag == 0 {
                if !next.is_null() {
                    // Hold the append lock through initialization and publish
                    // readiness with the release store to capacity below.
                    unsafe { (*inner.reset_spare.get()).write(AtomicPtr::new(next)) };
                    spare_flag = RESET_SPARE_READY;
                }
                None
            } else {
                let spare = unsafe { inner.reset_spare() };
                let previous = if spare.load(Ordering::Relaxed).is_null() {
                    // Publishers hold the append lock. Other threads can only
                    // remove a spare, so an empty slot stays empty until this store.
                    spare.store(next, Ordering::Release);
                    ptr::null_mut()
                } else {
                    spare.swap(next, Ordering::AcqRel)
                };
                unsafe { inner.owned_reset_spare(previous) }
            }
        } else {
            None
        };
        freeze.len = new_cap;
        inner
            .capacity
            .store(new_cap | spare_flag, Ordering::Release);
        // Release coordination before dropping old user values. Destructors
        // may call back into this array and must see the new valid storage.
        drop(freeze);
        drop(replacement);
        drop(retired);
        Ok(new_cap)
    }

    /// Convert to a vector (requires Clone).
    pub fn as_vec(&self) -> Vec<T>
    where
        T: Clone,
    {
        if crate::core::is_builtin_scalar::<T>()
            && let Some(snapshot) = self.try_copy_scalars()
        {
            return snapshot;
        }
        // On unwind, the slot guard and storage pin drop before the clones.
        let mut out = Vec::new();
        let inner = self.inner();
        let pin = inner.pin.pin();
        let slots = Self::pinned_slots(inner, &pin);
        out.reserve_exact(slots.values.len());
        slots.visit::<true>(|value| out.push(unsafe { (&*value).clone() }));
        out
    }

    #[inline]
    fn try_copy_scalars(&self) -> Option<Vec<T>> {
        let inner = self.inner();
        let len = inner.published.load(Ordering::Acquire) & !ADMISSION_FLAGS;
        let mut out = Vec::with_capacity(len);
        if inner.slots.ptr.load(Ordering::Relaxed).is_null()
            && let Some(_append) = inner.append.try_short_write()
        {
            let len = inner.published.load(Ordering::Relaxed) & !ADMISSION_FLAGS;
            if len <= inner.slots.capacity
                && len <= out.capacity()
                && len <= MAX_INLINE_APPEND_BYTES / size_of::<T>().max(1)
                && inner.slots.ptr.load(Ordering::Acquire).is_null()
            {
                // No overflow slots are live and the append lock prevents
                // publishing a stable table, extending the prefix, or resetting.
                unsafe { Self::copy_prefix(inner, &mut out, len) };
                return Some(out);
            }
        }
        let freeze = Self::try_freeze(inner, 0)?;
        let len = freeze.len;
        if len > out.capacity() {
            return None;
        }
        // The freeze excludes reset and overflow guards. Stable slots are
        // either idle or racing the closed gate. The append lock fixes the length.
        unsafe { Self::copy_prefix(inner, &mut out, len) };
        Some(out)
    }

    /// The prefix must be initialized and protected from mutation or reset.
    unsafe fn copy_prefix(inner: &InnerArray<T>, out: &mut Vec<T>, len: usize) {
        debug_assert!(out.is_empty() && len <= out.capacity());
        let storage = unsafe { Self::storage(inner) };
        unsafe {
            ptr::copy_nonoverlapping(storage.values.cast::<T>(), out.as_mut_ptr(), len);
            out.set_len(len);
        }
    }

    // Lock metadata from both tables and the initialized payload are valid
    // for the lifetime of the held pin.
    #[inline]
    fn pinned_slots<'a>(
        inner: &'a InnerArray<T>,
        _pin: &'a StoragePinGuard<'_>,
    ) -> PinnedSlots<'a, T> {
        let storage = unsafe { Self::storage(inner) };
        let len = inner.published.load(Ordering::Acquire) & !ADMISSION_FLAGS;
        let stable_len = len.min(inner.slots.capacity);
        let stable = if stable_len == 0 {
            &[]
        } else {
            let mut table = inner.slots.ptr.load(Ordering::Acquire);
            if table.is_null() {
                table = Self::init_stable_table(inner);
            }
            unsafe { std::slice::from_raw_parts(table, stable_len) }
        };
        PinnedSlots {
            inner,
            values: unsafe { storage.initialized_values(len) },
            stable,
            overflow: storage.overflow.prefix(len - stable_len),
        }
    }

    /// Apply shared function to each element
    #[inline]
    pub fn for_each<F>(&self, mut f: F)
    where
        F: FnMut(&T),
    {
        let inner = self.inner();
        let pin = inner.pin.pin();
        Self::pinned_slots(inner, &pin).visit::<true>(|value| f(unsafe { &*value }));
    }

    /// Apply exclusive mutable function to each element
    #[inline]
    pub fn for_each_mut<F>(&self, mut f: F)
    where
        F: FnMut(&mut T),
    {
        let inner = self.inner();
        let pin = inner.pin.pin();
        Self::pinned_slots(inner, &pin).visit::<false>(|value| f(unsafe { &mut *value }));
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

// The last handle owns this detached allocation. It contains no live values.
#[cold]
#[inline(never)]
unsafe fn release_reset_spare<T>(spare: ptr::NonNull<T>, capacity: usize) {
    unsafe { drop(Vec::from_raw_parts(spare.as_ptr(), 0, capacity)) };
}

impl<T> Drop for AtomicArray<T> {
    #[inline]
    fn drop(&mut self) {
        let inner = self.inner();
        if inner.ref_count.fetch_sub(1, Ordering::Release) != 1 {
            return;
        }
        fence(Ordering::Acquire);
        unsafe {
            // All concurrent pushes finish before the final handle drops.
            let ptr = self.inner.cast_mut();
            let inner = &mut *ptr;
            if needs_drop::<T>() {
                inner.storage.get_mut().initialized = *inner.published.get_mut();
            }
            let allocation = CollectionAllocation {
                ptr: ptr::NonNull::new_unchecked(ptr.cast()),
                layout: inner.allocation,
            };
            if Self::CAN_REUSE_RESET_PAYLOAD && *inner.capacity.get_mut() & RESET_SPARE_READY != 0 {
                let spare = inner.reset_spare.get_mut().assume_init_mut().get_mut();
                if let Some(spare) = ptr::NonNull::new(*spare) {
                    release_reset_spare(spare, inner.slots.capacity);
                }
            }
            ptr::drop_in_place(ptr);
            if allocation.layout == Layout::new::<InnerArray<T>>() {
                allocation.recycle_header(HeaderSlot::Array);
            }
        }
    }
}

impl<T> FromIterator<T> for AtomicArray<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let iter = iter.into_iter();
        let mut slots = Vec::new();
        let predicted = iter.size_hint().0.max(DEFAULT_ARRAY_CAP);
        // Consume the iterator directly into storage. A hint is advisory, so
        // avoid passing it to Vec again if the speculative reserve fails.
        if slots.try_reserve_exact(predicted).is_ok() {
            slots.extend(iter);
        } else {
            for value in iter {
                slots.push(value);
            }
        }
        let capacity = slots.len().max(DEFAULT_ARRAY_CAP);
        if slots.capacity() < capacity {
            slots.reserve_exact(capacity - slots.len());
        } else if !Self::fits_inline(slots.capacity() - capacity) {
            // A substantially overstated hint should not retain a large
            // allocation beyond the public capacity.
            slots.shrink_to(capacity);
        }
        Self::from_storage(ArrayStorage::from_values(slots, capacity, capacity))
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
