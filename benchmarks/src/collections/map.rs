use crate::{BATCH, Component, FAST, Report, SIZE, case};
use crossync::atomic::AtomicHashMap;
use dashmap::DashMap;
use std::collections::{HashMap, hash_map::RandomState};
use std::sync::{Arc, RwLock};

fn filled() -> AtomicHashMap<usize, usize> {
    let map = AtomicHashMap::new();
    for i in 0..SIZE {
        map.insert(i, i);
    }
    map
}

fn dash() -> DashMap<usize, usize> {
    let map = DashMap::with_shard_amount(64);
    for i in 0..SIZE {
        map.insert(i, i);
    }
    map
}

fn locked() -> RwLock<HashMap<usize, usize>> {
    RwLock::new((0..SIZE).map(|i| (i, i)).collect())
}

pub fn run(report: &mut Report) {
    let mut component = report.component("AtomicHashMap");
    constructors(&mut component);
    access(&mut component);
    case!(component, "insert", "insert 256 new key/value pairs", repeat(SIZE),
        AtomicHashMap::new => |a, i| a.insert(i, i),
        "DashMap (64 shards)", || DashMap::with_shard_amount(64) => |a, i| a.insert(i, i),
        "std RwLock<HashMap>", || RwLock::new(HashMap::new()) => |a, i| a.write().unwrap().insert(i, i));
    case!(component, "clear", "clear 256 key/value pairs", batch(BATCH),
        filled => |a, _| a.clear(),
        "DashMap (64 shards)", dash => |a, _| a.clear(),
        "std RwLock<HashMap>", locked => |a, _| a.write().unwrap().clear());
    case!(component, "clear", "clear one key/value pair", batch(BATCH),
        || {
            let map = AtomicHashMap::new();
            map.insert(0usize, 0usize);
            map
        } => |a, _| a.clear(),
        "DashMap (64 shards)", || {
            let map = DashMap::with_shard_amount(64);
            map.insert(0usize, 0usize);
            map
        } => |a, _| a.clear(),
        "std RwLock<HashMap>", || RwLock::new(HashMap::from([(0usize, 0usize)])) => |a, _| a.write().unwrap().clear());
    case!(component, "clear", "clear one key/value pair, 4,096-entry capacity hint", batch(64),
        || {
            let map = AtomicHashMap::with_capacity(4_096);
            map.insert(0usize, 0usize);
            map
        } => |a, _| a.clear(),
        "DashMap (64 shards)", || {
            let map = DashMap::with_capacity_and_shard_amount(4_096, 64);
            map.insert(0usize, 0usize);
            map
        } => |a, _| a.clear(),
        "std RwLock<HashMap>", || {
            let mut map = HashMap::with_capacity(4_096);
            map.insert(0usize, 0usize);
            RwLock::new(map)
        } => |a, _| a.write().unwrap().clear());
    case!(component, "clear", "clear one key/value pair, 65,536-entry capacity hint", batch(16),
        || {
            let map = AtomicHashMap::with_capacity(65_536);
            map.insert(0usize, 0usize);
            map
        } => |a, _| a.clear(),
        "DashMap (64 shards)", || {
            let map = DashMap::with_capacity_and_shard_amount(65_536, 64);
            map.insert(0usize, 0usize);
            map
        } => |a, _| a.clear(),
        "std RwLock<HashMap>", || {
            let mut map = HashMap::with_capacity(65_536);
            map.insert(0usize, 0usize);
            RwLock::new(map)
        } => |a, _| a.write().unwrap().clear());
    case!(component, "clear + insert", "clear and refill 256 key/value pairs", repeat(BATCH / 4),
    filled => |a, _| {
        a.clear();
        for i in 0..SIZE { std::hint::black_box(a.insert(i, i)); }
    },
    "DashMap (64 shards)", dash => |a, _| {
        a.clear();
        for i in 0..SIZE { std::hint::black_box(a.insert(i, i)); }
    },
    "std RwLock<HashMap>", locked => |a, _| {
        a.write().unwrap().clear();
        for i in 0..SIZE { std::hint::black_box(a.write().unwrap().insert(i, i)); }
    });
    case!(component, "as_vec", "collect 256 key/value pairs (order unspecified)", repeat(BATCH),
        filled => |a, _| a.as_vec::<usize, usize>(),
        "DashMap (64 shards)", dash => |a, _| a.iter().map(|entry| (*entry.key(), *entry.value())).collect::<Vec<_>>(),
        "std RwLock<HashMap>", locked => |a, _| a.read().unwrap().iter().map(|(k, v)| (*k, *v)).collect::<Vec<_>>());
    case!(component, "hasher", "borrow builder under guard", repeat(FAST),
        filled => |a, _| { let _guard = std::hint::black_box(a.hasher()); });
    case!(component, "Drop::drop", "last handle with 256 entries", batch(BATCH),
        || Some(filled()) => |a, _| drop(a.take()),
        "Arc<DashMap>", || Some(Arc::new(dash())) => |a, _| drop(a.take()));
    case!(component, "Drop::drop", "last handle with one entry, 4,096-entry capacity hint", batch(64),
        || {
            let map = AtomicHashMap::with_capacity(4_096);
            map.insert(0usize, 0usize);
            Some(map)
        } => |a, _| drop(a.take()),
        "Arc<DashMap>", || {
            let map = DashMap::with_capacity_and_shard_amount(4_096, 64);
            map.insert(0usize, 0usize);
            Some(Arc::new(map))
        } => |a, _| drop(a.take()));
    case!(component, "get", "miss in a reserved map with 16 keys and a 4,096-entry capacity hint", repeat(FAST),
        || {
            let map = AtomicHashMap::with_capacity(4_096);
            for key in 0..16 { map.insert(key, key); }
            map
        } => |map, i| map.get(&(SIZE + i % SIZE)).map(|value| *value),
        "DashMap (64 shards)", || {
            let map = DashMap::with_capacity_and_shard_amount(4_096, 64);
            for key in 0..16 { map.insert(key, key); }
            map
        } => |map, i| map.get(&(SIZE + i % SIZE)).map(|value| *value),
        "std RwLock<HashMap>", || {
            let mut map = HashMap::with_capacity(4_096);
            map.extend((0..16).map(|key| (key, key)));
            RwLock::new(map)
        } => |map, i| map.read().unwrap().get(&(SIZE + i % SIZE)).copied());
}

fn constructors(component: &mut Component<'_>) {
    macro_rules! construct {
        ($name:literal, $workload:literal, $own:expr, $other:expr) => {
            case!(component, $name, $workload, repeat(BATCH),
                || () => |_, _| -> AtomicHashMap<usize, usize> { $own },
                "DashMap", || () => |_, _| -> DashMap<usize, usize> { $other });
        };
    }
    construct!(
        "new / Default::default",
        "default configuration, construct and drop",
        AtomicHashMap::new(),
        DashMap::new()
    );
    construct!(
        "with_capacity",
        "hint of 256 entries, construct and drop",
        AtomicHashMap::with_capacity(SIZE),
        DashMap::with_capacity(SIZE)
    );
    construct!(
        "with_capacity",
        "hint of 4,096 entries, construct and drop",
        AtomicHashMap::with_capacity(4_096),
        DashMap::with_capacity(4_096)
    );
    case!(component, "with_capacity", "hint of 65,536 entries, construct and drop", repeat(32),
        || () => |_, _| AtomicHashMap::<usize, usize>::with_capacity(65_536),
        "DashMap", || () => |_, _| DashMap::<usize, usize>::with_capacity(65_536));
    construct!(
        "with_shard_amount",
        "16 shards, construct and drop",
        AtomicHashMap::with_shard_amount(16),
        DashMap::with_shard_amount(16)
    );
    construct!(
        "with_hasher",
        "RandomState, construct and drop",
        AtomicHashMap::with_hasher(RandomState::new()),
        DashMap::with_hasher(RandomState::new())
    );
    construct!(
        "with_capacity_and_hasher",
        "256 entry hint, RandomState, construct and drop",
        AtomicHashMap::with_capacity_and_hasher(SIZE, RandomState::new()),
        DashMap::with_capacity_and_hasher(SIZE, RandomState::new())
    );
    construct!(
        "with_capacity_hasher_and_shard_amount",
        "256 entry hint, RandomState, 16 shards, construct and drop",
        AtomicHashMap::with_capacity_hasher_and_shard_amount(SIZE, RandomState::new(), 16),
        DashMap::with_capacity_and_hasher_and_shard_amount(SIZE, RandomState::new(), 16)
    );
}

fn access(component: &mut Component<'_>) {
    macro_rules! lookup {
        ($name:literal, $workload:literal, $own:expr, $beam:expr, $std:expr) => {
            case!(component, $name, $workload, repeat(FAST), filled => $own,
                "DashMap (64 shards)", dash => $beam, "std RwLock<HashMap>", locked => $std);
        };
    }
    lookup!(
        "insert",
        "replace existing value",
        |a, i| a.insert(i % SIZE, i),
        |a, i| a.insert(i % SIZE, i),
        |a, i| a.write().unwrap().insert(i % SIZE, i)
    );
    lookup!(
        "get",
        "guarded copy for an existing key",
        |a, i| *a.get(&(i % SIZE)).unwrap(),
        |a, i| *a.get(&(i % SIZE)).unwrap(),
        |a, i| a.read().unwrap()[&(i % SIZE)]
    );
    lookup!(
        "get_mut",
        "guarded write for an existing key",
        |a, i| *a.get_mut(&(i % SIZE)).unwrap() = i,
        |a, i| *a.get_mut(&(i % SIZE)).unwrap() = i,
        |a, i| *a.write().unwrap().get_mut(&(i % SIZE)).unwrap() = i
    );
    lookup!(
        "contains_key",
        "existing key",
        |a, i| a.contains_key(&(i % SIZE)),
        |a, i| a.contains_key(&(i % SIZE)),
        |a, i| a.read().unwrap().contains_key(&(i % SIZE))
    );
    lookup!(
        "len",
        "256 entries",
        |a, _| a.len(),
        |a, _| a.len(),
        |a, _| a.read().unwrap().len()
    );
    lookup!(
        "is_empty",
        "256 entries",
        |a, _| a.is_empty(),
        |a, _| a.is_empty(),
        |a, _| a.read().unwrap().is_empty()
    );
    lookup!(
        "capacity",
        "query capacity of populated map",
        |a, _| a.capacity(),
        |a, _| a.capacity(),
        |a, _| a.read().unwrap().capacity()
    );
    case!(component, "remove", "remove an existing key and return value", batch(BATCH),
        filled => |a, i| a.remove(&(i % SIZE)),
        "DashMap (64 shards)", dash => |a, i| a.remove(&(i % SIZE)).map(|(_, v)| v),
        "std RwLock<HashMap>", locked => |a, i| a.write().unwrap().remove(&(i % SIZE)));
}
