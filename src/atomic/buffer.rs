use crossbeam_utils::Backoff;
use std::alloc::{Layout, alloc, handle_alloc_error};
use std::cell::UnsafeCell;
use std::iter::Chain;
use std::marker::PhantomData;
use std::mem::{MaybeUninit, size_of};
use std::ptr::{self, NonNull};
use std::slice::IterMut;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering, fence};

struct Slot<T> {
    sequence: AtomicUsize,
    value: UnsafeCell<MaybeUninit<NonNull<T>>>,
}

impl<T> Slot<T> {
    #[inline]
    unsafe fn take(&self, next_sequence: usize) -> NonNull<T> {
        // The caller acquired the published sequence and reserved this slot
        // via the head CAS. Release only after the pointer has been read.
        let value = unsafe { self.value.get().read().assume_init() };
        self.sequence.store(next_sequence, Ordering::Release);
        value
    }
}

struct QueuedValues<'a, T>(Chain<IterMut<'a, Slot<T>>, IterMut<'a, Slot<T>>>);

impl<T> QueuedValues<'_, T> {
    fn drop_remaining(&mut self) {
        for slot in self.0.by_ref() {
            // SAFETY: After the final handle releases, occupied slots own
            // their allocations and no queue operation can still use them.
            unsafe {
                drop(Box::from_raw(
                    slot.value.get_mut().assume_init_read().as_ptr(),
                ));
            }
        }
    }
}

impl<T> Drop for QueuedValues<'_, T> {
    fn drop(&mut self) {
        self.drop_remaining();
    }
}

#[repr(C)]
struct Header {
    cap: usize,
    ref_count: AtomicUsize,
}

#[repr(C)]
struct Single<T> {
    header: Header,
    value: AtomicPtr<T>,
}

impl<T> Drop for Single<T> {
    fn drop(&mut self) {
        let value = *self.value.get_mut();
        if !value.is_null() {
            // SAFETY: A populated single slot owns the Box.
            unsafe { drop(Box::from_raw(value)) };
        }
    }
}

// Space out the shared metadata, head, tail and slots without requiring an
// over-aligned allocation. The gaps do not need to be initialized.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
const CACHE_PADDING: usize = 64;
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
const CACHE_PADDING: usize = size_of::<crossbeam_utils::CachePadded<AtomicUsize>>();
type IndexPadding = MaybeUninit<[u8; CACHE_PADDING - size_of::<AtomicUsize>()]>;

#[repr(C)]
struct RingHeader {
    header: Header,
    _header_padding: MaybeUninit<[u8; CACHE_PADDING - size_of::<Header>()]>,
    head: AtomicUsize,
    _head_padding: IndexPadding,
    tail: AtomicUsize,
    _tail_padding: IndexPadding,
}

#[repr(C)]
struct Ring<T> {
    indices: RingHeader,
    slots: [Slot<T>],
}

impl<T> Ring<T> {
    fn allocate(header: Header) -> NonNull<Header> {
        let cap = header.cap;
        let slots = Layout::array::<Slot<T>>(cap).expect("capacity is too large");
        let (layout, offset) = Layout::new::<RingHeader>()
            .extend(slots)
            .expect("capacity is too large");
        let layout = layout.pad_to_align();
        // SAFETY: This is the nonzero layout of the repr(C) Ring with `cap`
        // slots. Initialize the header and sequences before publishing it.
        unsafe {
            let allocation = alloc(layout);
            let Some(inner) = NonNull::new(allocation.cast::<Header>()) else {
                handle_alloc_error(layout);
            };
            let indices = allocation.cast::<RingHeader>();
            (&raw mut (*indices).header).write(header);
            (&raw mut (*indices).head).write(AtomicUsize::new(0));
            (&raw mut (*indices).tail).write(AtomicUsize::new(0));
            let slots = allocation.add(offset).cast::<Slot<T>>();
            for i in 0..cap {
                slots.add(i).write(Slot {
                    sequence: AtomicUsize::new(i),
                    value: UnsafeCell::new(MaybeUninit::uninit()),
                });
            }
            inner
        }
    }

    // The slice length supplies the metadata for Ring's trailing slots.
    fn from_header(inner: NonNull<Header>, cap: usize) -> *mut Self {
        ptr::slice_from_raw_parts_mut(inner.cast::<Slot<T>>().as_ptr(), cap) as *mut Self
    }

    #[inline]
    fn slot(&self, pos: usize) -> &Slot<T> {
        // SAFETY: The slot count is a nonzero power of two, so the mask
        // bounds the index even after a position counter wraps.
        unsafe { self.slots.get_unchecked(pos & (self.slots.len() - 1)) }
    }

    #[inline]
    fn pop(&self) -> Option<NonNull<T>> {
        let cap = self.slots.len();
        let head = &self.indices.head;
        let backoff = Backoff::new();
        let mut pos = head.load(Ordering::Relaxed);
        loop {
            let slot = self.slot(pos);
            let seq = slot.sequence.load(Ordering::Acquire);
            let next = pos.wrapping_add(1);
            let diff = seq.wrapping_sub(next) as isize;
            if diff == 0 {
                match head.compare_exchange_weak(pos, next, Ordering::Relaxed, Ordering::Relaxed) {
                    // SAFETY: The sequence was ready and the CAS owns this slot.
                    Ok(_) => return Some(unsafe { slot.take(pos.wrapping_add(cap)) }),
                    Err(current) => pos = current,
                }
            } else if diff < 0 {
                if self.indices.tail.load(Ordering::Acquire) == pos {
                    return None;
                }
                pos = head.load(Ordering::Relaxed);
                backoff.snooze();
            } else {
                pos = head.load(Ordering::Relaxed);
            }
        }
    }

    fn drain_to_vec(&self) -> Vec<*mut T> {
        // Bound the number of slots a paused drainer can hold at once.
        const MAX_BATCH: usize = 32;
        let cap = self.slots.len();
        let head = &self.indices.head;
        let mut values = Vec::new();
        let backoff = Backoff::new();
        while values.len() < cap {
            let pos = head.load(Ordering::Relaxed);
            let start = pos & (cap - 1);
            let limit = (cap - values.len()).min(cap - start).min(MAX_BATCH);
            let slots = &self.slots[start..start + limit];
            let mut ready = 0;
            for slot in slots {
                if slot.sequence.load(Ordering::Acquire) != pos.wrapping_add(ready + 1) {
                    break;
                }
                ready += 1;
            }
            if ready == 0 {
                // Use the normal empty check and wait if a producer has reserved
                // the first slot but has yet to publish it.
                let Some(value) = self.pop() else { break };
                values.push(value.as_ptr());
                backoff.reset();
                continue;
            }

            // Finish any allocation before advancing head and owning the slots.
            values.reserve(ready);
            let next = pos.wrapping_add(ready);
            if head
                .compare_exchange_weak(pos, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
            {
                backoff.spin();
                continue;
            }
            for (offset, slot) in slots[..ready].iter().enumerate() {
                // SAFETY: The acquire loads observed publication of every
                // slot in the batch. Only the successful CAS can consume them.
                let value = unsafe { slot.take(pos.wrapping_add(cap).wrapping_add(offset)) };
                values.push(value.as_ptr());
            }
            backoff.reset();
        }
        values
    }
}

impl<T> Drop for Ring<T> {
    fn drop(&mut self) {
        // All reservations have completed before the last handle can drop.
        // Split the occupied range in physical slot order, including wrap.
        let head = *self.indices.head.get_mut();
        let count = self.indices.tail.get_mut().wrapping_sub(head);
        if count == 0 {
            return;
        }
        let cap = self.slots.len();
        let start = head & (cap - 1);
        let upper_len = count.min(cap - start);
        let (lower, upper) = self.slots.split_at_mut(start);
        let occupied = lower[..count - upper_len]
            .iter_mut()
            .chain(upper[..upper_len].iter_mut());
        // Advance before dropping each value so unwinding still frees the rest.
        let mut values = QueuedValues(occupied);
        values.drop_remaining();
    }
}

/// Bounded MPMC queue owning transferred allocations. Per-slot sequence
/// numbers distinguish successive ring generations. A stalled reservation
/// may delay other operations; this queue does not promise lock-free progress.
#[repr(transparent)]
pub struct AtomicBuffer<T> {
    inner: NonNull<Header>,
    owns: PhantomData<*const Ring<T>>,
}
// Only the owning handle returned by pop can access a published value.
// Slot sequences synchronize producer/consumer handoffs in the ring.
unsafe impl<T: Send> Send for AtomicBuffer<T> {}
unsafe impl<T: Send> Sync for AtomicBuffer<T> {}

impl<T> AtomicBuffer<T> {
    pub fn new() -> Self {
        Self::with_capacity(32)
    }

    pub fn with_capacity(cap: usize) -> Self {
        assert!(cap.is_power_of_two(), "capacity must be power of two");
        assert!(cap <= isize::MAX as usize, "capacity is too large");
        let header = Header {
            cap,
            ref_count: AtomicUsize::new(1),
        };
        let inner = if cap == 1 {
            NonNull::from(Box::leak(Box::new(Single::<T> {
                header,
                value: AtomicPtr::new(ptr::null_mut()),
            })))
            .cast()
        } else {
            Ring::<T>::allocate(header)
        };
        Self {
            inner,
            owns: PhantomData,
        }
    }

    #[inline]
    fn header(&self) -> &Header {
        // SAFETY: Every handle keeps the common header live.
        unsafe { self.inner.as_ref() }
    }

    #[inline]
    fn single(&self) -> &AtomicPtr<T> {
        debug_assert_eq!(self.capacity(), 1);
        // SAFETY: Capacity one uses a repr(C) Single with Header at offset zero.
        unsafe { &self.inner.cast::<Single<T>>().as_ref().value }
    }

    #[inline]
    fn ring(&self, cap: usize) -> &Ring<T> {
        debug_assert!(cap > 1 && cap == self.capacity());
        // SAFETY: This handle keeps the Ring allocation of exactly `cap` slots live.
        unsafe { &*Ring::from_header(self.inner, cap) }
    }

    /// Transfers ownership on success. Null is rejected without reserving space.
    ///
    /// # Safety
    /// A non-null pointer must come from Box::into_raw or an equivalent allocation
    /// and have unique ownership. After success it must not be accessed or freed
    /// until returned by pop/drain. On failure the caller retains ownership.
    ///
    /// ```compile_fail
    /// let buffer = crossync::atomic::AtomicBuffer::new();
    /// buffer.push(Box::into_raw(Box::new(1)));
    /// ```
    #[inline]
    pub unsafe fn push(&self, value: *mut T) -> Result<(), *mut T> {
        let Some(value) = NonNull::new(value) else {
            return Err(value);
        };
        self.push_ptr(value).map_err(NonNull::as_ptr)
    }

    #[inline]
    fn push_ptr(&self, value: NonNull<T>) -> Result<(), NonNull<T>> {
        let cap = self.capacity();
        if cap == 1 {
            return self
                .single()
                .compare_exchange(
                    ptr::null_mut(),
                    value.as_ptr(),
                    Ordering::Release,
                    Ordering::Relaxed,
                )
                .map(|_| ())
                .map_err(|_| value);
        }
        let ring = self.ring(cap);
        let tail = &ring.indices.tail;
        let backoff = Backoff::new();
        let mut pos = tail.load(Ordering::Relaxed);
        loop {
            let slot = ring.slot(pos);
            let seq = slot.sequence.load(Ordering::Acquire);
            let diff = seq.wrapping_sub(pos) as isize;
            if diff == 0 {
                match tail.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        // The CAS reserved this generation. The sequence's
                        // release publishes the pointer to the consumer.
                        unsafe {
                            slot.value.get().write(MaybeUninit::new(value));
                        }
                        slot.sequence.store(pos.wrapping_add(1), Ordering::Release);
                        return Ok(());
                    }
                    Err(current) => pos = current,
                }
            } else if diff < 0 {
                return Err(value);
            } else {
                pos = tail.load(Ordering::Relaxed);
            }
            backoff.spin();
        }
    }
    /// Safe ownership transfer without raw pointers.
    #[inline]
    pub fn push_box(&self, value: Box<T>) -> Result<(), Box<T>> {
        unsafe {
            self.push_ptr(NonNull::new_unchecked(Box::into_raw(value)))
                .map_err(|p| Box::from_raw(p.as_ptr()))
        }
    }
    /// Returns unique ownership of the oldest allocation.
    #[inline]
    pub fn pop(&self) -> Option<*mut T> {
        self.pop_ptr(self.capacity()).map(NonNull::as_ptr)
    }

    #[inline]
    fn pop_ptr(&self, cap: usize) -> Option<NonNull<T>> {
        if cap == 1 {
            let value = self.single();
            if value.load(Ordering::Relaxed).is_null() {
                return None;
            }
            return NonNull::new(value.swap(ptr::null_mut(), Ordering::Acquire));
        }
        self.ring(cap).pop()
    }
    #[inline]
    pub fn pop_box(&self) -> Option<Box<T>> {
        self.pop_ptr(self.capacity())
            .map(|p| unsafe { Box::from_raw(p.as_ptr()) })
    }
    #[inline]
    pub fn try_pop_weak(&self) -> Option<*mut T> {
        self.pop()
    }
    #[inline]
    pub fn capacity(&self) -> usize {
        self.header().cap
    }
    #[inline]
    pub fn is_empty_fast(&self) -> bool {
        let cap = self.capacity();
        if cap == 1 {
            return self.single().load(Ordering::Relaxed).is_null();
        }
        let ring = self.ring(cap);
        ring.indices.head.load(Ordering::Relaxed) == ring.indices.tail.load(Ordering::Relaxed)
    }
    /// Approximate size under contention, always bounded by capacity.
    #[inline]
    pub fn len_approx(&self) -> usize {
        let cap = self.capacity();
        if cap == 1 {
            return usize::from(!self.single().load(Ordering::Relaxed).is_null());
        }
        let ring = self.ring(cap);
        let head = ring.indices.head.load(Ordering::Relaxed);
        ring.indices
            .tail
            .load(Ordering::Relaxed)
            .wrapping_sub(head)
            .min(cap)
    }
    /// Lazily removes up to capacity entries; dropping the iterator preserves
    /// unconsumed entries and their ownership in the queue.
    #[inline]
    pub fn drain_all(&self) -> impl Iterator<Item = *mut T> + '_ {
        let cap = self.capacity();
        std::iter::from_fn(move || self.pop_ptr(cap).map(NonNull::as_ptr)).take(cap)
    }
    /// Eagerly removes up to capacity entries and transfers their ownership.
    pub fn drain_to_vec(&self) -> Vec<*mut T> {
        let cap = self.capacity();
        if cap == 1 {
            return self.pop().into_iter().collect();
        }
        self.ring(cap).drain_to_vec()
    }
}
impl<T> Default for AtomicBuffer<T> {
    fn default() -> Self {
        Self::new()
    }
}
impl<T> Clone for AtomicBuffer<T> {
    fn clone(&self) -> Self {
        crate::core::increment_ref_count(&self.header().ref_count);
        Self {
            inner: self.inner,
            owns: PhantomData,
        }
    }
}
impl<T> Drop for AtomicBuffer<T> {
    #[inline]
    fn drop(&mut self) {
        if self.header().ref_count.fetch_sub(1, Ordering::Release) == 1 {
            fence(Ordering::Acquire);
            // SAFETY: The last handle exclusively owns the original allocation.
            unsafe { self.drop_last() };
        }
    }
}

impl<T> AtomicBuffer<T> {
    #[inline(never)]
    unsafe fn drop_last(&mut self) {
        let cap = self.capacity();
        unsafe {
            if cap == 1 {
                drop(Box::from_raw(self.inner.cast::<Single<T>>().as_ptr()));
            } else {
                drop(Box::from_raw(Ring::<T>::from_header(self.inner, cap)));
            }
        }
    }
}
