use crate::atomic::AtomicBuffer;
use crate::core::coord::{Coord, Exclusive};
use crate::sync::Backoff;
use crossbeam_utils::CachePadded;
use std::alloc::{Layout, alloc, alloc_zeroed, dealloc, handle_alloc_error};
use std::cell::UnsafeCell;
use std::fmt;
use std::iter::FromIterator;
use std::mem::{self, MaybeUninit};
use std::ops::Range;
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering, fence};

const BLOCK_CAP: usize = 32;
const BLOCK_CAP_MASK: usize = BLOCK_CAP - 1;
const BLOCK_SHIFT: u32 = BLOCK_CAP.trailing_zeros();
const VALUES_PER_BLOCK: usize = BLOCK_CAP - 1;
const LARGE_VALUE_MIN_SIZE: usize = 1024;
const MAX_POOLED_BYTES: usize = 1024 * 1024;
const POP_BATCH_BLOCKS: usize = 8;

const INDEX_SHIFT: usize = 1;
const HAS_NEXT: usize = 1;

const WRITE: usize = 1;
const READ: usize = 2;

#[repr(C)]
struct Slot<T> {
    state: AtomicUsize,
    value: UnsafeCell<MaybeUninit<T>>,
}

impl<T> Slot<T> {
    #[inline(always)]
    unsafe fn wait_write_raw(state: *const AtomicUsize) {
        let backoff = Backoff::new();
        unsafe {
            while (*state).load(Ordering::Acquire) & WRITE == 0 {
                backoff.snooze();
            }
        }
    }

    // The caller owns this slot's head reservation and pins the block.
    #[inline(always)]
    unsafe fn take(&self) -> T {
        unsafe {
            Self::wait_write_raw(&self.state);
            self.take_written()
        }
    }
    // The caller owns the initialized value (and has observed its publication).
    #[inline(always)]
    unsafe fn take_written(&self) -> T {
        let value = unsafe { self.value.get().read().assume_init() };
        self.state.store(READ, Ordering::Relaxed);
        value
    }
}

impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        let state = self.state.get_mut();
        if *state & WRITE != 0 && *state & READ == 0 {
            *state = READ;
            unsafe {
                self.value.get_mut().assume_init_drop();
            }
        }
    }
}

#[repr(C)]
struct Block<T> {
    next: AtomicPtr<Block<T>>,
    counters: CachePadded<AtomicU64>,
    slots: [Slot<T>; BLOCK_CAP],
}

impl<T> Block<T> {
    const LAYOUT: Layout = Layout::new::<Self>();
    const LARGE_VALUES: bool = mem::size_of::<T>() >= LARGE_VALUE_MIN_SIZE;

    #[inline]
    fn new() -> *mut Self {
        let block = Self::reserve().cast();
        if Self::LARGE_VALUES {
            unsafe { Self::initialize_metadata(block) };
        }
        block
    }

    #[inline]
    fn reserve() -> *mut MaybeUninit<Self> {
        let block = unsafe {
            if Self::LARGE_VALUES {
                alloc(Self::LAYOUT)
            } else {
                alloc_zeroed(Self::LAYOUT)
            }
        };
        if block.is_null() {
            handle_alloc_error(Self::LAYOUT);
        }
        block.cast()
    }

    /// The block is uniquely owned and no slot owns a live value.
    unsafe fn initialize_metadata(block: *mut Self) {
        // Write through raw pointers so this also accepts a fresh, entirely
        // uninitialized allocation. The payloads remain MaybeUninit<T>.
        unsafe {
            (&raw mut (*block).next).write(AtomicPtr::new(ptr::null_mut()));
            (&raw mut (*block).counters).write(CachePadded::new(AtomicU64::new(0)));
            let slots = (&raw mut (*block).slots).cast::<Slot<T>>();
            for index in 0..BLOCK_CAP {
                (&raw mut (*slots.add(index)).state).write(AtomicUsize::new(0));
            }
        }
    }

    #[inline]
    unsafe fn reset(ptr: *mut Self) {
        unsafe {
            (*ptr).next.store(ptr::null_mut(), Ordering::Relaxed);
            (*ptr).counters.store(0, Ordering::Relaxed);
            let slots = &(*ptr).slots;
            for slot in slots.iter() {
                slot.state.store(0, Ordering::Relaxed);
            }
        }
    }

    #[inline(always)]
    fn wait_next(&self) -> *mut Self {
        let mut next = self.next.load(Ordering::Acquire);
        if !next.is_null() {
            return next;
        }
        let backoff = Backoff::new();
        loop {
            backoff.snooze();
            next = self.next.load(Ordering::Acquire);
            if !next.is_null() {
                return next;
            }
        }
    }

    #[inline(always)]
    fn get_next(&self) -> *mut Self {
        self.next.load(Ordering::Acquire)
    }

    /// No slot requires a destructor, or the block has no live values.
    #[inline]
    unsafe fn dealloc_empty(ptr: *mut Self) {
        unsafe {
            dealloc(ptr.cast(), Self::LAYOUT);
        }
    }
}

struct BlockArray<T> {
    entries: [CachePadded<BlockEntry<T>>; BLOCK_CAP],
}

struct BlockEntry<T> {
    tagged: AtomicUsize,
    ptr: AtomicPtr<Block<T>>,
}

impl<T> BlockArray<T> {
    fn new() -> Self {
        const INIT: CachePadded<BlockEntry<()>> = CachePadded::new(BlockEntry {
            tagged: AtomicUsize::new(usize::MAX),
            ptr: AtomicPtr::new(ptr::null_mut()),
        });
        unsafe {
            Self {
                entries: mem::transmute([INIT; BLOCK_CAP]),
            }
        }
    }

    #[inline(always)]
    fn get(&self, idx: usize) -> *mut Block<T> {
        let e = unsafe { self.entries.get_unchecked(idx & BLOCK_CAP_MASK) };
        if e.tagged.load(Ordering::Acquire) == idx {
            e.ptr.load(Ordering::Relaxed)
        } else {
            ptr::null_mut()
        }
    }

    #[inline(always)]
    fn set(&self, idx: usize, block: *mut Block<T>) {
        let e = unsafe { self.entries.get_unchecked(idx & BLOCK_CAP_MASK) };
        e.ptr.store(block, Ordering::Relaxed);
        e.tagged.store(idx, Ordering::Release);
    }

    #[inline(always)]
    fn clear(&self, idx: usize) {
        let e = unsafe { self.entries.get_unchecked(idx & BLOCK_CAP_MASK) };
        e.tagged.store(usize::MAX, Ordering::Release);
    }
}

#[repr(C, align(128))]
struct Position<T> {
    index: AtomicUsize,
    block: AtomicPtr<Block<T>>,
}

struct InnerVec<T> {
    head: CachePadded<Position<T>>,
    tail: CachePadded<Position<T>>,
    block_array: BlockArray<T>,
    // Large blocks in the pool may not have initialized metadata yet.
    free_list: AtomicBuffer<MaybeUninit<Block<T>>>,
    retired: AtomicPtr<Block<T>>,
    retired_count: AtomicUsize,
    ref_count: AtomicUsize,
    coord_lock: Coord,
}

#[repr(transparent)]
pub struct AtomicVec<T> {
    inner: *const InnerVec<T>,
}

unsafe impl<T: Send> Send for AtomicVec<T> {}
unsafe impl<T: Send> Sync for AtomicVec<T> {}

impl<T> AtomicVec<T> {
    #[inline]
    pub fn new() -> Self {
        let inner = InnerVec {
            head: CachePadded::new(Position {
                block: AtomicPtr::new(ptr::null_mut()),
                index: AtomicUsize::new(0),
            }),
            tail: CachePadded::new(Position {
                block: AtomicPtr::new(ptr::null_mut()),
                index: AtomicUsize::new(0),
            }),
            block_array: BlockArray::new(),
            free_list: AtomicBuffer::with_capacity(512),
            retired: AtomicPtr::new(ptr::null_mut()),
            retired_count: AtomicUsize::new(0),
            ref_count: AtomicUsize::new(1),
            coord_lock: Coord::new(),
        };

        let block = Block::<T>::new();
        inner.tail.block.store(block, Ordering::Relaxed);
        inner.head.block.store(block, Ordering::Relaxed);
        inner.block_array.set(0, block);

        Self {
            inner: Box::into_raw(Box::new(inner)),
        }
    }

    #[inline]
    pub fn with_capacity(cap: usize) -> Self {
        let vec = Self::new();
        let blocks_needed = cap.div_ceil(BLOCK_CAP).min(65);
        for _ in 1..blocks_needed {
            let block = Block::<T>::reserve();
            if unsafe { vec.inner().free_list.push(block) }.is_err() {
                unsafe { Block::<T>::dealloc_empty(block.cast()) };
            }
        }
        vec
    }

    pub fn init_with<F: FnMut() -> T>(cap: usize, mut init: F) -> Self {
        let vec = Self::with_capacity(cap);
        for _ in 0..cap {
            // The newly constructed queue has never been shared.
            unsafe { vec.push_exclusive(init()) };
        }
        vec
    }

    #[inline(always)]
    fn inner(&self) -> &InnerVec<T> {
        unsafe { &*self.inner }
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        let inner = self.inner();
        let head = inner.head.index.load(Ordering::Acquire) >> INDEX_SHIFT;
        let tail = inner.tail.index.load(Ordering::Acquire) >> INDEX_SHIFT;
        self.calc_len(head, tail)
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        let inner = self.inner();
        let head = inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
        let tail = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
        ((tail.wrapping_sub(head)) & !BLOCK_CAP_MASK) + BLOCK_CAP
    }

    /// Called only under exclusive coordination, after all pointer users leave.
    unsafe fn reclaim_retired(&self) {
        let inner = self.inner();
        let mut block = inner.retired.swap(ptr::null_mut(), Ordering::Relaxed);
        inner.retired_count.store(0, Ordering::Relaxed);
        let limit = (MAX_POOLED_BYTES / Block::<T>::LAYOUT.size()).min(inner.free_list.capacity());
        unsafe {
            while !block.is_null() {
                let next = (*block).next.load(Ordering::Relaxed);
                // No shared operations run during this grace period, so the
                // pool length is exact. Fully read blocks need no slot reset
                // or value drop when the bounded pool is already full.
                if inner.free_list.len_approx() >= limit {
                    Block::dealloc_empty(block);
                } else {
                    if !Block::<T>::LARGE_VALUES {
                        Block::reset(block);
                    }
                    if inner.free_list.push(block.cast()).is_err() {
                        Block::dealloc_empty(block);
                    }
                }
                block = next;
            }
        }
    }

    /// Retirement cannot recycle memory while any shared operation is active.
    unsafe fn retire(&self, block: *mut Block<T>) -> usize {
        let inner = self.inner();
        let mut next = inner.retired.load(Ordering::Relaxed);
        loop {
            unsafe {
                (*block).next.store(next, Ordering::Relaxed);
            }
            match inner.retired.compare_exchange_weak(
                next,
                block,
                Ordering::Release,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(current) => next = current,
            }
        }
        inner.retired_count.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn try_reclaim(&self) {
        let inner = self.inner();
        let count = inner.retired_count.load(Ordering::Relaxed);
        if count == 0 {
            return;
        }
        // Force a grace period at a bounded backlog, even under continuous load.
        let guard = if count >= 512 {
            Some(inner.coord_lock.exclusive())
        } else {
            inner.coord_lock.try_exclusive()
        };
        if let Some(_guard) = guard {
            unsafe {
                self.reclaim_retired();
            }
        }
    }

    #[inline]
    unsafe fn acquire_block(&self) -> *mut Block<T> {
        let pool = &self.inner().free_list;
        if !pool.is_empty_fast() {
            if let Some(block) = pool.pop() {
                let block = block.cast();
                if Block::<T>::LARGE_VALUES {
                    unsafe { Block::<T>::initialize_metadata(block) };
                }
                return block;
            }
        }
        Block::<T>::new()
    }

    #[inline]
    fn wait_exclusive(&self) -> Exclusive<'_> {
        self.inner().coord_lock.exclusive()
    }

    #[inline]
    pub fn push(&self, value: T) {
        let _coord = self.inner().coord_lock.shared();
        self.push_internal(value);
    }

    #[inline(always)]
    fn push_internal(&self, value: T) {
        unsafe {
            let inner = self.inner();

            let backoff = Backoff::new();
            let mut tail = inner.tail.index.load(Ordering::Acquire);
            let mut block = inner.tail.block.load(Ordering::Acquire);

            loop {
                let offset = (tail >> INDEX_SHIFT) & BLOCK_CAP_MASK;

                if offset == BLOCK_CAP - 1 {
                    backoff.snooze();
                    tail = inner.tail.index.load(Ordering::Acquire);
                    block = inner.tail.block.load(Ordering::Acquire);
                    continue;
                }

                let new_tail = tail + (1 << INDEX_SHIFT);

                match inner.tail.index.compare_exchange_weak(
                    tail,
                    new_tail,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        if offset + 1 == BLOCK_CAP - 1 {
                            Self::advance_tail(inner, block, new_tail, self.acquire_block());
                        }

                        let slot = (*block).slots.get_unchecked(offset);
                        slot.value.get().write(MaybeUninit::new(value));
                        slot.state.store(WRITE, Ordering::Release);
                        return;
                    }
                    Err(t) => {
                        tail = t;
                        block = inner.tail.block.load(Ordering::Acquire);
                        backoff.spin();
                    }
                }
            }
        }
    }

    // The caller owns the tail reservation at the end of this block.
    #[inline(always)]
    unsafe fn advance_tail(
        inner: &InnerVec<T>,
        block: *mut Block<T>,
        sentinel: usize,
        next: *mut Block<T>,
    ) {
        let next_index = sentinel.wrapping_add(1 << INDEX_SHIFT);
        let block_idx = (sentinel >> INDEX_SHIFT) >> BLOCK_SHIFT;

        unsafe { (*block).next.store(next, Ordering::Release) };
        inner.block_array.set(block_idx + 1, next);
        inner.tail.block.store(next, Ordering::Release);
        inner.tail.index.store(next_index, Ordering::Release);
    }

    // Requires exclusive coordination or a queue that has never been shared.
    #[inline]
    unsafe fn push_exclusive(&self, value: T) {
        let inner = self.inner();
        let tail = inner.tail.index.load(Ordering::Relaxed);
        let block = inner.tail.block.load(Ordering::Relaxed);
        let offset = (tail >> INDEX_SHIFT) & BLOCK_CAP_MASK;
        let new_tail = tail + (1 << INDEX_SHIFT);
        unsafe {
            let slot = (*block).slots.get_unchecked(offset);
            slot.value.get().write(MaybeUninit::new(value));
            slot.state.store(WRITE, Ordering::Release);
            if offset + 1 == VALUES_PER_BLOCK {
                Self::advance_tail(inner, block, new_tail, self.acquire_block());
            } else {
                inner.tail.index.store(new_tail, Ordering::Release);
            }
        }
    }

    #[inline]
    pub fn push_batch<I: IntoIterator<Item = T>>(&self, iter: I) {
        for value in iter {
            self.push(value);
        }
    }

    #[inline]
    pub fn pop(&self) -> Option<T> {
        let coord = self.inner().coord_lock.shared();
        let (result, reclaim) = self.pop_raw();
        drop(coord);
        if reclaim {
            self.try_reclaim();
        }
        result
    }

    #[inline]
    pub fn pop_batch(&self, count: usize) -> Vec<T> {
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let coord = self.inner().coord_lock.shared();
            let mut reclaim = false;
            let mut empty = false;
            for _ in 0..POP_BATCH_BLOCKS {
                if out.len() == count {
                    break;
                }
                match self.pop_chunk(count, &mut out) {
                    Some(retired) => reclaim |= retired,
                    None => {
                        empty = true;
                        break;
                    }
                }
            }
            drop(coord);
            if reclaim {
                self.try_reclaim();
            }
            if empty {
                break;
            }
        }
        out
    }

    pub fn drain(&self) -> Vec<T> {
        let len = self.len();
        self.pop_batch(len)
    }

    pub fn reset_with(&self, cap: usize, mut init: impl FnMut() -> T) -> usize {
        let _coord = self.wait_exclusive();

        let inner = self.inner();

        if mem::needs_drop::<T>() {
            // Commit each removal before dropping it. If a destructor panics,
            // the unvisited suffix must remain in the queue.
            let tail_index = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
            while inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT != tail_index {
                let (block, offset) = unsafe { self.exclusive_head() };
                let value = unsafe { (*block).slots[offset].take_written() };
                unsafe { self.advance_exclusive_head(block, offset, 1) };
                drop(value);
            }
        } else {
            // Without destructors the whole old chain can retire at once.
            let tail = inner.tail.block.load(Ordering::Relaxed);
            let mut block = inner.head.block.load(Ordering::Relaxed);
            while block != tail {
                unsafe {
                    let next = (*block).next.load(Ordering::Relaxed);
                    self.retire_exclusive(block);
                    block = next;
                }
            }
            inner.head.block.store(tail, Ordering::Relaxed);
            let tail_index = inner.tail.index.load(Ordering::Relaxed);
            inner.head.index.store(tail_index, Ordering::Relaxed);
        }

        unsafe {
            self.reclaim_retired();
        }

        let old_block = inner.head.block.load(Ordering::Relaxed);

        inner.head.index.store(0, Ordering::Relaxed);
        inner.tail.index.store(0, Ordering::Relaxed);

        for i in 0..BLOCK_CAP {
            inner.block_array.set(i, ptr::null_mut());
        }

        unsafe {
            if !old_block.is_null() {
                Block::reset(old_block);
                inner.tail.block.store(old_block, Ordering::Relaxed);
                inner.head.block.store(old_block, Ordering::Relaxed);
                inner.block_array.set(0, old_block);
            } else {
                let block = self.acquire_block();
                inner.tail.block.store(block, Ordering::Relaxed);
                inner.head.block.store(block, Ordering::Relaxed);
                inner.block_array.set(0, block);
            }
        }

        for _ in 0..cap {
            unsafe { self.push_exclusive(init()) };
        }

        cap
    }

    pub fn as_vec(&self) -> Vec<T> {
        let _coord = self.wait_exclusive();
        let len = self.len();
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            unsafe {
                let (block, offset) = self.exclusive_head();
                let count = (len - out.len()).min(VALUES_PER_BLOCK - offset);
                let slots = &(*block).slots;
                for slot in &slots[offset..offset + count] {
                    out.push(slot.take_written());
                }
                self.advance_exclusive_head(block, offset, count);
            }
        }
        unsafe {
            self.reclaim_retired();
        }
        out
    }
}

impl<T: PartialEq> AtomicVec<T> {
    pub fn index_of(&self, value: &T) -> Option<usize> {
        let _coord = self.wait_exclusive();
        let result = self.index_of_inner(value);
        result
    }

    fn index_of_inner(&self, value: &T) -> Option<usize> {
        // Exclusive coordination has waited for all reservations to finish.
        // The logical range from head to tail contains only initialized slots.
        unsafe {
            let inner = self.inner();
            let mut block = inner.head.block.load(Ordering::Relaxed);
            let head = inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
            let tail = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
            let mut remaining = self.calc_len(head, tail);
            let mut logical_idx = 0;
            let mut offset = head & BLOCK_CAP_MASK;

            while remaining != 0 {
                let count = remaining.min(VALUES_PER_BLOCK - offset);
                let slots = &(*block).slots;
                for (index, slot) in slots[offset..offset + count].iter().enumerate() {
                    if (*slot.value.get()).assume_init_ref() == value {
                        return Some(logical_idx + index);
                    }
                }
                remaining -= count;
                logical_idx += count;
                block = (*block).next.load(Ordering::Relaxed);
                offset = 0;
            }
            None
        }
    }

    #[inline]
    pub fn contains(&self, value: &T) -> bool {
        self.index_of(value).is_some()
    }
}

impl<T> AtomicVec<T> {
    pub fn find<F>(&self, predicate: F) -> Option<T>
    where
        F: Fn(&T) -> bool,
        T: Clone,
    {
        let _coord = self.wait_exclusive();
        let result = self.find_inner(predicate);
        result
    }

    fn find_inner<F>(&self, predicate: F) -> Option<T>
    where
        F: Fn(&T) -> bool,
        T: Clone,
    {
        unsafe {
            let inner = self.inner();
            let mut block = inner.head.block.load(Ordering::Acquire);
            let head = inner.head.index.load(Ordering::Acquire);
            let tail = inner.tail.index.load(Ordering::Acquire);

            let start_idx = head >> INDEX_SHIFT;
            let end_idx = tail >> INDEX_SHIFT;

            let mut block_start = start_idx & !BLOCK_CAP_MASK;
            let mut offset = start_idx & BLOCK_CAP_MASK;

            while block_start < end_idx && !block.is_null() {
                let block_end = ((block_start + BLOCK_CAP) - 1).min(end_idx);

                while (block_start + offset) < block_end && offset < BLOCK_CAP - 1 {
                    let slot = &(*block).slots[offset];
                    if slot.state.load(Ordering::Acquire) & WRITE != 0 {
                        let v = &*(*slot.value.get()).as_ptr();
                        if predicate(v) {
                            return Some(v.clone());
                        }
                    }
                    offset += 1;
                }

                block = (*block).next.load(Ordering::Acquire);
                block_start += BLOCK_CAP;
                offset = 0;
            }
            None
        }
    }

    pub fn for_each<F>(&self, f: F)
    where
        F: Fn(&T),
    {
        let _coord = self.wait_exclusive();
        self.for_each_inner(f);
    }

    fn for_each_inner<F>(&self, f: F)
    where
        F: Fn(&T),
    {
        unsafe {
            let inner = self.inner();
            let mut block = inner.head.block.load(Ordering::Acquire);
            let head = inner.head.index.load(Ordering::Acquire);
            let tail = inner.tail.index.load(Ordering::Acquire);

            let start_idx = head >> INDEX_SHIFT;
            let end_idx = tail >> INDEX_SHIFT;

            let mut block_start = start_idx & !BLOCK_CAP_MASK;
            let mut offset = start_idx & BLOCK_CAP_MASK;

            while block_start < end_idx && !block.is_null() {
                let block_end = ((block_start + BLOCK_CAP) - 1).min(end_idx);

                while (block_start + offset) < block_end && offset < BLOCK_CAP - 1 {
                    let slot = &(*block).slots[offset];
                    if slot.state.load(Ordering::Acquire) & WRITE != 0 {
                        let v = &*(*slot.value.get()).as_ptr();
                        f(v);
                    }
                    offset += 1;
                }

                block = (*block).next.load(Ordering::Acquire);
                block_start += BLOCK_CAP;
                offset = 0;
            }
        }
    }

    pub fn fold<B, F>(&self, init: B, f: F) -> B
    where
        F: Fn(B, &T) -> B,
    {
        let _coord = self.wait_exclusive();
        let result = self.fold_inner(init, f);
        result
    }

    fn fold_inner<B, F>(&self, init: B, f: F) -> B
    where
        F: Fn(B, &T) -> B,
    {
        unsafe {
            let inner = self.inner();
            let mut block = inner.head.block.load(Ordering::Acquire);
            let head = inner.head.index.load(Ordering::Acquire);
            let tail = inner.tail.index.load(Ordering::Acquire);

            let start_idx = head >> INDEX_SHIFT;
            let end_idx = tail >> INDEX_SHIFT;

            let mut acc = init;
            let mut block_start = start_idx & !BLOCK_CAP_MASK;
            let mut offset = start_idx & BLOCK_CAP_MASK;

            while block_start < end_idx && !block.is_null() {
                let block_end = ((block_start + BLOCK_CAP) - 1).min(end_idx);

                while (block_start + offset) < block_end && offset < BLOCK_CAP - 1 {
                    let slot = &(*block).slots[offset];
                    if slot.state.load(Ordering::Acquire) & WRITE != 0 {
                        let v = &*(*slot.value.get()).as_ptr();
                        acc = f(acc, v);
                    }
                    offset += 1;
                }

                block = (*block).next.load(Ordering::Acquire);
                block_start += BLOCK_CAP;
                offset = 0;
            }
            acc
        }
    }

    pub fn reduce<F>(&self, f: F) -> Option<T>
    where
        F: Fn(T, &T) -> T,
        T: Clone,
    {
        let _coord = self.wait_exclusive();
        let result = self.reduce_inner(f);
        result
    }

    fn reduce_inner<F>(&self, f: F) -> Option<T>
    where
        F: Fn(T, &T) -> T,
        T: Clone,
    {
        unsafe {
            let inner = self.inner();
            let mut block = inner.head.block.load(Ordering::Acquire);
            let head = inner.head.index.load(Ordering::Acquire);
            let tail = inner.tail.index.load(Ordering::Acquire);

            let start_idx = head >> INDEX_SHIFT;
            let end_idx = tail >> INDEX_SHIFT;

            if start_idx >= end_idx {
                return None;
            }

            let mut acc: Option<T> = None;
            let mut block_start = start_idx & !BLOCK_CAP_MASK;
            let mut offset = start_idx & BLOCK_CAP_MASK;

            while block_start < end_idx && !block.is_null() {
                let block_end = ((block_start + BLOCK_CAP) - 1).min(end_idx);

                while (block_start + offset) < block_end && offset < BLOCK_CAP - 1 {
                    let slot = &(*block).slots[offset];
                    if slot.state.load(Ordering::Acquire) & WRITE != 0 {
                        let v = &*(*slot.value.get()).as_ptr();
                        acc = Some(match acc {
                            None => v.clone(),
                            Some(a) => f(a, v),
                        });
                    }
                    offset += 1;
                }

                block = (*block).next.load(Ordering::Acquire);
                block_start += BLOCK_CAP;
                offset = 0;
            }
            acc
        }
    }

    pub fn get(&self, index: usize) -> Option<T>
    where
        T: Clone,
    {
        let _coord = self.wait_exclusive();
        let result = self.get_inner(index);
        result
    }

    fn get_inner(&self, index: usize) -> Option<T>
    where
        T: Clone,
    {
        unsafe {
            let inner = self.inner();
            let head = inner.head.index.load(Ordering::Acquire);
            let tail = inner.tail.index.load(Ordering::Acquire);

            let start_idx = head >> INDEX_SHIFT;
            let end_idx = tail >> INDEX_SHIFT;
            let len = self.calc_len(start_idx, end_idx);

            if index >= len {
                return None;
            }

            let logical = (start_idx & BLOCK_CAP_MASK) + index;
            let adjusted_block_idx = (start_idx >> BLOCK_SHIFT) + logical / (BLOCK_CAP - 1);
            let final_offset = logical % (BLOCK_CAP - 1);
            let block = self.get_block_at(adjusted_block_idx, start_idx >> BLOCK_SHIFT);
            if block.is_null() {
                return None;
            }

            let slot = &(*block).slots[final_offset];
            if slot.state.load(Ordering::Acquire) & WRITE != 0 {
                Some((*(*slot.value.get()).as_ptr()).clone())
            } else {
                None
            }
        }
    }

    fn calc_len(&self, start: usize, end: usize) -> usize {
        if end <= start {
            return 0;
        }
        let logical = |physical: usize| {
            (physical >> BLOCK_SHIFT) * (BLOCK_CAP - 1)
                + (physical & BLOCK_CAP_MASK).min(BLOCK_CAP - 1)
        };
        logical(end) - logical(start)
    }

    unsafe fn get_block_at(&self, target_block: usize, start_block: usize) -> *mut Block<T> {
        let inner = self.inner();

        let cached = inner.block_array.get(target_block);
        if !cached.is_null() {
            return cached;
        }

        let mut block = inner.head.block.load(Ordering::Acquire);
        let mut current_block = start_block;

        while current_block < target_block && !block.is_null() {
            block = unsafe { (*block).next.load(Ordering::Acquire) };
            current_block += 1;
        }
        block
    }

    pub fn swap(&self, i: usize, j: usize) -> bool {
        if i == j {
            return true;
        }
        let _coord = self.wait_exclusive();
        let result = self.swap_inner(i, j);
        result
    }

    fn swap_inner(&self, i: usize, j: usize) -> bool {
        unsafe {
            let inner = self.inner();
            let head = inner.head.index.load(Ordering::Acquire);
            let tail = inner.tail.index.load(Ordering::Acquire);
            let start_idx = head >> INDEX_SHIFT;
            let end_idx = tail >> INDEX_SHIFT;
            let len = self.calc_len(start_idx, end_idx);

            if i >= len || j >= len {
                return false;
            }

            let (ptr_i, ptr_j) = (
                self.get_slot_ptr(i, start_idx),
                self.get_slot_ptr(j, start_idx),
            );

            if ptr_i.is_null() || ptr_j.is_null() {
                return false;
            }

            ptr::swap((*ptr_i).value.get(), (*ptr_j).value.get());
            true
        }
    }

    unsafe fn get_slot_ptr(&self, index: usize, start_idx: usize) -> *mut Slot<T> {
        let logical = (start_idx & BLOCK_CAP_MASK) + index;
        let target_block = (start_idx >> BLOCK_SHIFT) + logical / (BLOCK_CAP - 1);
        let offset = logical % (BLOCK_CAP - 1);
        let block = unsafe { self.get_block_at(target_block, start_idx >> BLOCK_SHIFT) };
        if block.is_null() {
            return ptr::null_mut();
        }

        unsafe { (*block).slots.as_mut_ptr().add(offset) }
    }

    pub fn remove(&self, index: usize) -> Option<T> {
        let _coord = self.wait_exclusive();
        let result = self.remove_inner(index);
        result
    }

    fn remove_inner(&self, index: usize) -> Option<T> {
        if index >= self.len() {
            return None;
        }

        let (front, reclaim) = self.pop_raw();
        let mut removed = front?;
        let (mut block, mut offset) = unsafe { self.exclusive_head() };

        // Carry the old front through the initialized prefix. The exclusive
        // guard keeps indices and blocks stable while values are moved.
        for _ in 0..index {
            unsafe {
                let slot = &(*block).slots[offset];
                ptr::swap(&mut removed, slot.value.get().cast::<T>());
                offset += 1;
                if offset == VALUES_PER_BLOCK {
                    block = (*block).next.load(Ordering::Relaxed);
                    offset = 0;
                }
            }
        }
        if reclaim {
            unsafe { self.reclaim_retired() };
        }
        Some(removed)
    }

    pub fn reverse(&self) {
        let _coord = self.wait_exclusive();
        self.reverse_inner();
    }

    fn reverse_inner(&self) {
        let len = self.len();
        if len < 2 {
            return;
        }

        let inner = self.inner();
        let head = inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
        let start = head & BLOCK_CAP_MASK;
        let end = start + len - 1;
        let block_count = end / VALUES_PER_BLOCK + 1;
        let first = inner.head.block.load(Ordering::Relaxed);

        if block_count == 1 {
            for offset in 0..len / 2 {
                // SAFETY: Both offsets are initialized, under exclusive access.
                unsafe { Self::swap_values(first, start + offset, first, end - offset) };
            }
            return;
        }

        let mut blocks = Vec::with_capacity(block_count);
        let mut block = first;
        for _ in 0..block_count {
            blocks.push(block);
            // SAFETY: Each block in the live range is linked under the guard.
            block = unsafe { (*block).next.load(Ordering::Relaxed) };
        }
        for offset in 0..len / 2 {
            let left = start + offset;
            let right = end - offset;
            // SAFETY: The logical indices address initialized slots, skipping
            // the sentinel at the end of each physical block.
            unsafe {
                Self::swap_values(
                    blocks[left / VALUES_PER_BLOCK],
                    left % VALUES_PER_BLOCK,
                    blocks[right / VALUES_PER_BLOCK],
                    right % VALUES_PER_BLOCK,
                );
            }
        }
    }

    unsafe fn swap_values(left: *mut Block<T>, i: usize, right: *mut Block<T>, j: usize) {
        unsafe {
            ptr::swap((*left).slots[i].value.get(), (*right).slots[j].value.get());
        }
    }

    // These helpers require exclusive coordination and a nonempty queue.
    #[inline]
    unsafe fn exclusive_head(&self) -> (*mut Block<T>, usize) {
        let inner = self.inner();
        let head = inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
        (
            inner.head.block.load(Ordering::Relaxed),
            head & BLOCK_CAP_MASK,
        )
    }

    #[inline]
    unsafe fn advance_exclusive_head(&self, block: *mut Block<T>, offset: usize, count: usize) {
        let inner = self.inner();
        let head = inner.head.index.load(Ordering::Relaxed);
        let mut next = (head & !HAS_NEXT).wrapping_add(count << INDEX_SHIFT);
        if offset + count == VALUES_PER_BLOCK {
            inner.head.block.store(
                unsafe { (*block).next.load(Ordering::Relaxed) },
                Ordering::Relaxed,
            );
            next = next.wrapping_add(1 << INDEX_SHIFT);
            unsafe { self.retire_exclusive(block) };
        } else {
            // Every earlier read completed before we acquired exclusivity.
            // Shared consumers must count this prefix when retiring the block.
            unsafe {
                (*block)
                    .counters
                    .store((offset + count) as u64, Ordering::Relaxed);
            }
        }
        inner.head.index.store(next, Ordering::Relaxed);
    }

    // No shared reservation can touch either chain under exclusive coordination.
    unsafe fn retire_exclusive(&self, block: *mut Block<T>) {
        let inner = self.inner();
        let previous = inner.retired.load(Ordering::Relaxed);
        unsafe { (*block).next.store(previous, Ordering::Relaxed) };
        inner.retired.store(block, Ordering::Relaxed);
        let count = inner.retired_count.load(Ordering::Relaxed);
        inner.retired_count.store(count + 1, Ordering::Relaxed);
    }

    #[inline(always)]
    fn pop_raw(&self) -> (Option<T>, bool) {
        let Some((block, slots)) = self.reserve_head::<false>(1) else {
            return (None, false);
        };
        // Coordination stays pinned until the reservation is complete.
        unsafe {
            let value = (*block).slots.get_unchecked(slots.start).take();
            (Some(value), self.finish_head(block, 1))
        }
    }

    // The caller holds coordination and has reserved capacity in out for limit.
    #[inline]
    fn pop_chunk(&self, limit: usize, out: &mut Vec<T>) -> Option<bool> {
        let (block, slots) = self.reserve_head::<true>(limit - out.len())?;
        let count = slots.len();
        unsafe {
            for offset in slots {
                out.push((*block).slots.get_unchecked(offset).take());
            }
            Some(self.finish_head(block, count))
        }
    }

    // Claims a nonempty range wholly inside one block. The caller pins blocks
    // until it has consumed the range and accounted for every slot.
    #[inline(always)]
    fn reserve_head<const BATCH: bool>(
        &self,
        limit: usize,
    ) -> Option<(*mut Block<T>, Range<usize>)> {
        let inner = self.inner();
        let backoff = Backoff::new();
        let mut head = inner.head.index.load(Ordering::Acquire);
        let mut block = inner.head.block.load(Ordering::Acquire);

        loop {
            let head_idx = head >> INDEX_SHIFT;
            let offset = head_idx & BLOCK_CAP_MASK;

            if offset == VALUES_PER_BLOCK || block.is_null() {
                backoff.snooze();
                head = inner.head.index.load(Ordering::Acquire);
                block = inner.head.block.load(Ordering::Acquire);
                continue;
            }

            let mut count = if BATCH {
                limit.min(VALUES_PER_BLOCK - offset)
            } else {
                1
            };
            let mut new_head = head + (count << INDEX_SHIFT);
            if new_head & HAS_NEXT == 0 {
                fence(Ordering::SeqCst);
                let tail_idx = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;

                if head_idx == tail_idx {
                    return None;
                }
                if BATCH {
                    count = count.min(tail_idx.saturating_sub(head_idx));
                    if count == 0 {
                        return None;
                    }
                    new_head = head + (count << INDEX_SHIFT);
                }
                if (head_idx >> BLOCK_SHIFT) != (tail_idx >> BLOCK_SHIFT) {
                    new_head |= HAS_NEXT;
                }
            }

            let end = offset + count;
            match inner.head.index.compare_exchange_weak(
                head,
                new_head,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    if end == VALUES_PER_BLOCK {
                        // This reservation is the only one that reaches the
                        // sentinel, so it owns the transition to the next block.
                        unsafe {
                            let next = (*block).wait_next();
                            let mut next_index =
                                (new_head & !HAS_NEXT).wrapping_add(1 << INDEX_SHIFT);

                            if !(*next).get_next().is_null() {
                                next_index |= HAS_NEXT;
                            }

                            inner.head.block.store(next, Ordering::Release);
                            inner.head.index.store(next_index, Ordering::Release);
                        }
                    }
                    return Some((block, offset..end));
                }
                Err(h) => {
                    head = h;
                    block = inner.head.block.load(Ordering::Acquire);
                    backoff.spin();
                }
            }
        }
    }

    // Only the last completed reservation retires the block. The AcqRel
    // counter orders each group's slot reads before that retirement.
    #[inline(always)]
    unsafe fn finish_head(&self, block: *mut Block<T>, count: usize) -> bool {
        let read_count = unsafe { (*block).counters.fetch_add(count as u64, Ordering::AcqRel) };
        if read_count + count as u64 == VALUES_PER_BLOCK as u64 {
            let retired = unsafe { self.retire(block) };
            retired >= 64 && retired % 64 == 0
        } else {
            false
        }
    }
}

impl<T> Clone for AtomicVec<T> {
    fn clone(&self) -> Self {
        crate::core::increment_ref_count(&self.inner().ref_count);
        Self { inner: self.inner }
    }
}

struct LiveBlocks<T>(*mut Block<T>);

impl<T> LiveBlocks<T> {
    fn drop_remaining(&mut self) {
        while !self.0.is_null() {
            let block = self.0;
            // Transfer ownership of the suffix before running a destructor.
            self.0 = unsafe { (*block).next.load(Ordering::Relaxed) };
            unsafe {
                if mem::needs_drop::<T>() {
                    drop(Box::from_raw(block));
                } else {
                    Block::dealloc_empty(block);
                }
            }
        }
    }
}

impl<T> Drop for LiveBlocks<T> {
    fn drop(&mut self) {
        self.drop_remaining();
    }
}

impl<T> Drop for AtomicVec<T> {
    fn drop(&mut self) {
        let inner = unsafe { &*self.inner };

        if inner.ref_count.fetch_sub(1, Ordering::Release) != 1 {
            return;
        }
        fence(Ordering::Acquire);

        if inner.free_list.is_empty_fast() {
            // The last handle owns both chains. Avoid allocating a temporary
            // vector of block owners when there are no pooled blocks to stage.
            unsafe {
                let mut live = LiveBlocks(inner.head.block.load(Ordering::Relaxed));
                let mut retired = inner.retired.load(Ordering::Relaxed);
                while !retired.is_null() {
                    let next = (*retired).next.load(Ordering::Relaxed);
                    Block::dealloc_empty(retired);
                    retired = next;
                }
                drop(Box::from_raw(self.inner.cast_mut()));
                live.drop_remaining();
            }
            return;
        }

        unsafe {
            let mut owned = Vec::new();
            let mut block = inner.head.block.load(Ordering::Relaxed);
            while !block.is_null() {
                let next = (*block).next.load(Ordering::Relaxed);
                owned.push(Box::from_raw(block));
                block = next;
            }
            for block in inner.free_list.drain_all() {
                let block = block.cast::<Block<T>>();
                if Block::<T>::LARGE_VALUES {
                    Block::dealloc_empty(block);
                } else {
                    owned.push(Box::from_raw(block));
                }
            }
            let mut block = inner.retired.load(Ordering::Relaxed);
            while !block.is_null() {
                let next = (*block).next.load(Ordering::Relaxed);
                if Block::<T>::LARGE_VALUES {
                    Block::dealloc_empty(block);
                } else {
                    owned.push(Box::from_raw(block));
                }
                block = next;
            }
            drop(Box::from_raw(self.inner.cast_mut()));
            drop(owned);
        }
    }
}

impl<T> FromIterator<T> for AtomicVec<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let vec = Self::new();
        for value in iter {
            // Iteration may unwind, but only the initialized prefix owns values.
            unsafe { vec.push_exclusive(value) };
        }
        vec
    }
}

impl<T> Default for AtomicVec<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: fmt::Debug> fmt::Debug for AtomicVec<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AtomicVec")
            .field("len", &self.len())
            .field("capacity", &self.capacity())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_pop_retires_a_block_after_an_exclusive_prefix_read() {
        let queue = AtomicVec::new();
        queue.push(0);
        assert_eq!(queue.as_vec(), [0]);

        queue.push_batch(1..VALUES_PER_BLOCK);
        assert!(queue.drain().into_iter().eq(1..VALUES_PER_BLOCK));
        assert_eq!(queue.inner().retired_count.load(Ordering::Relaxed), 1);
        queue.push(VALUES_PER_BLOCK);
        assert_eq!(queue.pop(), Some(VALUES_PER_BLOCK));
    }

    #[test]
    fn final_drop_releases_later_blocks_after_a_destructor_panics() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        struct Counted<'a> {
            drops: &'a AtomicUsize,
            panic: bool,
        }

        impl Drop for Counted<'_> {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::Relaxed);
                assert!(!self.panic, "intentional destructor panic");
            }
        }

        for reserve in [false, true] {
            let drops = [const { AtomicUsize::new(0) }; VALUES_PER_BLOCK * 2 + 3];
            let queue = if reserve {
                AtomicVec::with_capacity(BLOCK_CAP * 5)
            } else {
                AtomicVec::new()
            };
            queue.push_batch(drops.iter().enumerate().map(|(index, drops)| Counted {
                drops,
                panic: index == VALUES_PER_BLOCK,
            }));
            drop(queue.pop_batch(VALUES_PER_BLOCK));
            assert_eq!(queue.inner().free_list.is_empty_fast(), !reserve);
            assert!(catch_unwind(AssertUnwindSafe(|| drop(queue))).is_err());
            assert!(drops.iter().all(|count| count.load(Ordering::Relaxed) == 1));
        }
    }

    #[test]
    fn reset_drops_values_when_the_physical_index_has_wrapped() {
        struct Counted<'a>(&'a AtomicUsize);
        impl Drop for Counted<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let drops = AtomicUsize::new(0);
        let queue = AtomicVec::init_with(BLOCK_CAP, || Counted(&drops));
        let inner = queue.inner();
        // Keep the two blocks and their offsets, but place the head in the
        // last physical block and the tail in the first one after wrap.
        inner.head.index.store(
            usize::MAX & !((BLOCK_CAP << INDEX_SHIFT) - 1),
            Ordering::Relaxed,
        );
        inner.tail.index.store(1 << INDEX_SHIFT, Ordering::Relaxed);

        queue.reset_with(0, || unreachable!());
        assert_eq!(drops.load(Ordering::Relaxed), BLOCK_CAP);
        assert!(queue.is_empty());
    }
}
