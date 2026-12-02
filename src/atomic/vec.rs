use crate::core::coord::{Coord, Exclusive};
use crate::sync::Backoff;
use crossbeam_utils::CachePadded;
use std::alloc::{Layout, alloc, alloc_zeroed, dealloc, handle_alloc_error};
use std::cell::UnsafeCell;
use std::collections::VecDeque;
use std::fmt;
use std::iter::FromIterator;
use std::marker::PhantomData;
use std::mem::{self, MaybeUninit};
use std::ops::Range;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering, fence};
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};

mod dense;
mod ring;
use dense::DenseVec;
use ring::Ring;

const BLOCK_CAP: usize = 32;
const BLOCK_CAP_MASK: usize = BLOCK_CAP - 1;
const BLOCK_SHIFT: u32 = BLOCK_CAP.trailing_zeros();
const VALUES_PER_BLOCK: usize = BLOCK_CAP - 1;
const LARGE_VALUE_MIN_SIZE: usize = 1024;
const MAX_POOLED_BYTES: usize = 1024 * 1024;
const FREE_LIST_CAPACITY: usize = 512;
const GROWTH_BLOCKS: usize = 8;
const POP_BATCH_BLOCKS: usize = 8;
const SERIAL_IDLE: usize = 0;
const SERIAL_ACTIVE: usize = 1;
const CONCURRENT: usize = 2;

const INDEX_SHIFT: usize = 1;
const HAS_NEXT: usize = 1;
const POSITION_MASK: usize = usize::MAX >> INDEX_SHIFT;
const BLOCK_INDEX_MASK: usize = POSITION_MASK >> BLOCK_SHIFT;

#[inline]
fn forward_distance(start: usize, end: usize) -> usize {
    let distance = end.wrapping_sub(start) & POSITION_MASK;
    // Even for a zero-sized payload, slot metadata makes a live span this
    // large impossible. Independent counter loads can see a stale endpoint.
    if distance > POSITION_MASK / 2 {
        0
    } else {
        distance
    }
}

#[repr(C)]
struct Block<T> {
    next: AtomicPtr<Block<T>>,
    element: PhantomData<T>,
}

#[repr(C)]
// Keep spans over half the position ring outside the address space on 32-bit.
#[cfg_attr(target_pointer_width = "32", repr(align(128)))]
struct DenseBlock<T> {
    header: Block<T>,
    growth: Option<NonNull<GrowthAllocation<T>>>,
    ready: [AtomicBool; VALUES_PER_BLOCK],
    values: UnsafeCell<[MaybeUninit<T>; VALUES_PER_BLOCK]>,
}

#[repr(C)]
struct LargeBlock<T> {
    header: Block<T>,
    values: LargeValues<T>,
}

// Only real values need storage. Align the payload independently of the
// header so values with a stride divisible by 64 occupy separate lines on
// machines with 64-byte cache lines.
#[repr(C, align(64))]
struct LargeValues<T>(UnsafeCell<[MaybeUninit<T>; VALUES_PER_BLOCK]>);

impl<T> Block<T> {
    const LARGE_VALUES: bool = mem::size_of::<T>() >= LARGE_VALUE_MIN_SIZE;
    const LAYOUT: Layout = if Self::LARGE_VALUES {
        Layout::new::<LargeBlock<T>>()
    } else {
        Layout::new::<DenseBlock<T>>()
    };

    // Keep the projection raw. Producers and consumers can access disjoint
    // offsets in the same array at the same time. Both layouts place the
    // header first and the raw pointer retains the whole block's provenance.
    #[inline(always)]
    unsafe fn value(block: *mut Self, offset: usize) -> *mut T {
        unsafe {
            if Self::LARGE_VALUES {
                let block = block.cast::<LargeBlock<T>>();
                UnsafeCell::raw_get(&raw const (*block).values.0)
                    .cast::<T>()
                    .add(offset)
            } else {
                let block = block.cast::<DenseBlock<T>>();
                UnsafeCell::raw_get(&raw const (*block).values)
                    .cast::<T>()
                    .add(offset)
            }
        }
    }

    #[inline(always)]
    unsafe fn write(block: *mut Self, offset: usize, value: T) {
        unsafe {
            Self::value(block, offset).write(value);
            if !Self::LARGE_VALUES {
                (*block.cast::<DenseBlock<T>>())
                    .ready
                    .get_unchecked(offset)
                    .store(true, Ordering::Release);
            }
        }
    }

    #[inline(always)]
    unsafe fn is_ready(block: *mut Self, offset: usize) -> bool {
        debug_assert!(!Self::LARGE_VALUES);
        unsafe {
            (*block.cast::<DenseBlock<T>>())
                .ready
                .get_unchecked(offset)
                .load(Ordering::Acquire)
        }
    }

    #[cold]
    unsafe fn wait_write(block: *mut Self, offset: usize) {
        let backoff = Backoff::new();
        while !unsafe { Self::is_ready(block, offset) } {
            backoff.snooze();
        }
    }

    #[inline(always)]
    unsafe fn wait_slot(block: *mut Self, offset: usize) {
        if !unsafe { Self::is_ready(block, offset) } {
            unsafe { Self::wait_write(block, offset) };
        }
    }

    // The caller owns this head reservation and pins the block.
    #[inline(always)]
    unsafe fn take(block: *mut Self, offset: usize) -> T {
        unsafe {
            Self::wait_slot(block, offset);
            Self::value(block, offset).read()
        }
    }

    // The caller owns the span and has reserved output capacity for it.
    #[inline]
    unsafe fn take_span<const SHARED: bool>(
        block: *mut Self,
        span: Range<usize>,
        out: &mut Vec<T>,
    ) {
        unsafe {
            if SHARED {
                for offset in span.clone() {
                    Self::wait_slot(block, offset);
                }
            }
            let len = out.len();
            let dest = out.as_mut_ptr().add(len);
            ptr::copy_nonoverlapping(Self::value(block, span.start), dest, span.len());
            out.set_len(len + span.len());
        }
    }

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
            if !Self::LARGE_VALUES {
                let dense = block.cast::<DenseBlock<T>>();
                (&raw mut (*dense).ready).write(std::array::from_fn(|_| AtomicBool::new(false)));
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
            if !Self::LARGE_VALUES
                && let Some(growth) = Self::growth_allocation(ptr)
            {
                GrowthAllocation::release(growth, 1);
                return;
            }
            dealloc(ptr.cast(), Self::LAYOUT);
        }
    }

    #[inline]
    unsafe fn growth_allocation(ptr: *mut Self) -> Option<NonNull<GrowthAllocation<T>>> {
        debug_assert!(!Self::LARGE_VALUES);
        unsafe { (*ptr.cast::<DenseBlock<T>>()).growth }
    }

    // Inline and reserved slabs have their ownership recorded separately.
    unsafe fn initialize_unowned_dense(ptr: *mut Self) {
        unsafe {
            (&raw mut (*ptr.cast::<DenseBlock<T>>()).growth).write(None);
            Self::initialize_metadata(ptr);
        }
    }
}

struct BlockArray<T> {
    entries: [BlockEntry<T>; BLOCK_CAP],
}

struct BlockEntry<T> {
    tagged: AtomicUsize,
    ptr: AtomicPtr<Block<T>>,
}

impl<T> BlockArray<T> {
    fn new() -> Self {
        Self {
            entries: std::array::from_fn(|_| BlockEntry {
                tagged: AtomicUsize::new(0),
                ptr: AtomicPtr::new(ptr::null_mut()),
            }),
        }
    }

    #[inline(always)]
    fn get(&self, idx: usize) -> *mut Block<T> {
        let e = unsafe { self.entries.get_unchecked(idx & BLOCK_CAP_MASK) };
        // Index tags are offset by one. Zero is an empty cache entry.
        if e.tagged.load(Ordering::Acquire) == idx + 1 {
            e.ptr.load(Ordering::Relaxed)
        } else {
            ptr::null_mut()
        }
    }

    #[inline(always)]
    fn set(&self, idx: usize, block: *mut Block<T>) {
        let e = unsafe { self.entries.get_unchecked(idx & BLOCK_CAP_MASK) };
        e.ptr.store(block, Ordering::Relaxed);
        e.tagged.store(idx + 1, Ordering::Release);
    }

    #[cfg(test)]
    #[inline(always)]
    fn clear(&self, idx: usize) {
        let e = unsafe { self.entries.get_unchecked(idx & BLOCK_CAP_MASK) };
        e.tagged.store(0, Ordering::Release);
    }
}

#[repr(C, align(128))]
struct Position<T> {
    index: AtomicUsize,
    block: AtomicPtr<Block<T>>,
    spare: AtomicPtr<Block<T>>,
    large_gate: CursorMutex,
}

// Readers sample the published tail without taking the tail lock. Separate
// these words within the cursor's existing padding on 64-byte cache lines.
#[repr(align(64))]
struct CursorMutex(Mutex<()>);

// Owns vacant allocations. Large reserves may have uninitialized metadata.
struct FreeBlocks<T> {
    blocks: Vec<*mut MaybeUninit<Block<T>>>,
    inline: [*mut Block<T>; 2],
    slab: Option<ReserveSlab<T>>,
    growth: Option<GrowthSlab<T>>,
}

struct GrowthAllocation<T> {
    remaining: AtomicUsize,
    blocks: [MaybeUninit<DenseBlock<T>>; GROWTH_BLOCKS],
}

impl<T> GrowthAllocation<T> {
    unsafe fn release(allocation: NonNull<Self>, count: usize) {
        // Counts include the unissued suffix and every issued block.
        let remaining = unsafe { &*(&raw const (*allocation.as_ptr()).remaining) };
        if remaining.fetch_sub(count, Ordering::Release) == count {
            fence(Ordering::Acquire);
            unsafe { dealloc(allocation.as_ptr().cast(), Layout::new::<Self>()) };
        }
    }
}

struct GrowthSlab<T> {
    allocation: NonNull<GrowthAllocation<T>>,
    next: *mut DenseBlock<T>,
    unissued: usize,
}

impl<T> GrowthSlab<T> {
    #[cold]
    fn new() -> Self {
        let layout = Layout::new::<GrowthAllocation<T>>();
        let allocation =
            NonNull::new(unsafe { alloc_zeroed(layout).cast::<GrowthAllocation<T>>() })
                .unwrap_or_else(|| handle_alloc_error(layout));
        let next = unsafe { (&raw mut (*allocation.as_ptr()).blocks).cast::<DenseBlock<T>>() };
        unsafe {
            (&raw mut (*allocation.as_ptr()).remaining).write(AtomicUsize::new(GROWTH_BLOCKS));
            // All blocks are still private. Set their slab owner before
            // handing any of them to a tail rollover.
            for index in 0..GROWTH_BLOCKS {
                (&raw mut (*next.add(index)).growth).write(Some(allocation));
            }
        }
        Self {
            allocation,
            next,
            unissued: GROWTH_BLOCKS,
        }
    }

    fn take(&mut self) -> Option<*mut Block<T>> {
        if self.unissued == 0 {
            return None;
        }
        let block = self.next;
        // The last advance lands one past the slab's final block.
        self.next = unsafe { block.add(1) };
        self.unissued -= 1;
        Some(block.cast())
    }
}

impl<T> Drop for GrowthSlab<T> {
    fn drop(&mut self) {
        if self.unissued != 0 {
            unsafe { GrowthAllocation::release(self.allocation, self.unissued) };
        }
    }
}

struct ReserveSlab<T> {
    base: NonNull<DenseBlock<T>>,
    capacity: usize,
    next: usize,
}

impl<T> ReserveSlab<T> {
    fn new(capacity: usize) -> Self {
        let layout = Layout::array::<DenseBlock<T>>(capacity).unwrap();
        let base = NonNull::new(unsafe { alloc(layout).cast() })
            .unwrap_or_else(|| handle_alloc_error(layout));
        Self {
            base,
            capacity,
            next: 0,
        }
    }

    fn contains(&self, block: *mut Block<T>) -> bool {
        block.addr().wrapping_sub(self.base.as_ptr().addr())
            < self.capacity * size_of::<DenseBlock<T>>()
    }

    fn take(&mut self) -> Option<*mut Block<T>> {
        if self.next == self.capacity {
            return None;
        }
        let block = unsafe { self.base.as_ptr().add(self.next).cast::<Block<T>>() };
        self.next += 1;
        unsafe { Block::initialize_unowned_dense(block) };
        Some(block)
    }
}

impl<T> Drop for ReserveSlab<T> {
    fn drop(&mut self) {
        let layout = Layout::array::<DenseBlock<T>>(self.capacity).unwrap();
        unsafe { dealloc(self.base.as_ptr().cast(), layout) };
    }
}

impl<T> FreeBlocks<T> {
    fn reserve(&mut self, count: usize) {
        let slab_count = if Block::<T>::LARGE_VALUES {
            0
        } else {
            count.min(MAX_POOLED_BYTES / Block::<T>::LAYOUT.size())
        };
        if slab_count != 0 {
            debug_assert!(self.slab.is_none());
            self.slab = Some(ReserveSlab::new(slab_count));
        }
        if slab_count == count {
            return;
        }
        // Since the slab is released as a unit, keep larger reservations
        // individually reclaimable where they exceed the retained budget.
        let separate = count - slab_count;
        self.blocks.reserve_exact(separate);
        for _ in 0..separate {
            self.blocks.push(Block::<T>::reserve());
        }
    }

    fn owns(&self, block: *mut Block<T>) -> bool {
        self.inline.contains(&block) || self.slab.as_ref().is_some_and(|slab| slab.contains(block))
    }
}

impl<T> Drop for FreeBlocks<T> {
    fn drop(&mut self) {
        for &block in &self.blocks {
            if !self.owns(block.cast()) {
                unsafe { Block::dealloc_empty(block.cast::<Block<T>>()) };
            }
        }
    }
}

struct InnerVec<T> {
    head: CachePadded<Position<T>>,
    tail: CachePadded<Position<T>>,
    block_array: BlockArray<T>,
    // Access belongs to the tail rollover owner during shared operations.
    // Reclamation and all other pool access require exclusive ownership.
    free_list: UnsafeCell<FreeBlocks<T>>,
    retired: AtomicPtr<Block<T>>,
    retired_count: AtomicUsize,
    admission: AtomicUsize,
    coord_lock: Coord,
    embedded_handle: MaybeUninit<VecHandle<T>>,
}

struct VecHandle<T> {
    ref_count: AtomicUsize,
    active: AtomicPtr<()>,
    storage: OnceLock<Storage<T>>,
}

enum Storage<T> {
    Segmented(*mut InnerVec<T>),
    Ring(Box<Ring<T>>),
}

enum Active<'a, T> {
    Segmented(&'a InnerVec<T>),
    Ring(&'a Ring<T>, bool),
    Dense(&'a DenseVec<T>),
}

const RING_TAG: usize = 1;
const SINGLE_RING_TAG: usize = 3;
// Used on segmented pointers where RING_TAG is clear.
const CONCURRENT_SEGMENT_TAG: usize = 2;
// Dense storage is tagged on AtomicVec's owning pointer, independently of
// the active storage tag carried by a lazy or segmented VecHandle.
const DENSE_HANDLE_TAG: usize = 1;
// The storage allocations are aligned, leaving these addresses for
// the unpublished states without a null check on the segmented fast path.
const NO_STORAGE: *mut () = ptr::without_provenance_mut(RING_TAG);
const INITIALIZING_STORAGE: *mut () = ptr::without_provenance_mut(3);

#[inline]
fn tagged_ring<T>(ring: &Ring<T>, tag: usize) -> *mut () {
    ptr::from_ref(ring)
        .cast_mut()
        .cast::<()>()
        .map_addr(|addr| addr | tag)
}

impl<T> VecHandle<T> {
    #[inline(always)]
    fn active(&self) -> Option<Active<'_, T>> {
        self.decode(self.active.load(Ordering::Acquire))
    }

    #[inline(always)]
    fn decode(&self, ptr: *mut ()) -> Option<Active<'_, T>> {
        // Both backends and any promotion destination live with this handle.
        if ptr.addr() & RING_TAG == 0 {
            let ptr = ptr.map_addr(|address| address & !CONCURRENT_SEGMENT_TAG);
            Some(Active::Segmented(unsafe { &*ptr.cast::<InnerVec<T>>() }))
        } else if ptr.addr() <= INITIALIZING_STORAGE.addr() {
            None
        } else {
            let single = ptr.addr() & SINGLE_RING_TAG == SINGLE_RING_TAG;
            let ptr = ptr
                .map_addr(|addr| addr & !SINGLE_RING_TAG)
                .cast::<Ring<T>>();
            Some(Active::Ring(unsafe { &*ptr }, single))
        }
    }

    #[cold]
    fn initialize(&self, init: impl FnOnce() -> Storage<T>) -> Active<'_, T> {
        struct ResetOnUnwind<'a>(&'a AtomicPtr<()>);

        impl Drop for ResetOnUnwind<'_> {
            fn drop(&mut self) {
                self.0.store(NO_STORAGE, Ordering::Release);
            }
        }

        // A single caller initializes storage. Waiters spin briefly before
        // yielding so a short allocation does not require parking a thread.
        let mut backoff = None;
        loop {
            if let Some(active) = self.active() {
                return active;
            }
            if self.active.load(Ordering::Relaxed) == NO_STORAGE
                && self
                    .active
                    .compare_exchange(
                        NO_STORAGE,
                        INITIALIZING_STORAGE,
                        Ordering::Acquire,
                        Ordering::Relaxed,
                    )
                    .is_ok()
            {
                let reset = ResetOnUnwind(&self.active);
                let active = match self.storage.get_or_init(init) {
                    Storage::Segmented(inner) => Active::Segmented(unsafe { &**inner }),
                    Storage::Ring(ring) => Active::Ring(ring, true),
                };
                let ptr = match active {
                    Active::Segmented(inner) => ptr::from_ref(inner).cast_mut().cast(),
                    Active::Ring(ring, _) => tagged_ring(ring, SINGLE_RING_TAG),
                    Active::Dense(_) => unreachable!(),
                };
                self.active.store(ptr, Ordering::Release);
                mem::forget(reset);
                return active;
            }
            backoff.get_or_insert_with(Ring::<T>::backoff).snooze();
        }
    }
}

struct QueueExclusive<'a> {
    _ends: Option<(MutexGuard<'a, ()>, MutexGuard<'a, ()>)>,
    _gate: Exclusive<'a>,
}

enum LargeWrite<'a, T> {
    Ring(ring::WriteReservation<'a>),
    Segmented {
        _gate: MutexGuard<'a, ()>,
        inner: &'a InnerVec<T>,
        block: *mut Block<T>,
        offset: usize,
        next: usize,
    },
}

impl<T> LargeWrite<'_, T> {
    // The caller initialized the reserved slot before publishing it.
    #[inline]
    unsafe fn publish(self) {
        match self {
            Self::Ring(reservation) => reservation.publish(),
            Self::Segmented {
                _gate,
                inner,
                block,
                offset,
                next,
            } => {
                unsafe { AtomicVec::<T>::publish_exclusive_tail(inner, block, offset, next) };
            }
        }
    }
}

struct SerialAccess<'a>(&'a AtomicUsize);

impl Drop for SerialAccess<'_> {
    #[inline]
    fn drop(&mut self) {
        // Promotion can only change an idle state.
        self.0.store(SERIAL_IDLE, Ordering::Release);
    }
}

impl<T> InnerVec<T> {
    #[inline]
    fn try_serial(&self) -> Option<SerialAccess<'_>> {
        if self.admission.load(Ordering::Acquire) == CONCURRENT {
            return None;
        }
        match self.admission.compare_exchange(
            SERIAL_IDLE,
            SERIAL_ACTIVE,
            Ordering::Acquire,
            Ordering::Acquire,
        ) {
            Ok(_) => Some(SerialAccess(&self.admission)),
            Err(CONCURRENT) => None,
            Err(_) => {
                self.promote();
                None
            }
        }
    }

    fn promote(&self) {
        if self.admission.load(Ordering::Acquire) != CONCURRENT {
            self.promote_slow();
        }
    }

    #[cold]
    fn promote_slow(&self) {
        let backoff = Backoff::new();
        loop {
            match self.admission.compare_exchange(
                SERIAL_IDLE,
                CONCURRENT,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) | Err(CONCURRENT) => return,
                Err(_) => backoff.snooze(),
            }
        }
    }

    fn allocation_layout() -> (Layout, usize, usize) {
        let owner = Layout::new::<Self>();
        // Large blocks stay separately allocated so the first can be released
        // after retirement. Bound retained inline storage by the owner size.
        if Block::<T>::LARGE_VALUES || Block::<T>::LAYOUT.size() > owner.size() {
            return (owner, 0, 0);
        }
        let (layout, first) = owner.extend(Block::<T>::LAYOUT).unwrap();
        let (layout, spare) = if Block::<T>::LAYOUT.size() <= owner.size() / 2 {
            layout.extend(Block::<T>::LAYOUT).unwrap()
        } else {
            (layout, 0)
        };
        (layout.pad_to_align(), first, spare)
    }
}

struct OwnerAllocation<T>(*mut InnerVec<T>);

impl<T> Drop for OwnerAllocation<T> {
    fn drop(&mut self) {
        unsafe {
            self.0.drop_in_place();
            dealloc(self.0.cast(), InnerVec::<T>::allocation_layout().0);
        }
    }
}

struct LiveSlotSpans<'a, T> {
    block: *mut Block<T>,
    offset: usize,
    remaining: usize,
    borrow: PhantomData<&'a T>,
}

impl<'a, T> Iterator for LiveSlotSpans<'a, T> {
    type Item = (*mut Block<T>, Range<usize>);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        // The exclusive guard keeps the chain live. Each span contains only
        // initialized, unread slots.
        unsafe {
            let count = self.remaining.min(VALUES_PER_BLOCK - self.offset);
            let span = (self.block, self.offset..self.offset + count);
            self.remaining -= count;
            if self.remaining != 0 {
                self.block = (*self.block).next.load(Ordering::Relaxed);
                self.offset = 0;
            }
            Some(span)
        }
    }
}

#[repr(transparent)]
pub struct AtomicVec<T> {
    handle: *mut VecHandle<T>,
}

unsafe impl<T: Send> Send for AtomicVec<T> {}
unsafe impl<T: Send> Sync for AtomicVec<T> {}

impl<T> AtomicVec<T> {
    const USE_DENSE: bool =
        cfg!(target_pointer_width = "64") && size_of::<T>() != 0 && !Block::<T>::LARGE_VALUES;

    #[inline]
    pub fn new() -> Self {
        if Block::<T>::LARGE_VALUES && Ring::<T>::ENABLED {
            return Self::new_large_ring();
        }
        Self {
            handle: Box::into_raw(Box::new(VecHandle {
                ref_count: AtomicUsize::new(1),
                active: AtomicPtr::new(NO_STORAGE),
                storage: OnceLock::new(),
            })),
        }
    }

    #[cold]
    fn new_large_ring() -> Self {
        let queue = Self {
            handle: Box::into_raw(Box::new(VecHandle {
                ref_count: AtomicUsize::new(1),
                active: AtomicPtr::new(NO_STORAGE),
                storage: OnceLock::from(Storage::Ring(Ring::new())),
            })),
        };
        let handle = queue.handle();
        let Some(Storage::Ring(ring)) = handle.storage.get() else {
            unreachable!("large ring stored before publication");
        };
        let active = tagged_ring(ring, SINGLE_RING_TAG);
        handle.active.store(active, Ordering::Relaxed);
        queue
    }

    #[cold]
    fn allocate_storage() -> *mut InnerVec<T> {
        let mut inner = InnerVec {
            head: CachePadded::new(Position {
                block: AtomicPtr::new(ptr::null_mut()),
                index: AtomicUsize::new(0),
                spare: AtomicPtr::new(ptr::null_mut()),
                large_gate: CursorMutex(Mutex::new(())),
            }),
            tail: CachePadded::new(Position {
                block: AtomicPtr::new(ptr::null_mut()),
                index: AtomicUsize::new(0),
                spare: AtomicPtr::new(ptr::null_mut()),
                large_gate: CursorMutex(Mutex::new(())),
            }),
            block_array: BlockArray::new(),
            free_list: UnsafeCell::new(FreeBlocks {
                blocks: Vec::new(),
                inline: [ptr::null_mut(); 2],
                slab: None,
                growth: None,
            }),
            retired: AtomicPtr::new(ptr::null_mut()),
            retired_count: AtomicUsize::new(0),
            admission: AtomicUsize::new(SERIAL_IDLE),
            coord_lock: Coord::new(),
            embedded_handle: MaybeUninit::uninit(),
        };

        let (layout, first_offset, spare_offset) = InnerVec::<T>::allocation_layout();
        let allocation = unsafe { alloc(layout) };
        if allocation.is_null() {
            handle_alloc_error(layout);
        }
        let block = if Block::<T>::LARGE_VALUES {
            ptr::null_mut()
        } else if first_offset == 0 {
            Block::<T>::new()
        } else {
            let block = unsafe { allocation.add(first_offset).cast::<Block<T>>() };
            unsafe { Block::initialize_unowned_dense(block) };
            inner.free_list.get_mut().inline[0] = block;
            block
        };
        if spare_offset != 0 {
            // Prepare one successor without a separate allocation or a slow
            // allocation inside the first producer's rollover reservation.
            let spare = unsafe { allocation.add(spare_offset).cast::<Block<T>>() };
            unsafe { Block::initialize_unowned_dense(spare) };
            inner.free_list.get_mut().inline[1] = spare;
            inner.tail.spare.store(spare, Ordering::Relaxed);
        }
        inner.head.block.store(block, Ordering::Relaxed);
        inner.tail.block.store(block, Ordering::Relaxed);
        if !Block::<T>::LARGE_VALUES {
            inner.block_array.set(0, block);
        }
        let owner = allocation.cast::<InnerVec<T>>();
        unsafe { owner.write(inner) };
        owner
    }

    fn new_eager() -> Self {
        let inner = Self::allocate_storage();
        // The owner allocation is private until its embedded handle is
        // initialized and returned.
        let handle = unsafe { (&raw mut (*inner).embedded_handle).cast::<VecHandle<T>>() };
        unsafe {
            handle.write(VecHandle {
                ref_count: AtomicUsize::new(1),
                active: AtomicPtr::new(inner.cast()),
                storage: OnceLock::from(Storage::Segmented(inner)),
            });
        }
        Self { handle }
    }

    fn from_dense(values: VecDeque<T>) -> Self {
        const { assert!(align_of::<DenseVec<()>>() > DENSE_HANDLE_TAG) };
        let handle = DenseVec::allocate(values)
            .cast::<VecHandle<T>>()
            .map_addr(|addr| addr | DENSE_HANDLE_TAG);
        Self { handle }
    }

    #[inline]
    fn dense_ptr(&self) -> Option<*mut DenseVec<T>> {
        if Self::USE_DENSE && self.handle.addr() & DENSE_HANDLE_TAG != 0 {
            Some(self.handle.map_addr(|addr| addr & !DENSE_HANDLE_TAG).cast())
        } else {
            None
        }
    }

    #[inline]
    fn dense(&self) -> Option<&DenseVec<T>> {
        // The tag identifies a dense allocation owned by this live handle.
        self.dense_ptr().map(|ptr| unsafe { &*ptr })
    }

    #[inline]
    fn active(&self) -> Option<Active<'_, T>> {
        if let Some(dense) = self.dense() {
            Some(Active::Dense(dense))
        } else {
            self.handle().active()
        }
    }

    #[inline]
    pub fn with_capacity(cap: usize) -> Self {
        let vec = Self::new_eager();
        let inner = vec.inner();
        let blocks_needed = cap.div_ceil(BLOCK_CAP).min(65);
        let staged = usize::from(!inner.tail.spare.load(Ordering::Relaxed).is_null());
        let reserves =
            blocks_needed.saturating_sub(usize::from(!Block::<T>::LARGE_VALUES) + staged);
        // The new queue has never been shared.
        unsafe { (&mut *inner.free_list.get()).reserve(reserves) };
        vec
    }

    pub fn init_with<F: FnMut() -> T>(cap: usize, mut init: F) -> Self {
        if Self::USE_DENSE {
            return Self::from_dense(std::iter::repeat_with(init).take(cap).collect());
        }
        let vec = Self::with_capacity(cap);
        let inner = vec.inner();
        for _ in 0..cap {
            // The newly constructed queue has never been shared.
            unsafe { Self::push_exclusive(inner, init()) };
        }
        vec
    }

    #[inline(always)]
    fn inner(&self) -> &InnerVec<T> {
        match self.active() {
            Some(Active::Segmented(inner)) => inner,
            Some(Active::Ring(ring, _)) => self.promote_ring(ring),
            None => self.initialize_segmented(),
            Some(Active::Dense(_)) => unreachable!("segmented storage required"),
        }
    }

    #[inline(always)]
    fn handle(&self) -> &VecHandle<T> {
        // Every live handle owns one reference to this allocation.
        debug_assert!(self.dense_ptr().is_none());
        unsafe { &*self.handle }
    }

    fn initialize_for_push(&self) -> Active<'_, T> {
        self.handle().initialize(|| {
            if Ring::<T>::ENABLED {
                Storage::Ring(Ring::new())
            } else {
                Storage::Segmented(Self::allocate_storage())
            }
        })
    }

    #[cold]
    fn initialize_segmented(&self) -> &InnerVec<T> {
        match self
            .handle()
            .initialize(|| Storage::Segmented(Self::allocate_storage()))
        {
            Active::Segmented(inner) => inner,
            Active::Ring(ring, _) => self.promote_ring(ring),
            Active::Dense(_) => unreachable!("segmented storage required"),
        }
    }

    #[inline]
    fn promote_ring(&self, ring: &Ring<T>) -> &InnerVec<T> {
        let &ptr = ring.promoted.get().unwrap_or_else(|| self.grow_ring(ring));
        self.handle().active.store(ptr.cast(), Ordering::Release);
        unsafe { &*ptr }
    }

    #[cold]
    fn grow_ring<'a>(&self, ring: &'a Ring<T>) -> &'a *mut InnerVec<T> {
        ring.promoted.get_or_init(|| {
            let owner = OwnerAllocation(Self::allocate_storage());
            let inner = unsafe { &*owner.0 };
            let staged = usize::from(!inner.tail.spare.load(Ordering::Relaxed).is_null());
            // With a partially consumed first block, the migration may
            // span three blocks. Allocate them before sealing admission.
            let extra = 3 - usize::from(!Block::<T>::LARGE_VALUES) - staged;
            unsafe { (&mut *inner.free_list.get()).reserve(extra) };
            let live = ring.seal();
            let start = Self::segmented_position(live.start);
            inner
                .head
                .index
                .store(start << INDEX_SHIFT, Ordering::Relaxed);
            inner
                .tail
                .index
                .store(start << INDEX_SHIFT, Ordering::Relaxed);
            let block = inner.tail.block.load(Ordering::Relaxed);
            if !block.is_null() {
                inner.block_array.set(start >> BLOCK_SHIFT, block);
            }
            for ticket in live {
                // Admission is sealed, so only the migration owns these values.
                unsafe { Self::push_exclusive(inner, ring.move_value(ticket)) };
            }
            unsafe { ring.release_payload() };
            let ptr = owner.0;
            mem::forget(owner);
            ptr
        })
    }

    #[inline]
    fn segmented_position(ticket: usize) -> usize {
        ticket + ticket / VALUES_PER_BLOCK
    }

    #[inline]
    fn positions(active: Active<'_, T>) -> (usize, usize) {
        let inner = match active {
            Active::Segmented(inner) => inner,
            Active::Dense(_) => unreachable!("segmented or ring positions required"),
            Active::Ring(ring, _) => {
                let tickets = ring.snapshot();
                return (
                    Self::segmented_position(tickets.start),
                    Self::segmented_position(tickets.end),
                );
            }
        };
        (
            inner.head.index.load(Ordering::Acquire) >> INDEX_SHIFT,
            inner.tail.index.load(Ordering::Acquire) >> INDEX_SHIFT,
        )
    }

    /// Returns the queued element count, or an estimate during concurrent changes.
    #[inline(always)]
    pub fn len(&self) -> usize {
        match self.active() {
            None => 0,
            Some(Active::Dense(dense)) => dense.len(),
            Some(active) => {
                let (head, tail) = Self::positions(active);
                self.calc_len(head, tail)
            }
        }
    }

    /// Reports whether the observed element count is zero.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Reports the block-rounded active span, excluding the reserve pool.
    ///
    /// The span is an estimate during concurrent changes.
    #[inline]
    pub fn capacity(&self) -> usize {
        match self.active() {
            None => BLOCK_CAP,
            Some(Active::Dense(dense)) => dense.capacity(),
            Some(active) => {
                let (head, tail) = Self::positions(active);
                (forward_distance(head, tail) & !BLOCK_CAP_MASK) + BLOCK_CAP
            }
        }
    }

    /// Called only under exclusive coordination, after all pointer users leave.
    unsafe fn reclaim_retired(&self) {
        let inner = self.inner();
        let mut block = inner.retired.swap(ptr::null_mut(), Ordering::Relaxed);
        inner.retired_count.store(0, Ordering::Relaxed);
        let limit = (MAX_POOLED_BYTES / Block::<T>::LAYOUT.size()).min(FREE_LIST_CAPACITY);
        if Block::<T>::LARGE_VALUES
            && limit != 0
            && !block.is_null()
            && inner.head.spare.load(Ordering::Relaxed).is_null()
        {
            let next = unsafe { (*block).next.load(Ordering::Relaxed) };
            inner.head.spare.store(block, Ordering::Relaxed);
            block = next;
        }
        let limit = limit.saturating_sub(usize::from(Block::<T>::LARGE_VALUES));
        unsafe {
            let pool = &mut *inner.free_list.get();
            let limit = limit.saturating_sub(pool.slab.as_ref().map_or(0, |slab| slab.capacity));
            while !block.is_null() {
                let next = (*block).next.load(Ordering::Relaxed);
                // No shared operations run during this grace period, so the
                // pool length is exact. Fully read blocks need no slot reset
                // or value drop when the bounded pool is already full.
                let in_slab = pool.slab.as_ref().is_some_and(|slab| slab.contains(block));
                if !Block::<T>::LARGE_VALUES && Block::growth_allocation(block).is_some() {
                    Block::dealloc_empty(block);
                } else if pool.blocks.len() < limit || in_slab {
                    if !Block::<T>::LARGE_VALUES {
                        Block::initialize_metadata(block);
                    }
                    pool.blocks.push(block.cast());
                } else if !pool.owns(block) {
                    Block::dealloc_empty(block);
                }
                block = next;
            }
        }
    }

    /// Retirement cannot recycle memory while any shared operation is active.
    unsafe fn retire(inner: &InnerVec<T>, block: *mut Block<T>) -> usize {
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
        } else if inner.coord_lock.has_active_pins() {
            None
        } else {
            inner.coord_lock.try_exclusive()
        };
        if let Some(_guard) = guard {
            unsafe {
                self.reclaim_retired();
            }
        }
    }

    // The caller exclusively owns the queue or its tail rollover. Before a
    // shared successor can acquire the next rollover, it must observe the
    // Release publication of the new tail (or its AcqRel RMW successors).
    #[inline]
    unsafe fn acquire_block(inner: &InnerVec<T>) -> *mut Block<T> {
        if Block::<T>::LARGE_VALUES {
            let spare = &inner.head.spare;
            let block = spare.swap(ptr::null_mut(), Ordering::Acquire);
            if !block.is_null() {
                unsafe { Block::<T>::initialize_metadata(block) };
                return block;
            }
        } else {
            // Only the tail owner can take the staged small successor.
            let spare = &inner.tail.spare;
            let block = spare.load(Ordering::Relaxed);
            if !block.is_null() {
                spare.store(ptr::null_mut(), Ordering::Relaxed);
                return block;
            }
        }
        let pool = unsafe { &mut *inner.free_list.get() };
        let Some(block) = pool.blocks.pop() else {
            if let Some(block) = pool.slab.as_mut().and_then(ReserveSlab::take) {
                return block;
            }
            if !Block::<T>::LARGE_VALUES {
                if let Some(block) = pool.growth.as_mut().and_then(GrowthSlab::take) {
                    return block;
                }
                let head = inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
                let tail = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
                if forward_distance(head, tail) >= BLOCK_CAP * 32 {
                    pool.growth = Some(GrowthSlab::new());
                    return pool.growth.as_mut().and_then(GrowthSlab::take).unwrap();
                }
            }
            return Block::<T>::new();
        };
        let block = block.cast();
        if Block::<T>::LARGE_VALUES {
            unsafe { Block::<T>::initialize_metadata(block) };
        }
        block
    }

    #[inline]
    fn wait_exclusive(&self) -> QueueExclusive<'_> {
        let inner = self.inner();
        if !Block::<T>::LARGE_VALUES {
            inner.promote();
        }
        let gate = inner.coord_lock.exclusive();
        // Single-end operations never take the opposite lock. Operations
        // inspecting both ends always acquire head before tail.
        let ends = Block::<T>::LARGE_VALUES.then(|| {
            (
                inner
                    .head
                    .large_gate
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()),
                inner
                    .tail
                    .large_gate
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()),
            )
        });
        QueueExclusive {
            _ends: ends,
            _gate: gate,
        }
    }

    #[inline(always)]
    fn lock_end<'a>(&self, lock: &'a CursorMutex) -> MutexGuard<'a, ()> {
        match lock.0.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => self.lock_end_slow(&lock.0),
        }
    }

    #[cold]
    fn lock_end_slow<'a>(&self, lock: &'a Mutex<()>) -> MutexGuard<'a, ()> {
        self.inner().coord_lock.assert_not_exclusive_owner();
        lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[inline(always)]
    pub fn push(&self, value: T) {
        if Block::<T>::LARGE_VALUES && Ring::<T>::ENABLED {
            self.push_wide(value);
            return;
        }
        if let Some(dense) = self.dense() {
            dense.push(value);
            return;
        }
        let handle = self.handle();
        let storage = handle.active.load(Ordering::Acquire);
        if storage.addr() & RING_TAG == 0 {
            let ptr = storage.map_addr(|address| address & !CONCURRENT_SEGMENT_TAG);
            let inner = unsafe { &*ptr.cast::<InnerVec<T>>() };
            if storage.addr() & CONCURRENT_SEGMENT_TAG != 0 {
                Self::push_concurrent(inner, value);
            } else {
                self.push_segmented(inner, value);
            }
            return;
        }
        match handle
            .decode(storage)
            .unwrap_or_else(|| self.initialize_for_push())
        {
            Active::Segmented(inner) => self.push_segmented(inner, value),
            Active::Ring(ring, single) => self.push_ring(ring, single, value),
            Active::Dense(_) => unreachable!("handle does not own dense storage"),
        }
    }

    #[inline(never)]
    fn push_wide(&self, value: T) {
        let active = self.eager_storage();
        let (address, reservation) = if active.addr() & RING_TAG == 0 {
            let inner = unsafe { &*active.cast::<InnerVec<T>>() };
            self.reserve_segmented_write(inner)
        } else {
            let ptr = active.map_addr(|address| address & !SINGLE_RING_TAG);
            let ring = unsafe { &*ptr.cast::<Ring<T>>() };
            if active.addr() & SINGLE_RING_TAG == SINGLE_RING_TAG {
                if ring.reserve_single_push() {
                    ring.write_single(value);
                    return;
                }
                self.publish_ticket_ring(ring);
            }
            if let Some(ticket) = ring.push_ticket() {
                let (address, reservation) = unsafe { ring.write_address(ticket) };
                (address, LargeWrite::Ring(reservation))
            } else {
                self.reserve_segmented_write(self.promote_ring(ring))
            }
        };
        unsafe {
            address.write(value);
            reservation.publish();
        }
    }

    #[inline(always)]
    fn eager_storage(&self) -> *mut () {
        // Large ring-eligible constructors publish storage before sharing
        // the handle. Promotion only replaces it with another live pointer.
        debug_assert!(Block::<T>::LARGE_VALUES && Ring::<T>::ENABLED);
        let storage = self.handle().active.load(Ordering::Acquire);
        debug_assert!(storage.addr() > INITIALIZING_STORAGE.addr());
        storage
    }

    #[inline(always)]
    fn eager_active(&self) -> Active<'_, T> {
        let storage = self.eager_storage();
        if storage.addr() & RING_TAG == 0 {
            Active::Segmented(unsafe { &*storage.cast::<InnerVec<T>>() })
        } else {
            let single = storage.addr() & SINGLE_RING_TAG == SINGLE_RING_TAG;
            let ring = storage.map_addr(|address| address & !SINGLE_RING_TAG);
            Active::Ring(unsafe { &*ring.cast::<Ring<T>>() }, single)
        }
    }

    #[cold]
    fn reserve_segmented_write<'a>(&self, inner: &'a InnerVec<T>) -> (*mut T, LargeWrite<'a, T>) {
        let gate = self.lock_end(&inner.tail.large_gate);
        let (block, offset, next) = unsafe { Self::exclusive_tail_slot(inner) };
        let address = unsafe { Block::value(block, offset) };
        (
            address,
            LargeWrite::Segmented {
                _gate: gate,
                inner,
                block,
                offset,
                next,
            },
        )
    }

    #[inline(always)]
    fn push_ring(&self, ring: &Ring<T>, single: bool, value: T) {
        if single {
            if ring.reserve_single_push() {
                ring.write_single(value);
                return;
            }
            self.publish_ticket_ring(ring);
        }
        if let Some(ticket) = ring.push_ticket() {
            unsafe { ring.write(ticket, value) };
        } else {
            self.push_ring_overflow(ring, value);
        }
    }

    #[cold]
    fn publish_ticket_ring(&self, ring: &Ring<T>) {
        // A simultaneous move to segmented storage must stay published.
        let _ = self.handle().active.compare_exchange(
            tagged_ring(ring, SINGLE_RING_TAG),
            tagged_ring(ring, RING_TAG),
            Ordering::Release,
            Ordering::Relaxed,
        );
    }

    #[cold]
    fn push_ring_overflow(&self, ring: &Ring<T>, value: T) {
        self.push_segmented(self.promote_ring(ring), value);
    }

    #[inline]
    fn push_segmented(&self, inner: &InnerVec<T>, value: T) {
        if Block::<T>::LARGE_VALUES {
            let _tail = self.lock_end(&inner.tail.large_gate);
            unsafe { Self::push_exclusive(inner, value) };
            return;
        }
        if let Some(_serial) = inner.try_serial() {
            unsafe { Self::push_exclusive(inner, value) };
            return;
        }
        self.publish_concurrent_segment(inner);
        Self::push_concurrent(inner, value);
    }

    #[cold]
    fn publish_concurrent_segment(&self, inner: &InnerVec<T>) {
        // Admission is permanently concurrent. Cache that fact in the
        // storage pointer so subsequent appends can go directly to a pin.
        const { assert!(align_of::<InnerVec<()>>() > CONCURRENT_SEGMENT_TAG) };
        let bare = ptr::from_ref(inner).cast_mut().cast::<()>();
        let tagged = bare.map_addr(|address| address | CONCURRENT_SEGMENT_TAG);
        let _ = self.handle().active.compare_exchange(
            bare,
            tagged,
            Ordering::Release,
            Ordering::Relaxed,
        );
    }

    #[inline(always)]
    fn push_concurrent(inner: &InnerVec<T>, value: T) {
        let _coord = inner.coord_lock.shared();
        Self::push_internal(inner, value);
    }

    #[inline(always)]
    fn push_internal(inner: &InnerVec<T>, value: T) {
        let tail = inner.tail.index.load(Ordering::Acquire);
        let offset = (tail >> INDEX_SHIFT) & BLOCK_CAP_MASK;
        if offset != BLOCK_CAP - 1 {
            let block = inner.tail.block.load(Ordering::Acquire);
            let next = tail.wrapping_add(1 << INDEX_SHIFT);
            match inner.tail.index.compare_exchange_weak(
                tail,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    // The pin keeps the selected block live through publication.
                    unsafe { Self::publish_push(inner, block, offset, next, value) };
                }
                Err(current) => {
                    Self::push_contended(inner, current, tail, block, value);
                }
            }
        } else {
            Self::push_contended(inner, tail, tail, ptr::null_mut(), value);
        }
    }

    #[cold]
    fn push_contended(
        inner: &InnerVec<T>,
        mut tail: usize,
        previous: usize,
        mut block: *mut Block<T>,
        value: T,
    ) {
        unsafe {
            let mut backoff = None;
            // The failed CAS already observed the next reservation with
            // Acquire ordering. Refresh the block only across a rollover.
            if ((previous ^ tail) >> INDEX_SHIFT) >> BLOCK_SHIFT != 0 {
                block = inner.tail.block.load(Ordering::Acquire);
            }

            loop {
                let offset = (tail >> INDEX_SHIFT) & BLOCK_CAP_MASK;

                if offset == BLOCK_CAP - 1 {
                    backoff.get_or_insert_with(Backoff::new).snooze();
                    tail = inner.tail.index.load(Ordering::Acquire);
                    block = inner.tail.block.load(Ordering::Acquire);
                    continue;
                }

                let new_tail = tail.wrapping_add(1 << INDEX_SHIFT);

                match inner.tail.index.compare_exchange_weak(
                    tail,
                    new_tail,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        Self::publish_push(inner, block, offset, new_tail, value);
                        return;
                    }
                    Err(t) => {
                        // Competing reservations within this block cannot change
                        // its pointer. A rollover publishes a different position.
                        if ((tail ^ t) >> INDEX_SHIFT) >> BLOCK_SHIFT != 0 {
                            block = inner.tail.block.load(Ordering::Acquire);
                        }
                        tail = t;
                        // Let the last winner release the tail's cache line
                        // before the losing producer retries its reservation.
                        let backoff = backoff.get_or_insert_with(Backoff::new);
                        backoff.spin();
                        backoff.spin();
                    }
                }
            }
        }
    }

    #[inline]
    unsafe fn publish_push(
        inner: &InnerVec<T>,
        block: *mut Block<T>,
        offset: usize,
        next: usize,
        value: T,
    ) {
        unsafe {
            if offset + 1 == BLOCK_CAP - 1 {
                Self::rollover_tail(inner, block, next);
            }
            Block::write(block, offset, value);
        }
    }

    #[cold]
    unsafe fn rollover_tail(inner: &InnerVec<T>, block: *mut Block<T>, sentinel: usize) {
        // The successful tail reservation owns the rollover and free list.
        unsafe { Self::advance_tail(inner, block, sentinel, Self::acquire_block(inner)) };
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
        inner
            .block_array
            .set((block_idx + 1) & BLOCK_INDEX_MASK, next);
        inner.tail.block.store(next, Ordering::Release);
        inner.tail.index.store(next_index, Ordering::Release);
    }

    // The caller owns the tail and prevents reclamation.
    #[inline]
    unsafe fn push_exclusive(inner: &InnerVec<T>, value: T) {
        let (block, offset, next) = unsafe { Self::exclusive_tail_slot(inner) };
        unsafe {
            Block::write(block, offset, value);
            Self::publish_exclusive_tail(inner, block, offset, next);
        }
    }

    #[inline(always)]
    unsafe fn exclusive_tail_slot(inner: &InnerVec<T>) -> (*mut Block<T>, usize, usize) {
        let tail = inner.tail.index.load(Ordering::Relaxed);
        let mut block = inner.tail.block.load(Ordering::Relaxed);
        if Block::<T>::LARGE_VALUES && block.is_null() {
            // The first large push owns the tail. Readers cannot use the
            // pointer until this push publishes a nonempty tail position.
            block = unsafe { Self::acquire_block(inner) };
            inner.head.block.store(block, Ordering::Relaxed);
            inner.tail.block.store(block, Ordering::Relaxed);
            inner
                .block_array
                .set((tail >> INDEX_SHIFT) >> BLOCK_SHIFT, block);
        }
        let offset = (tail >> INDEX_SHIFT) & BLOCK_CAP_MASK;
        (block, offset, tail.wrapping_add(1 << INDEX_SHIFT))
    }

    #[inline(always)]
    unsafe fn publish_exclusive_tail(
        inner: &InnerVec<T>,
        block: *mut Block<T>,
        offset: usize,
        next: usize,
    ) {
        if offset + 1 == VALUES_PER_BLOCK {
            unsafe { Self::rollover_tail(inner, block, next) };
        } else {
            inner.tail.index.store(next, Ordering::Release);
        }
    }

    #[inline]
    pub fn push_batch<I: IntoIterator<Item = T>>(&self, iter: I) {
        if Block::<T>::LARGE_VALUES {
            for value in iter {
                self.push(value);
            }
            return;
        }
        let mut iter = iter.into_iter();
        // Read the hint before taking any elements. After a successful next,
        // publish that element before invoking any more iterator code.
        let prefer_segmented = self.active().is_none() && iter.size_hint().0 > ring::SLOTS;
        let Some(first) = iter.next() else {
            return;
        };
        let active = self.active().unwrap_or_else(|| {
            if prefer_segmented {
                self.handle()
                    .initialize(|| Storage::Segmented(Self::allocate_storage()))
            } else {
                self.initialize_for_push()
            }
        });
        let (inner, first) = match active {
            Active::Segmented(inner) => (inner, first),
            Active::Dense(dense) => {
                dense.push(first);
                for value in iter {
                    dense.push(value);
                }
                return;
            }
            Active::Ring(ring, single) => {
                if single {
                    ring.expand_single();
                    self.publish_ticket_ring(ring);
                }
                let mut value = first;
                loop {
                    let Some(ticket) = ring.push_ticket() else {
                        break (self.promote_ring(ring), value);
                    };
                    unsafe { ring.write(ticket, value) };
                    let Some(next) = iter.next() else {
                        return;
                    };
                    value = next;
                }
            }
        };
        let mut lane = None;
        let mut publish = |value| {
            if let Some(_serial) = inner.try_serial() {
                unsafe { Self::push_exclusive(inner, value) };
            } else {
                let lane = lane.get_or_insert_with(|| inner.coord_lock.shared_lane());
                let _pin = lane.pin();
                Self::push_internal(inner, value);
            }
        };
        publish(first);
        for value in iter {
            publish(value);
        }
    }

    #[inline(always)]
    pub fn pop(&self) -> Option<T> {
        let active = if Block::<T>::LARGE_VALUES && Ring::<T>::ENABLED {
            self.eager_active()
        } else {
            self.active()?
        };
        let inner = match active {
            Active::Segmented(inner) => inner,
            Active::Dense(dense) => return dense.pop(),
            Active::Ring(ring, single) => {
                if single {
                    match ring.reserve_single_pop() {
                        Some(true) => return Some(unsafe { ring.read_single() }),
                        Some(false) => return None,
                        None => {}
                    }
                }
                match ring.pop_ticket() {
                    Ok(Some(ticket)) => return Some(unsafe { ring.read(ticket) }),
                    Ok(None) => return None,
                    Err(()) => self.promote_ring(ring),
                }
            }
        };
        if Block::<T>::LARGE_VALUES {
            self.pop_segmented_large(inner)
        } else {
            self.pop_segmented(inner)
        }
    }

    #[cold]
    #[inline(never)]
    fn pop_segmented_large(&self, inner: &InnerVec<T>) -> Option<T> {
        let guard = self.lock_end(&inner.head.large_gate);
        let head = inner.head.index.load(Ordering::Relaxed);
        if head == inner.tail.index.load(Ordering::Acquire) {
            return None;
        }
        let block = inner.head.block.load(Ordering::Relaxed);
        let offset = (head >> INDEX_SHIFT) & BLOCK_CAP_MASK;
        let value = unsafe { Block::value(block, offset).read() };
        unsafe { Self::advance_large_head(inner, block, head, offset + 1, 1) };
        drop(guard);
        Some(value)
    }

    #[inline]
    fn pop_segmented(&self, inner: &InnerVec<T>) -> Option<T> {
        if let Some(_serial) = inner.try_serial() {
            return unsafe { self.pop_serial(inner) };
        }
        let coord = inner.coord_lock.shared();
        let (result, reclaim) = Self::pop_raw(inner);
        drop(coord);
        if reclaim {
            self.try_reclaim();
        }
        result
    }

    #[inline]
    unsafe fn pop_serial(&self, inner: &InnerVec<T>) -> Option<T> {
        let head = inner.head.index.load(Ordering::Relaxed);
        if head == inner.tail.index.load(Ordering::Relaxed) {
            return None;
        }
        let block = inner.head.block.load(Ordering::Relaxed);
        let offset = (head >> INDEX_SHIFT) & BLOCK_CAP_MASK;
        // Serial admission excludes other operations and every push publishes
        // its value before releasing admission.
        let value = unsafe { Block::value(block, offset).read() };
        unsafe { Self::advance_exclusive_head(inner, block, offset, 1) };
        if offset + 1 == VALUES_PER_BLOCK && inner.retired_count.load(Ordering::Relaxed) >= 64 {
            unsafe { self.reclaim_retired() };
        }
        Some(value)
    }

    #[inline(always)]
    pub fn pop_batch(&self, count: usize) -> Vec<T> {
        if count == 0 {
            return Vec::new();
        }
        if let Some(dense) = self.dense() {
            return dense.pop_batch(count);
        }
        match self.handle().active() {
            None => return Vec::new(),
            Some(Active::Ring(ring, _)) if ring.snapshot().is_empty() => {
                return Vec::new();
            }
            _ => {}
        }
        // Size the output from queued values. If the snapshot underestimates
        // availability, confirm more work before growing the output.
        self.pop_batch_with_hint(count, self.len().min(count))
    }

    fn pop_batch_with_hint(&self, count: usize, hint: usize) -> Vec<T> {
        if Block::<T>::LARGE_VALUES {
            return self.pop_large_batch(count, hint);
        }
        let inner = self.inner();
        let mut out = Vec::with_capacity(hint);
        while out.len() < count {
            if let Some(serial) = inner.try_serial() {
                let head = inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
                let tail = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
                let available = self.calc_len(head, tail).min(count - out.len());
                if available == 0 {
                    break;
                }
                let space = out.capacity() - out.len();
                if space == 0 {
                    drop(serial);
                    out.reserve(available);
                    continue;
                }
                self.take_serial_batch(inner, available.min(space), &mut out);
                continue;
            }
            if out.len() == out.capacity() {
                let coord = inner.coord_lock.shared();
                let remaining = count - out.len();
                let space = Self::reserve_head::<true, false>(inner, remaining)
                    .map(|(_, slots)| slots.len());
                drop(coord);
                let Some(space) = space else {
                    break;
                };
                // Allocation may unwind, so grow before reserving any slots.
                out.reserve(space);
            }

            let limit = count.min(out.capacity());
            let coord = inner.coord_lock.shared();
            let mut reclaim = false;
            let mut empty = false;
            for _ in 0..POP_BATCH_BLOCKS {
                if out.len() == limit {
                    break;
                }
                match Self::pop_chunk(inner, limit, &mut out) {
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

    fn take_serial_batch(&self, inner: &InnerVec<T>, mut remaining: usize, out: &mut Vec<T>) {
        for _ in 0..POP_BATCH_BLOCKS {
            if remaining == 0 {
                break;
            }
            let block = inner.head.block.load(Ordering::Relaxed);
            let offset = (inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT) & BLOCK_CAP_MASK;
            let take = remaining.min(VALUES_PER_BLOCK - offset);
            // Serial admission protects the initialized span, and the caller
            // reserved enough output space before taking admission.
            unsafe {
                Block::take_span::<false>(block, offset..offset + take, out);
                Self::advance_exclusive_head(inner, block, offset, take);
            }
            remaining -= take;
        }
        if inner.retired_count.load(Ordering::Relaxed) >= 64 {
            unsafe { self.reclaim_retired() };
        }
    }

    fn pop_large_batch(&self, count: usize, hint: usize) -> Vec<T> {
        let inner = self.inner();
        let mut out = Vec::with_capacity(hint);
        while out.len() < count {
            let guard = self.lock_end(&inner.head.large_gate);
            let mut head = inner.head.index.load(Ordering::Relaxed);
            let tail = inner.tail.index.load(Ordering::Acquire);
            let available = self
                .calc_len(head >> INDEX_SHIFT, tail >> INDEX_SHIFT)
                .min(count - out.len());
            if available == 0 {
                break;
            }
            let space = out.capacity() - out.len();
            if space == 0 {
                drop(guard);
                out.reserve(available);
                continue;
            }
            let mut remaining = available.min(space);
            for _ in 0..POP_BATCH_BLOCKS {
                if remaining == 0 {
                    break;
                }
                let block = inner.head.block.load(Ordering::Relaxed);
                let offset = (head >> INDEX_SHIFT) & BLOCK_CAP_MASK;
                let take = remaining.min(VALUES_PER_BLOCK - offset);
                unsafe {
                    Block::take_span::<false>(block, offset..offset + take, &mut out);
                    head = Self::advance_large_head(inner, block, head, offset + take, take);
                }
                remaining -= take;
            }
        }
        out
    }

    // A large consumer holds the head lock until the copy has completed.
    // Acquiring the published tail made the successor link visible.
    #[inline(always)]
    unsafe fn advance_large_head(
        inner: &InnerVec<T>,
        block: *mut Block<T>,
        head: usize,
        end: usize,
        count: usize,
    ) -> usize {
        let mut next = head.wrapping_add(count << INDEX_SHIFT);
        if end == VALUES_PER_BLOCK {
            unsafe { Self::recycle_large_head(inner, block) };
            next = next.wrapping_add(1 << INDEX_SHIFT);
        }
        inner.head.index.store(next, Ordering::Relaxed);
        next
    }

    #[cold]
    unsafe fn recycle_large_head(inner: &InnerVec<T>, block: *mut Block<T>) {
        let next = unsafe { (*block).next.load(Ordering::Relaxed) };
        inner.head.block.store(next, Ordering::Relaxed);
        // A detached block has no readers. Release hands its allocation to
        // the next tail rollover, or the head can free it immediately.
        if Block::<T>::LAYOUT.size() > MAX_POOLED_BYTES
            || inner
                .head
                .spare
                .compare_exchange(ptr::null_mut(), block, Ordering::Release, Ordering::Relaxed)
                .is_err()
        {
            unsafe { Block::dealloc_empty(block) };
        }
    }

    pub fn drain(&self) -> Vec<T> {
        let len = self.len();
        if len == 0 {
            Vec::new()
        } else if let Some(dense) = self.dense() {
            dense.pop_batch(len)
        } else {
            self.pop_batch_with_hint(len, len)
        }
    }

    #[inline(always)]
    pub fn reset_with(&self, cap: usize, init: impl FnMut() -> T) -> usize {
        if let Some(dense) = self.dense() {
            return dense.reset_with(cap, init);
        }
        self.reset_segmented(cap, init)
    }

    fn reset_segmented(&self, cap: usize, mut init: impl FnMut() -> T) -> usize {
        let _coord = self.wait_exclusive();

        let inner = self.inner();

        if mem::needs_drop::<T>() {
            // Commit each removal before dropping it. If a destructor panics,
            // the unvisited suffix must remain in the queue.
            let tail_index = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
            while inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT != tail_index {
                let (block, offset) = unsafe { self.exclusive_head() };
                let value = unsafe { Block::value(block, offset).read() };
                unsafe { Self::advance_exclusive_head(inner, block, offset, 1) };
                drop(value);
            }
        } else {
            // Without destructors the whole old chain can retire at once.
            let tail = inner.tail.block.load(Ordering::Relaxed);
            let mut block = inner.head.block.load(Ordering::Relaxed);
            while block != tail {
                unsafe {
                    let next = (*block).next.load(Ordering::Relaxed);
                    Self::retire_exclusive(inner, block);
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

        let tail = inner.tail.index.load(Ordering::Relaxed);
        // The existing tail stays at its current position and keeps its cache
        // tag. Earlier slots have been removed and cannot be reserved again.
        inner.head.index.store(tail, Ordering::Relaxed);

        for _ in 0..cap {
            unsafe { Self::push_exclusive(inner, init()) };
        }

        cap
    }

    pub fn as_vec(&self) -> Vec<T> {
        if let Some(dense) = self.dense() {
            return dense.take_all();
        }
        let _coord = self.wait_exclusive();
        let len = self.len();
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            unsafe {
                let (block, offset) = self.exclusive_head();
                let count = (len - out.len()).min(VALUES_PER_BLOCK - offset);
                Block::take_span::<false>(block, offset..offset + count, &mut out);
                Self::advance_exclusive_head(self.inner(), block, offset, count);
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
        if let Some(dense) = self.dense() {
            return dense.index_of(value);
        }
        let _coord = self.wait_exclusive();
        let result = self.index_of_inner(value);
        result
    }

    fn index_of_inner(&self, value: &T) -> Option<usize> {
        // SAFETY: The caller holds exclusive coordination.
        unsafe { self.live_slots() }.position(|slot| slot == value)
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
        if let Some(dense) = self.dense() {
            return dense.with(|values| values.iter().find(|value| predicate(value)).cloned());
        }
        let _coord = self.wait_exclusive();
        let result = self.find_inner(predicate);
        result
    }

    fn find_inner<F>(&self, predicate: F) -> Option<T>
    where
        F: Fn(&T) -> bool,
        T: Clone,
    {
        unsafe { self.live_slots() }
            .find(|value| predicate(value))
            .cloned()
    }

    #[inline]
    pub fn for_each<F>(&self, f: F)
    where
        F: Fn(&T),
    {
        if let Some(dense) = self.dense() {
            return dense.for_each(f);
        }
        let _coord = self.wait_exclusive();
        self.for_each_inner(f);
    }

    fn for_each_inner<F>(&self, f: F)
    where
        F: Fn(&T),
    {
        unsafe { self.live_slots() }.for_each(f);
    }

    #[inline]
    pub fn fold<B, F>(&self, init: B, f: F) -> B
    where
        F: Fn(B, &T) -> B,
    {
        if let Some(dense) = self.dense() {
            return dense.fold(init, f);
        }
        let _coord = self.wait_exclusive();
        let result = self.fold_inner(init, f);
        result
    }

    fn fold_inner<B, F>(&self, init: B, f: F) -> B
    where
        F: Fn(B, &T) -> B,
    {
        unsafe { self.live_slots() }.fold(init, f)
    }

    pub fn reduce<F>(&self, f: F) -> Option<T>
    where
        F: Fn(T, &T) -> T,
        T: Clone,
    {
        if let Some(dense) = self.dense() {
            return dense.with(|values| {
                let mut iter = values.iter();
                let first = iter.next()?.clone();
                Some(iter.fold(first, f))
            });
        }
        let _coord = self.wait_exclusive();
        let result = self.reduce_inner(f);
        result
    }

    fn reduce_inner<F>(&self, f: F) -> Option<T>
    where
        F: Fn(T, &T) -> T,
        T: Clone,
    {
        let mut slots = unsafe { self.live_slots() };
        let first = slots.next()?.clone();
        Some(slots.fold(first, f))
    }

    pub fn get(&self, index: usize) -> Option<T>
    where
        T: Clone,
    {
        if let Some(dense) = self.dense() {
            return dense.get(index);
        }
        let _coord = self.wait_exclusive();
        let result = self.get_inner(index);
        result
    }

    fn get_inner(&self, index: usize) -> Option<T>
    where
        T: Clone,
    {
        let start = self.inner().head.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
        if index >= self.len() {
            return None;
        }
        unsafe { self.get_slot_ptr(index, start).as_ref().cloned() }
    }

    // The iterator and every returned reference must stay within the
    // exclusive coordination guard. All live reservations have completed.
    unsafe fn live_slots(&self) -> impl Iterator<Item = &T> {
        let (block, offset) = unsafe { self.exclusive_head() };
        LiveSlotSpans {
            block,
            offset,
            remaining: self.len(),
            borrow: PhantomData,
        }
        .flat_map(|(block, range)| {
            range.map(move |offset| unsafe { &*Block::value(block, offset) })
        })
    }

    fn calc_len(&self, start: usize, end: usize) -> usize {
        let distance = forward_distance(start, end);
        let sentinels = ((start & BLOCK_CAP_MASK) + distance) >> BLOCK_SHIFT;
        distance - sentinels
    }

    unsafe fn get_block_at(&self, target_block: usize, start_block: usize) -> *mut Block<T> {
        let inner = self.inner();

        let cached = inner.block_array.get(target_block);
        if !cached.is_null() {
            return cached;
        }

        let mut block = inner.head.block.load(Ordering::Acquire);
        let steps = target_block.wrapping_sub(start_block) & BLOCK_INDEX_MASK;
        for _ in 0..steps {
            if block.is_null() {
                break;
            }
            block = unsafe { (*block).next.load(Ordering::Acquire) };
        }
        block
    }

    pub fn swap(&self, i: usize, j: usize) -> bool {
        if let Some(dense) = self.dense() {
            return dense.swap(i, j);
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
            if i == j {
                return true;
            }

            let (ptr_i, ptr_j) = (
                self.get_slot_ptr(i, start_idx),
                self.get_slot_ptr(j, start_idx),
            );

            if ptr_i.is_null() || ptr_j.is_null() {
                return false;
            }

            ptr::swap(ptr_i, ptr_j);
            true
        }
    }

    unsafe fn get_slot_ptr(&self, index: usize, start_idx: usize) -> *mut T {
        let logical = (start_idx & BLOCK_CAP_MASK) + index;
        let target_block =
            ((start_idx >> BLOCK_SHIFT) + logical / VALUES_PER_BLOCK) & BLOCK_INDEX_MASK;
        let offset = logical % (BLOCK_CAP - 1);
        let block = unsafe { self.get_block_at(target_block, start_idx >> BLOCK_SHIFT) };
        if block.is_null() {
            return ptr::null_mut();
        }

        unsafe { Block::value(block, offset) }
    }

    #[inline(always)]
    pub fn remove(&self, index: usize) -> Option<T> {
        if let Some(dense) = self.dense() {
            return dense.remove(index);
        }
        self.remove_segmented(index)
    }

    fn remove_segmented(&self, index: usize) -> Option<T> {
        let _coord = self.wait_exclusive();
        let result = self.remove_inner(index);
        result
    }

    fn remove_inner(&self, index: usize) -> Option<T> {
        if index >= self.len() {
            return None;
        }

        let (mut removed, reclaim) = if Block::<T>::LARGE_VALUES {
            let (block, offset) = unsafe { self.exclusive_head() };
            let value = unsafe { Block::value(block, offset).read() };
            unsafe { Self::advance_exclusive_head(self.inner(), block, offset, 1) };
            (value, offset + 1 == VALUES_PER_BLOCK)
        } else {
            let (front, reclaim) = Self::pop_raw(self.inner());
            (front?, reclaim)
        };
        let (mut block, mut offset) = unsafe { self.exclusive_head() };

        // Carry the old front through the initialized prefix. The exclusive
        // guard keeps indices and blocks stable while values are moved.
        for _ in 0..index {
            unsafe {
                ptr::swap(&mut removed, Block::value(block, offset));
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
        if let Some(dense) = self.dense() {
            return dense.reverse();
        }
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
            ptr::swap(Block::value(left, i), Block::value(right, j));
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
    unsafe fn advance_exclusive_head(
        inner: &InnerVec<T>,
        block: *mut Block<T>,
        offset: usize,
        count: usize,
    ) {
        let head = inner.head.index.load(Ordering::Relaxed);
        let mut next = (head & !HAS_NEXT).wrapping_add(count << INDEX_SHIFT);
        if offset + count == VALUES_PER_BLOCK {
            inner.head.block.store(
                unsafe { (*block).next.load(Ordering::Relaxed) },
                Ordering::Relaxed,
            );
            next = next.wrapping_add(1 << INDEX_SHIFT);
            unsafe { Self::retire_exclusive(inner, block) };
        }
        inner.head.index.store(next, Ordering::Relaxed);
    }

    // No shared reservation can touch either chain under exclusive coordination.
    unsafe fn retire_exclusive(inner: &InnerVec<T>, block: *mut Block<T>) {
        let previous = inner.retired.load(Ordering::Relaxed);
        unsafe { (*block).next.store(previous, Ordering::Relaxed) };
        inner.retired.store(block, Ordering::Relaxed);
        let count = inner.retired_count.load(Ordering::Relaxed);
        inner.retired_count.store(count + 1, Ordering::Relaxed);
    }

    #[inline(always)]
    fn pop_raw(inner: &InnerVec<T>) -> (Option<T>, bool) {
        let Some((block, slots)) = Self::reserve_head::<false, true>(inner, 1) else {
            return (None, false);
        };
        // Coordination stays pinned until the reservation is complete.
        unsafe {
            let value = Block::take(block, slots.start);
            (Some(value), Self::finish_head(inner, block, slots.end))
        }
    }

    // The caller holds coordination and has reserved capacity in out for limit.
    #[inline]
    fn pop_chunk(inner: &InnerVec<T>, limit: usize, out: &mut Vec<T>) -> Option<bool> {
        let (block, slots) = Self::reserve_head::<true, true>(inner, limit - out.len())?;
        let end = slots.end;
        unsafe {
            Block::take_span::<true>(block, slots, out);
            Some(Self::finish_head(inner, block, end))
        }
    }

    // Finds a nonempty range wholly inside one block. With CLAIM, the caller
    // pins it until it has consumed and accounted for every slot. A probe
    // leaves the head untouched and the caller only uses the range length.
    #[inline(always)]
    fn reserve_head<const BATCH: bool, const CLAIM: bool>(
        inner: &InnerVec<T>,
        limit: usize,
    ) -> Option<(*mut Block<T>, Range<usize>)> {
        let mut backoff = None;
        let mut head = inner.head.index.load(Ordering::Acquire);

        loop {
            let head_idx = head >> INDEX_SHIFT;
            let offset = head_idx & BLOCK_CAP_MASK;

            if offset == VALUES_PER_BLOCK {
                backoff.get_or_insert_with(Backoff::new).snooze();
                head = inner.head.index.load(Ordering::Acquire);
                continue;
            }

            let mut count = if BATCH {
                limit.min(VALUES_PER_BLOCK - offset)
            } else {
                1
            };
            let mut new_head = head.wrapping_add(count << INDEX_SHIFT);
            if new_head & HAS_NEXT == 0 {
                let mut tail_idx = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
                let mut available = forward_distance(head_idx, tail_idx);
                if available == 0 {
                    // A forward tail observation establishes availability.
                    // Keep the ordered recheck before reporting an empty queue.
                    fence(Ordering::SeqCst);
                    tail_idx = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
                    available = forward_distance(head_idx, tail_idx);
                    if available == 0 {
                        return None;
                    }
                }
                if BATCH {
                    count = count.min(available);
                    new_head = head.wrapping_add(count << INDEX_SHIFT);
                }
                if (head_idx >> BLOCK_SHIFT) != (tail_idx >> BLOCK_SHIFT) {
                    new_head |= HAS_NEXT;
                }
            }

            let end = offset + count;
            // Read the block before claiming slots. A winning claimant can
            // allow the next consumer to move head.block immediately.
            let block = inner.head.block.load(Ordering::Acquire);
            if !CLAIM {
                return Some((block, offset..end));
            }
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
                    backoff.get_or_insert_with(Backoff::new).spin();
                }
            }
        }
    }

    // The reservation that advanced the head owns the detached block's link.
    // Earlier claims may still be reading its slots. Reclamation waits for
    // every shared pin to leave before it touches a detached block again.
    #[inline(always)]
    unsafe fn finish_head(inner: &InnerVec<T>, block: *mut Block<T>, end: usize) -> bool {
        if end == VALUES_PER_BLOCK {
            let retired = unsafe { Self::retire(inner, block) };
            // Large blocks fill the byte budget after fewer rollovers.
            // Reclaim opportunistically in time to reuse those blocks.
            let interval = (MAX_POOLED_BYTES / Block::<T>::LAYOUT.size()).clamp(1, 64);
            retired >= interval && retired % interval == 0
        } else {
            false
        }
    }
}

impl<T> Clone for AtomicVec<T> {
    fn clone(&self) -> Self {
        let count = if let Some(dense) = self.dense() {
            &dense.ref_count
        } else {
            &self.handle().ref_count
        };
        crate::core::increment_ref_count(count);
        Self {
            handle: self.handle,
        }
    }
}

struct LiveBlocks<'a, T> {
    block: *mut Block<T>,
    offset: usize,
    remaining: usize,
    pool: &'a FreeBlocks<T>,
}

impl<T> LiveBlocks<'_, T> {
    fn drop_remaining(&mut self) {
        while !self.block.is_null() {
            unsafe {
                if mem::needs_drop::<T>() && self.remaining != 0 && self.offset < VALUES_PER_BLOCK {
                    let value = Block::value(self.block, self.offset);
                    // The guard owns the remaining suffix if this destructor unwinds.
                    self.offset += 1;
                    self.remaining -= 1;
                    value.drop_in_place();
                } else {
                    let block = self.block;
                    self.block = (*block).next.load(Ordering::Relaxed);
                    self.offset = 0;
                    if !self.pool.owns(block) {
                        Block::dealloc_empty(block);
                    }
                }
            }
        }
    }
}

impl<T> Drop for LiveBlocks<'_, T> {
    fn drop(&mut self) {
        self.drop_remaining();
    }
}

impl<T> Drop for AtomicVec<T> {
    fn drop(&mut self) {
        if let Some(ptr) = self.dense_ptr() {
            let count = unsafe { &(*ptr).ref_count };
            // There are no weak references. Another thread can only clone
            // from a live handle, and Drop has sole access to this handle.
            // The acquire load also observes any prior release decrement.
            if count.load(Ordering::Acquire) == 1 {
                unsafe { DenseVec::release(ptr) };
            } else if count.fetch_sub(1, Ordering::Release) == 1 {
                fence(Ordering::Acquire);
                unsafe { DenseVec::release(ptr) };
            }
            return;
        }
        if self.handle().ref_count.fetch_sub(1, Ordering::Release) != 1 {
            return;
        }
        fence(Ordering::Acquire);

        unsafe {
            let ptr = match self.handle().storage.get() {
                None => {
                    drop(Box::from_raw(self.handle));
                    return;
                }
                Some(Storage::Ring(ring)) => {
                    let promoted = ring.promoted.get().copied();
                    let _handle = Box::from_raw(self.handle);
                    if let Some(ptr) = promoted {
                        self.drop_segmented(ptr);
                    }
                    return;
                }
                Some(Storage::Segmented(ptr)) => *ptr,
            };
            let embedded = (&raw mut (*ptr).embedded_handle).cast::<VecHandle<T>>();
            let _handle = if self.handle == embedded {
                self.handle.drop_in_place();
                None
            } else {
                Some(Box::from_raw(self.handle))
            };
            self.drop_segmented(ptr);
        }
    }
}

impl<T> AtomicVec<T> {
    // The last handle owns every chain. Keep the pool and allocation alive
    // through the live suffix's destruction, including on unwind.
    unsafe fn drop_segmented(&self, ptr: *mut InnerVec<T>) {
        unsafe {
            let _owner = OwnerAllocation(ptr);
            let inner = &*ptr;
            let pool = &*inner.free_list.get();
            let head = inner.head.block.load(Ordering::Relaxed);
            let start = inner.head.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
            let end = inner.tail.index.load(Ordering::Relaxed) >> INDEX_SHIFT;
            let mut live = LiveBlocks {
                block: head,
                offset: start & BLOCK_CAP_MASK,
                remaining: self.calc_len(start, end),
                pool,
            };
            let spare = inner.head.spare.load(Ordering::Relaxed);
            if !spare.is_null() {
                Block::dealloc_empty(spare);
            }
            let mut block = inner.retired.load(Ordering::Relaxed);
            while !block.is_null() {
                let next = (*block).next.load(Ordering::Relaxed);
                if !pool.owns(block) {
                    Block::dealloc_empty(block);
                }
                block = next;
            }
            live.drop_remaining();
        }
    }
}

impl<T> FromIterator<T> for AtomicVec<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        if Self::USE_DENSE {
            let iter = iter.into_iter();
            let (lower, upper) = iter.size_hint();
            let values: VecDeque<_> = if (1..BLOCK_CAP).contains(&lower) && Some(lower) == upper {
                let mut values = VecDeque::with_capacity(BLOCK_CAP);
                values.extend(iter);
                values
            } else {
                iter.collect()
            };
            return if values.is_empty() {
                Self::new()
            } else {
                Self::from_dense(values)
            };
        }
        let mut iter = iter.into_iter();
        let Some(first) = iter.next() else {
            return Self::new();
        };
        let vec = Self::new_eager();
        let inner = vec.inner();
        unsafe { Self::push_exclusive(inner, first) };
        for value in iter {
            // Iteration may unwind, but only the initialized prefix owns values.
            unsafe { Self::push_exclusive(inner, value) };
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
    fn large_ring_publishes_a_hot_slot_before_expanding() {
        let queue = AtomicVec::new();
        for value in 0..3u8 {
            queue.push([value; 4096]);
            assert_eq!(queue.len(), 1);
            assert_eq!(queue.pop(), Some([value; 4096]));
        }
        let other = queue.clone();
        queue.push([10; 4096]);
        other.push([11; 4096]);
        assert_eq!(queue.pop(), Some([10; 4096]));
        assert_eq!(other.as_vec(), vec![[11; 4096]]);
        assert!(queue.is_empty());
    }

    #[test]
    fn large_push_moves_owned_payloads_across_ring_promotion() {
        struct Wide {
            id: Box<usize>,
            bytes: [u8; 1024],
        }

        let count = ring::SLOTS + VALUES_PER_BLOCK + 1;
        let queue = AtomicVec::new();
        for id in 0..count {
            queue.push(Wide {
                id: Box::new(id),
                bytes: [id as u8; 1024],
            });
        }
        assert_eq!(queue.len(), count);
        for id in 0..count {
            let value = queue.pop().unwrap();
            assert_eq!(*value.id, id);
            assert!(value.bytes.iter().all(|&byte| byte == id as u8));
        }
        assert!(queue.is_empty());
    }

    #[test]
    fn dense_reset_publishes_each_prefix_and_recovers_after_a_panic() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let queue: AtomicVec<_> = (0..VALUES_PER_BLOCK).collect();
        let observer = queue.clone();
        let mut next = 0;
        let result = catch_unwind(AssertUnwindSafe(|| {
            queue.reset_with(48, || {
                assert_eq!(observer.len(), next);
                assert!(next < 34, "initializer panics after publishing a prefix");
                next += 1;
                next
            });
        }));

        assert!(result.is_err());
        assert_eq!(observer.len(), 34);
        assert!(observer.as_vec().into_iter().eq(1..=34));
        assert!(queue.is_empty());
        queue.push(50);
        assert_eq!(observer.pop(), Some(50));
    }

    #[test]
    fn dense_equal_length_reset_commits_a_partial_wrapped_group() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let count = 32;
        let queue: AtomicVec<_> = (0..count).collect();
        for _ in 0..count - 3 {
            queue.push(queue.pop().unwrap());
        }
        queue.dense().unwrap().with(|values| {
            assert_eq!(values.as_slices().0.len(), 3);
        });

        let mut next = 0;
        let result = catch_unwind(AssertUnwindSafe(|| {
            queue.reset_with(count, || {
                assert_eq!(queue.len(), next);
                assert!(next < 5, "initializer panics partway through a group");
                let value = next;
                next += 1;
                value
            });
        }));

        assert!(result.is_err());
        assert_eq!(queue.len(), 5);
        assert!(queue.drain().into_iter().eq(0..5));
    }

    #[test]
    fn dense_equal_length_reset_preserves_primitive_bits() {
        let patterns: [u64; 32] = std::array::from_fn(|index| {
            if index % 2 == 0 {
                0x7ff8_0000_0000_0000 | index as u64
            } else {
                0x8000_0000_0000_0000 | index as u64
            }
        });
        let queue: AtomicVec<_> = std::iter::repeat_n(0.0f64, patterns.len()).collect();
        let mut next = 0;
        queue.reset_with(patterns.len(), || {
            assert_eq!(queue.len(), next);
            let value = f64::from_bits(patterns[next]);
            next += 1;
            value
        });
        assert!(queue.drain().into_iter().map(f64::to_bits).eq(patterns));
    }

    #[test]
    fn dense_equal_length_reset_publishes_to_a_synchronized_observer() {
        let count = 12;
        let queue: AtomicVec<_> = (0..count).collect();
        let (publish, observe) = std::sync::mpsc::sync_channel(0);
        let (acknowledge, resume) = std::sync::mpsc::sync_channel(0);

        std::thread::scope(|scope| {
            let queue = &queue;
            scope.spawn(move || {
                for prefix in observe {
                    assert_eq!(queue.len(), prefix);
                    acknowledge.send(()).unwrap();
                }
            });
            let mut next = 0;
            queue.reset_with(count, || {
                publish.send(next).unwrap();
                resume.recv().unwrap();
                next += 1;
                next
            });
            drop(publish);
        });
        assert!(queue.drain().into_iter().eq(1..=count));
    }

    #[test]
    fn dense_bounded_batch_moves_contiguous_non_sync_values() {
        use std::cell::Cell;

        let mut cells: [_; 24] = std::array::from_fn(Cell::new);
        let queue: AtomicVec<_> = cells.iter_mut().collect();
        let batch = queue.pop_batch(4);
        assert!(batch.iter().map(|cell| cell.get()).eq(0..4));
        assert_eq!(queue.pop().unwrap().get(), 4);
        batch[0].set(100);
        drop(batch);
        drop(queue);
        assert_eq!(cells[0].get(), 100);
    }

    #[test]
    fn dense_scalar_remove_shifts_the_contiguous_suffix() {
        let queue: AtomicVec<_> = (0..32).collect();
        assert_eq!(queue.remove(16), Some(16));
        assert_eq!(queue.remove(30), Some(31));
        assert_eq!(queue.remove(30), None);
        assert!(queue.drain().into_iter().eq((0..16).chain(17..31)));
    }

    #[test]
    fn tagged_segment_accepts_appends_and_exclusive_operations() {
        let queue = AtomicVec::with_capacity(BLOCK_CAP);
        queue.push(1);
        queue.push(2);
        queue.reverse();

        queue.push(3);
        let storage = queue.handle().active.load(Ordering::Acquire).addr();
        assert_eq!(
            storage & (CONCURRENT_SEGMENT_TAG | RING_TAG),
            CONCURRENT_SEGMENT_TAG
        );
        queue.push(4);
        queue.reverse();
        assert!(queue.drain().into_iter().eq([4, 3, 1, 2]));
    }

    #[test]
    fn dense_integer_search_compares_both_halves_and_preserves_fifo_order() {
        let needle = 0x0000_0001_0000_0002u64;
        let queue: AtomicVec<_> = (10..74u64).collect();
        for _ in 0..59 {
            queue.pop();
        }
        queue.push(0x0000_0003_0000_0002);
        queue.push(0x0000_0001_0000_0004);
        queue.push(needle);
        queue.push(needle);
        queue.dense().unwrap().with(|values| {
            assert_eq!(values.as_slices().1.len(), 4);
        });
        assert_eq!(queue.index_of(&needle), Some(7));
        assert_eq!(queue.index_of(&0x0000_0001_0000_0005), None);

        let floats: AtomicVec<_> = [-0.0f64, f64::NAN].into_iter().collect();
        assert_eq!(floats.index_of(&0.0), Some(0));
        assert_eq!(floats.index_of(&f64::NAN), None);
    }

    #[test]
    fn dense_partial_batch_moves_wrapped_non_sync_values() {
        use std::cell::Cell;

        let mut cells: [_; 40] = std::array::from_fn(Cell::new);
        let queue: AtomicVec<_> = cells.iter_mut().collect();
        for _ in 0..33 {
            queue.push(queue.pop().unwrap());
        }

        let batch = queue.pop_batch(12);
        assert!(batch.iter().map(|cell| cell.get()).eq((33..40).chain(0..5)));
        assert!(queue.as_vec().iter().map(|cell| cell.get()).eq(5..33));
        batch[0].set(100);
        drop(batch);
        drop(queue);
        assert_eq!(cells[33].get(), 100);
    }

    #[test]
    fn dense_last_drop_accounts_for_overlapping_clones() {
        struct Counted<'a>(&'a AtomicUsize);
        impl Drop for Counted<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let dropped = AtomicUsize::new(0);
        let queue: AtomicVec<_> = std::iter::once(Counted(&dropped)).collect();
        let other = queue.clone();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                let survivor = other.clone();
                drop(other);
                assert_eq!(survivor.len(), 1);
                drop(survivor);
            });
            start.wait();
            drop(queue);
        });
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn grouped_growth_keeps_live_values_after_the_first_groups_retire() {
        let queue = AtomicVec::new();
        let count = VALUES_PER_BLOCK * (36 + GROWTH_BLOCKS * 2);
        queue.push_batch(0..count);
        assert!(unsafe { &*queue.inner().free_list.get() }.growth.is_some());
        let split = VALUES_PER_BLOCK * 45;
        assert!(queue.pop_batch(split).into_iter().eq(0..split));
        assert_eq!(queue.len(), count - split);
        assert!(queue.as_vec().into_iter().eq(split..count));
        assert!(queue.is_empty());
    }

    #[test]
    fn small_capacity_initializes_slab_blocks_as_the_queue_rolls_over() {
        let queue = AtomicVec::<usize>::with_capacity(256);
        let inner = queue.inner();
        let pool = unsafe { &*inner.free_list.get() };
        let slab = pool.slab.as_ref().unwrap();
        assert_eq!(slab.next, 0);
        let spare = usize::from(!inner.tail.spare.load(Ordering::Relaxed).is_null());
        let count = (slab.capacity + spare) * VALUES_PER_BLOCK;
        queue.push_batch(0..count);
        let pool = unsafe { &*inner.free_list.get() };
        let slab = pool.slab.as_ref().unwrap();
        assert_eq!(slab.next, slab.capacity);
        assert!(queue.drain().into_iter().eq(0..count));
    }

    #[test]
    fn excess_capacity_reserve_stays_individually_reclaimable() {
        type Value = [u8; LARGE_VALUE_MIN_SIZE - 1];
        let queue = AtomicVec::<Value>::with_capacity(BLOCK_CAP * 65);
        let pool = unsafe { &*queue.inner().free_list.get() };
        let slab = pool.slab.as_ref().unwrap();
        assert!(slab.capacity * Block::<Value>::LAYOUT.size() <= MAX_POOLED_BYTES);
        assert!(!pool.blocks.is_empty());
        assert_eq!(slab.capacity + pool.blocks.len() + 1, 65);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn ring_promotion_waits_for_both_kinds_of_reservations() {
        let queue = AtomicVec::new();
        queue.push(10);
        let Some(Storage::Ring(ring)) = queue.handle().storage.get() else {
            unreachable!()
        };
        ring.expand_single();
        let pending_read = ring.pop_ticket().unwrap().unwrap();
        let pending_write = ring.push_ticket().unwrap();
        queue.push(12);

        std::thread::scope(|scope| {
            let first = scope.spawn(|| queue.get(0));
            let second = scope.spawn(|| queue.get(1));
            let backoff = Backoff::new();
            while !ring.admission_is_sealed() {
                backoff.snooze();
            }
            let before = ring.promoted.get().is_none();
            unsafe { ring.write(pending_write, 11) };
            let still_pending = ring.promoted.get().is_none();
            let removed = unsafe { ring.read(pending_read) };
            assert!(before && still_pending);
            assert_eq!(removed, 10);
            assert_eq!(first.join().unwrap(), Some(11));
            assert_eq!(second.join().unwrap(), Some(12));
        });
        assert_eq!(queue.drain(), [11, 12]);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn ring_promotes_before_ticket_exhaustion() {
        let queue = AtomicVec::new();
        let Active::Ring(ring, _) = queue.initialize_for_push() else {
            unreachable!()
        };
        ring.seed_empty_for_test(ring::TICKET_LIMIT - 1);
        queue.push(1);
        let capacity = queue.capacity();
        let clone = queue.clone();
        clone.push(2);
        assert!(ring.promoted.get().is_some());
        assert_eq!(queue.capacity(), capacity);
        assert_eq!(queue.drain(), [1, 2]);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn full_ring_grows_in_fifo_order_from_a_partial_block() {
        let queue = AtomicVec::new();
        let offset = VALUES_PER_BLOCK - 1;
        for value in 0..offset {
            queue.push(value);
            assert_eq!(queue.pop(), Some(value));
        }
        for value in offset..offset + ring::SLOTS {
            queue.push(value);
        }
        let Some(Storage::Ring(ring)) = queue.handle().storage.get() else {
            unreachable!()
        };
        assert!(ring.promoted.get().is_none());
        queue.push(offset + ring::SLOTS);
        assert!(ring.promoted.get().is_some());
        assert!(queue.drain().into_iter().eq(offset..=offset + ring::SLOTS));
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn ring_drop_releases_the_suffix_after_a_destructor_panics() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        struct Counted<'a>(&'a AtomicUsize, bool);
        impl Drop for Counted<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
                assert!(!self.1, "intentional destructor panic");
            }
        }

        let drops = [const { AtomicUsize::new(0) }; 8];
        let queue = AtomicVec::new();
        queue.push_batch(
            drops
                .iter()
                .enumerate()
                .map(|(index, count)| Counted(count, index == 3)),
        );
        let Some(Storage::Ring(ring)) = queue.handle().storage.get() else {
            unreachable!()
        };
        assert!(ring.promoted.get().is_none());
        assert!(catch_unwind(AssertUnwindSafe(|| drop(queue))).is_err());
        assert!(drops.iter().all(|count| count.load(Ordering::Relaxed) == 1));
    }

    #[test]
    fn cloned_empty_handles_publish_one_storage_on_first_use() {
        let queue = AtomicVec::new();
        let clone = queue.clone();
        assert_eq!(queue.capacity(), BLOCK_CAP);
        assert!(clone.pop().is_none());
        assert!(queue.handle().storage.get().is_none());
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                clone.push(1);
            });
            start.wait();
            queue.push(2);
        });
        let mut values = queue.drain();
        values.sort_unstable();
        assert_eq!(values, [1, 2]);
        assert!(clone.pop().is_none());
    }

    #[test]
    fn first_use_can_retry_after_initialization_unwinds() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let queue = AtomicVec::new();
        let result = catch_unwind(AssertUnwindSafe(|| {
            queue.handle().initialize(|| panic!("failed to initialize"));
        }));
        assert!(result.is_err());
        assert!(queue.pop().is_none());
        queue.push(42);
        assert_eq!(queue.pop(), Some(42));
    }

    #[test]
    fn concurrent_admission_observes_the_last_serial_publication() {
        let queue = AtomicVec::new_eager();
        queue.push_batch(0..VALUES_PER_BLOCK - 1);
        let inner = queue.inner();
        let serial = inner.try_serial().unwrap();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let consumer = scope.spawn(|| {
                start.wait();
                queue.inner().promote();
                queue.pop_batch(VALUES_PER_BLOCK)
            });
            start.wait();
            // Publish the value at the rollover boundary while holding
            // serial admission. Promotion must carry the initialized block.
            unsafe { AtomicVec::push_exclusive(inner, VALUES_PER_BLOCK - 1) };
            drop(serial);
            assert!(consumer.join().unwrap().into_iter().eq(0..VALUES_PER_BLOCK));
        });
        assert!(inner.try_serial().is_none());
        assert!(queue.is_empty());
    }

    #[test]
    fn large_producers_and_consumers_transfer_each_value_once() {
        let queue = AtomicVec::new();
        let start = std::sync::Barrier::new(3);
        let values = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..3)
                .map(|worker| {
                    let (queue, start) = (&queue, &start);
                    scope.spawn(move || {
                        start.wait();
                        (0..VALUES_PER_BLOCK + 2)
                            .map(|index| {
                                let id = index * 3 + worker;
                                queue.push([id; 512]);
                                let value = queue.pop().unwrap();
                                assert!(value.iter().all(|&word| word == value[0]));
                                value[0]
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        let mut values = values;
        values.sort_unstable();
        assert!(values.into_iter().eq(0..3 * (VALUES_PER_BLOCK + 2)));
        assert!(queue.is_empty());
    }

    #[test]
    fn large_exclusive_reentry_panics_and_releases_both_ends() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let queue = AtomicVec::new();
        queue.push([1; 512]);
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                queue.for_each(|_| queue.push([2; 512]));
            }))
            .is_err()
        );
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                queue.for_each(|_| {
                    queue.pop();
                });
            }))
            .is_err()
        );
        assert_eq!(queue.pop(), Some([1; 512]));
        assert!(queue.is_empty());
    }

    #[test]
    fn exclusive_coordination_sees_a_pin_on_a_second_thread() {
        let queue = AtomicVec::new();
        queue.push(0);
        let coord = &queue.inner().coord_lock;
        let pinned = std::sync::Barrier::new(2);
        let release = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _pin = coord.shared();
                pinned.wait();
                release.wait();
            });
            pinned.wait();
            let acquired = coord.try_exclusive().is_some();
            release.wait();
            assert!(!acquired);
        });
        assert_eq!(queue.pop(), Some(0));
    }

    #[test]
    fn retired_block_stays_live_until_earlier_reservation_exits() {
        let queue = AtomicVec::new_eager();
        queue.push_batch((0..VALUES_PER_BLOCK).map(Box::new));
        let inner = queue.inner();
        let pin = inner.coord_lock.shared();
        inner.promote();
        let (block, first) = AtomicVec::reserve_head::<false, true>(inner, 1).unwrap();
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    assert!(
                        queue
                            .pop_batch(VALUES_PER_BLOCK)
                            .into_iter()
                            .map(|value| *value)
                            .eq(1..VALUES_PER_BLOCK)
                    );
                })
                .join()
                .unwrap();
        });
        assert_eq!(inner.retired_count.load(Ordering::Relaxed), 1);
        assert!(inner.coord_lock.try_exclusive().is_none());
        assert_eq!(*unsafe { Block::take(block, first.start) }, 0);
        drop(pin);
        queue.try_reclaim();
        assert_eq!(inner.retired_count.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn concurrent_tail_rollovers_reuse_reclaimed_blocks() {
        let queue = AtomicVec::new();
        let count = VALUES_PER_BLOCK * 4;
        queue.push_batch(0..count);
        assert_eq!(queue.as_vec().len(), count);
        assert_eq!(unsafe { &*queue.inner().free_list.get() }.blocks.len(), 4);

        let start = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            let queue = &queue;
            let start = &start;
            for worker in 0..3 {
                scope.spawn(move || {
                    start.wait();
                    queue.push_batch(
                        worker * 2 * VALUES_PER_BLOCK..(worker + 1) * 2 * VALUES_PER_BLOCK,
                    );
                });
            }
        });
        assert!(unsafe { &*queue.inner().free_list.get() }.blocks.is_empty());
        let mut values = queue.as_vec();
        values.sort_unstable();
        assert!(values.into_iter().eq(0..6 * VALUES_PER_BLOCK));
    }

    #[test]
    fn pop_batch_does_not_allocate_the_requested_maximum() {
        let queue = AtomicVec::new();
        let empty = queue.pop_batch(usize::MAX);
        assert_eq!(empty.capacity(), 0);
        queue.push_batch(0..2 * VALUES_PER_BLOCK + 3);
        assert!(
            queue
                .pop_batch(usize::MAX)
                .into_iter()
                .eq(0..2 * VALUES_PER_BLOCK + 3)
        );
    }

    #[test]
    fn queue_operations_follow_live_values_across_position_wrap() {
        let queue = AtomicVec::new();
        let inner = queue.inner();
        let start = POSITION_MASK & !BLOCK_CAP_MASK;
        inner
            .head
            .index
            .store(start << INDEX_SHIFT, Ordering::Relaxed);
        inner
            .tail
            .index
            .store(start << INDEX_SHIFT, Ordering::Relaxed);
        inner.block_array.clear(0);
        inner
            .block_array
            .set(BLOCK_INDEX_MASK, inner.head.block.load(Ordering::Relaxed));

        let count = 2 * VALUES_PER_BLOCK + 3;
        queue.push_batch(0..count);
        assert_eq!(queue.len(), count);
        assert_eq!(queue.capacity(), 3 * BLOCK_CAP);
        assert_eq!(queue.get(VALUES_PER_BLOCK), Some(VALUES_PER_BLOCK));
        // Exercise the linked lookup as well as the wrapped cache hit.
        inner.block_array.clear(0);
        assert_eq!(queue.get(VALUES_PER_BLOCK), Some(VALUES_PER_BLOCK));
        assert_eq!(queue.index_of(&(count - 1)), Some(count - 1));
        assert_eq!(
            queue.find(|&value| value == VALUES_PER_BLOCK),
            Some(VALUES_PER_BLOCK)
        );
        assert_eq!(queue.fold(0, |sum, value| sum + value), (0..count).sum());
        assert_eq!(
            queue.reduce(|sum, value| sum + value),
            Some((0..count).sum())
        );
        let expected = std::cell::Cell::new(0);
        queue.for_each(|&value| {
            assert_eq!(value, expected.get());
            expected.set(value + 1);
        });
        assert_eq!(expected.get(), count);
        assert!(!queue.swap(count, count));
        assert!(queue.swap(0, 0));
        assert!(queue.swap(0, 1));
        assert_eq!(queue.get(0), Some(1));
        assert!(queue.swap(0, 1));
        assert!(queue.swap(0, VALUES_PER_BLOCK));
        assert_eq!(queue.get(0), Some(VALUES_PER_BLOCK));
        assert!(queue.swap(0, VALUES_PER_BLOCK));
        assert!(
            queue
                .pop_batch(VALUES_PER_BLOCK + 1)
                .into_iter()
                .eq(0..VALUES_PER_BLOCK + 1)
        );
        queue.reverse();
        assert!(
            queue
                .as_vec()
                .into_iter()
                .eq((VALUES_PER_BLOCK + 1..count).rev())
        );
        assert!(!queue.swap(0, 0));
    }

    #[test]
    fn reset_reuses_a_partial_block_and_shared_pops_retire_it() {
        let queue = AtomicVec::new();
        queue.push(0);
        assert_eq!(queue.pop(), Some(0));
        let mut value = 0;
        queue.reset_with(VALUES_PER_BLOCK, || {
            value += 1;
            value
        });
        assert!(queue.drain().into_iter().eq(1..=VALUES_PER_BLOCK));
        assert_eq!(queue.inner().retired_count.load(Ordering::Relaxed), 1);
        assert_eq!(queue.capacity(), BLOCK_CAP);
    }

    #[test]
    fn capacity_stays_in_range_during_reset() {
        let queue = AtomicVec::new();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let rounds = if cfg!(miri) { 4 } else { 2_000 };
                for value in 0..rounds {
                    queue.push(value);
                    assert_eq!(queue.pop(), Some(value));
                    queue.reset_with(0, || unreachable!());
                }
                done.store(true, Ordering::Release);
            });
            while !done.load(Ordering::Acquire) {
                let capacity = queue.capacity();
                assert!(capacity >= BLOCK_CAP && capacity % BLOCK_CAP == 0);
                std::thread::yield_now();
            }
        });
    }

    #[test]
    fn push_batch_iterator_reenters_and_keeps_published_values_on_panic() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let queue = AtomicVec::new();
        let other = AtomicVec::new();
        let published = VALUES_PER_BLOCK + 1;
        let result = catch_unwind(AssertUnwindSafe(|| {
            queue.push_batch((0..=published).map(|value| {
                other.push(value);
                assert_eq!(other.pop(), Some(value));
                assert_eq!(queue.len(), value);
                if value != 0 {
                    assert_eq!(queue.get(value - 1), Some(value - 1));
                }
                assert_ne!(value, published, "intentional iterator panic");
                value
            }));
        }));
        assert!(result.is_err());
        assert!(queue.as_vec().into_iter().eq(0..published));
    }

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

        for (reserve, popped) in [
            (false, 0),
            (false, VALUES_PER_BLOCK),
            (true, VALUES_PER_BLOCK),
        ] {
            let drops = [const { AtomicUsize::new(0) }; VALUES_PER_BLOCK * 2 + 3];
            let queue = if reserve {
                AtomicVec::with_capacity(BLOCK_CAP * 5)
            } else {
                AtomicVec::new()
            };
            queue.push_batch(drops.iter().enumerate().map(|(index, drops)| Counted {
                drops,
                panic: index == popped,
            }));
            drop(queue.pop_batch(popped));
            let pool = unsafe { &*queue.inner().free_list.get() };
            let has_vacant = !pool.blocks.is_empty()
                || pool
                    .slab
                    .as_ref()
                    .is_some_and(|slab| slab.next < slab.capacity);
            assert_eq!(has_vacant, reserve);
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
        let queue = AtomicVec::with_capacity(BLOCK_CAP);
        queue.reset_with(BLOCK_CAP, || Counted(&drops));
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
