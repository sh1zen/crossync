# Rust concurrency benchmark results

The suite compares crossync with the Rust standard library, Crossbeam,
DashMap, parking_lot, and spin. A lower time is better.

## Comparison methodology

Each row uses the same initial contents, inputs, operation sequence and
observable outcome across implementations. Timed operations include the same
workload steps, such as dropping the last shared handle, publishing each
push individually, returning a partial batch, or replacing storage after
a guard releases. Cloneable handle lifecycle cases use `Arc` for types
that need it. Native standard-library atomics use `SeqCst`.

Collection capacity rows with a baseline measure the same capacity contract
for the stated workload. `AtomicHashMap::capacity` reports configured
bucket capacity. The map suite measures a capacity hint through construction
followed by insertion of 256 entries, since buckets are allocated on insertion.
`AtomicVec::with_capacity` reserves segmented storage using a hint.

The AtomicArray workloads include matched std and parking_lot baselines.
The indexed workload matrix includes a whole-array lock and a mutex per
slot. Both operate on the same indices and values. For concurrent workloads,
checks such as final slot values, batch contents, and message delivery run
outside the timed interval.

The **Comparison** column shows `[faster]` or `[slower]` against the fastest
baseline in each row. It shows `—` for ties at the displayed precision,
rows without a baseline, and retry counts.

## Run the benchmarks

Run this command from the repository root.

```sh
cargo bench
```

A full run replaces the [latest results](#latest-run).
To select workloads, put filter terms after `--`.
The suite prints the selected results and keeps the report file unchanged.

```sh
cargo bench -- AtomicVec remove middle
```

Use `--raw` for tab-separated, unrounded medians. This mode also supports
workload filters and leaves the report unchanged.

```sh
cargo bench --bench crossync-comparison -- --raw
```

### Full-suite parity

Run the full raw suite five times on the same host with the same Rust toolchain,
locked dependencies, and benchmark profile. The parity check compares the
median of the five unrounded results with the fastest listed baseline for
each row, including `std` and p99 timings. Exact ties pass. The output covers
402 comparable timings and 15 timings without a baseline.

```powershell
$runs = foreach ($run in 1..5) {
    $path = "target/comparison-$run.tsv"
    cargo bench --locked --bench crossync-comparison -- --raw > $path
    if ($LASTEXITCODE -ne 0) { throw "Benchmark run $run failed" }
    $path
}
./benchmarks/check-third-party.ps1 -SuiteParity -Runs $runs `
    -OutputPath target/suite-parity.tsv
```

For regression comparisons, save the incoming executable before making changes
and collect five pairs with that executable and the candidate. Alternate which
executable runs first and pass the incoming files in corresponding pair order
with `-IncomingRuns`. The report adds the median paired change in the row's
original unit and the number of pairs in which the candidate was slower.
Repeat apparent regressions on the affected workload before drawing conclusions.

#### Five-run reference results

On 27 November 2026, five full raw runs on Windows x86-64 with Rust 1.100.0,
locked dependencies, and an Intel Core i9-11900H used the invariant TSC.
Crossync reached parity in **311 of 402 comparable timings**. This includes
308 wins and 3 exact ties. Another 15 timings had no competitor.

| Component | Losses |
| --- | ---: |
| `AtomicArray` | 30 |
| `Atomic` | 25 |
| `AtomicBuffer` | 10 |
| `SpinCell` | 9 |
| `WatchGuardMut` | 7 |
| `AtomicCell` | 5 |
| `AtomicVec` | 2 |
| `Barrier` | 1 |
| `SCondVar` | 1 |
| `WatchGuardRef` | 1 |
| **Total** | **91** |

Eight candidate implementations were screened against this reference. The
writer handoff, scoped lock retry, `SpinCell` state layout, and buffer changes
slowed other workloads. The padded array storage, wider vector reset groups,
and reference-count change yielded no repeatable parity gain. The reference
results above describe the source that passed the debug and release tests.

### Strict third-party check

For the strict third-party check, run the full suite five times on the same
host. Crossync passes a row when its median is strictly below the fastest
third-party median across the five runs. Ties fail. The gate covers 333 timed
rows and excludes the standard library and retry counts.

```powershell
$runs = foreach ($run in 1..5) {
    $path = "target/comparison-$run.tsv"
    cargo bench --bench crossync-comparison -- --raw > $path
    if ($LASTEXITCODE -ne 0) { throw "Benchmark run $run failed" }
    $path
}
./benchmarks/check-third-party.ps1 -Runs $runs -OutputPath target/third-party.tsv
```

For the 65 `AtomicArray` rows, run the same loop with `--raw AtomicArray`
and pass `-Component AtomicArray` to the checker.

Same-thread latency samples use the calibrated invariant timestamp counter on
supported x86-64 hosts and discard samples with different start and end CPUs. The
benchmark prints the clock in use. Cross-thread samples and hosts without a
usable timestamp counter use `Instant`.

The benchmark profile uses `opt-level = 3`, `lto = "fat"`, and
`codegen-units = 1` for crossync and the comparison libraries.

### AtomicVec and AtomicHashMap parity

The collection check compares each unrounded median against the fastest
listed baseline, including the standard library. With `-RequireWins`, a
row passes only when crossync is strictly faster. The check
covers 57 `AtomicVec` rows and 22 `AtomicHashMap` rows, including p99 latency.
It reports the five rows without baselines alongside the comparable rows.

```powershell
$parityMiss = $false
foreach ($component in 'AtomicVec', 'AtomicHashMap') {
    $runs = foreach ($run in 1..5) {
        $path = "target/$component-$run.tsv"
        cargo bench --locked --bench crossync-comparison -- --raw $component > $path
        if ($LASTEXITCODE -ne 0) { throw "$component benchmark run $run failed" }
        $path
    }
    ./benchmarks/check-third-party.ps1 -Runs $runs -Component $component `
        -CollectionParity -RequireWins -OutputPath "target/$component-parity.tsv"
    if ($LASTEXITCODE -ne 0) { $parityMiss = $true }
}
if ($parityMiss) { throw 'One or more collection rows missed a strict win' }
```

## Atomic workload matrix

```sh
cargo bench -- Atomic matrix
```

The matrix compares a shared instance and 4,096 disjoint instances across
worker counts and payload sizes. Mixed callback and copy/swap cases write
once per eight operations. Nested reads compare with
`parking_lot::ReentrantMutex`. Vec cases start with the labeled payload
plus one element per worker so each worker can pop and push without
forcing vector growth.
Workers validate the resulting values after timing. Latency samples are
collected in a separate pass and include the cost of reading the clock.

## AtomicArray workload matrix

```sh
cargo bench --bench crossync-comparison -- AtomicArray matrix
```

The matrix covers mixed indexed access to shared and disjoint slots,
concurrent appends into preallocated storage, and reset handoff after a
live guard releases. Indexed p99 samples come from a separate pass.
Both reset initializers rendezvous while the guard is live. The timer starts
at guard release and stops when reset finishes. Append setup stays outside
the timer.

## AtomicVec FIFO matrix

```sh
cargo bench --bench crossync-comparison -- AtomicVec "FIFO matrix"
```

The matrix measures push and pop pairs on a shared FIFO with 1 to 32
workers. It uses 8-byte payloads across all worker counts and 4 KiB
payloads at 1, 4, 16, and 32 workers. Each worker pushes before it pops.
The suite verifies the queue is empty after timing and measures p99 in a
separate pass. Run with the filters `AtomicVec "one warm prefilled FIFO"`
to measure repeated pops from one queue and `AtomicVec "empty FIFO, request"`
to measure an empty batch with a large requested limit.

## AtomicBuffer split transfers

Run this command to compare transfers between producers and consumers at
different queue capacities.

```sh
cargo bench -- AtomicBuffer split transfer
```

The benchmark allocates payloads and result storage before it starts the timer.
Each burst sample starts at its first push attempt.
It ends when a consumer observes the final enqueued item of that burst.
The benchmark then makes sure that the consumers received each payload once.
The retry counts give the number of full or empty results per item.

See the [benchmark studies](benchmark-studies.md) for historical results and
details about `SpinCell` and `WatchGuardMut`.

## Latest run

<!-- BEGIN BENCHMARK RESULTS -->

Crossync 0.3.0 · windows/x86_64. Median of 7 trials after one warm-up.

| crossync component | Workload | crossync | Comparison | std | Crossbeam | DashMap | parking_lot | spin |
| --- | --- | ---: | --- | --- | --- | --- | --- | --- |
| `Atomic` | `with` · sum two words under one read lock | 11.61 ns/op | [slower] | `Mutex` 10.10 ns/op | — | — | — | — |
| `Atomic` | `load_copy` · usize | 5.55 ns/op | [slower] | `Mutex` 9.93 ns/op<br>`AtomicUsize` 0.33 ns/op | — | — | — | — |
| `Atomic` | `with_mut` · usize | 10.03 ns/op | [faster] | `Mutex` 11.55 ns/op | — | — | — | — |
| `Atomic` | `replace_with` · usize | 11.29 ns/op | [faster] | `Mutex` 11.41 ns/op | — | — | — | — |
| `Atomic` | `load` · usize | 5.54 ns/op | [slower] | `AtomicUsize` 0.33 ns/op | — | — | — | — |
| `Atomic` | `store` · usize | 5.54 ns/op | [slower] | `AtomicUsize` 5.52 ns/op | — | — | — | — |
| `Atomic` | `swap_copy` · usize | 5.54 ns/op | [slower] | `AtomicUsize` 5.52 ns/op | — | — | — | — |
| `Atomic` | `compare_exchange` · usize, replace the expected value | 5.54 ns/op | [faster] | `AtomicUsize` 5.74 ns/op | — | — | — | — |
| `Atomic` | `compare_exchange` · usize, mismatch | 5.52 ns/op | [faster] | `AtomicUsize` 5.78 ns/op | — | — | — | — |
| `Atomic` | `fetch_update` · usize | 9.85 ns/op | [slower] | `AtomicUsize` 7.39 ns/op | — | — | — | — |
| `Atomic` | `fetch_add` · usize | 5.52 ns/op | [faster] | `AtomicUsize` 5.54 ns/op | — | — | — | — |
| `Atomic` | `fetch_sub` · usize, decrement from 100,000 | 5.64 ns/op | — | `AtomicUsize` 5.64 ns/op | — | — | — | — |
| `Atomic` | `fetch_and_bits` · usize | 5.54 ns/op | [faster] | `AtomicUsize` 7.59 ns/op | — | — | — | — |
| `Atomic` | `fetch_or_bits` · usize | 5.59 ns/op | [faster] | `AtomicUsize` 7.57 ns/op | — | — | — | — |
| `Atomic` | `fetch_xor_bits` · usize | 5.55 ns/op | [faster] | `AtomicUsize` 7.46 ns/op | — | — | — | — |
| `Atomic` | `fetch_max` · usize | 5.52 ns/op | [faster] | `AtomicUsize` 7.81 ns/op | — | — | — | — |
| `Atomic` | `fetch_min` · usize, decreasing operands | 5.55 ns/op | [faster] | `AtomicUsize` 7.84 ns/op | — | — | — | — |
| `Atomic` | `fetch_and` · bool | 5.54 ns/op | [faster] | `AtomicBool` 7.42 ns/op | — | — | — | — |
| `Atomic` | `fetch_or` · bool | 5.55 ns/op | [faster] | `AtomicBool` 7.42 ns/op | — | — | — | — |
| `Atomic` | `fetch_xor` · bool | 5.57 ns/op | [faster] | `AtomicBool` 7.42 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · bool | 4.93 ns/op | [faster] | `AtomicBool` 6.06 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · i32 | 5.54 ns/op | [faster] | `AtomicI32` 7.62 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · usize | 5.54 ns/op | [faster] | `AtomicUsize` 7.61 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · u128 | 5.75 ns/op | [faster] | `Mutex` 11.29 ns/op | — | — | — | — |
| `Atomic` | `push_str` · String, initially 16 bytes | 6.10 ns/op | [faster] | `Mutex` 10.20 ns/op | — | — | — | — |
| `Atomic` | `push` · Vec&lt;usize>, initially 8 elements | 6.65 ns/op | [faster] | `Mutex` 11.55 ns/op | — | — | — | — |
| `Atomic` | `pop` · Vec&lt;usize>, initially 8 elements | 6.25 ns/op | [faster] | `Mutex` 8.98 ns/op | — | — | — | — |
| `Atomic` | `clear` · Vec&lt;usize>, initially 8 elements | 5.86 ns/op | [faster] | `Mutex` 8.98 ns/op | — | — | — | — |
| `Atomic` | `extend` · Vec&lt;usize>, initially 8 elements | 25.60 ns/op | [faster] | `Mutex` 25.65 ns/op | — | — | — | — |
| `Atomic` | `len` · Vec&lt;usize>, initially 8 elements | 5.54 ns/op | [faster] | `Mutex` 9.90 ns/op | — | — | — | — |
| `Atomic` | `take` · Option&lt;usize>, initially Some(1) | 5.86 ns/op | [faster] | `Mutex` 9.77 ns/op | — | — | — | — |
| `Atomic` | `replace` · Option&lt;usize>, initially Some(1) | 5.75 ns/op | [faster] | `Mutex` 8.42 ns/op | — | — | — | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 8 B | 11.37 ns/op | [slower] | `Mutex` 9.97 ns/op | — | — | `Mutex` 8.91 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 8 B (p99) | 0.03 µs/op | — | `Mutex` 0.03 µs/op | — | — | `Mutex` 0.03 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, shared, 8 B | 5.70 ns/op | [faster] | `Mutex` 10.33 ns/op | — | — | `Mutex` 9.12 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, shared, 8 B (p99) | 0.02 µs/op | [faster] | `Mutex` 0.03 µs/op | — | — | `Mutex` 0.03 µs/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 8 B | 14.69 ns/op | [slower] | — | — | — | `ReentrantMutex` 11.70 ns/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 8 B (p99) | 0.03 µs/op | — | — | — | — | `ReentrantMutex` 0.03 µs/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 4096 B | 14.86 ns/op | [slower] | — | — | — | `ReentrantMutex` 13.67 ns/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 4096 B (p99) | 0.03 µs/op | — | — | — | — | `ReentrantMutex` 0.03 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 4096 B | 14.84 ns/op | [slower] | `Mutex` 12.65 ns/op | — | — | `Mutex` 13.09 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 4096 B (p99) | 0.03 µs/op | — | `Mutex` 0.03 µs/op | — | — | `Mutex` 0.03 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, disjoint, 64 B | 6.25 ns/op | [faster] | `Mutex` 12.46 ns/op | — | — | `Mutex` 9.79 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, disjoint, 64 B (p99) | 0.04 µs/op | [slower] | `Mutex` 0.03 µs/op | — | — | `Mutex` 0.03 µs/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 16 B | 33.99 ns/op | [faster] | `Mutex` 43.93 ns/op | — | — | `Mutex` 34.66 ns/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 16 B (p99) | 0.06 µs/op | — | `Mutex` 0.06 µs/op | — | — | `Mutex` 0.06 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 16 B | 11.44 ns/op | [faster] | `Mutex` 21.35 ns/op | — | — | `Mutex` 20.21 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 16 B (p99) | 0.03 µs/op | [faster] | `Mutex` 0.04 µs/op | — | — | `Mutex` 0.04 µs/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 4096 B | 64.33 ns/op | [faster] | `Mutex` 76.05 ns/op | — | — | `Mutex` 72.80 ns/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 4096 B (p99) | 0.10 µs/op | — | `Mutex` 0.10 µs/op | — | — | `Mutex` 0.10 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 4096 B | 11.37 ns/op | [faster] | `Mutex` 21.59 ns/op | — | — | `Mutex` 19.25 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 4096 B (p99) | 0.03 µs/op | [faster] | `Mutex` 0.04 µs/op | — | — | `Mutex` 0.04 µs/op | — |
| `Atomic` | `load String` · matrix, 1 workers, disjoint, 256 B | 41.11 ns/op | [slower] | `Mutex` 50.05 ns/op | — | — | `Mutex` 40.25 ns/op | — |
| `Atomic` | `load String` · matrix, 1 workers, disjoint, 256 B (p99) | 0.14 µs/op | — | `Mutex` 0.14 µs/op | — | — | `Mutex` 0.14 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 2 workers, shared, 8 B | 13.33 ns/op | [faster] | `Mutex` 46.03 ns/op | — | — | `Mutex` 16.47 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 2 workers, shared, 8 B (p99) | 0.29 µs/op | [faster] | `Mutex` 1.27 µs/op | — | — | `Mutex` 0.75 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 2 workers, shared, 8 B | 6.21 ns/op | [faster] | `Mutex` 49.05 ns/op | — | — | `Mutex` 19.06 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 2 workers, shared, 8 B (p99) | 0.09 µs/op | [faster] | `Mutex` 1.35 µs/op | — | — | `Mutex` 0.78 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 8 B | 19.07 ns/op | [faster] | `Mutex` 62.91 ns/op | — | — | `Mutex` 50.07 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 8 B (p99) | 0.75 µs/op | [faster] | `Mutex` 3.75 µs/op | — | — | `Mutex` 3.79 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, shared, 8 B | 7.52 ns/op | [faster] | `Mutex` 66.04 ns/op | — | — | `Mutex` 49.36 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, shared, 8 B (p99) | 0.35 µs/op | [faster] | `Mutex` 5.48 µs/op | — | — | `Mutex` 4.10 µs/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 8 B | 21.52 ns/op | [faster] | — | — | — | `ReentrantMutex` 56.11 ns/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 8 B (p99) | 0.82 µs/op | [faster] | — | — | — | `ReentrantMutex` 3.56 µs/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 4096 B | 22.11 ns/op | [faster] | — | — | — | `ReentrantMutex` 62.46 ns/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 4096 B (p99) | 0.77 µs/op | [faster] | — | — | — | `ReentrantMutex` 5.12 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 4096 B | 18.57 ns/op | [faster] | `Mutex` 79.10 ns/op | — | — | `Mutex` 50.72 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 4096 B (p99) | 1.35 µs/op | [faster] | `Mutex` 5.17 µs/op | — | — | `Mutex` 5.08 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, disjoint, 64 B | 4.58 ns/op | [faster] | `Mutex` 7.16 ns/op | — | — | `Mutex` 7.05 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, disjoint, 64 B (p99) | 0.08 µs/op | [faster] | `Mutex` 0.12 µs/op | — | — | `Mutex` 0.10 µs/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 16 B | 54.42 ns/op | [faster] | `Mutex` 164.45 ns/op | — | — | `Mutex` 158.47 ns/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 16 B (p99) | 8.37 µs/op | [slower] | `Mutex` 7.62 µs/op | — | — | `Mutex` 9.79 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 16 B | 15.87 ns/op | [faster] | `Mutex` 155.14 ns/op | — | — | `Mutex` 104.67 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 16 B (p99) | 0.69 µs/op | [faster] | `Mutex` 11.14 µs/op | — | — | `Mutex` 9.41 µs/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 4096 B | 97.04 ns/op | [faster] | `Mutex` 232.35 ns/op | — | — | `Mutex` 305.06 ns/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 4096 B (p99) | 4.69 µs/op | [faster] | `Mutex` 9.27 µs/op | — | — | `Mutex` 28.97 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 4096 B | 17.70 ns/op | [faster] | `Mutex` 163.39 ns/op | — | — | `Mutex` 98.55 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 4096 B (p99) | 0.37 µs/op | [faster] | `Mutex` 9.78 µs/op | — | — | `Mutex` 9.91 µs/op | — |
| `Atomic` | `load String` · matrix, 4 workers, disjoint, 256 B | 27.49 ns/op | [slower] | `Mutex` 27.01 ns/op | — | — | `Mutex` 24.52 ns/op | — |
| `Atomic` | `load String` · matrix, 4 workers, disjoint, 256 B (p99) | 0.20 µs/op | [slower] | `Mutex` 0.19 µs/op | — | — | `Mutex` 0.19 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 8 workers, shared, 8 B | 27.57 ns/op | [faster] | `Mutex` 83.56 ns/op | — | — | `Mutex` 284.66 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 8 workers, shared, 8 B (p99) | 4.95 µs/op | [faster] | `Mutex` 11.96 µs/op | — | — | `Mutex` 23.32 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 8 workers, shared, 8 B | 10.70 ns/op | [faster] | `Mutex` 82.19 ns/op | — | — | `Mutex` 300.65 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 8 workers, shared, 8 B (p99) | 0.81 µs/op | [faster] | `Mutex` 10.40 µs/op | — | — | `Mutex` 29.34 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 8 B | 38.41 ns/op | [faster] | `Mutex` 77.25 ns/op | — | — | `Mutex` 240.53 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 8 B (p99) | 34.91 µs/op | [slower] | `Mutex` 27.69 µs/op | — | — | `Mutex` 26.78 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, shared, 8 B | 13.76 ns/op | [faster] | `Mutex` 79.84 ns/op | — | — | `Mutex` 278.26 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, shared, 8 B (p99) | 1.55 µs/op | [faster] | `Mutex` 25.29 µs/op | — | — | `Mutex` 32.27 µs/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 8 B | 35.16 ns/op | [faster] | — | — | — | `ReentrantMutex` 369.10 ns/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 8 B (p99) | 33.28 µs/op | [faster] | — | — | — | `ReentrantMutex` 33.89 µs/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 4096 B | 30.01 ns/op | [faster] | — | — | — | `ReentrantMutex` 407.02 ns/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 4096 B (p99) | 34.40 µs/op | [slower] | — | — | — | `ReentrantMutex` 28.41 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 4096 B | 29.24 ns/op | [faster] | `Mutex` 89.12 ns/op | — | — | `Mutex` 317.53 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 4096 B (p99) | 68.64 µs/op | [slower] | `Mutex` 27.07 µs/op | — | — | `Mutex` 29.32 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, disjoint, 64 B | 3.37 ns/op | [faster] | `Mutex` 4.69 ns/op | — | — | `Mutex` 4.30 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, disjoint, 64 B (p99) | 0.12 µs/op | [faster] | `Mutex` 0.13 µs/op | — | — | `Mutex` 0.13 µs/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 16 B | 107.05 ns/op | [faster] | `Mutex` 183.23 ns/op | — | — | `Mutex` 752.47 ns/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 16 B (p99) | 68.43 µs/op | [slower] | `Mutex` 44.47 µs/op | — | — | `Mutex` 51.85 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 16 B | 24.62 ns/op | [faster] | `Mutex` 153.90 ns/op | — | — | `Mutex` 633.74 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 16 B (p99) | 3.73 µs/op | [faster] | `Mutex` 39.46 µs/op | — | — | `Mutex` 42.94 µs/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 4096 B | 128.68 ns/op | [faster] | `Mutex` 256.93 ns/op | — | — | `Mutex` 680.81 ns/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 4096 B (p99) | 69.35 µs/op | [slower] | `Mutex` 46.90 µs/op | — | — | `Mutex` 69.82 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 4096 B | 25.45 ns/op | [faster] | `Mutex` 155.47 ns/op | — | — | `Mutex` 483.11 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 4096 B (p99) | 10.17 µs/op | [faster] | `Mutex` 46.52 µs/op | — | — | `Mutex` 57.19 µs/op | — |
| `Atomic` | `load String` · matrix, 16 workers, disjoint, 256 B | 11.97 ns/op | [faster] | `Mutex` 12.43 ns/op | — | — | `Mutex` 12.36 ns/op | — |
| `Atomic` | `load String` · matrix, 16 workers, disjoint, 256 B (p99) | 0.30 µs/op | [slower] | `Mutex` 0.28 µs/op | — | — | `Mutex` 0.37 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 32 workers, shared, 8 B | 40.47 ns/op | [faster] | `Mutex` 82.70 ns/op | — | — | `Mutex` 215.24 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 32 workers, shared, 8 B (p99) | 9.46 µs/op | [faster] | `Mutex` 22.60 µs/op | — | — | `Mutex` 39.15 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 32 workers, shared, 8 B | 14.83 ns/op | [faster] | `Mutex` 83.71 ns/op | — | — | `Mutex` 195.51 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 32 workers, shared, 8 B (p99) | 1.54 µs/op | [faster] | `Mutex` 19.47 µs/op | — | — | `Mutex` 45.37 µs/op | — |
| `Atomic` | `fetch_add` · 4 writers, one shared counter | 6.63 ns/op | [faster] | `AtomicUsize` 9.68 ns/op<br>`Mutex` 63.33 ns/op | — | — | — | — |
| `AtomicArray` | `new` · construct and drop a cloneable handle to 32 empty slots | 33.98 ns/op | [faster] | `Arc<Mutex<Vec>>` 58.98 ns/op | — | — | `Arc<Mutex<Vec>>` 58.98 ns/op | — |
| `AtomicArray` | `with_capacity` · construct and drop a cloneable handle to 256 empty slots | 135.94 ns/op | [slower] | `Arc<Mutex<Vec>>` 58.59 ns/op | — | — | `Arc<Mutex<Vec>>` 58.98 ns/op | — |
| `AtomicArray` | `init_with` · initialize 256 usize values and drop | 184.38 ns/op | [slower] | `Arc<Mutex<Vec>>` 179.69 ns/op | — | — | `Arc<Mutex<Vec>>` 181.25 ns/op | — |
| `AtomicArray` | `init_with` · initialize 64 values of 4 KiB each and drop | 5792.19 ns/op | [slower] | `Arc<Mutex<Vec>>` 5768.75 ns/op | — | — | `Arc<Mutex<Vec>>` 5815.62 ns/op | — |
| `AtomicArray` | `push` · full array, return the rejected value | 6.20 ns/op | [faster] | `Mutex<Vec>` 9.34 ns/op | — | — | `Mutex<Vec>` 11.20 ns/op | — |
| `AtomicArray` | `reset_with` · replace 256 elements with new storage | 157.03 ns/op | [slower] | `Mutex<Vec>` 149.22 ns/op | — | — | `Mutex<Vec>` 150.39 ns/op | — |
| `AtomicArray` | `len` · 256 elements | 0.44 ns/op | [faster] | `Mutex<Vec>` 9.18 ns/op | — | — | `Mutex<Vec>` 10.91 ns/op | — |
| `AtomicArray` | `capacity` · 256 slots | 0.45 ns/op | [faster] | `Mutex<Vec>` 9.18 ns/op | — | — | `Mutex<Vec>` 10.71 ns/op | — |
| `AtomicArray` | `get` · guarded indexed copy | 9.54 ns/op | [slower] | `Mutex<Vec>` 8.61 ns/op | — | — | `Mutex<Vec>` 10.30 ns/op | — |
| `AtomicArray` | `get_mut` · guarded indexed write | 9.25 ns/op | [slower] | `Mutex<Vec>` 8.47 ns/op | — | — | `Mutex<Vec>` 10.21 ns/op | — |
| `AtomicArray` | `get` · out-of-bounds index in a populated array | 1.64 ns/op | [faster] | `Mutex<Vec>` 9.90 ns/op | — | — | `Mutex<Vec>` 10.20 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, shared slot, one write per eight ops, 8 B | 10.50 ns/op | [slower] | `Mutex<Vec>` 10.06 ns/op<br>`Vec<Mutex>` 10.46 ns/op | — | — | `Mutex<Vec>` 8.89 ns/op<br>`Vec<Mutex>` 9.06 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, shared slot, one write per eight ops, 8 B (p99) | 0.03 µs/op | [slower] | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — | — | `Mutex<Vec>` 0.02 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 8 B | 10.68 ns/op | [slower] | `Mutex<Vec>` 10.12 ns/op<br>`Vec<Mutex>` 10.14 ns/op | — | — | `Mutex<Vec>` 8.89 ns/op<br>`Vec<Mutex>` 9.21 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.03 µs/op | [slower] | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — | — | `Mutex<Vec>` 0.02 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — |
| `AtomicArray` | `push` · matrix, 1 producers, 8 B, 100000 appends each | 5.34 ns/op | [faster] | `Mutex<Vec>` 10.18 ns/op | — | — | `Mutex<Vec>` 9.03 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 4096 B | 10.89 ns/op | [slower] | `Mutex<Vec>` 10.11 ns/op<br>`Vec<Mutex>` 10.23 ns/op | — | — | `Mutex<Vec>` 9.09 ns/op<br>`Vec<Mutex>` 9.09 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 4096 B (p99) | 0.04 µs/op | [slower] | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.04 µs/op | — | — | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — |
| `AtomicArray` | `push` · matrix, 1 producers, 64 B, 512 appends each | 8.98 ns/op | [faster] | `Mutex<Vec>` 14.06 ns/op | — | — | `Mutex<Vec>` 15.82 ns/op | — |
| `AtomicArray` | `push` · matrix, 1 producers, 4096 B, 128 appends each | 147.66 ns/op | [faster] | `Mutex<Vec>` 181.25 ns/op | — | — | `Mutex<Vec>` 158.59 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, shared slot, one write per eight ops, 8 B | 14.34 ns/op | [slower] | `Mutex<Vec>` 16.29 ns/op<br>`Vec<Mutex>` 18.76 ns/op | — | — | `Mutex<Vec>` 11.64 ns/op<br>`Vec<Mutex>` 11.62 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, shared slot, one write per eight ops, 8 B (p99) | 0.17 µs/op | [faster] | `Mutex<Vec>` 0.31 µs/op<br>`Vec<Mutex>` 0.35 µs/op | — | — | `Mutex<Vec>` 0.93 µs/op<br>`Vec<Mutex>` 1.01 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, disjoint slots, one write per eight ops, 8 B | 8.75 ns/op | [slower] | `Mutex<Vec>` 19.72 ns/op<br>`Vec<Mutex>` 9.16 ns/op | — | — | `Mutex<Vec>` 12.21 ns/op<br>`Vec<Mutex>` 5.31 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.04 µs/op | [slower] | `Mutex<Vec>` 0.28 µs/op<br>`Vec<Mutex>` 0.04 µs/op | — | — | `Mutex<Vec>` 0.90 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — |
| `AtomicArray` | `push` · matrix, 2 producers, 8 B, 50000 appends each | 7.53 ns/op | [faster] | `Mutex<Vec>` 14.83 ns/op | — | — | `Mutex<Vec>` 18.78 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, shared slot, one write per eight ops, 8 B | 15.80 ns/op | [faster] | `Mutex<Vec>` 80.48 ns/op<br>`Vec<Mutex>` 70.05 ns/op | — | — | `Mutex<Vec>` 43.01 ns/op<br>`Vec<Mutex>` 34.58 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, shared slot, one write per eight ops, 8 B (p99) | 0.64 µs/op | [faster] | `Mutex<Vec>` 6.25 µs/op<br>`Vec<Mutex>` 4.42 µs/op | — | — | `Mutex<Vec>` 3.55 µs/op<br>`Vec<Mutex>` 3.62 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 8 B | 4.96 ns/op | [slower] | `Mutex<Vec>` 78.09 ns/op<br>`Vec<Mutex>` 5.16 ns/op | — | — | `Mutex<Vec>` 43.08 ns/op<br>`Vec<Mutex>` 4.93 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.07 µs/op | [slower] | `Mutex<Vec>` 5.07 µs/op<br>`Vec<Mutex>` 0.07 µs/op | — | — | `Mutex<Vec>` 3.11 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — |
| `AtomicArray` | `push` · matrix, 4 producers, 8 B, 25000 appends each | 8.83 ns/op | [faster] | `Mutex<Vec>` 67.34 ns/op | — | — | `Mutex<Vec>` 44.09 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 4096 B | 5.11 ns/op | [slower] | `Mutex<Vec>` 78.13 ns/op<br>`Vec<Mutex>` 4.95 ns/op | — | — | `Mutex<Vec>` 40.75 ns/op<br>`Vec<Mutex>` 4.90 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 4096 B (p99) | 0.08 µs/op | [slower] | `Mutex<Vec>` 5.22 µs/op<br>`Vec<Mutex>` 0.05 µs/op | — | — | `Mutex<Vec>` 5.79 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — |
| `AtomicArray` | `push` · matrix, 4 producers, 64 B, 512 appends each | 23.73 ns/op | [faster] | `Mutex<Vec>` 82.28 ns/op | — | — | `Mutex<Vec>` 61.04 ns/op | — |
| `AtomicArray` | `push` · matrix, 4 producers, 4096 B, 128 appends each | 850.39 ns/op | [faster] | `Mutex<Vec>` 1264.84 ns/op | — | — | `Mutex<Vec>` 1412.70 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, shared slot, one write per eight ops, 8 B | 19.50 ns/op | [faster] | `Mutex<Vec>` 86.81 ns/op<br>`Vec<Mutex>` 80.81 ns/op | — | — | `Mutex<Vec>` 322.23 ns/op<br>`Vec<Mutex>` 299.64 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, shared slot, one write per eight ops, 8 B (p99) | 2.29 µs/op | [faster] | `Mutex<Vec>` 16.05 µs/op<br>`Vec<Mutex>` 12.06 µs/op | — | — | `Mutex<Vec>` 29.26 µs/op<br>`Vec<Mutex>` 28.49 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, disjoint slots, one write per eight ops, 8 B | 3.60 ns/op | [slower] | `Mutex<Vec>` 90.48 ns/op<br>`Vec<Mutex>` 3.56 ns/op | — | — | `Mutex<Vec>` 310.62 ns/op<br>`Vec<Mutex>` 3.32 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.10 µs/op | [slower] | `Mutex<Vec>` 13.00 µs/op<br>`Vec<Mutex>` 0.09 µs/op | — | — | `Mutex<Vec>` 25.89 µs/op<br>`Vec<Mutex>` 0.09 µs/op | — |
| `AtomicArray` | `push` · matrix, 8 producers, 8 B, 12500 appends each | 10.30 ns/op | [faster] | `Mutex<Vec>` 81.51 ns/op | — | — | `Mutex<Vec>` 319.61 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, shared slot, one write per eight ops, 8 B | 24.82 ns/op | [faster] | `Mutex<Vec>` 82.68 ns/op<br>`Vec<Mutex>` 79.12 ns/op | — | — | `Mutex<Vec>` 296.40 ns/op<br>`Vec<Mutex>` 274.30 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, shared slot, one write per eight ops, 8 B (p99) | 4.82 µs/op | [faster] | `Mutex<Vec>` 22.77 µs/op<br>`Vec<Mutex>` 20.26 µs/op | — | — | `Mutex<Vec>` 23.76 µs/op<br>`Vec<Mutex>` 28.01 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 8 B | 2.99 ns/op | [faster] | `Mutex<Vec>` 85.15 ns/op<br>`Vec<Mutex>` 3.13 ns/op | — | — | `Mutex<Vec>` 310.79 ns/op<br>`Vec<Mutex>` 3.13 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.12 µs/op | [slower] | `Mutex<Vec>` 29.42 µs/op<br>`Vec<Mutex>` 0.09 µs/op | — | — | `Mutex<Vec>` 30.69 µs/op<br>`Vec<Mutex>` 0.09 µs/op | — |
| `AtomicArray` | `push` · matrix, 16 producers, 8 B, 6250 appends each | 12.79 ns/op | [faster] | `Mutex<Vec>` 74.84 ns/op | — | — | `Mutex<Vec>` 352.16 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 4096 B | 3.26 ns/op | [slower] | `Mutex<Vec>` 83.90 ns/op<br>`Vec<Mutex>` 3.38 ns/op | — | — | `Mutex<Vec>` 345.14 ns/op<br>`Vec<Mutex>` 3.06 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 4096 B (p99) | 0.16 µs/op | [slower] | `Mutex<Vec>` 32.10 µs/op<br>`Vec<Mutex>` 0.11 µs/op | — | — | `Mutex<Vec>` 32.17 µs/op<br>`Vec<Mutex>` 0.13 µs/op | — |
| `AtomicArray` | `push` · matrix, 16 producers, 64 B, 512 appends each | 25.59 ns/op | [faster] | `Mutex<Vec>` 98.14 ns/op | — | — | `Mutex<Vec>` 376.73 ns/op | — |
| `AtomicArray` | `push` · matrix, 16 producers, 4096 B, 128 appends each | 978.32 ns/op | [faster] | `Mutex<Vec>` 1338.38 ns/op | — | — | `Mutex<Vec>` 1894.63 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, shared slot, one write per eight ops, 8 B | 28.37 ns/op | [faster] | `Mutex<Vec>` 83.21 ns/op<br>`Vec<Mutex>` 80.04 ns/op | — | — | `Mutex<Vec>` 402.19 ns/op<br>`Vec<Mutex>` 282.77 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, shared slot, one write per eight ops, 8 B (p99) | 1.88 µs/op | [faster] | `Mutex<Vec>` 34.76 µs/op<br>`Vec<Mutex>` 24.86 µs/op | — | — | `Mutex<Vec>` 54.98 µs/op<br>`Vec<Mutex>` 46.43 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, disjoint slots, one write per eight ops, 8 B | 5.55 ns/op | [slower] | `Mutex<Vec>` 84.71 ns/op<br>`Vec<Mutex>` 5.28 ns/op | — | — | `Mutex<Vec>` 360.64 ns/op<br>`Vec<Mutex>` 4.96 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.10 µs/op | [slower] | `Mutex<Vec>` 29.60 µs/op<br>`Vec<Mutex>` 0.08 µs/op | — | — | `Mutex<Vec>` 77.57 µs/op<br>`Vec<Mutex>` 0.10 µs/op | — |
| `AtomicArray` | `push` · matrix, 32 producers, 8 B, 3125 appends each | 14.24 ns/op | [faster] | `Mutex<Vec>` 76.51 ns/op | — | — | `Mutex<Vec>` 574.77 ns/op | — |
| `AtomicArray` | `reset_with` · matrix, sparse 4096 slots, handoff after live guard | 1500.00 ns/op | [faster] | `Mutex<Vec>` 14900.00 ns/op | — | — | `Mutex<Vec>` 14500.00 ns/op | — |
| `AtomicArray` | `reset_with` · matrix, sparse 65536 slots, handoff after live guard | 1400.00 ns/op | [faster] | `Mutex<Vec>` 14000.00 ns/op | — | — | `Mutex<Vec>` 9300.00 ns/op | — |
| `AtomicArray` | `as_vec` · clone 256 usize values into a Vec | 50.39 ns/op | [slower] | `Mutex<Vec>` 48.44 ns/op | — | — | `Mutex<Vec>` 49.22 ns/op | — |
| `AtomicArray` | `for_each` · read all 256 elements | 1118.36 ns/op | [slower] | `Mutex<Vec>` 67.58 ns/op | — | — | `Mutex<Vec>` 67.19 ns/op | — |
| `AtomicArray` | `for_each_mut` · increment all 256 elements | 1129.30 ns/op | [slower] | `Mutex<Vec>` 34.77 ns/op | — | — | `Mutex<Vec>` 33.59 ns/op | — |
| `AtomicArray` | `chunk_indices` · split 256 indices into up to 6 chunks | 33.20 ns/op | [faster] | `Mutex<Vec>` 42.19 ns/op | — | — | `Mutex<Vec>` 41.80 ns/op | — |
| `AtomicArray` | `FromIterator::from_iter` · collect 256 values and drop | 87.89 ns/op | [slower] | `Arc<Mutex<Vec>>` 77.73 ns/op | — | — | `Arc<Mutex<Vec>>` 78.12 ns/op | — |
| `AtomicArray` | `FromIterator::from_iter` · collect 256 filtered values with unknown length and drop | 530.08 ns/op | [faster] | `Arc<Mutex<Vec>>` 625.39 ns/op | — | — | `Arc<Mutex<Vec>>` 650.00 ns/op | — |
| `AtomicArray` | `FromIterator::from_iter` · collect four 2 KiB values with 32 slots and drop | 236.72 ns/op | [slower] | `Arc<Mutex<Vec>>` 230.47 ns/op | — | — | `Arc<Mutex<Vec>>` 232.03 ns/op | — |
| `AtomicArray` | `Drop::drop` · last handle with 256 elements | 30.47 ns/op | [faster] | `Arc<Mutex<Vec>>` 32.81 ns/op | — | — | `Arc<Mutex<Vec>>` 32.42 ns/op | — |
| `AtomicArray` | `Drop::drop` · last handle with 8 boxed values in 4,096 slots | 184.38 ns/op | [faster] | `Arc<Mutex<Vec>>` 190.62 ns/op | — | — | `Arc<Mutex<Vec>>` 187.50 ns/op | — |
| `AtomicArray` | `get_mut` · 4 writers, disjoint initialized slots | 4.65 ns/op | [faster] | `RwLock<Vec>` 82.84 ns/op<br>`Vec<Mutex>` 4.93 ns/op | — | — | `RwLock<Vec>` 34.63 ns/op<br>`Vec<Mutex>` 4.72 ns/op | — |
| `AtomicBuffer` | `new` · construct and drop a cloneable handle to 32 empty slots | 33.59 ns/op | [faster] | — | `Arc<ArrayQueue>` 69.53 ns/op | — | — | — |
| `AtomicBuffer` | `with_capacity` · construct and retain a cloneable handle to 256 empty slots | 67.58 ns/op | [faster] | — | `Arc<ArrayQueue>` 147.66 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · destroy a queue with 256 empty slots | 19.53 ns/op | [faster] | — | `Arc<ArrayQueue>` 38.28 ns/op | — | — | — |
| `AtomicBuffer` | `push_box` · transfer preallocated Box | 6.25 ns/op | [slower] | — | `ArrayQueue` 5.86 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` · pop and drop one Box | 57.03 ns/op | [slower] | — | `ArrayQueue` 41.80 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` · poll empty one-slot buffer | 0.52 ns/op | [faster] | — | `ArrayQueue` 5.71 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` · pop and drop one Box from a one-slot buffer | 20.31 ns/op | [slower] | — | `ArrayQueue` 15.62 ns/op | — | — | — |
| `AtomicBuffer` | `len_approx` · stable queue with 256 entries | 0.63 ns/op | [faster] | — | `ArrayQueue` 0.94 ns/op | — | — | — |
| `AtomicBuffer` | `is_empty_fast` · stable queue with 256 entries | 0.49 ns/op | [slower] | — | `ArrayQueue` 0.42 ns/op | — | — | — |
| `AtomicBuffer` | `drain_all` · consume iterator and free all 256 boxes | 3525.39 ns/op | [faster] | — | `ArrayQueue` 3658.59 ns/op | — | — | — |
| `AtomicBuffer` | `drain_to_vec` · collect 256 pointers, then free all boxes | 3204.69 ns/op | [faster] | — | `ArrayQueue` 5064.45 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · last handle with 256 boxed values | 2982.42 ns/op | [slower] | — | `Arc<ArrayQueue>` 2825.00 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · last handle with 8 boxed values in 4,096 slots | 251.56 ns/op | [faster] | — | `Arc<ArrayQueue>` 282.81 ns/op | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 1 | 48.46 ns/item | [faster] | — | `ArrayQueue` 81.68 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 1 (p99) | 5.30 µs/burst | [faster] | — | `ArrayQueue` 12.70 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 1 | 1.05 retries/item | — | — | `ArrayQueue` 1.24 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 1 | 0.96 retries/item | — | — | `ArrayQueue` 1.19 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 2 | 29.01 ns/item | [faster] | — | `ArrayQueue` 108.25 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 2 (p99) | 2.10 µs/burst | [faster] | — | `ArrayQueue` 8.10 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 2 | 0.48 retries/item | — | — | `ArrayQueue` 0.30 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 2 | 0.46 retries/item | — | — | `ArrayQueue` 0.44 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 32 | 9.87 ns/item | [faster] | — | `ArrayQueue` 13.60 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 32 (p99) | 2.10 µs/burst | [faster] | — | `ArrayQueue` 3.20 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 32 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 32 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 256 | 10.80 ns/item | [faster] | — | `ArrayQueue` 12.49 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 256 (p99) | 8.80 µs/burst | [faster] | — | `ArrayQueue` 9.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 256 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 256 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 4096 | 10.43 ns/item | [faster] | — | `ArrayQueue` 12.08 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 4096 (p99) | 17.40 µs/burst | [slower] | — | `ArrayQueue` 9.80 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 1 | 135.21 ns/item | [faster] | — | `ArrayQueue` 180.30 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 1 (p99) | 36.20 µs/burst | [faster] | — | `ArrayQueue` 63.30 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 1 | 1.53 retries/item | — | — | `ArrayQueue` 1.23 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 1 | 1.50 retries/item | — | — | `ArrayQueue` 1.13 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 2 | 76.83 ns/item | [faster] | — | `ArrayQueue` 102.76 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 2 (p99) | 27.80 µs/burst | [faster] | — | `ArrayQueue` 45.50 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 2 | 0.47 retries/item | — | — | `ArrayQueue` 0.21 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 2 | 0.43 retries/item | — | — | `ArrayQueue` 0.23 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 32 | 35.22 ns/item | [slower] | — | `ArrayQueue` 33.97 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 32 (p99) | 22.40 µs/burst | [faster] | — | `ArrayQueue` 24.70 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 32 | 0.04 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 32 | 0.03 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 256 | 37.66 ns/item | [faster] | — | `ArrayQueue` 37.77 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 256 (p99) | 31.60 µs/burst | [faster] | — | `ArrayQueue` 37.10 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 256 | 0.03 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 256 | 0.02 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 4096 | 15.56 ns/item | [faster] | — | `ArrayQueue` 17.05 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 4096 (p99) | 20.90 µs/burst | [faster] | — | `ArrayQueue` 60.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 1 | 164.47 ns/item | [faster] | — | `ArrayQueue` 199.60 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 1 (p99) | 73.30 µs/burst | [faster] | — | `ArrayQueue` 133.30 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 1 | 2.18 retries/item | — | — | `ArrayQueue` 1.23 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 1 | 2.06 retries/item | — | — | `ArrayQueue` 1.23 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 2 | 101.39 ns/item | [faster] | — | `ArrayQueue` 131.07 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 2 (p99) | 50.40 µs/burst | [faster] | — | `ArrayQueue` 79.50 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 2 | 0.46 retries/item | — | — | `ArrayQueue` 0.15 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 2 | 0.46 retries/item | — | — | `ArrayQueue` 0.16 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 32 | 55.60 ns/item | [faster] | — | `ArrayQueue` 61.40 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 32 (p99) | 45.70 µs/burst | [faster] | — | `ArrayQueue` 57.60 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 32 | 0.07 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 32 | 0.06 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 256 | 60.91 ns/item | [slower] | — | `ArrayQueue` 56.18 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 256 (p99) | 55.10 µs/burst | [faster] | — | `ArrayQueue` 73.50 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 256 | 0.00 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 256 | 0.15 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 4096 | 36.19 ns/item | [slower] | — | `ArrayQueue` 24.71 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 4096 (p99) | 51.60 µs/burst | [faster] | — | `ArrayQueue` 79.20 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 4096 | 0.07 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4 threads, Box round trip, 256-slot capacity | 114.76 ns/pair | [slower] | — | `ArrayQueue` 89.02 ns/pair | — | — | — |
| `AtomicCell` | `new` · usize, construct and drop a cloneable handle | 30.27 ns/op | [faster] | `Arc<Mutex>` 33.55 ns/op | `Arc<Crossbeam AtomicCell>` 35.92 ns/op | — | — | — |
| `AtomicCell` | `get` · usize | 8.66 ns/op | [faster] | `Mutex` 9.89 ns/op | — | — | — | — |
| `AtomicCell` | `get_mut` · usize | 9.66 ns/op | [faster] | `Mutex` 11.29 ns/op | — | — | — | — |
| `AtomicCell` | `into_inner` · usize, sole owner | 12.11 ns/op | [faster] | `Arc<Mutex>` 26.95 ns/op | `Arc<Crossbeam AtomicCell>` 18.75 ns/op | — | — | — |
| `AtomicCell` | `swap` · usize | 5.73 ns/op | [slower] | — | `AtomicCell` 5.52 ns/op | — | — | — |
| `AtomicCell` | `store` · usize | 5.74 ns/op | [slower] | — | `AtomicCell` 0.27 ns/op | — | — | — |
| `AtomicCell` | `compare_exchange` · usize | 6.47 ns/op | [slower] | — | `AtomicCell` 5.75 ns/op | — | — | — |
| `AtomicCell` | `compare_exchange` · usize, mismatch and drop returned guard | 11.27 ns/op | [slower] | `Mutex` 9.88 ns/op | — | — | — | — |
| `AtomicCell` | `Clone::clone` · clone and drop nonfinal handle | 8.18 ns/op | [faster] | `Arc<Mutex>` 8.20 ns/op | — | — | — | — |
| `AtomicCell` | `Drop::drop` · last handle, usize | 14.45 ns/op | [faster] | `Arc<Mutex>` 26.95 ns/op | — | — | — | — |
| `AtomicCell` | `swap` · 4 writers, one shared usize | 7.36 ns/op | [faster] | `Mutex` 72.37 ns/op | `AtomicCell` 16.77 ns/op | — | — | — |
| `AtomicHashMap` | `new` · empty cloneable map with 64 shards, construct and drop | 110.94 ns/op | [faster] | — | — | `Arc<DashMap>` 153.52 ns/op | — | — |
| `AtomicHashMap` | `with_capacity + insert` · construct with a 256-entry hint, insert 256 pairs, and drop | 2116.41 ns/op | [faster] | `Arc<std RwLock<HashMap>>` 3607.42 ns/op | — | `Arc<DashMap>` 7366.80 ns/op | — | — |
| `AtomicHashMap` | `with_shard_amount` · 16 shards, construct and drop | 38.28 ns/op | [faster] | — | — | `Arc<DashMap>` 86.72 ns/op | — | — |
| `AtomicHashMap` | `insert` · replace existing value | 7.41 ns/op | [faster] | `RwLock<HashMap>` 16.31 ns/op | — | `(64 shards)` 16.85 ns/op | — | — |
| `AtomicHashMap` | `get` · guarded copy for an existing key | 11.94 ns/op | [faster] | `RwLock<HashMap>` 17.15 ns/op | — | `(64 shards)` 15.97 ns/op | — | — |
| `AtomicHashMap` | `get_mut` · guarded write for an existing key | 9.35 ns/op | [faster] | `RwLock<HashMap>` 14.88 ns/op | — | `(64 shards)` 15.29 ns/op | — | — |
| `AtomicHashMap` | `contains_key` · existing key | 5.74 ns/op | [faster] | `RwLock<HashMap>` 18.26 ns/op | — | `(64 shards)` 17.62 ns/op | — | — |
| `AtomicHashMap` | `len` · 256 entries | 0.52 ns/op | [faster] | `RwLock<HashMap>` 11.72 ns/op | — | `(64 shards)` 543.76 ns/op | — | — |
| `AtomicHashMap` | `is_empty` · 256 entries | 0.52 ns/op | [faster] | `RwLock<HashMap>` 11.75 ns/op | — | `(64 shards)` 542.79 ns/op | — | — |
| `AtomicHashMap` | `capacity` · query the configured bucket capacity | 0.41 ns/op | — | — | — | — | — | — |
| `AtomicHashMap` | `remove` · remove an existing key and return value | 7.42 ns/op | [faster] | `RwLock<HashMap>` 32.42 ns/op | — | `(64 shards)` 36.33 ns/op | — | — |
| `AtomicHashMap` | `insert` · insert 256 new key/value pairs | 9.77 ns/op | [faster] | `RwLock<HashMap>` 39.84 ns/op | — | `(64 shards)` 39.45 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear 256 key/value pairs | 7.03 ns/op | [faster] | `RwLock<HashMap>` 22.66 ns/op | — | `(64 shards)` 2150.39 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair | 6.25 ns/op | [faster] | `RwLock<HashMap>` 10.16 ns/op | — | `(64 shards)` 561.33 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair, 4,096-entry capacity hint | 73.44 ns/op | [faster] | `RwLock<HashMap>` 121.88 ns/op | — | `(64 shards)` 607.81 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair, 65,536-entry capacity hint | 100.00 ns/op | [faster] | `RwLock<HashMap>` 3200.00 ns/op | — | `(64 shards)` 700.00 ns/op | — | — |
| `AtomicHashMap` | `clear + insert` · clear and refill 256 key/value pairs | 1909.37 ns/op | [faster] | `RwLock<HashMap>` 3298.44 ns/op | — | `(64 shards)` 6248.44 ns/op | — | — |
| `AtomicHashMap` | `as_vec` · collect 256 key/value pairs (order unspecified) | 89.84 ns/op | [faster] | `RwLock<HashMap>` 267.58 ns/op | — | `(64 shards)` 5666.41 ns/op | — | — |
| `AtomicHashMap` | `hasher` · hash a key with the same builder under a read guard | 13.33 ns/op | [faster] | `RwLock<HashMap>` 16.41 ns/op | — | — | — | — |
| `AtomicHashMap` | `Drop::drop` · last handle with 256 entries | 58.98 ns/op | [faster] | — | — | `Arc<DashMap>` 1226.17 ns/op | — | — |
| `AtomicHashMap` | `Drop::drop` · last handle with one entry, 4,096-entry capacity hint | 176.56 ns/op | [faster] | — | — | `Arc<DashMap>` 3350.00 ns/op | — | — |
| `AtomicHashMap` | `get` · miss in a reserved map with 16 keys and a 4,096-entry capacity hint | 12.73 ns/op | [faster] | `RwLock<HashMap>` 17.46 ns/op | — | `(64 shards)` 14.90 ns/op | — | — |
| `AtomicHashMap` | `get + insert` · 4 threads, 50% lookup and 50% replace, 256 keys | 11.22 ns/op | [faster] | `RwLock<HashMap>` 130.56 ns/op | — | `(64 shards)` 14.07 ns/op | — | — |
| `AtomicVec` | `new` · construct and drop a cloneable empty FIFO | 58.20 ns/op | [slower] | `Arc<Mutex<VecDeque>>` 54.69 ns/op | `Arc<Crossbeam SegQueue>` 62.89 ns/op | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 256 elements, construct and drop | 500.00 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 2,048 elements, construct and drop | 369.53 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 2,048 16 KiB elements, construct and drop | 435300.00 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `with_capacity + push_batch` · reserve and fill 256 16 KiB elements, then drop | 577118.75 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 920262.50 ns/op | — | — | — | — |
| `AtomicVec` | `init_with` · initialize 256 usize values and drop | 146.09 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 169.92 ns/op | — | — | — | — |
| `AtomicVec` | `push` · append a new value after 30 queued values | 7.42 ns/op | [faster] | `Mutex<VecDeque>` 71.48 ns/op | `SegQueue` 38.67 ns/op | — | — | — |
| `AtomicVec` | `push_batch` · append 64 individually published values to an empty FIFO | 628.91 ns/op | [faster] | `Mutex<VecDeque>` 858.59 ns/op | — | — | — | — |
| `AtomicVec` | `pop` · empty FIFO | 0.67 ns/op | [faster] | `Mutex<VecDeque>` 11.68 ns/op | `SegQueue` 6.13 ns/op | — | — | — |
| `AtomicVec` | `pop` · remove oldest value from a prefilled FIFO | 5.86 ns/op | [faster] | `Mutex<VecDeque>` 9.77 ns/op | `SegQueue` 19.14 ns/op | — | — | — |
| `AtomicVec` | `pop + push` · rotate a FIFO with 8 queued values | 13.45 ns/pair | [faster] | `Mutex<VecDeque>` 18.15 ns/pair | `SegQueue` 25.38 ns/pair | — | — | — |
| `AtomicVec` | `pop_batch` · return 8 oldest values in a Vec | 40.23 ns/op | [faster] | `Mutex<VecDeque>` 50.78 ns/op | — | — | — | — |
| `AtomicVec` | `pop_batch` · return 64 oldest values in a Vec | 50.78 ns/op | [faster] | `Mutex<VecDeque>` 117.58 ns/op | — | — | — | — |
| `AtomicVec` | `pop_batch` · request 512 values from a FIFO with 256 values | 27.34 ns/op | [faster] | `Mutex<VecDeque>` 341.41 ns/op | — | — | — | — |
| `AtomicVec` | `as_vec` · consume all 256 queued values into a Vec | 44.92 ns/op | [faster] | `Mutex<VecDeque>` 361.72 ns/op | — | — | — | — |
| `AtomicVec` | `drain` · consume all 4,096 queued values into a Vec | 106.25 ns/op | [faster] | `Mutex<VecDeque>` 5403.12 ns/op | `SegQueue` 55965.62 ns/op | — | — | — |
| `AtomicVec` | `reset_with` · replace 256 values with new values | 152.34 ns/op | [slower] | `Mutex<VecDeque>` 129.30 ns/op | — | — | — | — |
| `AtomicVec` | `len` · 256 elements | 0.56 ns/op | [faster] | `Mutex<VecDeque>` 9.77 ns/op | — | — | — | — |
| `AtomicVec` | `capacity` · 256 elements, block-based capacity | 1.79 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `get` · copy a value by index | 5.49 ns/op | [faster] | `Mutex<VecDeque>` 9.39 ns/op | — | — | — | — |
| `AtomicVec` | `swap` · exchange first and last positions | 7.97 ns/op | [faster] | `Mutex<VecDeque>` 10.96 ns/op | — | — | — | — |
| `AtomicVec` | `remove` · remove middle element | 21.48 ns/op | [faster] | `Mutex<VecDeque>` 22.27 ns/op | — | — | — | — |
| `AtomicVec` | `reverse` · reverse all 256 elements | 32.03 ns/op | [faster] | `Mutex<VecDeque>` 33.20 ns/op | — | — | — | — |
| `AtomicVec` | `index_of` · search for an element | 38.99 ns/op | [faster] | `Mutex<VecDeque>` 44.89 ns/op | — | — | — | — |
| `AtomicVec` | `find` · search and copy an element | 59.64 ns/op | [faster] | `Mutex<VecDeque>` 62.60 ns/op | — | — | — | — |
| `AtomicVec` | `for_each` · read all 256 elements | 46.48 ns/op | [faster] | `Mutex<VecDeque>` 79.69 ns/op | — | — | — | — |
| `AtomicVec` | `fold` · sum all 256 elements | 38.28 ns/op | [faster] | `Mutex<VecDeque>` 40.62 ns/op | — | — | — | — |
| `AtomicVec` | `pop` · consume from one warm prefilled FIFO | 6.25 ns/op | [faster] | `Mutex<VecDeque>` 13.67 ns/op | `SegQueue` 13.28 ns/op | — | — | — |
| `AtomicVec` | `pop_batch` · empty FIFO, request 4,096 values | 1.17 ns/op | [faster] | `Mutex<VecDeque>` 14.45 ns/op | — | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 8 B payload | 14.99 ns/pair | [faster] | `Mutex<VecDeque>` 21.88 ns/pair | `SegQueue` 26.43 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 8 B payload (p99) | 0.03 µs/pair | [faster] | `Mutex<VecDeque>` 0.04 µs/pair | `SegQueue` 0.09 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 4096 B payload | 228.71 ns/pair | [slower] | `Mutex<VecDeque>` 206.25 ns/pair | `SegQueue` 320.70 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 4096 B payload (p99) | 6.01 µs/pair | [slower] | `Mutex<VecDeque>` 5.36 µs/pair | `SegQueue` 15.02 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 2 workers, 8 B payload | 13.75 ns/pair | [faster] | `Mutex<VecDeque>` 78.13 ns/pair | `SegQueue` 29.25 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 2 workers, 8 B payload (p99) | 0.05 µs/pair | [faster] | `Mutex<VecDeque>` 0.79 µs/pair | `SegQueue` 0.12 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 8 B payload | 15.32 ns/pair | [faster] | `Mutex<VecDeque>` 175.36 ns/pair | `SegQueue` 31.16 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 8 B payload (p99) | 0.13 µs/pair | [slower] | `Mutex<VecDeque>` 11.43 µs/pair | `SegQueue` 0.12 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 4096 B payload | 170.95 ns/pair | [faster] | `Mutex<VecDeque>` 643.90 ns/pair | `SegQueue` 450.93 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 4096 B payload (p99) | 10.56 µs/pair | [slower] | `Mutex<VecDeque>` 9.76 µs/pair | `SegQueue` 22.47 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 8 workers, 8 B payload | 17.90 ns/pair | [faster] | `Mutex<VecDeque>` 182.92 ns/pair | `SegQueue` 35.52 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 8 workers, 8 B payload (p99) | 0.15 µs/pair | [faster] | `Mutex<VecDeque>` 25.11 µs/pair | `SegQueue` 0.17 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 8 B payload | 20.89 ns/pair | [faster] | `Mutex<VecDeque>` 164.73 ns/pair | `SegQueue` 43.52 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 8 B payload (p99) | 0.19 µs/pair | [faster] | `Mutex<VecDeque>` 55.70 µs/pair | `SegQueue` 0.24 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 4096 B payload | 217.20 ns/pair | [faster] | `Mutex<VecDeque>` 838.85 ns/pair | `SegQueue` 479.48 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 4096 B payload (p99) | 33.66 µs/pair | [slower] | `Mutex<VecDeque>` 90.42 µs/pair | `SegQueue` 24.87 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 8 B payload | 28.01 ns/pair | [faster] | `Mutex<VecDeque>` 168.09 ns/pair | `SegQueue` 51.25 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 8 B payload (p99) | 0.22 µs/pair | [faster] | `Mutex<VecDeque>` 58.03 µs/pair | `SegQueue` 0.27 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 4096 B payload | 209.05 ns/pair | [faster] | `Mutex<VecDeque>` 852.98 ns/pair | `SegQueue` 525.59 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 4096 B payload (p99) | 14.07 µs/pair | [faster] | `Mutex<VecDeque>` 102.82 µs/pair | `SegQueue` 123.55 µs/pair | — | — | — |
| `AtomicVec` | `FromIterator::from_iter` · collect 256 values and drop | 66.41 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 84.77 ns/op | — | — | — | — |
| `AtomicVec` | `FromIterator::from_iter` · collect 256 filtered values with unknown length and drop | 667.97 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 676.95 ns/op | — | — | — | — |
| `AtomicVec` | `Drop::drop` · last handle with 256 queued values | 33.20 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 35.16 ns/op | — | — | — | — |
| `AtomicVec` | `push` · 1 writer, 1.2M appends from empty | 8.02 ns/push | [faster] | `Mutex<Vec>` 13.65 ns/push | `SegQueue` 13.46 ns/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M appends from empty | 13.80 ns/push | [faster] | `Mutex<Vec>` 82.71 ns/push | `SegQueue` 15.35 ns/push | — | — | — |
| `AtomicVec` | `push` · 12 writers, 1.2M appends from empty | 15.05 ns/push | [faster] | `Mutex<Vec>` 83.33 ns/push | `SegQueue` 20.02 ns/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M byte appends from empty | 11.59 ns/push | [faster] | `Mutex<Vec>` 76.46 ns/push | `SegQueue` 14.58 ns/push | — | — | — |
| `AtomicVec` | `push + pop` · 4 threads, shared FIFO round trip | 12.53 ns/pair | [faster] | `Mutex<VecDeque>` 151.16 ns/pair | `SegQueue` 30.37 ns/pair | — | — | — |
| `AtomicVec` | `pop_batch` · 4 consumers, remove batches of 64 values from a prefilled FIFO | 129.69 ns/batch | [faster] | `Mutex<VecDeque>` 266.41 ns/batch | — | — | — | — |
| `AtomicVec` | `push` · 1 writer, 1.2M appends from empty (p99) | 0.03 µs/push | — | `Mutex<Vec>` 0.03 µs/push | `SegQueue` 0.07 µs/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M appends from empty (p99) | 0.04 µs/push | [faster] | `Mutex<Vec>` 6.38 µs/push | `SegQueue` 0.10 µs/push | — | — | — |
| `AtomicVec` | `push` · 12 writers, 1.2M appends from empty (p99) | 0.09 µs/push | [faster] | `Mutex<Vec>` 28.79 µs/push | `SegQueue` 0.15 µs/push | — | — | — |
| `Barrier` | `new` / `Default::default` · default one-shot barrier, construct and drop | 37.13 ns/op | — | — | — | — | — | — |
| `Barrier` | `with_capacity` · four participants per phase, construct and drop | 37.50 ns/op | [faster] | `Arc<std Barrier>` 38.61 ns/op | — | — | — | — |
| `Barrier` | `wait` · one participant, repeated phases | 5.64 ns/op | [faster] | `Barrier` 20.49 ns/op | — | — | — | — |
| `Barrier` | `release` · advance a phase with no waiters | 8.15 ns/op | — | — | — | — | — | — |
| `Barrier` | `wait` · 2 participants, 4,000 phases | 71.12 ns/phase | [faster] | `Barrier` 73.22 ns/phase | — | — | — | — |
| `Barrier` | `wait` · 4 participants, 4,000 phases | 211.50 ns/phase | [faster] | `Barrier` 705.40 ns/phase | — | — | — | — |
| `Barrier` | `wait` · 8 participants, 4,000 phases | 554.23 ns/phase | [faster] | `Barrier` 3684.03 ns/phase | — | — | — | — |
| `Mpmc` | `new` · unbounded channel, construct and drop | 33.98 ns/op | [faster] | — | `channel` 68.75 ns/op | — | — | — |
| `Mpmc` | `bounded` · 256-slot channel, construct and drop | 34.38 ns/op | [faster] | — | `channel` 159.77 ns/op | — | — | — |
| `Mpmc` | `bounded` · one-slot channel, construct and drop | 34.77 ns/op | [faster] | — | `channel` 125.00 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · unbounded channel, first value | 22.66 ns/op | [faster] | — | `channel` 66.41 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · one-slot channel, first value | 14.06 ns/op | [faster] | — | `channel` 16.80 ns/op | — | — | — |
| `Mpmc` | `send` · unbounded channel, 100,000 successful sends | 9.01 ns/op | [faster] | — | `try_send` 15.02 ns/op | — | — | — |
| `Mpmc` | `send` · bounded channel full, return unsent value | 2.23 ns/op | [faster] | — | `try_send` 6.24 ns/op | — | — | — |
| `Mpmc` | `try_recv` · queued value | 11.72 ns/op | [faster] | — | `channel` 19.14 ns/op | — | — | — |
| `Mpmc` | `try_recv` · empty open channel | 2.05 ns/op | [faster] | — | `channel` 7.99 ns/op | — | — | — |
| `Mpmc` | `try_recv` · empty after close and drain | 2.05 ns/op | [faster] | — | `channel` 9.14 ns/op | — | — | — |
| `Mpmc` | `recv` · queued value, no blocking | 12.11 ns/op | [faster] | — | `channel` 19.92 ns/op | — | — | — |
| `Mpmc` | `close` · close empty channel without waiters | 10.94 ns/op | — | — | — | — | — | — |
| `Mpmc` | `close` · close a previously used, drained unbounded channel without waiters | 10.94 ns/op | — | — | — | — | — | — |
| `Mpmc` | `Clone::clone` · clone and drop a live bidirectional handle | 8.79 ns/op | [faster] | — | `sender + receiver` 18.95 ns/op | — | — | — |
| `Mpmc` | `Drop::drop` · last handle to an empty unbounded channel | 19.92 ns/op | [faster] | — | `sender + receiver` 55.08 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · unbounded channel, first 4 KiB message | 393.75 ns/op | [faster] | — | `channel` 3965.62 ns/op | — | — | — |
| `Mpmc` | `send + recv` · one producer and one consumer, unbounded | 11.17 ns/message | [faster] | — | `channel` 23.72 ns/message | — | — | — |
| `Mpmc` | `send + recv` · one producer and one consumer, one-slot channel | 52.54 ns/message | [faster] | — | `channel` 157.13 ns/message | — | — | — |
| `Mpmc` | `send + recv` · two producers and two consumers, unbounded | 15.22 ns/message | [faster] | — | `channel` 23.10 ns/message | — | — | — |
| `RwLock` | `new` · usize, construct and drop | 31.08 ns/op | [faster] | `Arc<std RwLock>` 35.12 ns/op | — | — | `Arc<parking_lot RwLock>` 35.49 ns/op | — |
| `RwLock` | `lock_exclusive` · uncontended write | 10.05 ns/op | [faster] | `RwLock` 11.63 ns/op | — | — | `RwLock` 10.45 ns/op | — |
| `RwLock` | `try_lock` · successful write acquisition | 10.05 ns/op | [faster] | `RwLock` 13.20 ns/op | — | — | `RwLock` 11.74 ns/op | — |
| `RwLock` | `lock_shared` · uncontended read | 8.63 ns/op | [faster] | `RwLock` 11.77 ns/op | — | — | `RwLock` 12.48 ns/op | — |
| `RwLock` | `try_lock_shared` · successful read acquisition | 8.61 ns/op | [faster] | `RwLock` 11.76 ns/op | — | — | `RwLock` 12.53 ns/op | — |
| `RwLock` | `Drop::drop` · last handle, usize | 13.67 ns/op | [faster] | `Arc<std RwLock>` 17.97 ns/op | — | — | — | — |
| `RwLock` | `lock_shared + lock_exclusive` · 3 readers and 1 writer, shared usize | 24.34 ns/op | [faster] | `RwLock` 68.57 ns/op | — | — | `RwLock` 37.30 ns/op | — |
| `RwLock` | `lock_shared` · 4 readers, one shared usize | 32.36 ns/op | [faster] | `RwLock` 51.47 ns/op | — | — | `RwLock` 47.99 ns/op | — |
| `SCondVar` | `new` · construct and drop | 0.20 ns/op | — | `Condvar` 0.21 ns/op | — | — | `Condvar` 0.20 ns/op | — |
| `SCondVar` | `wait_until` · predicate already true | 20.86 ns/op | — | — | — | — | — | — |
| `SCondVar` | `wait_for_waiters` · zero timeout, no waiters | 41.33 ns/op | — | — | — | — | — | — |
| `SCondVar` | `notify_one` · no waiters | 0.25 ns/op | [slower] | `Condvar` 8.62 ns/op | — | — | `Condvar` 0.24 ns/op | — |
| `SpinCell` | `new` · usize, construct and drop | 0.65 ns/op | [slower] | — | — | — | — | `RwLock` 0.45 ns/op |
| `SpinCell` | `unlock_exclusive` · release preacquired writer | 0.39 ns/op | [faster] | — | — | — | — | `RwLock` 3.91 ns/op |
| `SpinCell` | `unlock_shared` · release preacquired reader | 3.91 ns/op | — | — | — | — | — | `RwLock` 3.91 ns/op |
| `SpinCell` | `unlock_all_shared` · release four preacquired readers | 4.30 ns/op | [faster] | — | — | — | — | `RwLock` 16.80 ns/op |
| `SpinCell` | `lock_shared + lock_exclusive` · 3 readers and 1 writer, shared usize | 22.63 ns/op | [faster] | — | — | — | — | `RwLock` 32.57 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 1 cells, 8 B payload | 12.52 ns/op | [slower] | `RwLock` 12.54 ns/op | — | — | `RwLock` 13.41 ns/op | `RwLock` 8.94 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, writes only, 1 cells, 8 B payload | 6.03 ns/op | [faster] | `RwLock` 13.33 ns/op | — | — | `RwLock` 12.07 ns/op | `RwLock` 11.78 ns/op |
| `SpinCell` | `read/write matrix` · 2 workers, reads only, 1 cells, 8 B payload | 13.06 ns/op | [slower] | `RwLock` 16.93 ns/op | — | — | `RwLock` 14.61 ns/op | `RwLock` 12.64 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, reads only, 1 cells, 8 B payload | 32.02 ns/op | [slower] | `RwLock` 52.68 ns/op | — | — | `RwLock` 44.14 ns/op | `RwLock` 24.66 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, reads only, 1 cells, 8 B payload | 42.86 ns/op | [slower] | `RwLock` 53.63 ns/op | — | — | `RwLock` 57.30 ns/op | `RwLock` 27.09 ns/op |
| `SpinCell` | `read/write matrix` · 16 workers, reads only, 1 cells, 8 B payload | 49.49 ns/op | [slower] | `RwLock` 62.37 ns/op | — | — | `RwLock` 70.64 ns/op | `RwLock` 29.55 ns/op |
| `SpinCell` | `read/write matrix` · 2 workers, 1 write per 8 operations, 1 cells, 8 B payload | 12.90 ns/op | [faster] | `RwLock` 19.05 ns/op | — | — | `RwLock` 14.59 ns/op | `RwLock` 33.97 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 1 cells, 8 B payload | 21.08 ns/op | [faster] | `RwLock` 70.92 ns/op | — | — | `RwLock` 51.71 ns/op | `RwLock` 44.27 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, 1 write per 2 operations, 1 cells, 8 B payload | 10.97 ns/op | [faster] | `RwLock` 116.54 ns/op | — | — | `RwLock` 165.06 ns/op | `RwLock` 127.84 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, writes only, 1 cells, 8 B payload | 13.04 ns/op | [faster] | `RwLock` 107.19 ns/op | — | — | `RwLock` 269.90 ns/op | `RwLock` 143.87 ns/op |
| `SpinCell` | `read/write matrix` · 32 workers, 1 write per 8 operations, 1 cells, 8 B payload | 79.84 ns/op | [faster] | `RwLock` 102.39 ns/op | — | — | `RwLock` 138.46 ns/op | `RwLock` 412.32 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 4096 cells, 8 B payload | 9.66 ns/op | [slower] | `RwLock` 9.95 ns/op | — | — | `RwLock` 9.88 ns/op | `RwLock` 9.15 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 4096 cells, 8 B payload | 5.43 ns/op | [faster] | `RwLock` 6.92 ns/op | — | — | `RwLock` 6.58 ns/op | `RwLock` 5.68 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 1 cells, 4096 B payload | 36.95 ns/op | [faster] | `RwLock` 37.41 ns/op | — | — | `RwLock` 45.56 ns/op | `RwLock` 45.11 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, reads only, 1 cells, 4096 B payload | 36.14 ns/op | [faster] | `RwLock` 48.09 ns/op | — | — | `RwLock` 48.94 ns/op | `RwLock` 39.13 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 1 cells, 4096 B payload | 54.66 ns/op | [faster] | `RwLock` 117.49 ns/op | — | — | `RwLock` 108.95 ns/op | `RwLock` 80.20 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, 1 write per 2 operations, 1 cells, 4096 B payload | 85.83 ns/op | [faster] | `RwLock` 247.90 ns/op | — | — | `RwLock` 407.87 ns/op | `RwLock` 337.01 ns/op |
| `WatchGuardMut` | `downcast` · acquire, downcast Box&lt;dyn Any> to usize, release | 9.92 ns/op | — | — | — | — | — | — |
| `WatchGuardMut` | `downcast only` · matching payload in a preacquired writer | 6.25 ns/op | — | — | — | — | — | — |
| `WatchGuardMut` | `downcast only` · mismatched payload in a preacquired writer | 5.86 ns/op | — | — | — | — | — | — |
| `WatchGuardMut` | `release only` · 256 preacquired RwLock writers, guard buffer retained | 4.30 ns/op | — | `RwLock` 4.30 ns/op | — | — | `RwLock` 4.30 ns/op | — |
| `WatchGuardMut` | `release only` · 256 preacquired AtomicCell writers, guard buffer retained | 4.30 ns/op | [slower] | `Mutex` 3.91 ns/op | — | — | `Mutex` 4.30 ns/op | — |
| `WatchGuardMut` | `release only` · 4096 preacquired RwLock writers, guard buffer retained | 4.22 ns/op | [faster] | `RwLock` 4.37 ns/op | — | — | `RwLock` 4.44 ns/op | — |
| `WatchGuardMut` | `release only` · 4096 preacquired AtomicCell writers, guard buffer retained | 4.20 ns/op | [slower] | `Mutex` 3.96 ns/op | — | — | `Mutex` 4.37 ns/op | — |
| `WatchGuardMut` | `RwLock handoff` · 4 workers, contended write handoff on one lock (p99) | 0.03 µs/op | [faster] | `RwLock` 5.29 µs/op | — | — | `RwLock` 5.21 µs/op | — |
| `WatchGuardMut` | `AtomicCell handoff` · 4 workers, contended write handoff on one lock (p99) | 0.13 µs/op | [faster] | `Mutex` 5.99 µs/op | — | — | `Mutex` 5.06 µs/op | — |
| `WatchGuardMut` | `RwLock handoff` · 32 workers, contended write handoff on one lock (p99) | 0.07 µs/op | [faster] | `RwLock` 39.98 µs/op | — | — | `RwLock` 52.46 µs/op | — |
| `WatchGuardMut` | `AtomicCell handoff` · 32 workers, contended write handoff on one lock (p99) | 1.20 µs/op | [faster] | `Mutex` 39.18 µs/op | — | — | `Mutex` 66.69 µs/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 1 shared lock, 8 B payload | 12.83 ns/op | [faster] | `RwLock` 13.30 ns/op | — | — | `RwLock` 12.86 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 1 shared lock, 8 B payload | 12.27 ns/op | [faster] | `Mutex` 14.12 ns/op | — | — | `Mutex` 12.91 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 4096 disjoint locks, 8 B payload | 10.11 ns/op | [faster] | `RwLock` 11.49 ns/op | — | — | `RwLock` 10.98 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 4096 disjoint locks, 8 B payload | 10.24 ns/op | [faster] | `Mutex` 11.96 ns/op | — | — | `Mutex` 10.79 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, writes only, 1 shared lock, 8 B payload | 13.77 ns/op | [faster] | `RwLock` 85.59 ns/op | — | — | `RwLock` 44.52 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, writes only, 1 shared lock, 8 B payload | 13.49 ns/op | [faster] | `Mutex` 67.15 ns/op | — | — | `Mutex` 39.71 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 1 shared lock, 8 B payload | 12.39 ns/op | [faster] | `RwLock` 74.83 ns/op | — | — | `RwLock` 50.09 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 1 shared lock, 8 B payload | 12.56 ns/op | [faster] | `Mutex` 64.20 ns/op | — | — | `Mutex` 42.18 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 4.80 ns/op | [faster] | `RwLock` 5.27 ns/op | — | — | `RwLock` 4.81 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 4.88 ns/op | [faster] | `Mutex` 4.89 ns/op | — | — | `Mutex` 4.90 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, writes only, 1 shared lock, 8 B payload | 18.23 ns/op | [faster] | `RwLock` 108.28 ns/op | — | — | `RwLock` 327.11 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, writes only, 1 shared lock, 8 B payload | 19.86 ns/op | [faster] | `Mutex` 78.05 ns/op | — | — | `Mutex` 306.92 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 2.45 ns/op | [faster] | `RwLock` 3.45 ns/op | — | — | `RwLock` 2.93 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 2.96 ns/op | [slower] | `Mutex` 2.86 ns/op | — | — | `Mutex` 2.73 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, writes only, 1 shared lock, 8 B payload | 20.98 ns/op | [faster] | `RwLock` 107.69 ns/op | — | — | `RwLock` 448.83 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, writes only, 1 shared lock, 8 B payload | 22.16 ns/op | [faster] | `Mutex` 80.29 ns/op | — | — | `Mutex` 338.02 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, one write per eight operations, 1 shared lock, 8 B payload | 20.03 ns/op | [faster] | `RwLock` 102.94 ns/op | — | — | `RwLock` 140.01 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, one write per eight operations, 1 shared lock, 8 B payload | 22.30 ns/op | [faster] | `Mutex` 77.21 ns/op | — | — | `Mutex` 327.59 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 1 shared lock, 4096 B payload | 53.96 ns/op | [faster] | `RwLock` 57.15 ns/op | — | — | `RwLock` 80.15 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 1 shared lock, 4096 B payload | 56.71 ns/op | [faster] | `Mutex` 81.04 ns/op | — | — | `Mutex` 78.89 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 1 shared lock, 4096 B payload | 52.70 ns/op | [faster] | `RwLock` 127.65 ns/op | — | — | `RwLock` 122.92 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 1 shared lock, 4096 B payload | 55.17 ns/op | [faster] | `Mutex` 121.25 ns/op | — | — | `Mutex` 267.01 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, writes only, 4096 disjoint locks, 4096 B payload | 64.98 ns/op | [slower] | `RwLock` 63.87 ns/op | — | — | `RwLock` 63.12 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, writes only, 4096 disjoint locks, 4096 B payload | 66.15 ns/op | [slower] | `Mutex` 64.45 ns/op | — | — | `Mutex` 59.42 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, writes only, 1 shared lock, 4096 B payload | 77.43 ns/op | [faster] | `RwLock` 291.41 ns/op | — | — | `RwLock` 953.26 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, writes only, 1 shared lock, 4096 B payload | 89.31 ns/op | [faster] | `Mutex` 297.51 ns/op | — | — | `Mutex` 921.22 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, one write per eight operations, 1 shared lock, 4096 B payload | 71.03 ns/op | [faster] | `RwLock` 184.25 ns/op | — | — | `RwLock` 249.89 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, one write per eight operations, 1 shared lock, 4096 B payload | 69.48 ns/op | [faster] | `Mutex` 185.13 ns/op | — | — | `Mutex` 811.67 ns/op | — |
| `WatchGuardRef` | `downcast` · acquire, downcast Box&lt;dyn Any> to usize, release | 8.80 ns/op | — | — | — | — | — | — |
| `WatchGuardRef` | `Drop::drop` · release a preacquired AtomicCell reader, guard buffer retained | 4.69 ns/op | [faster] | `MutexGuard` 6.25 ns/op | — | — | — | — |
| `WatchGuardRef` | `Drop::drop` · release a preacquired RwLock reader, guard buffer retained | 4.69 ns/op | — | `RwLockReadGuard` 4.69 ns/op | — | — | — | — |

<!-- END BENCHMARK RESULTS -->
