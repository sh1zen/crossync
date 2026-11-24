use crate::core::serial::{SerialGuard, SerialMutex};
use crate::sync::{WatchGuardMut, WatchGuardRef};
use crossbeam_utils::CachePadded;
use std::borrow::Borrow;
use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hash, Hasher};
use std::mem::ManuallyDrop;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::{OnceLock, PoisonError, RwLock, TryLockError};

/// Default number of shards (power of 2)
const DEFAULT_SHARD_AMOUNT: usize = 64;
const INLINE_CLEAR_BUCKETS: usize = 16;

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
}

/// A slot in the bucket array
struct Slot<K, V> {
    head: AtomicPtr<Entry<K, V>>,
    mutex: SerialMutex,
}

impl<K, V> Drop for Slot<K, V> {
    fn drop(&mut self) {
        drop(DetachedChain(*self.head.get_mut()));
    }
}

struct Slots<K, V> {
    buckets: Box<[Slot<K, V>]>,
    // Small tables already fit in a short scan. Larger tables index only
    // occupied buckets. Writers update each bit with its bucket locked.
    occupied: Box<[AtomicUsize]>,
}

impl<K, V> Slots<K, V> {
    const WORD_BITS: usize = usize::BITS as usize;

    fn new(capacity: usize) -> Self {
        // Zero is a null head and an unlocked SerialMutex. No K or V is inline.
        let buckets = unsafe { Box::<[Slot<K, V>]>::new_zeroed_slice(capacity).assume_init() };
        let occupied = if capacity > Self::WORD_BITS {
            (0..capacity.div_ceil(Self::WORD_BITS))
                .map(|_| AtomicUsize::new(0))
                .collect()
        } else {
            Box::default()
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
    fn set_occupied(&self, index: usize, occupied: bool) {
        if let Some(word) = self.occupied.get(index / Self::WORD_BITS) {
            let bit = 1 << (index % Self::WORD_BITS);
            if occupied {
                word.fetch_or(bit, Ordering::Relaxed);
            } else {
                word.fetch_and(!bit, Ordering::Relaxed);
            }
        }
    }

    // Clear holds the exclusive shard gate, so the index cannot change.
    fn occupied_buckets(&self) -> impl Iterator<Item = &Slot<K, V>> {
        let small = self.buckets.iter().take(if self.occupied.is_empty() {
            self.buckets.len()
        } else {
            0
        });
        let large = self
            .occupied
            .iter()
            .enumerate()
            .flat_map(move |(index, word)| {
                let mut bits = word.load(Ordering::Relaxed);
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let bit = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    Some(&self.buckets[index * Self::WORD_BITS + bit])
                })
            });
        small
            .chain(large)
            .filter(|slot| !slot.head.load(Ordering::Relaxed).is_null())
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

struct Shard<K, V> {
    // Insert, remove and traversal take the gate in shared mode. Point
    // access to an existing value only needs the bucket lock: clear holds
    // all occupied bucket locks until it has detached their chains.
    gate: RwLock<()>,
    // Once published, slots stay at fixed addresses until the last map goes away.
    slots: OnceLock<Slots<K, V>>,
    count: AtomicUsize,
}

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
        let _slot_guard = slot.mutex.write_guard();

        let head = slot.head.load(Ordering::Acquire);
        let mut cur = head;
        while !cur.is_null() {
            unsafe {
                if (*cur).hash == hash && (*cur).key == key {
                    // replace existing value
                    let old_value = ManuallyDrop::into_inner(std::ptr::read(&(*cur).value));
                    (*cur).value = ManuallyDrop::new(value);

                    return Some((key, old_value));
                }
                cur = (*cur).next.load(Ordering::Acquire);
            }
        }

        // insert new entry at head
        let new_entry = Entry::new(key, value, hash, head);
        slot.head.store(new_entry, Ordering::Release);
        if head.is_null() {
            slots.set_occupied(index, true);
        }
        self.count.fetch_add(1, Ordering::Relaxed);

        None
    }

    fn remove<Q: ?Sized>(&self, slots: &Slots<K, V>, hash: u64, key: &Q) -> Option<Box<Entry<K, V>>>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        let index = slots.index(hash);
        let slot = &slots.buckets[index];
        let _slot_guard = slot.mutex.write_guard();

        let mut cur = slot.head.load(Ordering::Acquire);
        let mut prev: *mut Entry<K, V> = null_mut();

        while !cur.is_null() {
            unsafe {
                if (*cur).hash == hash && (*cur).key.borrow() == key {
                    let next = (*cur).next.load(Ordering::Acquire);
                    if prev.is_null() {
                        slot.head.store(next, Ordering::Release);
                        if next.is_null() {
                            slots.set_occupied(index, false);
                        }
                    } else {
                        (*prev).next.store(next, Ordering::Release);
                    }

                    self.count.fetch_sub(1, Ordering::Relaxed);
                    return Some(Box::from_raw(cur));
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
        // The exclusive shard gate prevents changes to the count and bucket
        // heads. Returned guards can outlive that gate, so we still need the
        // lock of every occupied bucket before detaching any of them.
        let mut count = 0;
        for slot in slots.occupied_buckets() {
            match slot.mutex.try_write_guard() {
                Some(guard) => {
                    scratch[count].locked = Some((slot, guard));
                    count += 1;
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
            entry.detached = Some(DetachedChain(head));
        }
        for word in &slots.occupied {
            word.store(0, Ordering::Relaxed);
        }
        self.count.store(0, Ordering::Relaxed);
        for entry in occupied {
            entry.locked = None;
        }
        Some(count)
    }
}

impl<K, V> Shard<K, V> {
    #[inline]
    fn len(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }
}

struct DetachedChain<K, V>(*mut Entry<K, V>);
impl<K, V> Drop for DetachedChain<K, V> {
    fn drop(&mut self) {
        if !std::mem::needs_drop::<K>() && !std::mem::needs_drop::<V>() {
            while !self.0.is_null() {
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
                let remainder = DetachedChain(self.0);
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
    capacity_per_shard: usize,
    /// Shards padded individually to avoid false sharing.
    shards: Box<[CachePadded<Shard<K, V>>]>,
    hasher: S,
    hasher_lock: SerialMutex,
    // Set only during unique construction with a statically proven Sync S.
    hasher_parallel: bool,
    /// ref_count padded to avoid false sharing with other atomics.
    ref_count: CachePadded<AtomicUsize>,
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
        Self::with_capacity_and_hasher(0, RandomState::default()).parallel_builder()
    }

    /// Sets the bucket capacity, allocated per shard on its first insertion.
    pub fn with_capacity(capacity: usize) -> Self {
        Self::with_capacity_and_hasher(capacity, RandomState::default()).parallel_builder()
    }

    pub fn with_shard_amount(shard_amount: usize) -> Self {
        Self::with_capacity_hasher_and_shard_amount(0, RandomState::default(), shard_amount)
            .parallel_builder()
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

        let shards = (0..shard_amount)
            .map(|_| CachePadded::new(Shard::new()))
            .collect();

        let inner = Box::new(Inner {
            shift,
            capacity_per_shard,
            shards,
            hasher,
            hasher_lock: SerialMutex::new(),
            hasher_parallel: false,
            ref_count: CachePadded::new(AtomicUsize::new(1)),
        });

        Self {
            inner: Box::into_raw(inner),
        }
    }

    #[inline]
    fn hash<Q: ?Sized + Hash>(&self, key: &Q) -> u64 {
        let inner = self.inner();
        let mut hasher = if inner.hasher_parallel {
            inner.hasher.build_hasher()
        } else {
            let _guard = inner.hasher_lock.read_guard();
            inner.hasher.build_hasher()
        };
        key.hash(&mut hasher);
        hasher.finish()
    }

    #[inline]
    fn determine_shard(&self, hash: u64) -> usize {
        ((hash as usize) << 7) >> self.inner().shift
    }

    pub fn insert(&self, key: K, value: V) -> Option<V> {
        let hash = self.hash(&key);
        let inner = self.inner();
        let shard = &inner.shards[self.determine_shard(hash)];
        let slots = shard
            .slots
            .get_or_init(|| Slots::new(inner.capacity_per_shard));
        let gate = shard.gate.read().unwrap_or_else(PoisonError::into_inner);
        let replaced = shard.insert(slots, key, value, hash);
        drop(gate);
        replaced.map(|(_key, value)| value)
    }

    pub fn get<Q: ?Sized>(&self, key: &Q) -> Option<WatchGuardRef<'_, V>>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        let hash = self.hash(key);
        let idx = self.determine_shard(hash);
        let shard = &self.inner().shards[idx];
        let slots = shard.slots.get()?;
        let slot = &slots.buckets[slots.index(hash)];
        let slot_guard = slot.mutex.read_guard();

        let mut cur = slot.head.load(Ordering::Acquire);
        while !cur.is_null() {
            unsafe {
                if (*cur).hash == hash && (*cur).key.borrow() == key {
                    // Pass a raw pointer to the mutex, not a clone
                    let owner = slot_guard.owner_token();
                    std::mem::forget(slot_guard);
                    return Some(WatchGuardRef::serial(&(*cur).value, &slot.mutex, owner));
                }
                cur = (*cur).next.load(Ordering::Acquire);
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

    pub fn get_mut<Q: ?Sized>(&self, key: &Q) -> Option<WatchGuardMut<'_, V>>
    where
        K: Borrow<Q>,
        Q: Hash + Eq,
    {
        let hash = self.hash(key);
        let idx = self.determine_shard(hash);
        let shard = &self.inner().shards[idx];
        let slots = shard.slots.get()?;
        let slot = &slots.buckets[slots.index(hash)];
        let slot_guard = slot.mutex.write_guard();

        let mut cur = slot.head.load(Ordering::Acquire);
        while !cur.is_null() {
            unsafe {
                if (*cur).hash == hash && (*cur).key.borrow() == key {
                    std::mem::forget(slot_guard);
                    return Some(WatchGuardMut::serial(&mut *(*cur).value, &slot.mutex));
                }
                cur = (*cur).next.load(Ordering::Acquire);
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
        let hash = self.hash(key);
        let idx = self.determine_shard(hash);
        let shard = &self.inner().shards[idx];
        let slots = shard.slots.get()?;
        let gate = shard.gate.read().unwrap_or_else(PoisonError::into_inner);
        let removed = shard.remove(slots, hash, key);
        drop(gate);
        removed.map(|entry| {
            let Entry { key, value, .. } = *entry;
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
        let hash = self.hash(key);
        let idx = self.determine_shard(hash);
        let shard = &self.inner().shards[idx];
        let Some(slots) = shard.slots.get() else {
            return false;
        };
        Shard::contains(&slots.buckets[slots.index(hash)], hash, key)
    }

    pub fn clear(&self) {
        let mut inline = [const { ClearSlot::EMPTY }; INLINE_CLEAR_BUCKETS];
        let mut overflow = Vec::new();
        for shard in &self.inner().shards {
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
                    self.check_clear_reentrancy();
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
    fn check_clear_reentrancy(&self) {
        for shard in &self.inner().shards {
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
        let mut result = Vec::with_capacity(self.len());

        for shard in &self.inner().shards {
            let Some(slots) = shard.slots.get() else {
                continue;
            };
            let _gate = shard.gate.read().unwrap_or_else(PoisonError::into_inner);
            for slot in &slots.buckets {
                if slot.head.load(Ordering::Acquire).is_null() {
                    continue;
                }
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
    fn parallel_builder(self) -> Self
    where
        S: Sync,
    {
        assert_eq!(self.inner().ref_count.load(Ordering::Relaxed), 1);
        // Only constructors call this, before publishing any handle or guard.
        unsafe {
            (*self.inner.cast_mut()).hasher_parallel = true;
        }
        self
    }
    #[inline]
    fn inner(&self) -> &Inner<K, V, S> {
        unsafe { &*self.inner }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.inner().shards.iter().map(|shard| shard.len()).sum()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.inner().shards.iter().all(|shard| shard.len() == 0)
    }

    /// Returns the configured capacity, including shards with no allocation yet.
    pub fn capacity(&self) -> usize {
        let inner = self.inner();
        inner.capacity_per_shard * inner.shards.len()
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
            unsafe {
                drop(Box::from_raw(self.inner as *mut Inner<K, V, S>));
            }
        }
    }
}

impl<K, V, S> fmt::Debug for AtomicHashMap<K, V, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AtomicHashMap")
            .field("shards", &self.inner().shards.len())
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
                .iter()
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

        let shard = map.determine_shard(map.hash(&0usize));
        let keys: Vec<usize> = (0..)
            .filter(|key| map.determine_shard(map.hash(key)) == shard)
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
}
