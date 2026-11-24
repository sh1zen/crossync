# Concurrency and ownership in crossync

`Atomic`, `AtomicCell`, `AtomicArray`, and `AtomicVec` can share values that
implement `Send`. These values can include `Cell` and `RefCell`.
`AtomicHashMap` can share keys, values, and a hash builder that implement `Send`.
The containers use internal locks to control access.

## Access rules

`Atomic`, `AtomicCell`, `AtomicArray`, and `AtomicHashMap` serialize access to
the same value, slot, or bucket. This rule also applies to read guards and
read callbacks.

- The thread that acquired a read guard can read the same data again.
- A conflicting reentrant write or a read-to-write upgrade causes a panic
  before the operation can make a conflicting reference.
- Release guards before you request conflicting access or reset an array.
- Acquire different locks in the same order in all threads.

Read guards implement `Send` and `Sync` if `T` implements `Sync`. Exclusive
guards implement `Send` if `T` implements `Send`. They implement `Sync` if
`T` implements `Sync`. Reentrance checks use the thread that acquired the
guard, including after a transfer to a different thread.

## Hash builder access

`map.hasher()` gives a guard that dereferences to the hash builder `S`.
Use the guard as follows.

- Call `map.hasher().build_hasher()` to make a hasher.
- Use `&*map.hasher()` when a function requires `&S`.
- Use `map.hasher_ref()` for direct access when `S` implements `Sync`.

The default constructors let threads use the default hash builder at the
same time. The map locks a custom hash builder during a hash operation.

## Buffer ownership

Use `AtomicBuffer::push_box` and `AtomicBuffer::pop_box` to transfer ownership
of a `Box<T>`. If the buffer is full, `push_box` returns the box to the caller.
Each slot uses a sequence number to identify its current ring generation.
A thread that stops after it reserves a slot can delay other operations.

The unsafe `AtomicBuffer::push` method requires a non-null pointer to a uniquely
owned allocation from `Box::into_raw` or an equivalent allocation.
After a successful push, wait until a pop or drain gives you back the pointer
before you access or free the allocation. If the push fails, the caller keeps
ownership.

## Reader-writer locks

A clone of an `RwLock` shares the same lock and stored value.
After a guard drops during a panic, other threads can acquire the lock normally.
Use `SpinCell` guards to release locks automatically. The raw unlock methods
require `unsafe`.

## Barrier phases

`Barrier::with_capacity(n, bucket)` uses `n` arrivals for the first phase and
`bucket` arrivals for each subsequent phase. A zero `n` disables the barrier
at creation. A zero `bucket` disables it after the first phase.
`Barrier::count()` gives the number of arrivals that the current phase still
requires. A clone, an `Arc`, or a shared reference can give threads access to
the same barrier.

## Lock and storage behavior

`SerialMutex` uses one atomic word for the owner, reader count, writer flag,
and waiter registration. Readers on other threads wait. A writer waits until
the read guards release the lock.

The last read guard can release the lock with one compare-and-swap (CAS) when
there is no contention. Under contention, the release updates the reader count
and keeps the waiter registration.

An array guard keeps the storage live until the slot unlock and wake finish.
Array reset tries to get exclusive access without blocking other read attempts
while it waits for a guard.

Map clear takes the shard gate and tries to lock all occupied buckets in that
shard before it detaches entries. If an attempt fails, the map releases the
locks before it tries again. The map drops detached values after it releases
the locks. `Atomic::store` and `AtomicCell::store` also release their locks
before they drop replaced values.

The futex uses a separate 32-bit atomic word. Rust and the operating system
use the same access width. See the [Rust atomic memory model][atomic-model].

[atomic-model]: https://doc.rust-lang.org/std/sync/atomic/index.html#memory-model-for-atomic-accesses

## Heap allocations

Each inline slot lock uses storage in the container allocation.
`AtomicVec` allocates storage in blocks. It keeps some unused blocks in a
free list for reuse. Use `drain()` to remove the elements into a `Vec<T>`.
`AtomicHashMap` allocates buckets for a shard when the first insert into that
shard occurs. `capacity()` gives the configured bucket count, including
unallocated buckets.

A counting allocator measured the requested heap bytes for `usize` values.
The containers released all measured allocations when they dropped.

| Container | Heap bytes | Allocations |
| --- | ---: | ---: |
| `Atomic` | 0 | 0 |
| `AtomicCell` | 256 | 1 |
| `AtomicArray`, 10,000 slots | 321,152 | 3 |
| `AtomicHashMap`, empty with default settings | 8,448 | 2 |

## Run the tests

Run these commands from the repository root.

```sh
cargo test --lib --tests
cargo test --doc
cargo test --release --test send_access
```

The [access tests](../tests/send_access.rs) cover interior mutability, guard
transfer, reentrance, panic cleanup, and waiter progress.
The [recovery tests](../tests/recovery.rs) cover callback panics and channel
shutdown.
