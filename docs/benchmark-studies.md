# Rust concurrency benchmark studies

These studies record changes to the benchmark suite and the crossync code.
For the latest measurements, see the [benchmark results](benchmarks.md#latest-run).

## Historical comparison

An optimized build ran these workloads on Windows with an Intel Core i9-11900H.
Each row compares the same workload across implementations.
A lower time is better.

| Workload | crossync | Baselines |
| --- | ---: | --- |
| `Atomic::fetch_add`, 4 writers | 12.76 ns/op | `std AtomicUsize` 8.84 ns/op, `std Mutex` 60.31 ns/op |
| `AtomicCell::swap`, 4 writers | 11.43 ns/op | `Crossbeam AtomicCell` 15.96 ns/op |
| `AtomicVec::push`, 12 writers starting empty | 18.39 ns/push | `std Mutex<Vec>` 81.19 ns/push, `Crossbeam SegQueue` 20.08 ns/push |
| `AtomicVec::reverse`, 256 elements | 63.28 ns/op | `std Mutex<VecDeque>` 156.64 ns/op |
| `AtomicArray::get_mut`, 4 writers on distinct slots | 6.82 ns/op | `std RwLock<Vec>` 71.76 ns/op, `std Vec<Mutex>` 4.74 ns/op |
| `AtomicBuffer`, 4 threads pushing and popping boxes | 44.53 ns/pair | `Crossbeam ArrayQueue` 92.45 ns/pair |
| `AtomicHashMap`, 4 threads with mixed reads and writes | 19.13 ns/op | [DashMap](https://github.com/xacrimon/dashmap) 15.08 ns/op, `std RwLock<HashMap>` 132.85 ns/op |
| `RwLock`, 3 readers and 1 writer | 16.45 ns/op | `std RwLock` 57.20 ns/op, `parking_lot RwLock` 36.43 ns/op |
| `SpinCell`, 3 readers and 1 writer | 23.51 ns/op | `spin RwLock` 29.39 ns/op |
| `Barrier::wait`, 4 participants | 392.85 ns/phase | `std Barrier` 719.08 ns/phase |
| `Mpmc`, 1 producer and 1 consumer | 24.33 ns/message | `Crossbeam channel` 20.45 ns/message |
| `Mpmc`, first 4 KiB message | 2.65 µs/op | `Crossbeam channel` 26.75 µs/op |
| `Mpmc`, 2 producers and 2 consumers | 30.75 ns/message | `Crossbeam channel` 24.13 ns/message |

## SpinCell

Run this command to compare the read and write workloads.

```sh
cargo bench -- SpinCell "read/write matrix"
```

The matrix uses the same operations and inputs for crossync,
`std::sync::RwLock`, `parking_lot::RwLock`, and `spin::RwLock`.
It uses 1 to 32 workers, with payloads of 8 B or 4 KiB.
Workers use one shared cell or a set of 4,096 cells.
They do read operations, write operations, or both.
The timer excludes setup, worker creation, and verification of the writes.

### Reader acquisition

In the earlier build, a reader loaded the state before the first
compare-and-swap (CAS), even if there was no contention.
With four readers, instrumentation counted 114,389 slow-path entries and
126,002 subsequent CAS failures in 400,000 reads.
With eight readers, it counted 387,436 entries and 536,759 failures in
800,000 reads.

In the new build, the first reader attempts an acquire CAS with an empty
state as the expected value. Other readers can use the state from that
attempt. If CAS attempts continue to fail, readers use exponential backoff.
All readers update the same reader count. This limits throughput when
many workers use one cell.

### Writer handoff

In the earlier build, readers set a state bit after backoff.
Waiters polled the state. In the new build, readers spin and yield without
setting the bit.

A writer can set the writer flag independently of changes to the reader
count. A read-modify-write operation with Release ordering clears all shared
acquisitions and keeps the writer flag. When the last reader releases one
guard in the usual way, the admission rules are the same as before.

One candidate kept the writer flag set until the next writer got the lock.
In three paired runs with four workers and mixed access to a 4 KiB cell,
it took 147.14 ns/op. The earlier build took 63.53 ns/op.
The candidate made more operations wait for exclusive access.

### Storage and formatting

The reference count always had a value of one. With its cache-padded atomic
removed, the size of `SpinCell<u64>` decreased from 384 to 256 bytes.
The size of the 4 KiB cell decreased from 4,352 to 4,224 bytes.
Both kept 128-byte alignment, with the state and payload on different
cache lines.

The counting allocator recorded zero allocations for construction and lock
acquisition in both builds. For formatting into an existing sink, the
allocation count decreased from one to zero.

### Before and after

The tests used Rust 1.100 on Windows x86-64 with an Intel Core i9-11900H.
Each value is in ns/op and is the median of five runs.
The runs alternated the build order. Each run used the median of seven trials
after one warm-up, with a change in implementation order for each trial.
The comparison values came from runs with the new build.

| Workload | Before | After | std | parking_lot | spin |
| --- | ---: | ---: | ---: | ---: | ---: |
| Construct and drop, `usize` | 1.11 | 0.69 | — | — | 0.34 |
| Uncontended read, `usize` | 15.28 | 9.37 | — | — | 9.11 |
| Uncontended write, `usize` | 6.86 | 6.39 | — | — | 10.96 |
| Release four shared guards together | 5.86 | 5.08 | — | — | 20.70 |
| Dedicated 3 readers and 1 writer, `usize` | 34.59 | 16.22 | — | — | 41.63 |
| Dedicated 4 readers, `usize` | 44.65 | 17.70 | — | — | 33.25 |
| 1 reader, one 8 B cell | 14.23 | 9.17 | 13.07 | 13.73 | 9.13 |
| 1 writer, one 8 B cell | 8.15 | 6.83 | 14.71 | 12.11 | 11.57 |
| 2 readers, one 8 B cell | 34.12 | 11.36 | 23.63 | 18.92 | 18.86 |
| 4 readers, one 8 B cell | 41.61 | 22.13 | 52.29 | 49.65 | 36.79 |
| 8 readers, one 8 B cell | 57.41 | 43.47 | 63.74 | 66.77 | 36.02 |
| 16 readers, one 8 B cell | 64.89 | 51.23 | 73.33 | 76.21 | 35.59 |
| 2 workers, 1 in 8 writes, one 8 B cell | 27.02 | 13.04 | 41.55 | 19.08 | 28.51 |
| 4 workers, 1 in 8 writes, one 8 B cell | 49.60 | 17.95 | 88.86 | 56.99 | 66.94 |
| 8 workers, 1 in 2 writes, one 8 B cell | 28.64 | 15.41 | 121.69 | 218.16 | 161.68 |
| 8 writers, one 8 B cell | 12.52 | 11.11 | 111.89 | 358.89 | 179.08 |
| 32 workers, 1 in 8 writes, one 8 B cell | 107.68 | 73.80 | 115.60 | 179.22 | 380.46 |
| 1 reader, 4,096 8 B cells | 10.70 | 10.64 | 12.01 | 10.08 | 9.49 |
| 4 workers, 1 in 8 writes, 4,096 8 B cells | 7.80 | 6.24 | 6.99 | 6.96 | 6.54 |
| 1 reader, one 4 KiB cell | 52.25 | 50.41 | 43.71 | 54.96 | 52.21 |
| 4 readers, one 4 KiB cell | 55.60 | 63.03 | 60.13 | 59.38 | 47.02 |
| 4 workers, 1 in 8 writes, one 4 KiB cell | 72.52 | 65.22 | 142.34 | 140.40 | 95.60 |
| 8 workers, 1 in 2 writes, one 4 KiB cell | 98.77 | 92.63 | 275.31 | 462.72 | 330.21 |

In the expanded matrix, SpinCell had the lowest time in 11 of 17 rows.
Its time decreased in 16 rows. The time for four readers on a 4 KiB cell
increased by 13%.

If a reader holds a guard for a long time, the empty-state CAS can fail.
This adds an operation before the reader enters the usual acquisition path.
A variant that loaded the state first decreased the time for that workload.
It increased the time for short shared and mixed workloads.
On one shared 8 B cell, `spin::RwLock` had the lowest time with 8 and
16 readers.

The short `Debug` result varied between runs. Its paired median increased
from 555.86 to 684.77 ns/op. A separate probe used 100,000 format operations
per trial and alternated the implementations.
The time decreased from 696 to 548 ns/op for an unlocked cell.
It decreased from 648 to 557 ns/op with a reader and from 755 to 715 ns/op
with a writer. The probe also measured the allocation count.

Both builds completed the full benchmark suite, the debug and release tests,
and the recovery tests. The mixed-reader stress test ran 40 times per build.
The updated writer handoff test also ran 40 times.

Miri checks used four seeds each on Windows x86-64 and Linux x86-64.
The checks covered guard transfer, panic cleanup, bulk release, and read and
write access. The Linux x86-64 checks used Tree Borrows.
Four focused checks also passed with two seeds on Linux i686.

### Reader increments

Two candidates replaced the reader retry CAS with an acquire increment.
Both used reusable thread-local permits.
One checked admission before the increment. The other kept the empty-state
CAS and used increments when reads overlapped. Both kept the same state word,
writer release store, and cell and guard layouts.

Each value is the median of five paired runs in ns/op. The runs changed the
build order and used the same Windows host and seven-trial benchmark suite.
The last two columns give the time of `spin::RwLock` for each candidate.

| Workload | Current | Direct increment | Empty CAS first | spin with direct | spin with empty CAS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Uncontended read, `usize` | 12.27 | 17.17 | 13.07 | 11.22 | 12.48 |
| Uncontended write, `usize` | 7.90 | 7.94 | 8.67 | 15.08 | 15.55 |
| 2 readers, one 8 B cell | 17.49 | 33.98 | 35.08 | 37.99 | 39.43 |
| 8 readers, one 8 B cell | 55.09 | 46.70 | 46.12 | 50.76 | 48.80 |
| 16 readers, one 8 B cell | 59.74 | 44.56 | 46.30 | 46.19 | 50.49 |
| 4 readers, one 4 KiB cell | 81.74 | 73.52 | 85.02 | 57.54 | 60.75 |
| 2 workers, 1 in 8 writes, one 8 B cell | 13.57 | 33.80 | 17.12 | 54.31 | 45.84 |
| 4 workers, 1 in 8 writes, one 8 B cell | 26.07 | 51.06 | 27.34 | 105.99 | 112.91 |
| 32 workers, 1 in 8 writes, one 8 B cell | 64.18 | 86.09 | 63.83 | 666.70 | 583.39 |

Both candidates were faster than `spin::RwLock` with 8 and 16 readers on a
scalar value. The direct increment decreased the time for four readers on a
4 KiB cell by 10% relative to SpinCell. `spin::RwLock` had the lowest time
for that workload. With two readers on an 8 B cell, both candidates exceeded
the 5% regression limit in all five pairs.

On fresh native Windows threads, a process heap check found one additional
64 B block after the first read with the direct increment. With the empty-state
CAS, the check found the block after the first overlapping read.
The block stayed allocated in subsequent samples. The current build added
zero blocks. Threads that Rust started already had capacity in the destructor
list. The heap size stayed the same in those threads.
Rust uses the system allocator for its [thread-local destructor list][tls].

[tls]: https://doc.rust-lang.org/src/std/sys/thread_local/destructors/list.rs.html

The test used seven readers and one writer on an 8 B cell.
The sampled 99th percentile (p99) read time decreased from 1.8 µs to 1.3 µs
and 1.0 µs, respectively.
The median of the longest sampled writer wait in each run increased from
4.2 µs to 85.0 µs and 111.9 µs. Each run verified the writes.

The small-counter model checked 230 states. These states included counter
saturation and increments that a writer discarded. Two Miri seeds on each
of Windows x86-64 and Linux i686 checked writer races, permit reuse, raw
unlock, and bulk release. All three builds completed the full debug,
release, and recovery tests and all 350 benchmark rows. Each build passed
40 repetitions of the mixed-access and writer-progress stress tests.
The study kept the current implementation because both candidates exceeded
the allocation and performance limits.

## WatchGuardMut

Run this command to measure mutable guard operations.

```sh
cargo bench -- WatchGuardMut
```

For release tests, the benchmark acquires the guards before it starts
the timer. It frees the guard buffer after the timer stops.
For downcast tests, it keeps the result until the timer stops.
The write matrix uses equivalent critical sections for crossync, the Rust
standard library, and parking_lot. It uses 1 to 32 workers on shared or
disjoint locks, with payloads of 8 B or 4 KiB. The matrix measures throughput.
The handoff tests measure the p99 time for acquisition, write, and release.

### Guard layout and waiter registration

On Windows x86-64, CPU samples during a release phase put 164 of 188 samples
in the `AtomicCell` guard destructor. Mixed workloads with four workers
put 1,000 of 1,500 samples in the `RawMutex` writer slow path. They put
976 of 1,505 samples in the `SerialMutex` slow path. Optimized assembly showed
two unused reader modes in the mutable guard destructor.

The guard stores the writer backend in an alignment bit of its lock pointer.
It uses address mapping that preserves provenance. On x86-64, a sized guard
decreased from 32 to 24 bytes. A slice guard decreased from 40 to 32 bytes.

A counting allocator recorded zero allocations for guard acquisition and
release in `RwLock`, `AtomicCell`, `AtomicArray`, and `AtomicHashMap`.
Each type used the same number of allocations and requested bytes in both
builds. Each type released all measured allocations.

The raw reader slow path checks its waiter registration again before sleeping.
This check prevents a reader from sleeping if a new writer has no wake
registered for that reader.

### Paired results

Both builds ran 392 benchmark rows with Rust 1.100.0 on Windows x86-64.
The Intel Core i9-11900H had 16 logical processors.
Nine pairs alternated the build order. Each run gives the median of seven
trials after warm-up. The last column gives the median of the lowest
comparison time in each final run.

| Workload | Baseline (ns/op) | Final (ns/op) | Best competitor (ns/op) |
| --- | ---: | ---: | ---: |
| Drop preacquired writer | 14.84 | 5.47 | 5.86 |
| Release only, 4,096 `RwLock` writers | 9.42 | 7.57 | 5.54 |
| Release only, 4,096 `AtomicCell` writers | 6.69 | 4.96 | 4.71 |
| Acquire, downcast, and release | 21.95 | 12.37 | — |
| Downcast only, matching type | 14.06 | 10.16 | — |
| Downcast only, mismatched type | 12.11 | 7.81 | — |
| `RwLock` write handoff, 32 workers | 30.14 | 26.74 | 123.63 |
| `RwLock` writes, one worker and 4,096 disjoint locks | 26.62 | 17.50 | 15.44 |
| `AtomicArray` indexed write | 34.34 | 24.38 | 11.86 |
| `AtomicHashMap` existing-key write | 28.37 | 20.36 | 17.67 |

Across pairs, the median time to release a guard decreased by 63.1%.
Read and write times with the guard in place were near the timer resolution.
In the full final run, crossync had the lowest time in 9 of 14 `RwLock` rows
and 11 of 14 `AtomicCell` rows. Other implementations had lower times in
some disjoint workloads and large release batches. With 32 workers on
`AtomicCell`, p99 was 71.20 µs. The lowest comparison value was 50.20 µs.
In a separate paired run, throughput after the reader wake fix stayed
within run-to-run variation.

### Other candidates

The raw writer backoff candidate increased the 32-worker handoff time from
26.73 to 29.64 ns/op and p99 from 0.20 to 23.40 µs.
Inline raw state decreased construction time and increased disjoint array
write time. This occurred with the same cache padding for the lock state.
When the serial code loaded the futex sequence only before parking, results
varied across pairs. The separate downcast change increased the time for
both outcomes. Other guard layouts increased the time for a matching
downcast or for release of an acquired guard.

### Release batches, disjoint locks, and tail latency

These runs used a fixed baseline executable with 309 rows.
The suite measured handoff p99 separately from throughput. Each pair used
the same dependencies and release settings on Windows x86-64.

In the 32-worker `AtomicCell` probe, 1,554 of 4,418 running-thread samples
were at the serial backoff call. Another 2,630 were in the Windows delay
routine. Separate timestamps identified acquisition as the source of the
tail latency. The probe recorded the events outside the comparison runs.
The disjoint probe measured lock access and payload writes together.
Paired runs and allocation counts gave the data for the layout changes.

The `RwLock` guards borrow the stable padded mutex state directly. This
removes a pointer load at release. The acquisition protocol and array storage
pin stay the same. In nine isolated pairs, the median time for a batch of
4,096 guards decreased from 7.06 to 5.57 ns per guard. The lowest comparison
median was 5.35 ns.

Serial waiters use the same spin budget. If the lock is still in use after
one scheduler yield, they park. The protocol for registration, the futex
sequence, and the wake remains the same. In 21 isolated pairs, the p99
`AtomicCell` time with 32 workers decreased from 41.60 to 30.80 µs. The
lowest comparison median was 52.50 µs. The median paired reduction was 35.5%.
The throughput changes stayed within run-to-run variation.
In eight trials with instrumentation, yields decreased from 4,884 to 1,242.
Parks increased from 454 to 910.

Other candidates exceeded the acceptance limits. With a shorter spin budget,
removal of scheduler yields decreased p99 and increased the 32-worker
mixed-workload time by 17%. Early parking for a lock with a registered
waiter gave different p99 results across runs. Inline raw state saved one
allocation and increased time by 7.4% in the 32-worker mixed 4 KiB case.
A 32 B allocation for `AtomicCell<usize>` replaced a 256 B allocation.
This decreased the time for some workloads and increased the four-worker
clone, write, and drop time by 95.4%. With the same padding and a payload
beside the lock, the changes stayed within run-to-run variation.

Both builds completed all 309 rows. The table gives nine paired results
for the build with both changes.

| Workload | Baseline | Final | Fastest competitor |
| --- | ---: | ---: | ---: |
| Release only, 4,096 preacquired `RwLock` writers | 6.88 ns/op | 5.37 ns/op | 5.20 ns/op |
| `RwLock` mixed access, 16 workers, 4,096 disjoint locks, 8-byte payloads | 4.30 ns/op | 3.81 ns/op | 3.35 ns/op |
| `AtomicCell` write handoff, 32 workers, p99 | 80.40 µs/op | 48.10 µs/op | 56.90 µs/op |

The median paired improvements were 19.6%, 9.8%, and 39.8%, in table order.
The 32-worker `AtomicCell` throughput cases and the two clone and drop
controls varied within run-to-run noise. Across 12 additional pairs, the
changes for large `AtomicCell` release batches and disjoint 4 KiB access
also stayed within run-to-run noise. Some comparison times for disjoint
locks and large batches were lower. A sized guard occupied 24 bytes on
x86-64. Guard acquisition and release made zero allocations.

### Disjoint 4 KiB workloads and larger release batches

These runs used the same 309-row baseline executable. They also used the
incoming build with both changes as a second reference. Both comparisons
used the Windows x86-64 suite and alternated the build order in each pair.

The SHA-256 of the baseline executable was
`BACD42A59E75FB7E8E15F0753D045E1D7676A8E01ADD17718B7E7CED7C117B7D`.

A separate probe used timestamp fences for acquisition, payload writes,
and release. For four workers on 4,096 disjoint 4 KiB values, the median
`RwLock` acquisition took 172 to 201 counter ticks across three runs.
The parking_lot measurements were 95 to 106 ticks. Both crossync payloads
used cache-line alignment. Payload writes took the most time and varied
across runs. The release probe also found a time difference for 16,384
preacquired guards. The probe located the sources of the time differences.
The comparison runs used the suite without instrumentation.

The first candidate put the padded mutex state after the payload in the
same allocation. Acquisition skipped the pointer load for a separate
mutex allocation. The guards borrowed the state from the same allocation.
The padded reference count of the handle kept the allocation live.
This candidate kept the lock protocol and guard size.

For `RwLock<[u64; 512]>`, the probe measured two allocations with a total
of 4,864 bytes before the change and one allocation of 4,608 bytes after it.
The difference for 4,096 locks was 1 MiB before allocator overhead.
For a 4 KiB-aligned value, the requested bytes decreased from 8,704 to 8,192.
The sized guard occupied 24 bytes. Guard acquisition and release made zero
allocations. The probe ended with zero outstanding allocations.

The first trial showed a lower construction time. Disjoint 4 KiB and
release times varied. In 21 pairs, the workspace build decreased the
`RwLock<usize>` construction and drop time from 80.13 to 39.48 ns/op.
This was a 49.9% median paired reduction. It increased time by 6.6% in
the 32-worker shared 4 KiB mixed workload. The paired interval was 3.0%
to 10.9%. Changes for disjoint writes and the 4,096-writer release batch
varied across pairs. The study kept the incoming layout.

The candidate with the padded reference count between the payload and inline
lock state also decreased construction time. In nine pairs, times for
disjoint 4 KiB writes and batches of 4,096 writers varied. The median
paired time for shared 4 KiB access with 32 workers increased by 4.5%.
The paired interval was −2.3% to 9.4%.

One cache-padded field for both raw wait counters saved 128 bytes per lock.
It increased the time of the 32-worker mixed 4 KiB workload by 6.7%.
Less padding for the `AtomicCell` reference count increased the 16-worker
clone, write, and drop time by 16.5%. Serial state before the payload
increased the requested bytes for a 4 KiB-aligned value from 8,192 to 12,288.
Changes to code placement in the raw fast path and serial release path
gave varying times across pairs.

The study kept the incoming implementation. The fixed baseline, the
incoming implementation, and the first candidate completed all 309 rows.
Nine more pairs compared the retained build with the fixed baseline.
The columns give the median across runs. The last column gives the median
of the paired changes in time per operation.

| Workload | Frozen | Retained | Fastest competitor | Paired change |
| --- | ---: | ---: | ---: | ---: |
| `RwLock` disjoint 4 KiB writes | 108.21 ns | 79.91 ns | 66.17 ns | −20.9% |
| `AtomicCell` disjoint 4 KiB writes | 85.67 ns | 79.78 ns | 63.91 ns | −5.2% |
| Release only, 4,096 `RwLock` writers | 7.64 ns | 5.88 ns | 5.20 ns | −30.2% |
| Release only, 4,096 `AtomicCell` writers | 4.81 ns | 4.86 ns | 4.61 ns | +0.6% |
| `AtomicCell` write handoff, 32 workers, p99 | 38.40 µs | 37.50 µs | 49.50 µs | −2.0% |

The paired intervals excluded zero for the two `RwLock` workloads.
They included zero for the `AtomicCell` workloads, including handoff p99.
The shared 32-worker controls varied within run-to-run noise. The comparison
implementations had lower times for both disjoint 4 KiB workloads and both
release batches.

The debug and release suites passed all 488 native tests and doctests.
The release build also passed 12 stress tests and ten repetitions of the
guard transfer integration tests. Miri strict-provenance checks passed with
three seeds each on Windows x86-64, Linux x86-64, and Linux i686.
The Linux x86-64 native cross-target check passed.

### Guard dispatch, split headers, and writer release

This pass used a fresh incoming build and the same frozen executable named
above. Both completed all 309 rows of the unchanged measurement harness.
The stage probe put median disjoint 4 KiB `RwLock` writer acquisition at
161–169 timestamp-counter ticks, compared with 93–96 for `parking_lot`.
The corresponding `AtomicCell` median was 122–124 ticks, compared with
93–96 for the standard mutex. A separate release probe included batches of
16,384 writers alongside the existing 256- and 4,096-writer cases.

The guard pin tag removed initialization and access to the optional storage
pin on unpinned guards. The first version improved disjoint 4 KiB
`AtomicCell` writes by 7.6% in 21 pairs, while the 32-worker shared 8-byte
mixed workload took 4.2% longer. Dispatching to the pinned path before
unlock gave no repeatable priority-workload gain and increased time in the
four-worker `AtomicCell` clone/drop and write control by 7.4%. The sized
guard stayed at 24 bytes and acquisition and release allocated nothing in
both variants.

Moving the `RwLock` handle to the lock header removed a dependent load before
acquisition and kept the payload in a separate aligned allocation. Total
allocation requests fell from 4,864 to 4,736 bytes for `[u64; 512]` and from
8,704 to 4,736 bytes for a 4 KiB-aligned value. Both cases kept two allocations.
In 21 pairs, the disjoint 4 KiB timing interval crossed zero and shared
16-worker writes took 11.5% longer, so the split header was rejected.

The denser variant kept the reference count with the payload so the lock
header occupied the same space as the incoming raw allocation. It saved
128 bytes for an ordinary 4 KiB value and matched incoming allocation
requests for the 4 KiB-aligned value. Its paired changes for disjoint 4 KiB
writes, 4,096-writer release, and 16,384-writer release were −2.1%, +2.1%,
and −1.9%, respectively. Their intervals included zero across 21 pairs.

The raw release prototype used one release-ordered atomic add to clear the
writer state while preserving waiter flags. A reader-only registration was
cleared and notified when readers could enter. An intervening writer kept
the registration and took over the wake. The 4,096-writer release time was
6.9% lower at 21 pairs with an interval spanning zero. At 41 pairs the
median paired change was +1.6%, with an interval of −10.6% to +24.1%.
Disjoint 4 KiB writes and the three-reader/one-writer control still had
apparent slowdowns above 5%. The incoming lock and guard code was retained.

The retained build completed all 309 benchmark rows. The following medians
come from 21 fresh pairs against the frozen executable, with the two
16,384-writer rows measured by a separate probe linked against each build.

| Workload | Frozen | Retained | Fastest competitor | Paired change |
| --- | ---: | ---: | ---: | ---: |
| `RwLock` disjoint 4 KiB writes | 115.96 ns | 123.71 ns | 85.68 ns | +5.8% |
| `AtomicCell` disjoint 4 KiB writes | 104.72 ns | 111.05 ns | 91.96 ns | +8.9% |
| Release only, 4,096 `RwLock` writers | 10.21 ns | 6.64 ns | 6.30 ns | −26.2% |
| Release only, 4,096 `AtomicCell` writers | 6.27 ns | 6.45 ns | 6.27 ns | −4.3% |
| Release only, 16,384 `RwLock` writers | 12.65 ns | 8.50 ns | 6.77 ns | −31.1% |
| Release only, 16,384 `AtomicCell` writers | 9.25 ns | 8.25 ns | 5.68 ns | −11.4% |
| `AtomicCell` write handoff, 32 workers, p99 | 52.20 µs | 19.90 µs | 52.60 µs | −49.2% |

The paired intervals excluded zero for the `RwLock` release rows and
`AtomicCell` handoff p99. Both disjoint 4 KiB intervals crossed zero.

All 488 tests and doctests passed in both debug and release. Twelve stress
tests and ten release-mode runs of the guard transfer integration suite
passed. Miri strict-provenance checks passed with three seeds on Windows
x86-64, Linux x86-64, and Linux i686. The Linux x86-64 cross-target check
also passed.

### Disjoint working-set locality

This pass kept the existing 309-row harness and used the same frozen
executable. A separate four-worker probe assigned each worker 1 to 4,096
distinct locks and compared sequential access with a seeded shuffle. Fenced
samples measured acquisition, first payload access, the remaining payload
write, and release. The results below are medians of three run medians in
timestamp-counter ticks.

| Backend at 1,024 locks per worker, shuffled | Acquire | First access | Remaining write | Release |
| --- | ---: | ---: | ---: | ---: |
| Crossync `RwLock` | 148 | 63 | 323 | 41 |
| `parking_lot::RwLock` | 77 | 31 | 293 | 39 |
| Crossync `AtomicCell` | 103 | 59 | 297 | 39 |
| `parking_lot::Mutex` | 65 | 30 | 289 | 39 |

The denser `RwLock` candidate kept separate wake counters on adjacent
64-byte lines and left the hot state and reference count padded. The lock
and payload still used separate allocations. Requested bytes fell from
4,864 to 4,736 per 4 KiB lock on Windows x86-64. The allocation count and
guard size stayed the same. Across 21 pairs, disjoint 4 KiB writes took
7.9% longer by the paired median, with an interval of −2.5% to +17.4%.

The `AtomicCell` candidate placed the padded reference count before the
serial lock and payload. At 1,024 shuffled locks per worker, first access
fell from 59 to 32 ticks and the remaining write rose from 297 to 510 ticks.
The ordinary 4 KiB payloads lost their cache-line alignment in this probe.
The measured allocation counts and sizes stayed the same, including for
over-aligned values. Across 21 pairs, disjoint 4 KiB writes took 2.1% longer
by the paired median, with an interval of −10.6% to +13.3%. The shared
16-worker 4 KiB writes took 9.6% longer, with an interval of +8.0% to +10.4%.

The pass retained the incoming `RwLock` and `AtomicCell` implementations.

The frozen, incoming, and retained builds each completed all 309 benchmark
rows. The retained executable matched the incoming one byte for byte.
Twenty-one fresh pairs against the frozen executable gave these results.

| Disjoint 4 KiB writes | Frozen | Retained | Fastest competitor | Paired change |
| --- | ---: | ---: | ---: | ---: |
| `RwLock` | 64.95 ns/op | 78.36 ns/op | 57.55 ns/op | +4.3% |
| `AtomicCell` | 73.75 ns/op | 66.79 ns/op | 52.09 ns/op | −2.6% |

Both paired intervals included zero. The comparison implementations had
lower median times for both workloads.

The native debug unit and integration tests passed on both candidates,
including the cell probe for over-aligned payload ownership after writer
transfer. The retained code passed all 488 tests and doctests in debug and
release, twelve release stress tests, and ten guard-transfer integration
runs. The focused Miri checks passed with strict provenance and three
seeds on Windows x86-64, Linux x86-64, and Linux i686. The Linux x86-64
cross-target check also passed.

### Disjoint replay and payload prefetch

The replay verified the current build inputs against the retained snapshot.
It interleaved two byte-identical copies of the retained executable with
the original frozen executable for nine pairs. The measured `RwLock`
change against frozen moved from +4.3% in the prior study to −2.1%, with a
paired interval of −14.9% to +17.0% in the replay. The two copies of the
same executable had paired changes of −3.8% for `RwLock` and −12.1% for
`AtomicCell`, with both intervals spanning zero. The replay still put both
Crossync backends behind the fastest competitor on disjoint 4 KiB writes.

The follow-up candidates issued an x86-64 prefetch for the first payload
line before writer acquisition for values larger than a cache line. The
`RwLock` candidate took 7.1% longer in the disjoint case across 21 pairs,
with a paired interval of −2.8% to +11.3%. The `AtomicCell` candidate's
paired change was +3.3%, with an interval of −8.9% to +15.8% across 21
pairs. Both candidates were rejected and the incoming lock code was retained.

### Disjoint acquisition and first-park storage

The incoming and frozen builds each completed all 309 rows. Nine
alternating pairs of identical incoming executables gave apparent changes
of +3.3% for `RwLock` and −10.1% for `AtomicCell` on disjoint 4 KiB writes.
Both intervals included zero. Candidate decisions used paired time and the
same-run competitor timings.

The prefetch variants issued `prefetcht0` before the lock acquisition and
preserved payload alignment and allocations. In the locality probe at
1,024 shuffled locks per worker, first payload access fell from 84 to 46
timestamp-counter ticks for `RwLock` and from 81 to 41 for `AtomicCell`.
The uninstrumented 21-pair comparisons gave +1.5% and +12.0% disjoint 4 KiB
time changes, respectively. Both intervals included zero.

The lazy waiter `RwLock` placed the hot state directly in the allocation
and removed the dependent mutex pointer load from acquisition. Reader and
writer sequences were still distinct and were initialized together before
the first park registration. The wake path synchronized through the
`OnceLock` because the parked-bit transition remains relaxed. The raw lock
used by `AtomicArray` kept its eager queues in the owning allocation.

For `RwLock<[u64; 512]>`, the allocation probe measured one allocation of
4,352 bytes at construction, one of 256 bytes on first park, and none on
uncontended acquisition or subsequent parks. The incoming lock requested
4,864 bytes across two allocations at construction. The sized guard stayed
at 24 bytes. Targeted native and Windows strict-provenance Miri tests
passed for concurrent first park, downgrade, wakeups, and destruction.

The owner-only serial writer encoding retained the reader-count limit and
used the existing waiter flag and owner token. Assembly of the 4 KiB
acquisition confirmed that the `orq` setting the writer bit was gone from
the CAS path. Targeted native and Windows strict-provenance Miri tests
passed for reentry, reader counts, and transfer to another thread.

The original build directory disappeared during the fallback measurements.
The fallback binaries were rebuilt in separate scratch storage, and their
comparisons restarted against a freshly compiled incoming build.

On the restart, lazy `RwLock` reduced disjoint 4 KiB time from 47.20 to
42.95 ns/op across 21 pairs, a median paired reduction of 8.9% with an
interval of −12.2% to −4.7%. The fastest competitor median was 36.82
ns/op. The four-worker disjoint 8-byte mixed case improved by 5.5%, and
the 16,384-lock 4 KiB probe had a median paired change of −2.6% with an
interval spanning zero. The 32-worker shared 4 KiB and handoff p99
controls showed no repeatable loss.

The owner-only `AtomicCell` candidate had a +2.3% paired change for disjoint
4 KiB writes across 21 pairs, with an interval of −0.9% to +3.5%. Four-worker
handoff p99 also increased. The incoming `AtomicCell` encoding was retained.

The workspace build kept the lazy `RwLock` change and completed all 309
benchmark rows. Its 21-pair replay against the fresh incoming build gave
the following medians on Windows x86-64.

| Workload | Incoming | Workspace | Fastest competitor | Paired change |
| --- | ---: | ---: | ---: | ---: |
| `RwLock` disjoint 4 KiB writes | 47.92 ns/op | 43.36 ns/op | 35.94 ns/op | −10.0% |
| `RwLock` disjoint 8-byte mixed, four workers | 3.45 ns/op | 3.27 ns/op | 2.67 ns/op | −5.0% |
| `RwLock` shared 4 KiB mixed, 32 workers | 72.82 ns/op | 73.39 ns/op | 184.86 ns/op | +0.4% |
| `RwLock` handoff p99, 32 workers | 0.20 µs | 0.20 µs | 42.70 µs | 0.0% |
| `RwLock<usize>` construction and drop | 63.81 ns/op | 37.21 ns/op | 35.94 ns/op | −41.3% |

The paired interval for disjoint 4 KiB writes was −11.4% to −7.6%.
The same-run competitor gap narrowed. The larger 16,384-lock probe
improved by 2.8% and the shared 32-worker and p99 controls showed no
repeatable slowdown. The exact frozen executable completed the suite before
the build-directory cleanup. The cleanup removed that binary, so the
workspace build could only be replayed against the fresh incoming build.

All 490 tests and doctests passed in debug and release. The workspace also
passed 12 release stress tests, ten guard-transfer integration runs, a
Linux x86-64 cross-target check, and three strict-provenance Miri seeds
each on Windows x86-64, Linux x86-64, and Linux i686. The benchmark harness
and dependency manifests matched the incoming source.
