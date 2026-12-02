use super::{BLOCK_CAP, BLOCK_CAP_MASK, VALUES_PER_BLOCK};
use crate::core::{
    is_builtin_scalar,
    serial::{MAX_SHORT_BYTES, ScopedSerialMutex},
};
use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::{Cell, UnsafeCell};
use std::collections::VecDeque;
use std::mem::{needs_drop, size_of};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicUsize, Ordering};

struct HeaderAllocation {
    ptr: NonNull<u8>,
    layout: Layout,
}

impl Drop for HeaderAllocation {
    fn drop(&mut self) {
        unsafe { dealloc(self.ptr.as_ptr(), self.layout) };
    }
}

thread_local! {
    // A thread can reuse one empty header after all values and their backing
    // allocation have been released. The cache never holds a live deque.
    static DENSE_HEADER: Cell<Option<HeaderAllocation>> = const { Cell::new(None) };
}

pub(super) struct DenseVec<T> {
    pub(super) ref_count: AtomicUsize,
    queue: UnsafeCell<VecDeque<T>>,
    lock: ScopedSerialMutex,
    head: AtomicUsize,
    tail: AtomicUsize,
}

struct ResetPrefix<'a, T> {
    queue: &'a mut VecDeque<T>,
    tail: &'a AtomicUsize,
    start: usize,
}

impl<T> Drop for ResetPrefix<'_, T> {
    fn drop(&mut self) {
        let initialized = self.tail.load(Ordering::Relaxed).wrapping_sub(self.start);
        self.queue.truncate(initialized);
    }
}

struct ResetGroup<'a, T> {
    slots: &'a mut [T; 4],
    values: [Option<T>; 4],
}

impl<T> ResetGroup<'_, T> {
    #[inline(always)]
    fn commit(&mut self) {
        let values = self.values.each_mut().map(|value| value.take().unwrap());
        #[cfg(target_arch = "x86_64")]
        if size_of::<T>() == size_of::<u64>() && is_builtin_scalar::<T>() {
            use std::arch::x86_64::{__m128i, _mm_set_epi64x, _mm_storeu_si128};

            // Eight-byte primitive scalars carry no references or padding.
            // Group stores to the exclusively borrowed contiguous slots.
            let [a, b, c, d] =
                values.map(|value| unsafe { (&raw const value).cast::<i64>().read_unaligned() });
            let destination = self.slots.as_mut_ptr().cast::<__m128i>();
            unsafe {
                _mm_storeu_si128(destination, _mm_set_epi64x(b, a));
                _mm_storeu_si128(destination.add(1), _mm_set_epi64x(d, c));
            }
            return;
        }
        *self.slots = values;
    }
}

impl<T> Drop for ResetGroup<'_, T> {
    #[inline]
    fn drop(&mut self) {
        for (slot, value) in self.slots.iter_mut().zip(&mut self.values) {
            if let Some(value) = value.take() {
                *slot = value;
            }
        }
    }
}

impl<T> DenseVec<T> {
    pub(super) fn allocate(queue: VecDeque<T>) -> *mut Self {
        let layout = Layout::new::<Self>();
        let cached = DENSE_HEADER.try_with(Cell::take).ok().flatten();
        let allocation = cached
            .filter(|entry| entry.layout == layout)
            .unwrap_or_else(|| {
                let ptr = NonNull::new(unsafe { alloc(layout) })
                    .unwrap_or_else(|| handle_alloc_error(layout));
                HeaderAllocation { ptr, layout }
            });
        let ptr = allocation.ptr.cast::<Self>().as_ptr();
        let tail = queue.len();
        let value = Self {
            ref_count: AtomicUsize::new(1),
            queue: UnsafeCell::new(queue),
            lock: ScopedSerialMutex::new(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(tail),
        };
        unsafe { ptr.write(value) };
        std::mem::forget(allocation);
        ptr
    }

    /// The final handle has released its reference count.
    pub(super) unsafe fn release(ptr: *mut Self) {
        let allocation = HeaderAllocation {
            // The owning handle always points at a live header.
            ptr: unsafe { NonNull::new_unchecked(ptr.cast()) },
            layout: Layout::new::<Self>(),
        };
        unsafe { ptr.drop_in_place() };
        // On unwind or after TLS destruction the allocation drops normally.
        let _ = DENSE_HEADER.try_with(move |slot| {
            // Leave an occupied cache entry in place. The Cell belongs to
            // this thread and the read ends before its contents can change.
            if unsafe { (*slot.as_ptr()).is_none() } {
                slot.set(Some(allocation));
            }
        });
    }

    #[inline]
    fn advance_cursor(cursor: &AtomicUsize, count: usize) {
        let position = cursor.load(Ordering::Relaxed);
        cursor.store(position.wrapping_add(count), Ordering::Release);
    }

    #[inline]
    fn span(&self) -> (usize, usize) {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        let length = tail.wrapping_sub(head);
        (
            head,
            if length <= isize::MAX as usize {
                length
            } else {
                0
            },
        )
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.span().1
    }

    #[inline]
    pub(super) fn capacity(&self) -> usize {
        let (head, length) = self.span();
        let sentinels = (head % VALUES_PER_BLOCK + length) / VALUES_PER_BLOCK;
        ((length + sentinels) & !BLOCK_CAP_MASK) + BLOCK_CAP
    }

    #[inline]
    pub(super) fn with<R>(&self, f: impl FnOnce(&mut VecDeque<T>) -> R) -> R {
        let _hold = self.lock.write_guard();
        // The owner-tracked exclusive hold rejects recursive access.
        f(unsafe { &mut *self.queue.get() })
    }

    #[inline]
    fn with_short<R>(&self, f: impl FnOnce(&mut VecDeque<T>) -> R) -> R {
        self.lock.with_retrying_short_write(|| {
            // Callers only move bounded values or operate on queue metadata.
            f(unsafe { &mut *self.queue.get() })
        })
    }

    #[inline]
    pub(super) fn push(&self, value: T) {
        self.lock.with_short_write_or(
            value,
            |value| {
                let queue = unsafe { &mut *self.queue.get() };
                if size_of::<T>() > MAX_SHORT_BYTES || queue.len() == queue.capacity() {
                    return Err(value);
                }
                queue.push_back(value);
                Self::advance_cursor(&self.tail, 1);
                Ok(())
            },
            |value| {
                let queue = unsafe { &mut *self.queue.get() };
                queue.push_back(value);
                Self::advance_cursor(&self.tail, 1);
            },
        );
    }

    #[inline]
    pub(super) fn pop(&self) -> Option<T> {
        let pop = |queue: &mut VecDeque<T>| {
            let value = queue.pop_front()?;
            Self::advance_cursor(&self.head, 1);
            Some(value)
        };
        if size_of::<T>() <= MAX_SHORT_BYTES {
            self.with_short(pop)
        } else {
            self.with(pop)
        }
    }

    #[inline(always)]
    pub(super) fn pop_batch(&self, limit: usize) -> Vec<T> {
        let pop = |queue: &mut VecDeque<T>| {
            if !needs_drop::<T>()
                && limit.saturating_mul(size_of::<T>()) <= MAX_SHORT_BYTES
                && limit < queue.len()
            {
                let (front, _) = queue.as_slices();
                if front.len() >= limit {
                    let mut values = Vec::<T>::with_capacity(limit);
                    // The initialized prefix is contiguous. Discard its
                    // old slots after copying without running destructors.
                    unsafe {
                        ptr::copy_nonoverlapping(front.as_ptr(), values.as_mut_ptr(), limit);
                    }
                    drop(queue.drain(..limit));
                    unsafe { values.set_len(limit) };
                    Self::advance_cursor(&self.head, limit);
                    return values;
                }
            }
            let count = limit.min(queue.len());
            if count == 0 {
                return Vec::new();
            }
            let values = if count == queue.len() && queue.capacity() / 2 <= count {
                std::mem::take(queue).into()
            } else if !needs_drop::<T>() {
                Self::move_prefix(queue, count)
            } else {
                queue.drain(..count).collect()
            };
            Self::advance_cursor(&self.head, count);
            values
        };
        if limit.saturating_mul(size_of::<T>()) <= MAX_SHORT_BYTES * 8 {
            self.with_short(pop)
        } else {
            self.with(pop)
        }
    }

    #[inline]
    fn move_prefix(queue: &mut VecDeque<T>, count: usize) -> Vec<T> {
        let mut values = Vec::<T>::with_capacity(count);
        let (front, back) = queue.as_slices();
        let first = count.min(front.len());
        // The two slices contain the live prefix, and the destination is fresh
        // storage. Discarding the source prefix has no destructor side effects.
        unsafe {
            ptr::copy_nonoverlapping(front.as_ptr(), values.as_mut_ptr(), first);
            if first != count {
                ptr::copy_nonoverlapping(
                    back.as_ptr(),
                    values.as_mut_ptr().add(first),
                    count - first,
                );
            }
        }
        drop(queue.drain(..count));
        unsafe { values.set_len(count) };
        values
    }

    pub(super) fn index_of(&self, value: &T) -> Option<usize>
    where
        T: PartialEq,
    {
        let scan = |queue: &VecDeque<T>| {
            #[cfg(target_arch = "x86_64")]
            if size_of::<T>() == size_of::<u64>()
                && is_builtin_scalar::<T>()
                && typeid::of::<T>() != std::any::TypeId::of::<f64>()
            {
                let (first, second) = queue.as_slices();
                return unsafe { Self::find_integer(first, value) }.or_else(|| {
                    unsafe { Self::find_integer(second, value) }.map(|i| first.len() + i)
                });
            }
            queue.iter().position(|slot| slot == value)
        };
        if is_builtin_scalar::<T>() {
            return self.lock.with_short_write_or(
                (),
                |()| {
                    let queue = unsafe { &*self.queue.get() };
                    if queue.len() <= 4096 / size_of::<T>().max(1) {
                        Ok(scan(queue))
                    } else {
                        Err(())
                    }
                },
                |()| scan(unsafe { &*self.queue.get() }),
            );
        }
        self.with(|queue| scan(queue))
    }

    // The caller checked that T is an eight-byte primitive integer.
    #[cfg(target_arch = "x86_64")]
    #[inline]
    unsafe fn find_integer(slots: &[T], value: &T) -> Option<usize>
    where
        T: PartialEq,
    {
        use std::arch::x86_64::{
            __m128i, _mm_castsi128_ps, _mm_cmpeq_epi32, _mm_loadu_si128, _mm_movemask_ps,
            _mm_set1_epi64x,
        };

        let needle = unsafe { ptr::from_ref(value).cast::<i64>().read_unaligned() };
        let needle = unsafe { _mm_set1_epi64x(needle) };
        let (groups, remainder) = slots.as_chunks::<4>();
        for (index, group) in groups.iter().enumerate() {
            let start = group.as_ptr().cast::<__m128i>();
            let halves = unsafe {
                let first = _mm_cmpeq_epi32(_mm_loadu_si128(start), needle);
                let second = _mm_cmpeq_epi32(_mm_loadu_si128(start.add(1)), needle);
                _mm_movemask_ps(_mm_castsi128_ps(first))
                    | (_mm_movemask_ps(_mm_castsi128_ps(second)) << 4)
            };
            // A 64-bit integer matches only when both of its halves match.
            let matches = halves & (halves >> 1) & 0b0101_0101;
            if matches != 0 {
                return Some(index * 4 + matches.trailing_zeros() as usize / 2);
            }
        }
        remainder
            .iter()
            .position(|slot| slot == value)
            .map(|i| groups.len() * 4 + i)
    }

    #[inline]
    pub(super) fn get(&self, index: usize) -> Option<T>
    where
        T: Clone,
    {
        if is_builtin_scalar::<T>() {
            self.with_short(|queue| queue.get(index).cloned())
        } else {
            self.with(|queue| queue.get(index).cloned())
        }
    }

    #[inline]
    pub(super) fn swap(&self, i: usize, j: usize) -> bool {
        let swap = |queue: &mut VecDeque<T>| {
            if i.max(j) >= queue.len() {
                return false;
            }
            queue.swap(i, j);
            true
        };
        if size_of::<T>() <= MAX_SHORT_BYTES {
            self.with_short(swap)
        } else {
            self.with(swap)
        }
    }

    #[inline(always)]
    pub(super) fn remove(&self, index: usize) -> Option<T> {
        let remove = |queue: &mut VecDeque<T>| {
            let head = self.head.load(Ordering::Relaxed);
            let value = Self::remove_value(queue, index)?;
            self.head.store(head.wrapping_add(1), Ordering::Release);
            Some(value)
        };
        if index < 4096 / size_of::<T>().max(1) {
            return self.with_short(remove);
        }
        self.lock.with_short_write_or(
            (),
            |()| {
                let queue = unsafe { &mut *self.queue.get() };
                if index >= queue.len() {
                    return Ok(None);
                }
                let shifted = index.min(queue.len() - index - 1);
                if (shifted + 1).saturating_mul(size_of::<T>()) > 4096 {
                    Err(())
                } else {
                    Ok(remove(queue))
                }
            },
            |()| remove(unsafe { &mut *self.queue.get() }),
        )
    }

    #[inline]
    fn remove_value(queue: &mut VecDeque<T>, index: usize) -> Option<T> {
        if is_builtin_scalar::<T>() {
            let len = queue.len();
            if index >= len {
                return None;
            }
            if index >= len / 2 {
                let (front, back) = queue.as_mut_slices();
                if back.is_empty() {
                    let at = unsafe { front.as_mut_ptr().add(index) };
                    // Packed scalar storage can shift the suffix in place.
                    let value = unsafe {
                        let value = at.read();
                        ptr::copy(at.add(1), at, len - index - 1);
                        value
                    };
                    queue.truncate(len - 1);
                    return Some(value);
                }
            }
        }
        queue.remove(index)
    }

    #[inline(always)]
    pub(super) fn reset_with(&self, count: usize, mut init: impl FnMut() -> T) -> usize {
        self.with(|queue| {
            if !needs_drop::<T>() && queue.len() == count {
                let start = self.tail.load(Ordering::Relaxed);
                self.head.store(start, Ordering::Release);
                // The old values need no destruction. Keep their slots in
                // place and trim the unvisited suffix if initialization panics.
                let prefix = ResetPrefix {
                    queue,
                    tail: &self.tail,
                    start,
                };
                let (first, second) = prefix.queue.as_mut_slices();
                let mut progress = start;
                let mut next = || {
                    let value = init();
                    progress = progress.wrapping_add(1);
                    self.tail.store(progress, Ordering::Release);
                    value
                };
                for slice in [first, second] {
                    let (groups, remainder) = slice.as_chunks_mut::<4>();
                    for slots in groups {
                        // A callback can see the logical prefix. The lock
                        // excludes payload access while these writes are pending.
                        let mut group = ResetGroup {
                            slots,
                            values: [const { None }; 4],
                        };
                        group.values[0] = Some(next());
                        group.values[1] = Some(next());
                        group.values[2] = Some(next());
                        group.values[3] = Some(next());
                        group.commit();
                    }
                    for slot in remainder {
                        *slot = next();
                    }
                }
                std::mem::forget(prefix);
            } else {
                self.reset_resize(queue, count, init);
            }
        });
        count
    }

    #[cold]
    fn reset_resize(&self, queue: &mut VecDeque<T>, count: usize, mut init: impl FnMut() -> T) {
        if needs_drop::<T>() {
            while let Some(value) = queue.pop_front() {
                Self::advance_cursor(&self.head, 1);
                drop(value);
            }
        } else {
            queue.clear();
            self.head
                .store(self.tail.load(Ordering::Relaxed), Ordering::Release);
        }
        let mut tail = self.tail.load(Ordering::Relaxed);
        queue.extend(
            std::iter::repeat_with(|| {
                // The initializer can observe the completed prefix.
                // VecDeque commits that same prefix on unwind.
                self.tail.store(tail, Ordering::Release);
                let value = init();
                tail = tail.wrapping_add(1);
                value
            })
            .take(count),
        );
        self.tail.store(tail, Ordering::Release);
    }

    pub(super) fn take_all(&self) -> Vec<T> {
        self.pop_batch(usize::MAX)
    }

    #[inline]
    pub(super) fn reverse(&self) {
        self.lock.with_short_write_or(
            (),
            |()| {
                let values = unsafe { &mut *self.queue.get() };
                if values.len() > 4096 / size_of::<T>().max(1) {
                    return Err(());
                }
                values.make_contiguous().reverse();
                Ok(())
            },
            |()| {
                let values = unsafe { &mut *self.queue.get() };
                values.make_contiguous().reverse();
            },
        );
    }

    #[inline]
    pub(super) fn for_each(&self, f: impl Fn(&T)) {
        self.with(|values| {
            let (first, second) = values.as_slices();
            for values in [first, second] {
                let (chunks, tail) = values.as_chunks::<4>();
                for [a, b, c, d] in chunks {
                    f(a);
                    f(b);
                    f(c);
                    f(d);
                }
                tail.iter().for_each(&f);
            }
        });
    }

    #[inline]
    pub(super) fn fold<B>(&self, init: B, f: impl Fn(B, &T) -> B) -> B {
        self.with(|values| {
            let (first, second) = values.as_slices();
            if second.is_empty() {
                return first.iter().fold(init, f);
            }
            let result = first.iter().fold(init, &f);
            second.iter().fold(result, f)
        })
    }
}
