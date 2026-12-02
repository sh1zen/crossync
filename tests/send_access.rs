use crossync::atomic::{Atomic, AtomicArray, AtomicBuffer, AtomicCell, AtomicHashMap, AtomicVec};
use crossync::sync::{RwLock, WatchGuardMut, WatchGuardRef};
use std::cell::{Cell, RefCell};
use std::hash::{BuildHasher, Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, OnceLock, Weak, mpsc};
use std::thread;
use std::time::Duration;

fn rounds() -> usize {
    if cfg!(miri) { 8 } else { 512 }
}
fn concurrent(f: impl Fn() + Sync) {
    thread::scope(|scope| {
        for _ in 0..4 {
            let f = &f;
            scope.spawn(move || {
                for _ in 0..rounds() {
                    f();
                }
            });
        }
    });
}

#[test]
fn send_without_sync_is_accepted_by_every_atomic_family() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Atomic<Cell<usize>>>();
    send_sync::<AtomicCell<RefCell<Vec<usize>>>>();
    send_sync::<AtomicArray<Cell<usize>>>();
    send_sync::<AtomicHashMap<Key, Cell<usize>, Builder>>();
    send_sync::<AtomicVec<Cell<usize>>>();
    send_sync::<AtomicBuffer<Cell<usize>>>();
}

#[test]
fn atomic_read_callbacks_serialize_cell_mutation() {
    let atomic = Atomic::new(Cell::new(0usize));
    concurrent(|| atomic.with(|value| value.set(value.get() + 1)));
    assert_eq!(atomic.with(Cell::get), 4 * rounds());
    atomic.with(|value| atomic.with(|nested| assert!(std::ptr::eq(value, nested))));
    assert!(catch_unwind(AssertUnwindSafe(|| atomic.with(|_| atomic.update(|_| {})))).is_err());
    atomic.update(|value| value.set(7));
    assert_eq!(atomic.with(Cell::get), 7);
}

#[test]
fn cell_guards_preserve_nested_reads_and_serialize_between_threads() {
    let atomic = AtomicCell::new(Cell::new(0usize));
    let clone = atomic.clone();
    let first: WatchGuardRef<'_, Cell<usize>> = atomic.get();
    let second: WatchGuardRef<'_, Cell<usize>> = clone.get();
    first.set(1);
    assert_eq!(second.get(), 1);
    drop((first, second));
    concurrent(|| {
        let value = atomic.get();
        value.set(value.get() + 1);
    });
    assert_eq!(atomic.get().get(), 1 + 4 * rounds());
    assert!(
        catch_unwind(AssertUnwindSafe(|| atomic.with(|_| {
            let _ = atomic.get_mut();
        })))
        .is_err()
    );
    let mutable: WatchGuardMut<'_, Cell<usize>> = atomic.get_mut();
    mutable.set(9);
    drop(mutable);
    assert_eq!(atomic.get().get(), 9);
}

#[test]
fn refcell_borrow_panic_releases_the_atomic_lock() {
    let atomic = AtomicCell::new(RefCell::new(vec![1]));
    assert!(
        catch_unwind(AssertUnwindSafe(|| atomic.with(|value| {
            let _borrow = value.borrow_mut();
            atomic.with(|nested| {
                let _ = nested.borrow_mut();
            });
        })))
        .is_err()
    );
    concurrent(|| atomic.with(|value| value.borrow_mut().push(2)));
    assert_eq!(atomic.with(|value| value.borrow().len()), 1 + 4 * rounds());
}

#[test]
fn array_guards_and_callbacks_protect_cell_values() {
    let array: AtomicArray<_> = [Cell::new(0usize), Cell::new(10)].into_iter().collect();
    concurrent(|| array.with(0, |value| value.set(value.get() + 1)).unwrap());
    assert_eq!(array.get(0).unwrap().get(), 4 * rounds());
    let first: WatchGuardRef<'_, Cell<usize>> = array.get(0).unwrap();
    let second = array.get(0).unwrap();
    assert_eq!(first.get(), second.get());
    assert!(catch_unwind(AssertUnwindSafe(|| array.get_mut(0))).is_err());
    assert!(catch_unwind(AssertUnwindSafe(|| array.reset_with(1, || Cell::new(8)))).is_err());
    drop((first, second));
    concurrent(|| array.for_each(|value| value.set(value.get() + 1)));
    let snapshot = array.as_vec();
    assert_eq!(snapshot[0].get(), 8 * rounds());
    assert_eq!(snapshot[1].get(), 10 + 4 * rounds());
}

#[test]
fn array_reset_waits_without_blocking_the_guard_owners_other_reads() {
    for capacity in [2, 129] {
        let array: AtomicArray<_> = (0..capacity).map(Cell::new).collect();
        let (start_tx, start_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let last = capacity - 1;
        let guard = array.get(last).unwrap();
        thread::scope(|scope| {
            let array = &array;
            scope.spawn(move || {
                start_tx.send(()).unwrap();
                array.reset_with(2, || Cell::new(9)).unwrap();
                done_tx.send(()).unwrap();
            });
            start_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(done_rx.recv_timeout(Duration::from_millis(10)).is_err());
            assert_eq!(array.get(0).unwrap().get(), 0);
            assert_eq!(array.get(last).unwrap().get(), last);
            assert_eq!(guard.get(), last);
            drop(guard);
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        assert_eq!(array.get(0).unwrap().get(), 9);
    }
}

#[derive(Clone)]
struct Key {
    key: usize,
    comparisons: Cell<usize>,
}
impl Key {
    fn new(key: usize) -> Self {
        Self {
            key,
            comparisons: Cell::new(0),
        }
    }
}
impl Hash for Key {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.key.hash(h);
    }
}
impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.comparisons.set(self.comparisons.get() + 1);
        self.key == other.key
    }
}
impl Eq for Key {}
#[derive(Clone)]
struct Builder {
    builds: Cell<usize>,
}
struct Collision;
impl Hasher for Collision {
    fn write(&mut self, _: &[u8]) {}
    fn finish(&self) -> u64 {
        0
    }
}
impl BuildHasher for Builder {
    type Hasher = Collision;
    fn build_hasher(&self) -> Collision {
        self.builds.set(self.builds.get() + 1);
        Collision
    }
}

#[test]
fn map_serializes_non_sync_keys_values_and_hash_builder() {
    let map = AtomicHashMap::with_hasher(Builder {
        builds: Cell::new(0),
    });
    map.insert(Key::new(0), Cell::new(0usize));
    map.insert(Key::new(1), Cell::new(1));
    concurrent(|| {
        let key = Key::new(0);
        map.with(&key, |value| value.set(value.get() + 1)).unwrap();
        assert!(map.contains_key(&Key::new(1)));
    });
    assert_eq!(map.get(&Key::new(0)).unwrap().get(), 4 * rounds());
    let builder: WatchGuardRef<'_, Builder> = map.hasher();
    assert!(builder.builds.get() >= 8 * rounds());
    assert!(map.contains_key(&Key::new(0))); // reentrant read of the builder
    drop(builder);
    let snapshot: Vec<(Key, Cell<usize>)> = map.as_vec();
    assert_eq!(snapshot.len(), 2);
    assert!(snapshot.iter().any(|(key, _)| key.comparisons.get() > 0));
    assert!(
        catch_unwind(AssertUnwindSafe(|| map.with(&Key::new(0), |_| {
            map.remove(&Key::new(0));
        })))
        .is_err()
    );
    map.clear();
    assert!(map.is_empty());
}

#[test]
fn map_clear_destructors_can_read_the_map() {
    struct Value {
        owner: Weak<OnceLock<AtomicHashMap<usize, Value>>>,
        drops: Arc<AtomicUsize>,
    }
    impl Drop for Value {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
            if let Some(owner) = self.owner.upgrade() {
                let map = owner.get().unwrap();
                assert!(!map.contains_key(&0));
                assert_eq!(map.len(), 0);
            }
        }
    }
    let owner = Arc::new(OnceLock::new());
    let drops = Arc::new(AtomicUsize::new(0));
    let map = AtomicHashMap::new();
    assert!(owner.set(map.clone()).is_ok());
    map.insert(
        0,
        Value {
            owner: Arc::downgrade(&owner),
            drops: drops.clone(),
        },
    );
    map.clear();
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn transferred_sync_read_guards_cannot_race_last_release_and_reentry() {
    let array: AtomicArray<_> = [5usize].into_iter().collect();
    let first = array.get(0).unwrap();
    let second = array.get(0).unwrap();
    thread::scope(|scope| {
        scope.spawn(move || {
            assert_eq!(*first, 5);
            thread::yield_now();
            drop(first);
        });
        scope.spawn(move || {
            assert_eq!(*second, 5);
            thread::yield_now();
            drop(second);
        });
        for _ in 0..rounds() {
            assert_eq!(*array.get(0).unwrap(), 5);
        }
    });
    *array.get_mut(0).unwrap() = 6;
    assert_eq!(*array.get(0).unwrap(), 6);
    array.reset_with(2, || 7).unwrap();
}

#[test]
fn exclusive_cell_guard_can_transfer_ownership_to_another_thread() {
    let cell = AtomicCell::new(Cell::new(1));
    let guard = cell.get_mut();
    thread::scope(|scope| {
        scope.spawn(move || {
            guard.set(2);
        });
    });
    assert_eq!(cell.get().get(), 2);
}

#[test]
fn raw_guards_keep_storage_live_across_thread_transfer_and_clone_drop() {
    struct Value {
        writes: usize,
        drops: Arc<AtomicUsize>,
    }

    impl Drop for Value {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    let drops = Arc::new(AtomicUsize::new(0));
    let lock = RwLock::new(Value {
        writes: 0,
        drops: Arc::clone(&drops),
    });
    let clone = lock.clone();
    let mut writer = lock.lock_exclusive();
    thread::scope(|scope| {
        scope.spawn(move || {
            drop(clone);
            writer.writes += 1;
        });
    });

    let reader = lock.lock_shared();
    assert!(lock.try_lock().is_none());
    thread::scope(|scope| {
        scope.spawn(move || assert_eq!(reader.writes, 1));
    });

    assert!(lock.try_lock().is_some());
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    drop(lock);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[test]
fn transferred_array_writer_releases_waiters_and_storage_pin() {
    const WAITERS: usize = 4;
    let (finished_tx, finished_rx) = mpsc::channel();
    let scenario = thread::spawn(move || {
        let array = AtomicArray::init_with(1, || Cell::new(0usize));
        let mut guard = array.get_mut(0).unwrap();
        *guard.get_mut() = 1;
        thread::scope(|scope| {
            let (release_tx, release_rx) = mpsc::channel();
            scope.spawn(move || {
                release_rx.recv().unwrap();
                drop(guard);
            });

            let (ready_tx, ready_rx) = mpsc::channel();
            for _ in 0..WAITERS {
                let ready = ready_tx.clone();
                let array = &array;
                scope.spawn(move || {
                    ready.send(()).unwrap();
                    let mut guard = array.get_mut(0).unwrap();
                    assert_ne!(*guard.get_mut(), 0);
                    *guard.get_mut() += 1;
                });
            }
            for _ in 0..WAITERS {
                ready_rx.recv().unwrap();
            }

            let (reset_tx, reset_rx) = mpsc::channel();
            let array = &array;
            scope.spawn(move || {
                array.reset_with(1, || Cell::new(100)).unwrap();
                reset_tx.send(()).unwrap();
            });
            let reset_before_release = reset_rx.recv_timeout(Duration::from_millis(10));
            release_tx.send(()).unwrap();
            assert_eq!(reset_before_release, Err(mpsc::RecvTimeoutError::Timeout));
            reset_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        assert!((100..=100 + WAITERS).contains(&array.get(0).unwrap().get()));
        finished_tx.send(()).unwrap();
    });
    // Bound the test even if a lost wake leaves a scoped worker blocked.
    finished_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    scenario.join().unwrap();
}

#[test]
fn readers_finish_across_successive_raw_writer_handoffs() {
    const WORKERS: usize = 4;
    let rounds = if cfg!(miri) { 64 } else { 25_000 };
    let lock = RwLock::new(0);
    let start = Arc::new(Barrier::new(WORKERS));
    let (done_tx, done_rx) = mpsc::channel();
    let workers: Vec<_> = (0..WORKERS)
        .map(|worker| {
            let (lock, start, done) = (lock.clone(), Arc::clone(&start), done_tx.clone());
            thread::spawn(move || {
                start.wait();
                if worker == 0 {
                    for value in 1..=rounds {
                        let mut guard = lock.lock_exclusive();
                        *guard = value;
                        if value % 128 == 0 {
                            thread::yield_now();
                        }
                    }
                } else {
                    let mut previous = 0;
                    for _ in 0..rounds {
                        let current = *lock.lock_shared();
                        assert!(current >= previous);
                        previous = current;
                    }
                }
                done.send(()).unwrap();
            })
        })
        .collect();
    for _ in 0..WORKERS {
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(*lock.lock_shared(), rounds);
}

#[test]
fn atomic_store_drops_replaced_values_after_unlocking() {
    #[derive(Clone)]
    struct Value {
        id: usize,
        owner: Weak<OnceLock<Atomic<Value>>>,
    }
    impl Drop for Value {
        fn drop(&mut self) {
            if self.id == 1 {
                if let Some(owner) = self.owner.upgrade() {
                    owner
                        .get()
                        .unwrap()
                        .with(|replacement| assert_eq!(replacement.id, 2));
                }
            }
        }
    }
    let owner = Arc::new(OnceLock::new());
    assert!(
        owner
            .set(Atomic::new(Value {
                id: 1,
                owner: Arc::downgrade(&owner)
            }))
            .is_ok()
    );
    owner.get().unwrap().store(Value {
        id: 2,
        owner: Arc::downgrade(&owner),
    });
    owner
        .get()
        .unwrap()
        .with(|replacement| assert_eq!(replacement.id, 2));
}

#[derive(Default)]
struct Identity(u64);

impl Hasher for Identity {
    fn write(&mut self, _: &[u8]) {
        unreachable!();
    }

    fn write_usize(&mut self, value: usize) {
        self.0 = value as u64;
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

#[test]
fn map_clear_waits_without_closing_the_shard_reader_gate() {
    let map = AtomicHashMap::with_capacity_hasher_and_shard_amount(
        4096,
        std::hash::BuildHasherDefault::<Identity>::default(),
        2,
    );
    map.insert(0usize, Cell::new(1));
    map.insert(1usize, Cell::new(2)); // same shard, different bucket
    let guard = map.get(&1).unwrap();
    assert!(catch_unwind(AssertUnwindSafe(|| map.clear())).is_err());
    let (start_tx, start_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    thread::scope(|scope| {
        let map = &map;
        scope.spawn(move || {
            start_tx.send(()).unwrap();
            map.clear();
            done_tx.send(()).unwrap();
        });
        start_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(done_rx.recv_timeout(Duration::from_millis(10)).is_err());
        // The earlier bucket must remain visible until the entire shard is ready.
        assert_eq!(map.get(&0).unwrap().get(), 1);
        drop(guard);
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    assert!(map.is_empty());
    assert_eq!(map.capacity(), 4096);
    assert_eq!(map.insert(1, Cell::new(3)), None);
    assert_eq!(map.remove(&1).unwrap().get(), 3);
}

#[test]
fn map_clear_detects_a_guard_on_a_later_shard() {
    let map = AtomicHashMap::with_capacity_hasher_and_shard_amount(
        250,
        std::hash::BuildHasherDefault::<Identity>::default(),
        2,
    );
    let later = 1usize << (usize::BITS - 8);
    for key in [0, 125, 63, 64, 124, later] {
        map.insert(key, Box::new(key));
    }
    // Exercise the index across word boundaries and a collision chain.
    assert_eq!(*map.remove(&0).unwrap(), 0);
    assert_eq!(*map.remove(&64).unwrap(), 64);
    assert_eq!(map.insert(64, Box::new(64)), None);

    let late_guard = map.get_mut(&later).unwrap();
    let (ready, held) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            let early_guard = map.get(&125).unwrap();
            ready.send(()).unwrap();
            assert_eq!(**map.get(&later).unwrap(), later);
            assert_eq!(**early_guard, 125);
        });
        held.recv().unwrap();
        let outcome = catch_unwind(AssertUnwindSafe(|| map.clear()));
        drop(late_guard);
        assert!(outcome.is_err());
    });
    assert_eq!(map.len(), 5);
    map.clear();
    assert!(map.is_empty());
    for key in [0, 125, 63, 64, 124, later] {
        assert!(map.get(&key).is_none());
    }
}

#[test]
fn array_snapshot_unpins_before_dropping_partial_clones() {
    use std::rc::{Rc, Weak};

    struct Element {
        owner: Weak<AtomicArray<Element>>,
        id: usize,
    }

    impl Clone for Element {
        fn clone(&self) -> Self {
            assert_eq!(self.id, 0, "intentional clone panic");
            Self {
                owner: self.owner.clone(),
                id: 2,
            }
        }
    }

    impl Drop for Element {
        fn drop(&mut self) {
            if self.id == 2 {
                let array = self.owner.upgrade().unwrap();
                array
                    .reset_with(1, || Element {
                        owner: Weak::new(),
                        id: 3,
                    })
                    .unwrap();
            }
        }
    }

    let array = Rc::new(AtomicArray::with_capacity(2));
    for id in 0..2 {
        assert!(
            array
                .push(Element {
                    owner: Rc::downgrade(&array),
                    id
                })
                .is_ok()
        );
    }
    assert!(catch_unwind(AssertUnwindSafe(|| array.as_vec())).is_err());
    assert_eq!(array.len(), 1);
    assert_eq!(array.get(0).unwrap().id, 3);
}

#[test]
fn map_remove_and_replace_drop_keys_after_unlocking() {
    use std::borrow::Borrow;
    use std::hash::{Hash, Hasher};
    use std::rc::{Rc, Weak};

    struct Key {
        id: usize,
        map: Weak<AtomicHashMap<Key, usize>>,
        expected: Option<usize>,
    }

    impl PartialEq for Key {
        fn eq(&self, other: &Self) -> bool {
            self.id == other.id
        }
    }

    impl Eq for Key {}

    impl Hash for Key {
        fn hash<H: Hasher>(&self, hasher: &mut H) {
            self.id.hash(hasher);
        }
    }

    impl Borrow<usize> for Key {
        fn borrow(&self) -> &usize {
            &self.id
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            if let Some(map) = self.map.upgrade() {
                assert_eq!(map.with(&self.id, |value| *value), self.expected);
                // A write also checks that the shard gate was released.
                map.clear();
            }
        }
    }

    let map = Rc::new(AtomicHashMap::new());
    let key = |id, expected| Key {
        id,
        map: Rc::downgrade(&map),
        expected,
    };
    assert_eq!(map.insert(key(7, None), 1), None);
    assert_eq!(map.remove(&7), Some(1));
    assert!(map.is_empty());

    // Replace retains the original key. Use an inert original key so only
    // the incoming key's destructor reenters during the subsequent clear.
    assert_eq!(
        map.insert(
            Key {
                id: 8,
                map: Weak::new(),
                expected: None
            },
            3
        ),
        None
    );
    assert_eq!(map.insert(key(8, Some(4)), 4), Some(3));
    assert!(map.is_empty());
}

#[test]
fn map_clear_and_final_drop_release_chains_after_a_destructor_panics() {
    struct Value<'a> {
        drops: &'a AtomicUsize,
        panic: bool,
    }

    impl Drop for Value<'_> {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
            assert!(!self.panic, "intentional destructor panic");
        }
    }

    for clear in [true, false] {
        let drops = [const { AtomicUsize::new(0) }; 4];
        let count = |index: usize| drops[index].load(Ordering::SeqCst);
        let mut map = Some(AtomicHashMap::with_capacity_hasher_and_shard_amount(
            16,
            std::hash::BuildHasherDefault::<Identity>::default(),
            2,
        ));
        let other_shard = 1usize << (usize::BITS - 8);
        for (index, key) in [0, 8, 1, other_shard].into_iter().enumerate() {
            map.as_ref().unwrap().insert(
                key,
                Value {
                    drops: &drops[index],
                    panic: index == 1,
                },
            );
        }

        let result = catch_unwind(AssertUnwindSafe(|| {
            if clear {
                map.as_ref().unwrap().clear();
            } else {
                drop(map.take());
            }
        }));
        assert!(result.is_err());
        assert!((0..3).all(|index| count(index) == 1));

        if let Some(map) = map {
            assert_eq!(map.len(), 1);
            assert!(map.contains_key(&other_shard));
            assert!(!map.contains_key(&8));
            assert_eq!(count(3), 0);
            assert!(
                map.insert(
                    8,
                    Value {
                        drops: &drops[1],
                        panic: false
                    }
                )
                .is_none()
            );
            map.clear();
            assert!(map.is_empty());
            assert_eq!(count(1), 2);
        }
        assert_eq!(count(3), 1);
    }
}

#[test]
fn vector_reentrance_panics_before_data_alias_or_pin_leak() {
    let vector: AtomicVec<_> = [Cell::new(1)].into_iter().collect();
    assert!(
        catch_unwind(AssertUnwindSafe(
            || vector.for_each(|_| vector.push(Cell::new(2)))
        ))
        .is_err()
    );
    assert!(
        catch_unwind(AssertUnwindSafe(|| vector.for_each(|_| {
            vector.pop();
        })))
        .is_err()
    );
    vector.for_each(|value| value.set(3));
    assert_eq!(vector.pop().unwrap().get(), 3);
    vector.push(Cell::new(4));
    assert_eq!(vector.get(0).unwrap().get(), 4);
}
