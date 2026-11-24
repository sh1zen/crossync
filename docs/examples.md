# Rust concurrency examples with crossync

The examples show how threads share collections, values, and synchronization
primitives. Each example can run in a `main` function.

## Update an entry in a shared hash map

`AtomicHashMap::get_mut` gives a guard for an existing entry.
The worker changes the entry through the guard.

```rust
use crossync::atomic::AtomicHashMap;
use std::thread;

let map = AtomicHashMap::new();
map.insert("jobs", 1);

let worker_map = map.clone();
thread::spawn(move || {
    *worker_map.get_mut("jobs").unwrap() += 1;
})
.join()
.unwrap();

assert_eq!(*map.get("jobs").unwrap(), 2);
```

## Change values in a shared array

The worker adds a value to an `AtomicArray` with four slots.
After the worker stops, `for_each_mut` changes all occupied slots.

```rust
use crossync::atomic::AtomicArray;
use std::thread;

let array = AtomicArray::with_capacity(4);
let worker_array = array.clone();

thread::spawn(move || worker_array.push(10).unwrap())
    .join()
    .unwrap();

array.for_each_mut(|value| *value *= 2);
assert_eq!(*array.get(0).unwrap(), 20);
```

## Transfer boxes through a bounded buffer

The producer puts two boxes into an `AtomicBuffer`.
The receiver takes ownership of the boxes in the same order.

```rust
use crossync::atomic::AtomicBuffer;
use std::thread;

let buffer = AtomicBuffer::with_capacity(2);
let producer_buffer = buffer.clone();

thread::spawn(move || {
    producer_buffer.push_box(Box::new(1)).unwrap();
    producer_buffer.push_box(Box::new(2)).unwrap();
})
.join()
.unwrap();

assert_eq!(buffer.pop_box().map(|value| *value), Some(1));
assert_eq!(buffer.pop_box().map(|value| *value), Some(2));
```

## Send a message through a channel

`Mpmc::recv` waits for a message or for the channel to close.
After `close`, receivers can still take messages that the channel accepted.

```rust
use crossync::channels::mpmc::Mpmc;
use std::thread;

let channel = Mpmc::bounded(1);
let sender = channel.clone();

let producer = thread::spawn(move || {
    sender.send("ready").unwrap();
    sender.close();
});

assert_eq!(channel.recv(), Some("ready"));
assert_eq!(channel.recv(), None);
producer.join().unwrap();
```

## Update a shared struct

An `Arc` gives both threads access to an `Atomic` value.
`Atomic::update` changes a field while the container holds its lock.

```rust
use crossync::atomic::Atomic;
use std::sync::Arc;
use std::thread;

#[derive(Clone)]
struct Progress {
    completed: usize,
}

let progress = Arc::new(Atomic::new(Progress { completed: 0 }));
let worker_progress = Arc::clone(&progress);

thread::spawn(move || worker_progress.update(|state| state.completed += 1))
    .join()
    .unwrap();

assert_eq!(progress.load().completed, 1);
```

## Use interior mutability across threads

The threads use `AtomicCell::with` to get access to a `Cell`.
The container serializes the callbacks.

```rust
use crossync::atomic::AtomicCell;
use std::cell::Cell;
use std::thread;

let value = AtomicCell::new(Cell::new(0));
thread::scope(|scope| {
    for _ in 0..4 {
        scope.spawn(|| value.with(|cell| cell.set(cell.get() + 1)));
    }
});

assert_eq!(value.get().get(), 4);
```

## Use shared and exclusive access

An `RwLock` grants exclusive access to the writer.
After the writer releases its guard, the readers can hold shared guards at
the same time.

```rust
use crossync::sync::RwLock;
use std::thread;

let lock = RwLock::new(5);
let writer_lock = lock.clone();

thread::spawn(move || *writer_lock.lock_exclusive() = 6)
    .join()
    .unwrap();

let reader = lock.lock_shared();
thread::scope(|scope| {
    scope.spawn(|| assert_eq!(*lock.lock_shared(), 6));
});
assert_eq!(*reader, 6);
```

## Wait for threads at a barrier

The barrier releases the threads after three arrivals.
This barrier has one phase.

```rust
use crossync::sync::Barrier;
use std::thread;

let barrier = Barrier::with_capacity(3, 0);

thread::scope(|scope| {
    for _ in 0..3 {
        scope.spawn(|| barrier.wait());
    }
});

assert_eq!(barrier.count(), 0);
```

See the [concurrency and ownership guide](concurrency.md) for guard and lock
rules.
