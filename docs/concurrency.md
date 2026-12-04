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

`AtomicArray` keeps stable locks for indices within its original capacity.
Indexed guards in that range protect the payload directly. If a reset grows the
array, guards for the added indices pin the current storage generation. A
thread holding a guard can still read another slot while reset waits.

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
The ring stores each allocation in an atomic pointer slot. Producers
serialize on the tail and consumers serialize on the head, so the two ends
can advance independently. A thread that stops while holding a cursor can
delay other operations.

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

`Atomic` uses a scoped serial lock that identifies each live thread by a
thread-local address. Nested reads share the outer hold, including when a
nested callback unwinds. The outer scope releases the lock and wakes registered
waiters.

Small copies, replacements, and other bounded operations that invoke no user
code can acquire a short hold. Contenders retry or yield while that state is
active, so the owner can release it with one atomic store. `Atomic` can promote
the hold to a regular write lock if an append needs to grow the allocation.

The array stores payloads contiguously and allocates its slot locks on first
access. The append lock protects pushes and the first stable lock table
publication. Stable indexed access checks readiness and length in one atomic
load after taking the slot lock. Reset holds the append lock, closes admission
to the old storage, and checks the affected stable locks and generation pins.
A failed attempt reopens admission before retrying. Bulk callbacks pin one
generation. A traversal can announce its current index and borrow the value
after checking the slot lock. Indexed access checks the announcement after
locking, so other indices remain accessible during the callback. If the slot is
already locked, the traversal clears its announcement and uses the slot lock.
Concurrent traversals acquire slot locks and check the announcement as they go.
For a bounded scalar snapshot within the original capacity, the append lock
also protects the prefix while the stable lock table is absent.
Small initial payloads share the handle allocation. Reset drops those values,
and the handle retains up to 1 KiB of their backing storage until it drops.
Each thread can retain one fixed-size array header for reuse after the last
handle releases the payload and slot locks.
For nonzero-sized values with no destructor, a reset to the original capacity
can keep one detached payload allocation of up to 4 KiB. A later reset can
initialize new values in that allocation while the current values stay accessible.

Map clear takes the shard gate and tries to lock all occupied buckets in that
shard before it detaches entries. If an attempt fails, the map releases the
locks before it tries again. The map drops detached values after it releases
the locks. Replacing or removing an entry uses its bucket lock.
`Atomic::store` and `AtomicCell::store` also release their locks
before they drop replaced values.

On Windows, the serial locks wait directly on their state words. Other
platforms use a separate 32-bit wake sequence. Rust and the operating system
use the same access width. See the [Rust atomic memory model][atomic-model].

[atomic-model]: https://doc.rust-lang.org/std/sync/atomic/index.html#memory-model-for-atomic-accesses

## Heap allocations

Each inline slot lock uses storage in the container allocation.
`AtomicVec::new()` allocates a compact shared handle. On 64-bit targets,
the first push can initialize a 32-slot ring for values under 1 KiB
with alignment up to 64 bytes. Concurrent first pushes share one initializer.
For ring-eligible values from 1 KiB through 4 KiB, the constructor allocates
the ring up front. Each ring reuses its first slot while one value fits,
then opens the full ring when operations overlap or the queue grows.
Each cursor reservation owns a slot until it publishes the value or finishes
reading it. A full ring or an operation on the stored sequence can move the
queue to segmented storage.
The transition seals admission, waits for pending reservations, and moves
the live values in FIFO order. It releases the ring payload and keeps its
cursor metadata alive for callers that observed the earlier backend.

`with_capacity()` prepares segmented storage and its reserve immediately.
Eager construction puts the handle in the block owner's allocation.
Small reserve blocks share one slab up to the retained block budget and
are initialized as they enter service. A growing backlog allocates small
blocks in groups and releases each group after its last issued block is reclaimed
and any unused slots are released.

On 64-bit targets, `init_with` and `FromIterator` use contiguous deque storage
for nonzero-size elements under 1 KiB. This path supports indexed access and
moves whole batches from one or two contiguous spans. An exclusive lock protects
the deque, including user callbacks. Length and capacity estimates use separately
published positions. Each thread can reuse one empty control allocation after
the deque and its payload storage have been released.

Small values in segmented storage use contiguous spans with separate
publication flags. An uncontended push or pop can hold serial admission.
Overlapping operations switch to concurrent reservations after the active
serial operation completes. The head rollover owner retires detached
blocks, and reclamation waits for active reservations. Additional reader
lanes are allocated when a second thread registers for shared access.

For large values in segmented storage, producers and consumers lock
separate cursors. The producer publishes the tail after writing the payload and
any successor link. The consumer acquires that position and holds the head lock
through the copy. A detached block can become the next tail rollover's spare
without waiting for a queue-wide grace period. Operations that inspect
both ends acquire head before tail. Large blocks align the payload
region to 64 bytes and allocate space for the 31 value slots.

A small first block can share the queue owner's allocation. When two blocks
fit within the owner's size, the allocation also includes a staged
successor for the first rollover. The owner outlives live-value destruction.
`len()` and `capacity()` sample positions without taking a reservation.
They can be used from callbacks and give estimates during concurrent
changes. Capacity reports the block-rounded active span.
`push_batch()` advances the iterator outside the queue reservation and
publishes each value before requesting the next one. `drain()` removes up
to the observed length, and `as_vec()` removes the complete current queue
under exclusive coordination.
`AtomicHashMap` allocates buckets lazily. Small maps with the default hash
builder and built-in scalar keys and values use a compact table for operations
that return owned data. Consecutive integer keys can use a direct table, with
a hash table available for sparse keys. They migrate to sharded storage before
exposing a value guard, running user conversions or comparisons in the table,
or outgrowing the compact allocation. Sharded storage allocates buckets as each
shard receives its first entry. For sufficiently dense keys, the migration
builds a lookup index into the same stable buckets. `capacity()` gives the
configured bucket count.

An unbounded `Mpmc` for small values with no destructor can keep its first
message in the handle allocation. A second send opens the segmented queue
and transfers any pending first message before publishing the queue. Separate
producer and consumer gates protect the ends of the queue. Closing takes the
producer gate, prevents further sends, and wakes waiting receivers. Receivers
can still drain messages accepted before close.

A counting allocator measured the requested heap bytes for `usize` values
on Windows x86-64.
The table gives the allocation counts with an empty array header cache. Dropping an
array can retain its header in the thread-local cache until reuse or thread exit.

| Container | Heap bytes | Allocations |
| --- | ---: | ---: |
| `Atomic` | 0 | 0 |
| `AtomicCell` | 24 | 1 |
| `AtomicArray`, reserve 10,000 slots | 80,160 | 2 |
| `AtomicArray`, reserve 10,000 slots, append and access one value | 160,160 | 3 |
| `AtomicHashMap`, empty with default settings | 200 | 1 |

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
