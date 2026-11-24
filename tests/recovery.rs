use crossync::{atomic::AtomicHashMap, sync::RwLock};
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};

fn reject(_value: &mut usize) {
    panic!("callback rejected the operation before writing");
}

fn unwind(operation: impl FnOnce()) {
    assert!(catch_unwind(AssertUnwindSafe(operation)).is_err());
}

#[test]
fn guarded_value_access_after_a_failed_callback() {
    let crossync = RwLock::new(7);
    unwind(|| crossync.with_exclusive(reject));
    assert_eq!(*crossync.lock_shared(), 7);

    let standard = std::sync::RwLock::new(7);
    unwind(|| reject(&mut standard.write().unwrap()));
    assert_eq!(*standard.read().unwrap_err().into_inner(), 7);

    let parking_lot = parking_lot::RwLock::new(7);
    unwind(|| reject(&mut parking_lot.write()));
    assert_eq!(*parking_lot.read(), 7);

    let spin = spin::RwLock::new(7);
    unwind(|| reject(&mut spin.write()));
    assert_eq!(*spin.read(), 7);
}

#[test]
fn map_callbacks_release_bucket_and_shard_on_unwind() {
    let map = AtomicHashMap::new();
    map.insert(1, 7);

    unwind(|| {
        map.with(&1, |_| panic!("read callback rejected the operation"));
    });
    unwind(|| {
        map.with_mut(&1, reject);
    });

    assert_eq!(map.with(&1, |value| *value), Some(7));
    map.clear();
    assert!(map.is_empty());
}

#[test]
fn map_key_comparison_unwind_preserves_existing_entries() {
    #[derive(Clone, Copy)]
    struct Key {
        id: usize,
        reject_comparison: bool,
    }

    impl Hash for Key {
        fn hash<H: Hasher>(&self, state: &mut H) {
            self.id.hash(state);
        }
    }

    impl PartialEq for Key {
        fn eq(&self, other: &Self) -> bool {
            assert!(!self.reject_comparison && !other.reject_comparison);
            self.id == other.id
        }
    }

    impl Eq for Key {}

    let key = Key {
        id: 1,
        reject_comparison: false,
    };
    let rejected = Key {
        reject_comparison: true,
        ..key
    };

    let crossync = AtomicHashMap::new();
    crossync.insert(key, 7);
    unwind(|| {
        let _ = crossync.get(&rejected);
    });
    unwind(|| {
        crossync.insert(rejected, 9);
    });
    assert_eq!(crossync.get(&key).as_deref().copied(), Some(7));
    assert_eq!(crossync.insert(key, 8), Some(7));
    crossync.clear();
    assert!(crossync.is_empty());

    let dash = dashmap::DashMap::new();
    dash.insert(key, 7);
    unwind(|| {
        let _ = dash.get(&rejected);
    });
    unwind(|| {
        dash.insert(rejected, 9);
    });
    assert_eq!(dash.get(&key).as_deref().copied(), Some(7));
    assert_eq!(dash.insert(key, 8), Some(7));
    dash.clear();
    assert!(dash.is_empty());
}

#[test]
fn shutdown_with_another_sender_still_alive() {
    let crossync = crossync::channels::mpmc::Mpmc::new();
    let retained = crossync.clone();
    retained.send(7).unwrap();
    crossync.close();
    assert_eq!(retained.send(8), Err(8));
    assert_eq!(crossync.recv(), Some(7));
    assert_eq!(crossync.recv(), None);

    let (sender, receiver) = crossbeam_channel::unbounded();
    let retained = sender.clone();
    retained.send(7).unwrap();
    drop(sender);
    assert_eq!(receiver.try_recv(), Ok(7));
    assert_eq!(
        receiver.try_recv(),
        Err(crossbeam_channel::TryRecvError::Empty)
    );
    drop(retained);
    assert_eq!(
        receiver.try_recv(),
        Err(crossbeam_channel::TryRecvError::Disconnected)
    );
}
