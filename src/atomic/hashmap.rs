use crate::core::serial::{MAX_SHORT_BYTES, SerialGuard, SerialMutex, ShortWrite};
use crate::sync::{WatchGuardMut, WatchGuardRef};
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
use crossbeam_utils::CachePadded;
use std::alloc::{Layout, alloc, alloc_zeroed, dealloc, handle_alloc_error};
use std::borrow::Borrow;
use std::cell::UnsafeCell;
use std::collections::{HashMap, hash_map::RandomState};
use std::fmt;
use std::hash::{BuildHasher, Hash, Hasher};
use std::mem::{ManuallyDrop, MaybeUninit, needs_drop, size_of};
use std::ops::Deref;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::ptr::{self, NonNull, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{OnceLock, PoisonError, RwLock, TryLockError};

/// Default number of shards (power of 2)
const DEFAULT_SHARD_AMOUNT: usize = 64;
const INLINE_CLEAR_BUCKETS: usize = 16;
const COMPACT_TABLE_BYTES: usize = 64 * 1024;
const PROMOTED: usize = usize::MAX;
const COMPACT_LOCKED: usize = 1;
const DENSE_WORDS: usize = 16;
const DENSE_KEYS: usize = DENSE_WORDS * u64::BITS as usize;

/// Entry in the hashmap - stored in collision chains
struct Entry<K, V> {
    key: K,
    value: ManuallyDrop<V>,
    hash: u64,
    next: AtomicPtr<Entry<K, V>>,
}

impl<K, V> Entry<K, V> {
    fn new(key: K, value: V, hash: u64, next: *mut Self) -> *mut Self {
        Box::into_raw(Box::new(Entry {
            key,
            value: ManuallyDrop::new(value),
            hash,
            next: AtomicPtr::new(next),
        }))
    }

    fn replace_value(&mut self, value: V) -> V {
        ManuallyDrop::into_inner(std::mem::replace(&mut self.value, ManuallyDrop::new(value)))
    }
}

/// A slot in the bucket array
struct Slot<K, V> {
    head: AtomicPtr<Entry<K, V>>,
    mutex: SerialMutex,
    // If present, the inline entry is always the final node of its chain.
    inline: *mut Entry<K, V>,
}

impl<K, V> Drop for Slot<K, V> {
    fn drop(&mut self) {
        let head = *self.head.get_mut();
        if !head.is_null() && head != self.inline {
            drop(DetachedChain(head, self.inline));
        }
    }
}

struct Slots<K, V> {
    buckets: BucketStorage<K, V>,
    occupied: Occupied,
}

enum Occupied {
    Inline(AtomicUsize),
    Multi(Box<[AtomicUsize]>),
}

impl Occupied {
    fn words(&self) -> &[AtomicUsize] {
        match self {
            Self::Inline(word) => std::slice::from_ref(word),
            Self::Multi(words) => words,
        }
    }
}

struct BucketStorage<K, V>(NonNull<[Slot<K, V>]>);

impl<K, V> BucketStorage<K, V> {
    const INLINE_ENTRIES: bool =
        !needs_drop::<K>() && !needs_drop::<V>() && size_of::<Entry<K, V>>() <= 64;

    fn layout(capacity: usize) -> (Layout, usize) {
        let buckets = Layout::array::<Slot<K, V>>(capacity).expect("map capacity overflow");
        if Self::INLINE_ENTRIES {
            let (buckets, _) = buckets
                .extend(Layout::new::<AtomicBool>())
                .expect("map capacity overflow");
            let entries = Layout::array::<UnsafeCell<MaybeUninit<Entry<K, V>>>>(capacity)
                .expect("map capacity overflow");
            let (layout, offset) = buckets.extend(entries).expect("map capacity overflow");
            (layout.pad_to_align(), offset)
        } else {
            (buckets, 0)
        }
    }

    fn new(capacity: usize) -> Self {
        let (layout, offset) = Self::layout(capacity);
        // A zeroed slot has null pointers and an unlocked SerialMutex.
        // The trailing entries start out uninitialized and are written on insert.
        let allocation = NonNull::new(unsafe { alloc_zeroed(layout) })
            .unwrap_or_else(|| handle_alloc_error(layout));
        let buckets = allocation.cast::<Slot<K, V>>();
        if offset != 0 {
            unsafe {
                buckets
                    .add(capacity)
                    .cast::<AtomicBool>()
                    .write(AtomicBool::new(false))
            };
            let entries = unsafe { allocation.as_ptr().add(offset) }
                .cast::<UnsafeCell<MaybeUninit<Entry<K, V>>>>();
            for index in 0..capacity {
                // Both arrays have capacity elements and share this allocation.
                unsafe {
                    let slot = buckets.as_ptr().add(index);
                    (*slot).inline = UnsafeCell::raw_get(entries.add(index)).cast();
                }
            }
        }
        Self(NonNull::slice_from_raw_parts(buckets, capacity))
    }

    #[inline]
    fn heap_flag(&self) -> &AtomicBool {
        debug_assert!(Self::INLINE_ENTRIES);
        // The allocation puts the flag immediately after the fixed slot table.
        unsafe {
            self.0
                .cast::<Slot<K, V>>()
                .add(self.0.len())
                .cast::<AtomicBool>()
                .as_ref()
        }
    }
}

impl<K, V> Deref for BucketStorage<K, V> {
    type Target = [Slot<K, V>];

    fn deref(&self) -> &Self::Target {
        // The allocation contains this many initialized slots for its lifetime.
        unsafe { self.0.as_ref() }
    }
}

struct BucketAllocation(NonNull<u8>, Layout);

impl Drop for BucketAllocation {
    fn drop(&mut self) {
        unsafe { dealloc(self.0.as_ptr(), self.1) };
    }
}

impl<K, V> Drop for BucketStorage<K, V> {
    fn drop(&mut self) {
        let (layout, _) = Self::layout(self.0.len());
        let _allocation = BucketAllocation(self.0.cast(), layout);
        // Keep the allocation alive through bucket cleanup, including unwind.
        if !Self::INLINE_ENTRIES || self.heap_flag().load(Ordering::Relaxed) {
            unsafe { ptr::drop_in_place(self.0.as_ptr()) };
        }
    }
}

impl<K, V> Slots<K, V> {
    const WORD_BITS: usize = usize::BITS as usize;

    fn new(capacity: usize) -> Self {
        let buckets = BucketStorage::new(capacity);
        let occupied = if capacity > Self::WORD_BITS {
            Occupied::Multi(
                (0..capacity.div_ceil(Self::WORD_BITS))
                    .map(|_| AtomicUsize::new(0))
                    .collect(),
            )
        } else {
            Occupied::Inline(AtomicUsize::new(0))
        };
        Self { buckets, occupied }
    }

    #[inline]
    fn index(&self, hash: u64) -> usize {
        let capacity = self.buckets.len();
        if capacity.is_power_of_two() {
            hash as usize & (capacity - 1)
        } else {
            (hash as usize) % capacity
        }
    }

    #[inline]
    fn slot(&self, hash: u64) -> &Slot<K, V> {
        // Masking or reducing modulo capacity always yields a valid bucket.
        unsafe { self.buckets.get_unchecked(self.index(hash)) }
    }

    #[inline]
    fn set_occupied(&self, index: usize, occupied: bool) {
        let word = &self.occupied.words()[index / Self::WORD_BITS];
        let bit = 1 << (index % Self::WORD_BITS);
        if occupied {
            word.fetch_or(bit, Ordering::Release);
        } else {
            // A clear that skips this bucket must see the prior count decrement.
            word.fetch_and(!bit, Ordering::Release);
        }
    }

    // Clear holds the exclusive shard gate, so only removals can change bits.
    fn occupied_buckets(&self) -> impl Iterator<Item = &Slot<K, V>> {
        self.occupied
            .words()
            .iter()
            .enumerate()
            .flat_map(move |(index, word)| {
                let mut bits = word.load(Ordering::Acquire);
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let bit = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    Some(&self.buckets[index * Self::WORD_BITS + bit])
                })
            })
    }
}

struct ClearSlot<'a, K, V> {
    locked: Option<(&'a Slot<K, V>, SerialGuard<'a>)>,
    detached: Option<DetachedChain<K, V>>,
}

impl<K, V> ClearSlot<'_, K, V> {
    const EMPTY: Self = Self {
        locked: None,
        detached: None,
    };
}

#[cfg_attr(any(target_arch = "x86", target_arch = "x86_64"), repr(align(64)))]
struct Shard<K, V> {
    // New entries and traversal take the gate in shared mode. Point updates
    // take only the bucket lock, which clear acquires before detaching entries.
    gate: RwLock<()>,
    // Once published, slots stay at fixed addresses until the last map goes away.
    slots: OnceLock<Slots<K, V>>,
    count: AtomicUsize,
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
type AlignedShard<K, V> = Shard<K, V>;
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
type AlignedShard<K, V> = CachePadded<Shard<K, V>>;

impl<K: Eq + Hash, V> Shard<K, V> {
    fn new() -> Self {
        Self {
            gate: RwLock::new(()),
            slots: OnceLock::new(),
            count: AtomicUsize::new(0),
        }
    }

    fn insert(&self, slots: &Slots<K, V>, key: K, value: V, hash: u64) -> Option<(K, V)> {
        let index = slots.index(hash);
        let slot = &slots.buckets[index];

        if crate::core::is_builtin_scalar::<K>()
            && size_of::<V>() <= MAX_SHORT_BYTES
            && !slot.head.load(Ordering::Relaxed).is_null()
            && let Some(_guard) = slot.mutex.try_short_write()
        {
            let head = slot.head.load(Ordering::Relaxed);
            if !head.is_null() && unsafe { (*head).hash == hash && (*head).key == key } {
                // Built-in keys cannot call back into the map during equality.
                let old = unsafe { (&mut *head).replace_value(value) };
                return Some((key, old));
            }
        }

        // A replacement leaves the occupied set unchanged. Clear must take
        // this bucket's writer before it can detach the replacement.
        if !slot.head.load(Ordering::Relaxed).is_null() {
            let _guard = slot.mutex.write_guard();
            let head = slot.head.load(Ordering::Relaxed);
            if let Some(mut entry) = Self::find_entry(head, &key, hash) {
                // The bucket writer owns the matching value.
                let old = unsafe { entry.as_mut().replace_value(value) };
                return Some((key, old));
            }
            // Never block on the gate while holding a bucket.
            if let Ok(_gate) = self.gate.try_read() {
                self.insert_new(slots, index, head, key, value, hash);
                return None;
            }
        }

        // Structural changes follow gate-then-bucket order. Recheck the
        // chain under both locks because it may have changed in between.
        let _gate = self.gate.read().unwrap_or_else(PoisonError::into_inner);
        let _guard = slot.mutex.write_guard();
        let head = slot.head.load(Ordering::Relaxed);
        if let Some(mut entry) = Self::find_entry(head, &key, hash) {
            let old = unsafe { entry.as_mut().replace_value(value) };
            return Some((key, old));
        }

        self.insert_new(slots, index, head, key, value, hash);
        None
    }

    fn insert_new(
        &self,
        slots: &Slots<K, V>,
        index: usize,
        head: *mut Entry<K, V>,
        key: K,
        value: V,
        hash: u64,
    ) {
        let slot = &slots.buckets[index];
        let new_entry = if head.is_null() && !slot.inline.is_null() {
            // The bucket writer is the only thread that can reuse this slot.
            unsafe {
                slot.inline.write(Entry {
                    key,
                    value: ManuallyDrop::new(value),
                    hash,
                    next: AtomicPtr::new(null_mut()),
                });
            }
            slot.inline
        } else {
            if BucketStorage::<K, V>::INLINE_ENTRIES {
                slots.buckets.heap_flag().store(true, Ordering::Relaxed);
            }
            Entry::new(key, value, hash, head)
        };
        slot.head.store(new_entry, Ordering::Release);
        if head.is_null() {
            slots.set_occupied(index, true);
        }
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    fn find_entry(mut entry: *mut Entry<K, V>, key: &K, hash: u64) -> Option<NonNull<Entry<K, V>>> {
        while !entry.is_null() {
            // The caller owns the bucket writer for the entire traversal.
            unsafe {
                if (*entry).hash == hash && &(*entry).key == key {
                    return NonNull::new(entry);
                }
                entry = (*entry).next.load(Ordering::Relaxed);
            }
        }
        None
    }

    fn remove<Q: ?Sized>(&self, slots: &Slots<K, V>, hash: u64, key: &Q) -> Option<Entry<K, V>>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        let index = slots.index(hash);
        let slot = &slots.buckets[index];
        if BucketStorage::<K, V>::INLINE_ENTRIES
            && crate::core::is_builtin_scalar::<K>()
            && typeid::of::<K>() == typeid::of::<Q>()
            && let Some(_hold) = slot.mutex.try_short_write()
        {
            let head = slot.head.load(Ordering::Relaxed);
            if head.is_null() {
                return None;
            }
            if head == slot.inline {
                // Exact scalar equality cannot call user code, and this
                // entry can be moved out without freeing a heap node.
                return unsafe {
                    if (*head).hash == hash && (*head).key.borrow() == key {
                        self.count.fetch_sub(1, Ordering::Relaxed);
                        slot.head.store(null_mut(), Ordering::Release);
                        slots.set_occupied(index, false);
                        Some(head.read())
                    } else {
                        None
                    }
                };
            }
        }
        let _slot_guard = slot.mutex.write_guard();

        let mut cur = slot.head.load(Ordering::Acquire);
        let mut prev: *mut Entry<K, V> = null_mut();

        while !cur.is_null() {
            unsafe {
                if (*cur).hash == hash && (*cur).key.borrow() == key {
                    let next = (*cur).next.load(Ordering::Acquire);
                    self.count.fetch_sub(1, Ordering::Relaxed);
                    if prev.is_null() {
                        slot.head.store(next, Ordering::Release);
                        if next.is_null() {
                            slots.set_occupied(index, false);
                        }
                    } else {
                        (*prev).next.store(next, Ordering::Release);
                    }

                    return Some(if cur == slot.inline {
                        cur.read()
                    } else {
                        *Box::from_raw(cur)
                    });
                }
                prev = cur;
                cur = (*cur).next.load(Ordering::Acquire);
            }
        }

        None
    }

    fn contains<Q: ?Sized>(slot: &Slot<K, V>, hash: u64, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        let _slot_guard = slot.mutex.read_guard();

        let mut cur = slot.head.load(Ordering::Acquire);
        while !cur.is_null() {
            unsafe {
                if (*cur).hash == hash && (*cur).key.borrow() == key {
                    return true;
                }
                cur = (*cur).next.load(Ordering::Acquire);
            }
        }

        false
    }

    fn try_detach<'a>(
        &self,
        slots: &'a Slots<K, V>,
        scratch: &mut [ClearSlot<'a, K, V>],
    ) -> Option<usize> {
        // The exclusive shard gate prevents insertions. Removals can empty
        // buckets while we collect their locks, so verify each locked head.
        let mut count = 0;
        for slot in slots.occupied_buckets() {
            match slot.mutex.try_write_guard_without_callback() {
                Some(guard) => {
                    if !slot.head.load(Ordering::Relaxed).is_null() {
                        scratch[count].locked = Some((slot, guard));
                        count += 1;
                    }
                }
                None => {
                    assert!(
                        !slot.mutex.owned_by_current_thread(),
                        "clear while holding an AtomicHashMap guard"
                    );
                    for entry in &mut scratch[..count] {
                        entry.locked = None;
                    }
                    return None;
                }
            }
        }
        let occupied = &mut scratch[..count];
        for entry in &mut *occupied {
            let (slot, _guard) = entry.locked.as_ref().unwrap();
            let head = slot.head.load(Ordering::Relaxed);
            slot.head.store(null_mut(), Ordering::Relaxed);
            // A lone inline entry cannot need a destructor or deallocation.
            if head != slot.inline {
                entry.detached = Some(DetachedChain(head, slot.inline));
            }
        }
        for word in slots.occupied.words() {
            word.store(0, Ordering::Relaxed);
        }
        if BucketStorage::<K, V>::INLINE_ENTRIES {
            slots.buckets.heap_flag().store(false, Ordering::Relaxed);
        }
        self.count.store(0, Ordering::Relaxed);
        for entry in occupied {
            entry.locked = None;
        }
        Some(count)
    }

    fn try_clear_inline(&self, slots: &Slots<K, V>) -> bool {
        let mut locks: [Option<(&Slot<K, V>, ShortWrite<'_>)>; INLINE_CLEAR_BUCKETS] =
            [const { None }; INLINE_CLEAR_BUCKETS];
        for (entry, slot) in locks.iter_mut().zip(slots.occupied_buckets()) {
            let Some(hold) = slot.mutex.try_short_write() else {
                return false;
            };
            *entry = Some((slot, hold));
        }
        // The exclusive shard gate excludes insertions while the occupied
        // bucket holds exclude readers, replacements and removals.
        for (slot, _) in locks.iter().flatten() {
            slot.head.store(null_mut(), Ordering::Relaxed);
        }
        for word in slots.occupied.words() {
            word.store(0, Ordering::Relaxed);
        }
        self.count.store(0, Ordering::Relaxed);
        true
    }
}

impl<K, V> Shard<K, V> {
    #[inline]
    fn len(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }
}

struct DetachedChain<K, V>(*mut Entry<K, V>, *mut Entry<K, V>);
impl<K, V> Drop for DetachedChain<K, V> {
    fn drop(&mut self) {
        if !needs_drop::<K>() && !needs_drop::<V>() {
            // Clear can reuse inline storage as soon as it releases the lock.
            // The old inline address is only a sentinel for this detached chain.
            while !self.0.is_null() && self.0 != self.1 {
                let entry = unsafe { Box::from_raw(self.0) };
                self.0 = entry.next.load(Ordering::Relaxed);
            }
            return;
        }
        while !self.0.is_null() {
            unsafe {
                let entry = self.0;
                self.0 = (*entry).next.load(Ordering::Relaxed);
                // The recursive cleanup owns the remainder if either destructor panics.
                let remainder = DetachedChain(self.0, null_mut());
                self.0 = null_mut();
                let mut boxed = Box::from_raw(entry);
                ManuallyDrop::drop(&mut boxed.value);
                drop(boxed);
                self.0 = remainder.0;
                std::mem::forget(remainder);
            }
        }
    }
}
/// Inner structure with reference counting
struct Inner<K, V, S> {
    shift: usize,
    shard_amount: usize,
    capacity_per_shard: usize,
    shards: OnceLock<ShardStorage<K, V>>,
    compact: Option<Compact<K, V, S>>,
    hasher: S,
    hasher_lock: SerialMutex,
    // Set only during unique construction with a statically proven Sync S.
    hasher_parallel: bool,
    ref_count: AtomicUsize,
}

struct ShardStorage<K, V> {
    shards: NonNull<[AlignedShard<K, V>]>,
    allocated: AtomicUsize,
    lookup: Option<DenseLookup<K, V>>,
}

struct DenseLookup<K, V> {
    start: u64,
    slots: Box<[*const Slot<K, V>]>,
}

#[inline]
fn integer_key<K: ?Sized>(key: &K) -> Option<u64> {
    let id = typeid::of::<K>();
    macro_rules! scalar {
        ($($kind:ty),+) => {
            $(if id == std::any::TypeId::of::<$kind>() {
                // Exact primitive identity guarantees size, alignment, and validity.
                return Some(unsafe { *ptr::from_ref(key).cast::<$kind>() } as u64);
            })+
        };
    }
    scalar!(
        usize, u64, u32, u16, u8, isize, i64, i32, i16, i8, char, bool
    );
    None
}

impl<K, V> DenseLookup<K, V> {
    fn new<'a>(keys: impl Iterator<Item = &'a K>, count: usize) -> Option<Self>
    where
        K: 'a,
    {
        if count < 2 {
            return None;
        }
        let mut start = u64::MAX;
        let mut end = 0;
        for key in keys {
            let key = integer_key(key)?;
            start = start.min(key);
            end = end.max(key);
        }
        let span = usize::try_from(end.checked_sub(start)?.checked_add(1)?).ok()?;
        if span > 2 * count {
            return None;
        }
        Some(Self {
            start,
            slots: vec![ptr::null(); span].into_boxed_slice(),
        })
    }

    #[inline]
    fn get<Q: ?Sized>(&self, key: &Q) -> Option<&Slot<K, V>> {
        let index = usize::try_from(integer_key(key)?.wrapping_sub(self.start)).ok()?;
        let slot = *self.slots.get(index)?;
        // Non-null pointers come from shard buckets, which never move.
        unsafe { slot.as_ref() }
    }
}

impl<K: Eq + Hash, V> ShardStorage<K, V> {
    fn new(amount: usize) -> Self {
        let layout = Layout::array::<AlignedShard<K, V>>(amount).expect("map capacity overflow");
        let allocation =
            NonNull::new(unsafe { alloc(layout) }).unwrap_or_else(|| handle_alloc_error(layout));
        let shards = allocation.cast::<AlignedShard<K, V>>();
        for index in 0..amount {
            unsafe { shards.add(index).write(AlignedShard::from(Shard::new())) };
        }
        Self {
            shards: NonNull::slice_from_raw_parts(shards, amount),
            allocated: AtomicUsize::new(0),
            lookup: None,
        }
    }

    #[inline]
    fn slots(&self, index: usize, capacity: usize) -> &Slots<K, V> {
        self[index].slots.get_or_init(|| {
            let slots = Slots::new(capacity);
            // Mark the shard before publishing its buckets to any inserter.
            if self.len() <= usize::BITS as usize {
                self.allocated.fetch_or(1 << index, Ordering::Release);
            }
            slots
        })
    }

    fn initialized(&self) -> impl Iterator<Item = &AlignedShard<K, V>> {
        let mut all = self.iter();
        let mut mask = self.allocated.load(Ordering::Acquire);
        std::iter::from_fn(move || {
            if self.len() > usize::BITS as usize {
                return all.next();
            }
            if mask == 0 {
                return None;
            }
            let index = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            Some(&self[index])
        })
    }
}

impl<K, V> Deref for ShardStorage<K, V> {
    type Target = [AlignedShard<K, V>];

    fn deref(&self) -> &Self::Target {
        // The tail allocation stays live until the last map handle drops.
        unsafe { self.shards.as_ref() }
    }
}

impl<K, V> Drop for ShardStorage<K, V> {
    fn drop(&mut self) {
        let layout = Layout::array::<AlignedShard<K, V>>(self.shards.len()).unwrap();
        let _allocation = BucketAllocation(self.shards.cast(), layout);
        unsafe { ptr::drop_in_place(self.shards.as_ptr()) };
    }
}

impl<K, V, S> Inner<K, V, S> {
    #[inline]
    fn determine_shard(&self, hash: u64) -> usize {
        ((hash as usize) << 7) >> self.shift
    }

    #[inline]
    fn shard<'a>(&self, shards: &'a ShardStorage<K, V>, hash: u64) -> &'a Shard<K, V> {
        // Every published storage array has shard_amount entries, and shift
        // keeps the index below that power of two.
        unsafe { shards.get_unchecked(self.determine_shard(hash)) }
    }
}

struct Compact<K, V, S> {
    entries: UnsafeCell<CompactEntries<K, V, S>>,
    // The low bit serializes scalar operations. Releasing it publishes
    // the current count or seals this backend after sharding.
    state: AtomicUsize,
    hint: usize,
}

enum CompactEntries<K, V, S> {
    Empty(S),
    Dense(Box<DenseEntries<K, V>>, S),
    Hashed(HashMap<K, V, S>),
}

struct DenseEntries<K, V> {
    pairs: Vec<(K, V)>,
    start: u64,
    holes: usize,
    removed: [u64; DENSE_WORDS],
}

impl<K, V> DenseEntries<K, V> {
    fn new(capacity: usize) -> Self {
        Self {
            pairs: Vec::with_capacity(capacity),
            start: 0,
            holes: 0,
            removed: [0; DENSE_WORDS],
        }
    }

    #[inline]
    fn position(&self, key: u64) -> Option<usize> {
        usize::try_from(key.wrapping_sub(self.start)).ok()
    }

    #[inline]
    fn bit(index: usize) -> (usize, u64) {
        (index / 64, 1 << (index % 64))
    }

    #[inline]
    fn is_removed(&self, index: usize) -> bool {
        let (word, bit) = Self::bit(index);
        self.removed[word] & bit != 0
    }

    #[inline]
    fn insert(
        &mut self,
        index_key: u64,
        key: K,
        value: V,
        limit: usize,
    ) -> Result<Option<V>, (K, V)> {
        if self.pairs.is_empty() {
            self.start = index_key;
        }
        let Some(index) = self.position(index_key) else {
            return Err((key, value));
        };
        let length = self.pairs.len();
        if index == length && index < limit {
            self.pairs.push((key, value));
            return Ok(None);
        }
        let Some(pair) = self.pairs.get_mut(index) else {
            return Err((key, value));
        };
        let (word, bit) = Self::bit(index);
        let old = std::mem::replace(&mut pair.1, value);
        if self.removed[word] & bit == 0 {
            return Ok(Some(old));
        }
        self.removed[word] &= !bit;
        self.holes -= 1;
        Ok(None)
    }

    #[inline]
    fn remove(&mut self, key: u64) -> Option<V> {
        let index = self.position(key)?;
        let pair = self.pairs.get(index)?;
        let (word, bit) = Self::bit(index);
        if self.removed[word] & bit != 0 {
            return None;
        }
        self.removed[word] |= bit;
        self.holes += 1;
        // Compact mode only admits built-in scalars. The removed value is
        // Copy, so the tombstone may leave these bytes initialized.
        Some(unsafe { ptr::read(&pair.1) })
    }

    fn clear(&mut self) {
        self.pairs.clear();
        if self.holes != 0 {
            self.removed.fill(0);
            self.holes = 0;
        }
    }
}

impl<K, V, S> CompactEntries<K, V, S> {
    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Empty(_) => 0,
            Self::Dense(entries, _) => entries.pairs.len() - entries.holes,
            Self::Hashed(entries) => entries.len(),
        }
    }
}

impl<K: Eq + Hash, V, S: BuildHasher> CompactEntries<K, V, S> {
    fn into_hashed(self) -> HashMap<K, V, S> {
        match self {
            Self::Empty(hasher) => HashMap::with_hasher(hasher),
            Self::Hashed(entries) => entries,
            Self::Dense(entries, hasher) => {
                let mut hashed =
                    HashMap::with_capacity_and_hasher(entries.pairs.len() - entries.holes, hasher);
                let removed = entries.removed;
                hashed.extend(
                    entries
                        .pairs
                        .into_iter()
                        .enumerate()
                        .filter_map(|(index, pair)| {
                            let (word, bit) = DenseEntries::<K, V>::bit(index);
                            (removed[word] & bit == 0).then_some(pair)
                        }),
                );
                hashed
            }
        }
    }

    #[inline]
    fn remove<Q: ?Sized + Hash + Eq>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        match self {
            Self::Empty(_) => None,
            Self::Dense(entries, _) => entries.remove(integer_key(key)?),
            Self::Hashed(entries) => entries.remove(key),
        }
    }

    #[inline]
    fn contains<Q: ?Sized + Hash + Eq>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        match self {
            Self::Empty(_) => false,
            Self::Dense(entries, _) => integer_key(key)
                .and_then(|key| entries.position(key))
                .is_some_and(|index| index < entries.pairs.len() && !entries.is_removed(index)),
            Self::Hashed(entries) => entries.contains_key(key),
        }
    }

    #[inline]
    fn clear(&mut self) {
        match self {
            Self::Empty(_) => {}
            Self::Dense(entries, _) => entries.clear(),
            Self::Hashed(entries) => entries.clear(),
        }
    }

    #[inline]
    fn snapshot<KC, VC>(&self) -> Vec<(KC, VC)>
    where
        K: Clone + Into<KC>,
        V: Clone + Into<VC>,
    {
        match self {
            Self::Empty(_) => Vec::new(),
            Self::Dense(entries, _) if entries.holes == 0 => entries
                .pairs
                .iter()
                .map(|(key, value)| (key.clone().into(), value.clone().into()))
                .collect(),
            Self::Dense(entries, _) => {
                let mut snapshot = Vec::with_capacity(self.len());
                snapshot.extend(entries.pairs.iter().enumerate().filter_map(
                    |(index, (key, value))| {
                        (!entries.is_removed(index))
                            .then(|| (key.clone().into(), value.clone().into()))
                    },
                ));
                snapshot
            }
            Self::Hashed(entries) => entries
                .iter()
                .map(|(key, value)| (key.clone().into(), value.clone().into()))
                .collect(),
        }
    }
}

struct CompactHold<'a> {
    state: &'a AtomicUsize,
    published: usize,
}

impl Drop for CompactHold<'_> {
    #[inline]
    fn drop(&mut self) {
        self.state.store(self.published, Ordering::Release);
    }
}

impl<K, V, S> Compact<K, V, S> {
    // Budget for spare buckets, control bytes, and a power-of-two growth step.
    const MAX_ENTRIES: usize = COMPACT_TABLE_BYTES / 4 / (size_of::<(K, V)>() + 1);

    fn new(hasher: S, hint: usize) -> Self {
        Self {
            entries: UnsafeCell::new(CompactEntries::Empty(hasher)),
            state: AtomicUsize::new(0),
            hint,
        }
    }

    #[inline]
    fn len(&self) -> Option<usize> {
        let state = self.state.load(Ordering::Acquire);
        (state != PROMOTED).then_some(state >> 1)
    }

    #[inline]
    fn lock(&self) -> Option<CompactHold<'_>> {
        let state = self.state.load(Ordering::Relaxed);
        if let Some(hold) = self.try_lock(state) {
            return Some(hold);
        }
        self.lock_contended()
    }

    #[inline]
    fn try_lock(&self, state: usize) -> Option<CompactHold<'_>> {
        if state & COMPACT_LOCKED != 0 {
            return None;
        }
        self.state
            .compare_exchange(
                state,
                state | COMPACT_LOCKED,
                Ordering::Acquire,
                Ordering::Relaxed,
            )
            .ok()
            .map(|_| CompactHold {
                state: &self.state,
                published: state,
            })
    }

    #[cold]
    fn lock_contended(&self) -> Option<CompactHold<'_>> {
        let backoff = crate::sync::Backoff::short();
        loop {
            let state = self.state.load(Ordering::Relaxed);
            if state == PROMOTED {
                return None;
            }
            if let Some(hold) = self.try_lock(state) {
                return Some(hold);
            }
            backoff.snooze();
        }
    }

    #[inline]
    fn try_read<R>(&self, f: impl FnOnce(&CompactEntries<K, V, S>) -> R) -> Option<R> {
        let _hold = self.lock()?;
        Some(f(unsafe { &*self.entries.get() }))
    }

    // Hashing, equality, moves and conversions in this mode cannot invoke
    // user code.
    #[inline]
    fn try_apply<R>(&self, f: impl FnOnce(&mut CompactEntries<K, V, S>) -> R) -> Option<R> {
        let mut hold = self.lock()?;
        let entries = unsafe { &mut *self.entries.get() };
        let result = f(entries);
        hold.published = entries.len() << 1;
        Some(result)
    }
}

impl<K: Eq + Hash, V, S: BuildHasher + Clone> Compact<K, V, S> {
    #[inline]
    fn try_insert(&self, key: K, value: V) -> Result<Option<V>, (K, V)> {
        let Some(mut hold) = self.lock() else {
            return Err((key, value));
        };
        let table = unsafe { &mut *self.entries.get() };
        let (key, value) = if let CompactEntries::Dense(entries, _) = table {
            let index = integer_key(&key).expect("dense key is integral");
            match entries.insert(index, key, value, Self::MAX_ENTRIES.min(DENSE_KEYS)) {
                Ok(old) => {
                    if old.is_none() {
                        hold.published += 2;
                    }
                    return Ok(old);
                }
                Err(entry) => entry,
            }
        } else if let CompactEntries::Empty(hasher) = table
            && let Some(index) = integer_key(&key)
        {
            let mut entries = Box::new(DenseEntries::new(self.hint.min(DENSE_KEYS).max(4)));
            let old = entries.insert(index, key, value, Self::MAX_ENTRIES.min(DENSE_KEYS));
            debug_assert!(matches!(old, Ok(None)));
            *table = CompactEntries::Dense(entries, hasher.clone());
            hold.published = 2;
            return Ok(None);
        } else {
            (key, value)
        };
        let entries = Self::hashed(table, self.hint);
        let capacity = entries.capacity();
        if entries.len() == capacity {
            if capacity >= Self::MAX_ENTRIES {
                return Err((key, value));
            }
            if capacity == 0 && self.hint != 0 {
                entries.reserve(self.hint);
            }
        }
        let old = entries.insert(key, value);
        if old.is_none() {
            hold.published += 2;
        }
        Ok(old)
    }

    #[inline]
    fn hashed(table: &mut CompactEntries<K, V, S>, capacity: usize) -> &mut HashMap<K, V, S> {
        if let CompactEntries::Hashed(entries) = table {
            return entries;
        }
        Self::convert_to_hashed(table, capacity)
    }

    #[cold]
    fn convert_to_hashed(
        table: &mut CompactEntries<K, V, S>,
        capacity: usize,
    ) -> &mut HashMap<K, V, S> {
        let hasher = match table {
            CompactEntries::Empty(hasher) | CompactEntries::Dense(_, hasher) => hasher.clone(),
            CompactEntries::Hashed(_) => unreachable!(),
        };
        let previous = std::mem::replace(table, CompactEntries::Empty(hasher));
        let mut hashed = previous.into_hashed();
        if hashed.capacity() < capacity {
            hashed.reserve(capacity - hashed.len());
        }
        *table = CompactEntries::Hashed(hashed);
        let CompactEntries::Hashed(entries) = table else {
            unreachable!()
        };
        entries
    }
}

/// Thread-safe HashMap with sharded storage and reference counting
#[repr(transparent)]
pub struct AtomicHashMap<K, V, S = RandomState> {
    inner: *const Inner<K, V, S>,
}

// Bucket read groups serialize all access to keys and values between threads.
// Builders are serialized too, unless construction proved S: Sync. Returned
// read guards can cross threads only when their V (or S) is Sync.
unsafe impl<K: Send, V: Send, S: Send> Send for AtomicHashMap<K, V, S> {}
unsafe impl<K: Send, V: Send, S: Send> Sync for AtomicHashMap<K, V, S> {}

impl<K, V, S> UnwindSafe for AtomicHashMap<K, V, S> {}
impl<K, V, S> RefUnwindSafe for AtomicHashMap<K, V, S> {}

impl<K: Eq + Hash, V> AtomicHashMap<K, V, RandomState> {
    pub fn new() -> Self {
        Self::with_capacity(0)
    }

    /// Sets the configured bucket capacity for lazy storage.
    pub fn with_capacity(capacity: usize) -> Self {
        Self::with_capacity_and_hasher(capacity, RandomState::default()).parallel_builder(capacity)
    }

    pub fn with_shard_amount(shard_amount: usize) -> Self {
        Self::with_capacity_hasher_and_shard_amount(0, RandomState::default(), shard_amount)
            .parallel_builder(0)
    }

    fn parallel_builder(self, hint: usize) -> Self {
        // Only default constructors call this, before any handle is shared.
        let inner = unsafe { &mut *self.inner.cast_mut() };
        inner.hasher_parallel = true;
        if crate::core::is_builtin_scalar::<K>()
            && crate::core::is_builtin_scalar::<V>()
            && hint <= Compact::<K, V, RandomState>::MAX_ENTRIES
        {
            inner.compact = Some(Compact::new(inner.hasher.clone(), hint));
        }
        self
    }
}

impl<K: Eq + Hash, V, S: BuildHasher + Clone> AtomicHashMap<K, V, S> {
    pub fn with_hasher(hasher: S) -> Self {
        Self::with_capacity_and_hasher(0, hasher)
    }

    /// Sets the bucket capacity, allocated per shard on its first insertion.
    pub fn with_capacity_and_hasher(capacity: usize, hasher: S) -> Self {
        Self::with_capacity_hasher_and_shard_amount(capacity, hasher, DEFAULT_SHARD_AMOUNT)
    }

    /// Sets the shard count and the bucket capacity, allocated on first insertion per shard.
    pub fn with_capacity_hasher_and_shard_amount(
        mut capacity: usize,
        hasher: S,
        shard_amount: usize,
    ) -> Self {
        assert!(shard_amount > 1, "shard_amount must be > 1");
        assert!(
            shard_amount.is_power_of_two(),
            "shard_amount must be power of 2"
        );

        let shift = std::mem::size_of::<usize>() * 8 - shard_amount.trailing_zeros() as usize;

        if capacity != 0 {
            capacity = capacity
                .checked_add(shard_amount - 1)
                .expect("map capacity overflow")
                & !(shard_amount - 1);
        }

        let capacity_per_shard = if capacity == 0 {
            16
        } else {
            capacity / shard_amount
        };

        Layout::array::<AlignedShard<K, V>>(shard_amount).expect("map capacity overflow");
        let value = Inner {
            shift,
            shard_amount,
            capacity_per_shard,
            shards: OnceLock::new(),
            compact: None,
            hasher,
            hasher_lock: SerialMutex::new(),
            hasher_parallel: false,
            ref_count: AtomicUsize::new(1),
        };
        Self {
            inner: Box::into_raw(Box::new(value)),
        }
    }

    #[inline]
    fn hash<Q: ?Sized + Hash>(&self, key: &Q) -> u64 {
        let inner = self.inner();
        if inner.hasher_parallel {
            return inner.hasher.hash_one(key);
        }
        let mut hasher = {
            let _guard = inner.hasher_lock.read_guard();
            inner.hasher.build_hasher()
        };
        key.hash(&mut hasher);
        hasher.finish()
    }

    #[inline]
    fn guarded_shards(&self) -> Option<&ShardStorage<K, V>> {
        let inner = self.inner();
        if let Some(shards) = inner.shards.get() {
            return Some(shards);
        }
        if let Some(compact) = &inner.compact
            && compact.len() != Some(0)
        {
            self.promote(compact);
            return inner.shards.get();
        }
        None
    }

    #[cold]
    fn promote(&self, compact: &Compact<K, V, S>) {
        let Some(mut hold) = compact.lock() else {
            return;
        };
        let inner = self.inner();
        let mut shards = ShardStorage::new(inner.shard_amount);
        let entries = unsafe { &mut *compact.entries.get() };
        // Compact mode uses a cloned RandomState and built-in types. Hash,
        // equality, and destruction here therefore cannot call user code.
        let previous =
            std::mem::replace(entries, CompactEntries::Empty(inner.hasher.clone())).into_hashed();
        let mut lookup = DenseLookup::new(previous.keys(), previous.len());
        for (key, value) in previous {
            let index = lookup
                .as_ref()
                .map(|lookup| (integer_key(&key).unwrap() - lookup.start) as usize);
            let hash = index.map(|_| self.hash(&key));
            self.insert_sharded(&shards, key, value);
            if let (Some(lookup), Some(index), Some(hash)) = (&mut lookup, index, hash) {
                let shard = inner.shard(&shards, hash);
                let slot = shard.slots.get().unwrap().slot(hash);
                lookup.slots[index] = ptr::from_ref(slot);
            }
        }
        shards.lookup = lookup;
        assert!(inner.shards.set(shards).is_ok());
        hold.published = PROMOTED;
    }

    #[inline]
    fn insert_sharded(&self, shards: &ShardStorage<K, V>, key: K, value: V) -> Option<V> {
        let hash = self.hash(&key);
        let inner = self.inner();
        let index = inner.determine_shard(hash);
        let shard = &shards[index];
        let slots = shards.slots(index, inner.capacity_per_shard);
        let replaced = shard.insert(slots, key, value, hash);
        replaced.map(|(_key, value)| value)
    }

    #[inline]
    pub fn insert(&self, key: K, value: V) -> Option<V> {
        let (key, value) = if let Some(compact) = self.compact() {
            match compact.try_insert(key, value) {
                Ok(old) => return old,
                Err(pair) => {
                    self.promote(compact);
                    pair
                }
            }
        } else {
            (key, value)
        };
        let inner = self.inner();
        let shards = inner
            .shards
            .get_or_init(|| ShardStorage::new(inner.shard_amount));
        self.insert_sharded(shards, key, value)
    }

    #[inline]
    fn guarded_slot<Q: ?Sized + Hash + Eq, const READ: bool>(
        &self,
        key: &Q,
    ) -> Option<(&Slot<K, V>, u64)>
    where
        K: Borrow<Q>,
    {
        let inner = self.inner();
        let scalar =
            crate::core::is_builtin_scalar::<K>() && typeid::of::<K>() == typeid::of::<Q>();
        let shards = if scalar && inner.hasher_parallel {
            let shards = self.guarded_shards()?;
            if let Some(slot) = shards.lookup.as_ref().and_then(|lookup| lookup.get(key)) {
                // The exact-primitive lookup compares the key without using a stored hash.
                return Some((slot, 0));
            }
            Some(shards)
        } else {
            None
        };
        let hash = self.hash(key);
        let shards = shards.or_else(|| self.guarded_shards())?;
        let slots = inner.shard(shards, hash).slots.get()?;
        let slot = slots.slot(hash);
        if READ
            && slots.buckets.len() >= Slots::<K, V>::WORD_BITS
            && slot.head.load(Ordering::Relaxed).is_null()
        {
            return None;
        }
        Some((slot, hash))
    }

    #[inline]
    pub fn get<Q: ?Sized>(&self, key: &Q) -> Option<WatchGuardRef<'_, V>>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        let (slot, hash) = self.guarded_slot::<Q, true>(key)?;
        let slot_guard = slot.mutex.read_guard();

        let mut cur = slot.head.load(Ordering::Relaxed);
        while !cur.is_null() {
            unsafe {
                if (crate::core::is_builtin_scalar::<K>() && typeid::of::<K>() == typeid::of::<Q>()
                    || (*cur).hash == hash)
                    && (*cur).key.borrow() == key
                {
                    // Pass a raw pointer to the mutex, not a clone
                    let owner = slot_guard.owner_token();
                    std::mem::forget(slot_guard);
                    return Some(WatchGuardRef::serial(&(*cur).value, &slot.mutex, owner));
                }
                cur = (*cur).next.load(Ordering::Relaxed);
            }
        }

        None
    }

    pub fn with<Q: ?Sized, R>(&self, key: &Q, f: impl FnOnce(&V) -> R) -> Option<R>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        self.get(key).map(|guard| f(&guard))
    }

    #[inline]
    pub fn get_mut<Q: ?Sized>(&self, key: &Q) -> Option<WatchGuardMut<'_, V>>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        let (slot, hash) = self.guarded_slot::<Q, false>(key)?;
        let slot_guard = slot.mutex.write_guard();

        let mut cur = slot.head.load(Ordering::Relaxed);
        while !cur.is_null() {
            unsafe {
                if (crate::core::is_builtin_scalar::<K>() && typeid::of::<K>() == typeid::of::<Q>()
                    || (*cur).hash == hash)
                    && (*cur).key.borrow() == key
                {
                    std::mem::forget(slot_guard);
                    return Some(WatchGuardMut::serial(&mut *(*cur).value, &slot.mutex));
                }
                cur = (*cur).next.load(Ordering::Relaxed);
            }
        }

        None
    }

    pub fn with_mut<Q: ?Sized, R>(&self, key: &Q, f: impl FnOnce(&mut V) -> R) -> Option<R>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        self.get_mut(key).map(|mut guard| f(&mut guard))
    }

    pub fn remove<Q: ?Sized>(&self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        if typeid::of::<K>() == typeid::of::<Q>()
            && let Some(compact) = &self.inner().compact
            && let Some(removed) = compact.try_apply(|entries| entries.remove(key))
        {
            return removed;
        }
        let hash = self.hash(key);
        let shard = self.inner().shard(self.guarded_shards()?, hash);
        let slots = shard.slots.get()?;
        let removed = shard.remove(slots, hash, key);
        removed.map(|entry| {
            let Entry { key, value, .. } = entry;
            let value = ManuallyDrop::into_inner(value);
            drop(key);
            value
        })
    }

    pub fn contains_key<Q: ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        if typeid::of::<K>() == typeid::of::<Q>()
            && let Some(compact) = self.compact()
            && let Some(contains) = compact.try_read(|entries| entries.contains(key))
        {
            return contains;
        }
        let hash = self.hash(key);
        let Some(shards) = self.guarded_shards() else {
            return false;
        };
        let shard = self.inner().shard(shards, hash);
        let Some(slots) = shard.slots.get() else {
            return false;
        };
        Shard::contains(slots.slot(hash), hash, key)
    }

    pub fn clear(&self) {
        if let Some(compact) = self.compact()
            && compact.try_apply(CompactEntries::clear).is_some()
        {
            return;
        }
        if let Some(shards) = self.inner().shards.get() {
            self.clear_shards(shards);
        }
    }

    #[cold]
    fn clear_shards(&self, shards: &ShardStorage<K, V>) {
        let mut inline = [const { ClearSlot::EMPTY }; INLINE_CLEAR_BUCKETS];
        let mut overflow = Vec::new();
        for shard in shards.initialized() {
            let Some(slots) = shard.slots.get() else {
                continue;
            };
            let backoff = crate::sync::Backoff::new();
            let mut checked = false;
            let (len, used_overflow) = loop {
                let gate = match shard.gate.try_write() {
                    Ok(gate) => Some(gate),
                    Err(TryLockError::Poisoned(error)) => Some(error.into_inner()),
                    Err(TryLockError::WouldBlock) => None,
                };
                if let Some(_gate) = gate {
                    let count = shard.len().min(slots.buckets.len());
                    if count == 0 {
                        break (0, false);
                    }
                    if BucketStorage::<K, V>::INLINE_ENTRIES
                        && slots.buckets.len() <= inline.len()
                        && !slots.buckets.heap_flag().load(Ordering::Relaxed)
                        && shard.try_clear_inline(slots)
                    {
                        break (0, false);
                    }
                    let used_overflow = count > inline.len();
                    let scratch = if used_overflow {
                        if overflow.len() < count {
                            overflow.resize_with(count, || ClearSlot::EMPTY);
                        }
                        &mut overflow[..count]
                    } else {
                        &mut inline[..count]
                    };
                    if let Some(len) = shard.try_detach(slots, scratch) {
                        break (len, used_overflow);
                    }
                }
                // No gate or bucket locks are held here. A guard on a later shard
                // can prevent another thread from releasing a guard on this one.
                if !checked {
                    Self::check_clear_reentrancy(shards);
                    checked = true;
                }
                backoff.snooze();
            };
            // Detached values are destroyed after releasing every lock.
            let scratch = if used_overflow {
                &mut overflow[..len]
            } else {
                &mut inline[..len]
            };
            for entry in scratch {
                drop(entry.detached.take());
            }
        }
    }

    #[cold]
    fn check_clear_reentrancy(shards: &ShardStorage<K, V>) {
        for shard in shards.initialized() {
            if let Some(slots) = shard.slots.get() {
                assert!(
                    slots
                        .buckets
                        .iter()
                        .all(|slot| !slot.mutex.owned_by_current_thread()),
                    "reentrant AtomicHashMap clear"
                );
            }
        }
    }

    #[inline]
    /// Borrows the builder under a guard, including builders that are !Sync.
    pub fn hasher(&self) -> WatchGuardRef<'_, S> {
        let inner = self.inner();
        let owner = inner.hasher_lock.lock_read();
        WatchGuardRef::serial(&inner.hasher, &inner.hasher_lock, owner)
    }

    /// Borrows a Sync builder without a guard, for APIs requiring an explicit &S.
    pub fn hasher_ref(&self) -> &S
    where
        S: Sync,
    {
        &self.inner().hasher
    }

    pub fn as_vec<KC, VC>(&self) -> Vec<(KC, VC)>
    where
        K: Clone + Into<KC>,
        V: Clone + Into<VC>,
    {
        if typeid::of::<K>() == typeid::of::<KC>()
            && typeid::of::<V>() == typeid::of::<VC>()
            && let Some(compact) = &self.inner().compact
            && let Some(result) = compact.try_read(CompactEntries::snapshot)
        {
            return result;
        }
        let Some(shards) = self.guarded_shards() else {
            return Vec::new();
        };
        let mut result = Vec::with_capacity(self.len());

        for shard in shards.initialized() {
            let Some(slots) = shard.slots.get() else {
                continue;
            };
            let _gate = shard.gate.read().unwrap_or_else(PoisonError::into_inner);
            for slot in slots.occupied_buckets() {
                let _slot_guard = slot.mutex.read_guard();

                let mut cur = slot.head.load(Ordering::Acquire);
                while !cur.is_null() {
                    unsafe {
                        let entry = &*cur;
                        result.push((entry.key.clone().into(), (*entry.value).clone().into()));
                        cur = entry.next.load(Ordering::Acquire);
                    }
                }
            }
        }

        result
    }
}

// Methods without generic constraints
impl<K, V, S> AtomicHashMap<K, V, S> {
    #[inline]
    fn inner(&self) -> &Inner<K, V, S> {
        unsafe { &*self.inner }
    }

    #[inline]
    fn compact(&self) -> Option<&Compact<K, V, S>> {
        self.inner()
            .compact
            .as_ref()
            .filter(|compact| compact.len().is_some())
    }

    #[inline]
    pub fn len(&self) -> usize {
        if let Some(len) = self.inner().compact.as_ref().and_then(Compact::len) {
            return len;
        }
        self.inner()
            .shards
            .get()
            .map_or(0, |shards| shards.iter().map(|shard| shard.len()).sum())
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        if let Some(len) = self.inner().compact.as_ref().and_then(Compact::len) {
            return len == 0;
        }
        self.inner()
            .shards
            .get()
            .is_none_or(|shards| shards.iter().all(|shard| shard.len() == 0))
    }

    /// Returns the configured capacity, including shards with no allocation yet.
    pub fn capacity(&self) -> usize {
        let inner = self.inner();
        inner.capacity_per_shard * inner.shard_amount
    }
}

impl<K, V, S> Clone for AtomicHashMap<K, V, S> {
    fn clone(&self) -> Self {
        crate::core::increment_ref_count(&self.inner().ref_count);
        Self { inner: self.inner }
    }
}

impl<K, V, S> Drop for AtomicHashMap<K, V, S> {
    fn drop(&mut self) {
        if self.inner().ref_count.fetch_sub(1, Ordering::Release) == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            unsafe { drop(Box::from_raw(self.inner.cast_mut())) };
        }
    }
}

impl<K, V, S> fmt::Debug for AtomicHashMap<K, V, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AtomicHashMap")
            .field("shards", &self.inner().shard_amount)
            .field("len", &self.len())
            .field("ref_count", &self.inner().ref_count.load(Ordering::Relaxed))
            .finish()
    }
}

impl<K: Eq + Hash, V> Default for AtomicHashMap<K, V, RandomState> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{AtomicHashMap, INLINE_CLEAR_BUCKETS};
    use std::hash::{BuildHasherDefault, Hasher};
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn dense_keys_preserve_holes_and_guard_access_after_fallback() {
        let map = AtomicHashMap::<u64, u64>::new();
        for key in 10..17 {
            assert_eq!(map.insert(key, key * 2), None);
        }
        assert_eq!(map.remove(&12), Some(24));
        assert_eq!(map.remove(&12), None);
        assert!(!map.contains_key(&12));
        assert_eq!(map.as_vec::<u64, u64>().len(), 6);
        assert_eq!(map.insert(12, 90), None);
        assert_eq!(map.remove(&13), Some(26));

        // This key changes the compact table's layout and guarded access
        // then publishes sharded storage with the same lookups.
        assert_eq!(map.insert(100, 1000), None);
        assert_eq!(*map.get(&12).unwrap(), 90);
        assert!(map.get(&13).is_none());
        *map.get_mut(&100).unwrap() = 2000;
        assert_eq!(map.len(), 7);
        assert_eq!(map.remove(&100), Some(2000));
    }

    #[test]
    fn compact_promotion_preserves_concurrent_inserts_and_transferred_guards() {
        let map = AtomicHashMap::<usize, usize>::with_capacity(64);
        for key in 0..32 {
            map.insert(key, key + 1);
        }
        assert!(map.inner().shards.get().is_none());
        assert_eq!(map.as_vec::<usize, usize>().len(), 32);

        let start = Barrier::new(2);
        thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                for key in 32..64 {
                    assert_eq!(map.insert(key, key + 1), None);
                }
            });
            start.wait();
            let guard = map.get(&15).unwrap();
            scope.spawn(move || assert_eq!(*guard, 16));
        });

        assert!(map.compact().is_none());
        assert_eq!(map.capacity(), 64);
        assert_eq!(map.len(), 64);
        for key in 0..64 {
            assert_eq!(map.remove(&key), Some(key + 1));
        }
        assert!(map.is_empty());
    }

    #[test]
    fn clear_reuses_scratch_for_dense_and_sparse_shards_with_collisions() {
        #[derive(Default)]
        struct Identity(u64);

        impl Hasher for Identity {
            fn write(&mut self, _: &[u8]) {
                unreachable!();
            }

            fn write_u64(&mut self, value: u64) {
                self.0 = value;
            }

            fn finish(&self) -> u64 {
                self.0
            }
        }

        let map = AtomicHashMap::with_capacity_hasher_and_shard_amount(
            256,
            BuildHasherDefault::<Identity>::default(),
            2,
        );
        for count in [INLINE_CLEAR_BUCKETS + 1, 2, INLINE_CLEAR_BUCKETS + 2] {
            for key in 0..count as u64 {
                map.insert(key, key);
                map.insert(key + 128, key);
            }
            assert_eq!(map.len(), count * 2);
            // Remove the inline tail while its heap-allocated collision is
            // still live, then exercise reuse after the bucket is cleared.
            assert_eq!(map.remove(&0), Some(0));
            assert_eq!(map.with(&128, |value| *value), Some(0));
            map.clear();
            assert!(map.is_empty());
            assert!(map.as_vec::<u64, u64>().is_empty());
        }
    }

    #[test]
    fn first_concurrent_inserts_allocate_only_the_target_shard() {
        let map = AtomicHashMap::with_capacity(4097);
        let allocated = || {
            map.inner()
                .shards
                .get()
                .iter()
                .flat_map(|shards| shards.iter())
                .filter(|shard| shard.slots.get().is_some())
                .count()
        };
        assert_eq!(map.capacity(), 4160);
        assert!(map.get(&0).is_none());
        assert!(map.get_mut(&0).is_none());
        assert!(!map.contains_key(&0));
        assert_eq!(map.remove(&0), None);
        map.clear();
        assert!(map.as_vec::<usize, usize>().is_empty());
        assert_eq!(allocated(), 0);

        let shard = map.inner().determine_shard(map.hash(&0usize));
        let keys: Vec<usize> = (0..)
            .filter(|key| map.inner().determine_shard(map.hash(key)) == shard)
            .take(4)
            .collect();
        let start = Barrier::new(keys.len());
        thread::scope(|scope| {
            for &key in &keys {
                let (map, start) = (&map, &start);
                scope.spawn(move || {
                    start.wait();
                    assert_eq!(map.insert(key, key), None);
                });
            }
        });

        assert_eq!(allocated(), 1);
        assert_eq!(map.len(), keys.len());
        for key in keys {
            assert_eq!(map.with(&key, |value| *value), Some(key));
        }
        map.clear();
        assert!(map.is_empty());
        assert_eq!(map.capacity(), 4160);
    }

    #[test]
    fn concurrent_clear_and_remove_leave_shard_counts_at_zero() {
        for capacity in [32, 256] {
            let map = AtomicHashMap::with_capacity_hasher_and_shard_amount(
                capacity,
                super::RandomState::new(),
                2,
            );
            for key in 0..64 {
                map.insert(key, key);
            }
            let start = Barrier::new(2);
            thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    map.clear();
                });
                start.wait();
                for key in 0..64 {
                    map.remove(&key);
                }
            });
            assert!(map.is_empty());
            assert!(map.as_vec::<i32, i32>().is_empty());
            assert_eq!(map.insert(0, 1), None);
            assert_eq!(map.remove(&0), Some(1));
            assert!(map.is_empty());
        }
    }
}
