use crate::core::backoff::Backoff;
use std::alloc::{Layout, alloc_zeroed, handle_alloc_error};
use std::iter::Chain;
use std::marker::PhantomData;
use std::mem::{MaybeUninit, size_of};
use std::num::NonZeroUsize;
use std::ptr::{self, NonNull};
use std::slice::IterMut;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering, fence};

struct QueuedValues<'a, T>(Chain<IterMut<'a, AtomicPtr<T>>, IterMut<'a, AtomicPtr<T>>>);

impl<T> QueuedValues<'_, T> {
    fn drop_remaining(&mut self) {
        for slot in self.0.by_ref() {
            // SAFETY: The final handle exclusively owns every queued Box.
            unsafe { drop(Box::from_raw(*slot.get_mut())) };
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
    slots: [AtomicPtr<T>],
}

impl<T> Ring<T> {
    const BUSY: usize = 1;

    fn allocate(header: Header) -> NonNull<Header> {
        let cap = header.cap;
        let slots = Layout::array::<AtomicPtr<T>>(cap).expect("capacity is too large");
        let (layout, _) = Layout::new::<RingHeader>()
            .extend(slots)
            .expect("capacity is too large");
        let layout = layout.pad_to_align();
        // SAFETY: This is the nonzero layout of the repr(C) Ring with `cap`
        // slots. Zero initializes every atomic pointer to null.
        unsafe {
            let allocation = alloc_zeroed(layout);
            let Some(inner) = NonNull::new(allocation.cast::<Header>()) else {
                handle_alloc_error(layout);
            };
            let indices = allocation.cast::<RingHeader>();
            (&raw mut (*indices).header).write(header);
            (&raw mut (*indices).head).write(AtomicUsize::new(0));
            (&raw mut (*indices).tail).write(AtomicUsize::new(0));
            inner
        }
    }

    // The slice length supplies the metadata for Ring's trailing slots.
    fn from_header(inner: NonNull<Header>, cap: usize) -> *mut Self {
        ptr::slice_from_raw_parts_mut(inner.cast::<AtomicPtr<T>>().as_ptr(), cap) as *mut Self
    }

    #[inline(always)]
    fn slot(&self, pos: usize) -> &AtomicPtr<T> {
        // The low bit is reserved for the cursor lock.
        unsafe {
            self.slots
                .get_unchecked((pos >> 1) & (self.slots.len() - 1))
        }
    }

    #[inline]
    fn push(&self, value: NonNull<T>) -> Result<(), NonNull<T>> {
        self.transfer::<true>(value.as_ptr())
            .ok_or(value)
            .map(|_| ())
    }

    #[inline]
    fn pop(&self) -> Option<NonNull<T>> {
        self.transfer::<false>(ptr::null_mut())
    }

    #[inline(always)]
    fn transfer<const PUSH: bool>(&self, value: *mut T) -> Option<NonNull<T>> {
        let cursor = if PUSH {
            &self.indices.tail
        } else {
            &self.indices.head
        };
        let pos = cursor.load(Ordering::Relaxed);
        match self.try_transfer::<PUSH>(cursor, pos, value) {
            Ok(result) => result,
            Err(observed) => self.transfer_slow::<PUSH>(cursor, observed, value),
        }
    }

    #[inline(always)]
    fn try_transfer<const PUSH: bool>(
        &self,
        cursor: &AtomicUsize,
        pos: usize,
        value: *mut T,
    ) -> Result<Option<NonNull<T>>, usize> {
        if pos & Self::BUSY != 0 {
            return Err(pos);
        }
        cursor.compare_exchange_weak(
            pos,
            pos | Self::BUSY,
            Ordering::Acquire,
            Ordering::Relaxed,
        )?;
        // Inspect the slot after acquiring the cursor. Even if the cursor
        // wrapped while this thread was paused, the observed pointer is live.
        let slot = self.slot(pos);
        let queued = slot.load(if PUSH {
            Ordering::Relaxed
        } else {
            Ordering::Acquire
        });
        if queued.is_null() != PUSH {
            cursor.store(pos, Ordering::Release);
            return Ok(None);
        }
        // Publication transfers the Box to a consumer's acquire load. Clearing
        // the atomic slot only communicates availability to the next producer.
        slot.store(
            value,
            if PUSH {
                Ordering::Release
            } else {
                Ordering::Relaxed
            },
        );
        cursor.store(pos.wrapping_add(2), Ordering::Release);
        Ok(NonNull::new(if PUSH { value } else { queued }))
    }

    #[cold]
    fn transfer_slow<const PUSH: bool>(
        &self,
        cursor: &AtomicUsize,
        mut pos: usize,
        value: *mut T,
    ) -> Option<NonNull<T>> {
        let backoff = Backoff::short();
        loop {
            if pos & Self::BUSY != 0 {
                backoff.snooze();
                pos = cursor.load(Ordering::Relaxed);
                continue;
            }
            match self.try_transfer::<PUSH>(cursor, pos, value) {
                Ok(result) => return result,
                Err(observed) => {
                    if observed == pos {
                        backoff.spin();
                    }
                    pos = observed;
                }
            }
        }
    }

    #[inline]
    fn len_approx(&self) -> usize {
        let head = self.indices.head.load(Ordering::Relaxed) & !Self::BUSY;
        let tail = self.indices.tail.load(Ordering::Relaxed) & !Self::BUSY;
        (tail.wrapping_sub(head) >> 1).min(self.slots.len())
    }

    #[inline]
    fn pop_with_hint(&self, pos: &mut usize) -> Option<NonNull<T>> {
        let head = &self.indices.head;
        if head
            .compare_exchange_weak(
                *pos,
                *pos | Self::BUSY,
                Ordering::Acquire,
                Ordering::Relaxed,
            )
            .is_err()
        {
            let value = self.pop();
            *pos = head.load(Ordering::Relaxed) & !Self::BUSY;
            return value;
        }

        let slot = self.slot(*pos);
        let value = NonNull::new(slot.load(Ordering::Acquire));
        if value.is_some() {
            slot.store(ptr::null_mut(), Ordering::Release);
            *pos = pos.wrapping_add(2);
        }
        head.store(*pos, Ordering::Release);
        value
    }

    fn drain_to_vec(&self) -> Vec<*mut T> {
        const MAX_BATCH: usize = 32;
        let cap = self.slots.len();
        let mut values = Vec::with_capacity(self.len_approx());
        while values.len() < cap {
            let head = &self.indices.head;
            let mut pos = head.load(Ordering::Relaxed);
            let limit = (cap - values.len())
                .min(values.capacity() - values.len())
                .min(MAX_BATCH);
            if limit == 0
                || pos & Self::BUSY != 0
                || head
                    .compare_exchange_weak(
                        pos,
                        pos | Self::BUSY,
                        Ordering::Acquire,
                        Ordering::Relaxed,
                    )
                    .is_err()
            {
                let Some(value) = self.pop() else { break };
                values.push(value.as_ptr());
                continue;
            }
            let before = values.len();
            for _ in 0..limit {
                let slot = self.slot(pos);
                let value = slot.load(Ordering::Acquire);
                if value.is_null() {
                    break;
                }
                slot.store(ptr::null_mut(), Ordering::Release);
                pos = pos.wrapping_add(2);
                // `limit` bounds the batch by available vector storage.
                values.push(value);
            }
            head.store(pos, Ordering::Release);
            if values.len() == before {
                break;
            }
        }
        values
    }
}

impl<T> Drop for Ring<T> {
    fn drop(&mut self) {
        // No cursor can be locked after the last owning handle releases.
        let head = *self.indices.head.get_mut();
        let count = self.indices.tail.get_mut().wrapping_sub(head) >> 1;
        if count == 0 {
            return;
        }
        let cap = self.slots.len();
        let start = (head >> 1) & (cap - 1);
        let upper_len = count.min(cap - start);
        let (lower, upper) = self.slots.split_at_mut(start);
        let occupied = lower[..count - upper_len]
            .iter_mut()
            .chain(upper[..upper_len].iter_mut());
        // Advance before dropping each value so unwinding still frees the rest.
        QueuedValues(occupied).drop_remaining();
    }
}

#[cfg(test)]
mod ring_tests {
    use super::{AtomicBuffer, Ordering};

    #[test]
    fn transfers_cross_the_cursor_boundary_in_fifo_order() {
        let queue = AtomicBuffer::with_capacity(4);
        let ring = queue.ring();
        let start = usize::MAX - 7;
        ring.indices.head.store(start, Ordering::Relaxed);
        ring.indices.tail.store(start, Ordering::Relaxed);

        for value in 0..4 {
            queue.push_box(Box::new(value)).unwrap();
        }
        assert_eq!(queue.len_approx(), 4);
        assert_eq!(*queue.push_box(Box::new(4)).unwrap_err(), 4);
        assert_eq!(*queue.pop_box().unwrap(), 0);
        queue.push_box(Box::new(4)).unwrap();
        let values: Vec<_> = queue
            .drain_to_vec()
            .into_iter()
            .map(|ptr| {
                // The drain transferred each remaining allocation to this test.
                *unsafe { Box::from_raw(ptr) }
            })
            .collect();
        assert_eq!(values, [1, 2, 3, 4]);
        assert!(queue.is_empty_fast());
        assert!(queue.pop_box().is_none());
    }
}

/// Bounded MPMC queue owning transferred allocations. Producers and consumers
/// advance independent cursors and transfer ownership through atomic pointers.
/// A stalled cursor owner can delay other operations.
#[repr(transparent)]
pub struct AtomicBuffer<T> {
    inner: NonNull<Header>,
    owns: PhantomData<*const Ring<T>>,
}
const SINGLE_TAG: usize = 1;
const _: () = assert!(align_of::<Header>() > SINGLE_TAG);
// Only the owning handle returned by pop can access a published value.
// Atomic slot pointers synchronize producer/consumer handoffs in the ring.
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
            .cast::<Header>()
            .map_addr(|addr| NonZeroUsize::new(addr.get() | SINGLE_TAG).unwrap())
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
        unsafe { self.untagged().as_ref() }
    }

    #[inline(always)]
    fn is_single(&self) -> bool {
        self.inner.addr().get() & SINGLE_TAG != 0
    }

    #[inline(always)]
    fn untagged(&self) -> NonNull<Header> {
        self.inner.map_addr(|addr| {
            // SAFETY: Removing the tag recovers the original non-null allocation.
            unsafe { NonZeroUsize::new_unchecked(addr.get() & !SINGLE_TAG) }
        })
    }

    #[inline]
    fn single(&self) -> &AtomicPtr<T> {
        debug_assert!(self.is_single());
        // SAFETY: Capacity one uses a repr(C) Single with Header at offset zero.
        unsafe { &(*self.inner.as_ptr().byte_sub(SINGLE_TAG).cast::<Single<T>>()).value }
    }

    #[inline]
    fn ring(&self) -> &Ring<T> {
        debug_assert!(!self.is_single());
        let cap = unsafe { self.inner.as_ref().cap };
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
        if self.is_single() {
            let slot = self.single();
            // Full retries only need a load. Another producer can claim the
            // slot after an empty observation, so still CAS before publishing.
            if !slot.load(Ordering::Relaxed).is_null() {
                return Err(value);
            }
            return slot
                .compare_exchange(
                    ptr::null_mut(),
                    value.as_ptr(),
                    Ordering::Release,
                    Ordering::Relaxed,
                )
                .map(|_| ())
                .map_err(|_| value);
        }
        self.ring().push(value)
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
        self.pop_ptr().map(NonNull::as_ptr)
    }

    #[inline]
    fn pop_ptr(&self) -> Option<NonNull<T>> {
        if self.is_single() {
            return self.pop_single();
        }
        self.ring().pop()
    }

    #[inline]
    fn pop_single(&self) -> Option<NonNull<T>> {
        let value = self.single();
        if value.load(Ordering::Relaxed).is_null() {
            return None;
        }
        NonNull::new(value.swap(ptr::null_mut(), Ordering::Acquire))
    }
    #[inline]
    pub fn pop_box(&self) -> Option<Box<T>> {
        self.pop_ptr().map(|p| unsafe { Box::from_raw(p.as_ptr()) })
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
        if self.is_single() {
            return self.single().load(Ordering::Relaxed).is_null();
        }
        // Isolate the cursor loads from capacity and slot metadata.
        let indices = unsafe { self.inner.cast::<RingHeader>().as_ref() };
        indices.head.load(Ordering::Relaxed) == indices.tail.load(Ordering::Relaxed)
    }
    /// Approximate size under contention, always bounded by capacity.
    #[inline]
    pub fn len_approx(&self) -> usize {
        if self.is_single() {
            return usize::from(!self.single().load(Ordering::Relaxed).is_null());
        }
        self.ring().len_approx()
    }
    /// Lazily removes up to capacity entries; dropping the iterator preserves
    /// unconsumed entries and their ownership in the queue.
    #[inline]
    pub fn drain_all(&self) -> impl Iterator<Item = *mut T> + '_ {
        let ring = (!self.is_single()).then(|| self.ring());
        let mut pos = ring.map_or(0, |ring| {
            ring.indices.head.load(Ordering::Relaxed) & !Ring::<T>::BUSY
        });
        std::iter::from_fn(move || {
            let value = match ring {
                Some(ring) => ring.pop_with_hint(&mut pos),
                None => self.pop_single(),
            };
            value.map(NonNull::as_ptr)
        })
        .take(self.capacity())
    }
    /// Eagerly removes up to capacity entries and transfers their ownership.
    pub fn drain_to_vec(&self) -> Vec<*mut T> {
        if self.is_single() {
            return self.pop().into_iter().collect();
        }
        self.ring().drain_to_vec()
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
        unsafe {
            if self.is_single() {
                drop(Box::from_raw(self.untagged().cast::<Single<T>>().as_ptr()));
            } else {
                drop(Box::from_raw(Ring::<T>::from_header(
                    self.inner,
                    self.capacity(),
                )));
            }
        }
    }
}
