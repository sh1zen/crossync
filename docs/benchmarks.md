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
| `Atomic` | `with` · sum two words under one read lock | 13.07 ns/op | [slower] | `Mutex` 11.15 ns/op | — | — | — | — |
| `Atomic` | `load_copy` · usize | 6.32 ns/op | [slower] | `Mutex` 11.27 ns/op<br>`AtomicUsize` 0.38 ns/op | — | — | — | — |
| `Atomic` | `with_mut` · usize | 11.48 ns/op | [faster] | `Mutex` 13.17 ns/op | — | — | — | — |
| `Atomic` | `replace_with` · usize | 13.16 ns/op | — | `Mutex` 13.16 ns/op | — | — | — | — |
| `Atomic` | `load` · usize | 6.43 ns/op | [slower] | `AtomicUsize` 0.39 ns/op | — | — | — | — |
| `Atomic` | `store` · usize | 6.46 ns/op | [slower] | `AtomicUsize` 6.44 ns/op | — | — | — | — |
| `Atomic` | `swap_copy` · usize | 6.33 ns/op | [slower] | `AtomicUsize` 6.32 ns/op | — | — | — | — |
| `Atomic` | `compare_exchange` · usize, replace the expected value | 6.46 ns/op | [faster] | `AtomicUsize` 6.57 ns/op | — | — | — | — |
| `Atomic` | `compare_exchange` · usize, mismatch | 6.43 ns/op | [faster] | `AtomicUsize` 6.57 ns/op | — | — | — | — |
| `Atomic` | `fetch_update` · usize | 11.47 ns/op | [slower] | `AtomicUsize` 8.62 ns/op | — | — | — | — |
| `Atomic` | `fetch_add` · usize | 6.29 ns/op | — | `AtomicUsize` 6.29 ns/op | — | — | — | — |
| `Atomic` | `fetch_sub` · usize, decrement from 100,000 | 6.32 ns/op | — | `AtomicUsize` 6.32 ns/op | — | — | — | — |
| `Atomic` | `fetch_and_bits` · usize | 6.46 ns/op | [faster] | `AtomicUsize` 8.83 ns/op | — | — | — | — |
| `Atomic` | `fetch_or_bits` · usize | 6.46 ns/op | [faster] | `AtomicUsize` 8.76 ns/op | — | — | — | — |
| `Atomic` | `fetch_xor_bits` · usize | 6.46 ns/op | [faster] | `AtomicUsize` 8.66 ns/op | — | — | — | — |
| `Atomic` | `fetch_max` · usize | 6.47 ns/op | [faster] | `AtomicUsize` 9.12 ns/op | — | — | — | — |
| `Atomic` | `fetch_min` · usize, decreasing operands | 6.48 ns/op | [faster] | `AtomicUsize` 9.13 ns/op | — | — | — | — |
| `Atomic` | `fetch_and` · bool | 6.46 ns/op | [faster] | `AtomicBool` 8.63 ns/op | — | — | — | — |
| `Atomic` | `fetch_or` · bool | 6.62 ns/op | [faster] | `AtomicBool` 8.86 ns/op | — | — | — | — |
| `Atomic` | `fetch_xor` · bool | 6.50 ns/op | [faster] | `AtomicBool` 8.64 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · bool | 5.74 ns/op | [faster] | `AtomicBool` 7.08 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · i32 | 6.46 ns/op | [faster] | `AtomicI32` 8.90 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · usize | 6.31 ns/op | [faster] | `AtomicUsize` 8.70 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · u128 | 6.80 ns/op | [faster] | `Mutex` 13.31 ns/op | — | — | — | — |
| `Atomic` | `push_str` · String, initially 16 bytes | 7.45 ns/op | [faster] | `Mutex` 14.20 ns/op | — | — | — | — |
| `Atomic` | `push` · Vec&lt;usize>, initially 8 elements | 8.25 ns/op | [faster] | `Mutex` 14.30 ns/op | — | — | — | — |
| `Atomic` | `pop` · Vec&lt;usize>, initially 8 elements | 7.81 ns/op | [faster] | `Mutex` 11.33 ns/op | — | — | — | — |
| `Atomic` | `clear` · Vec&lt;usize>, initially 8 elements | 7.03 ns/op | [faster] | `Mutex` 10.94 ns/op | — | — | — | — |
| `Atomic` | `extend` · Vec&lt;usize>, initially 8 elements | 31.80 ns/op | [faster] | `Mutex` 31.85 ns/op | — | — | — | — |
| `Atomic` | `len` · Vec&lt;usize>, initially 8 elements | 6.97 ns/op | [faster] | `Mutex` 12.40 ns/op | — | — | — | — |
| `Atomic` | `take` · Option&lt;usize>, initially Some(1) | 7.42 ns/op | [faster] | `Mutex` 12.11 ns/op | — | — | — | — |
| `Atomic` | `replace` · Option&lt;usize>, initially Some(1) | 7.41 ns/op | [faster] | `Mutex` 10.86 ns/op | — | — | — | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 8 B | 12.92 ns/op | [slower] | `Mutex` 11.28 ns/op | — | — | `Mutex` 9.89 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 8 B (p99) | 0.03 µs/op | — | `Mutex` 0.03 µs/op | — | — | `Mutex` 0.03 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, shared, 8 B | 7.18 ns/op | [faster] | `Mutex` 13.38 ns/op | — | — | `Mutex` 11.94 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, shared, 8 B (p99) | 0.03 µs/op | [faster] | `Mutex` 0.04 µs/op | — | — | `Mutex` 0.04 µs/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 8 B | 16.98 ns/op | [slower] | — | — | — | `ReentrantMutex` 13.47 ns/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 8 B (p99) | 0.03 µs/op | — | — | — | — | `ReentrantMutex` 0.03 µs/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 4096 B | 16.57 ns/op | [slower] | — | — | — | `ReentrantMutex` 15.04 ns/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 4096 B (p99) | 0.03 µs/op | — | — | — | — | `ReentrantMutex` 0.03 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 4096 B | 19.96 ns/op | [slower] | `Mutex` 16.63 ns/op | — | — | `Mutex` 14.22 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 4096 B (p99) | 0.04 µs/op | [slower] | `Mutex` 0.03 µs/op | — | — | `Mutex` 0.03 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, disjoint, 64 B | 6.71 ns/op | [faster] | `Mutex` 14.19 ns/op | — | — | `Mutex` 11.12 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, disjoint, 64 B (p99) | 0.05 µs/op | [slower] | `Mutex` 0.04 µs/op | — | — | `Mutex` 0.04 µs/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 16 B | 36.16 ns/op | [slower] | `Mutex` 43.50 ns/op | — | — | `Mutex` 35.59 ns/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 16 B (p99) | 0.08 µs/op | [slower] | `Mutex` 0.07 µs/op | — | — | `Mutex` 0.07 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 16 B | 12.71 ns/op | [faster] | `Mutex` 23.70 ns/op | — | — | `Mutex` 22.64 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 16 B (p99) | 0.03 µs/op | [faster] | `Mutex` 0.04 µs/op | — | — | `Mutex` 0.04 µs/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 4096 B | 80.15 ns/op | [faster] | `Mutex` 83.99 ns/op | — | — | `Mutex` 82.31 ns/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 4096 B (p99) | 0.11 µs/op | — | `Mutex` 0.12 µs/op | — | — | `Mutex` 0.11 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 4096 B | 12.13 ns/op | [faster] | `Mutex` 22.40 ns/op | — | — | `Mutex` 22.88 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 4096 B (p99) | 0.03 µs/op | [faster] | `Mutex` 0.04 µs/op | — | — | `Mutex` 0.04 µs/op | — |
| `Atomic` | `load String` · matrix, 1 workers, disjoint, 256 B | 42.83 ns/op | [slower] | `Mutex` 52.96 ns/op | — | — | `Mutex` 42.55 ns/op | — |
| `Atomic` | `load String` · matrix, 1 workers, disjoint, 256 B (p99) | 0.14 µs/op | [slower] | `Mutex` 0.10 µs/op | — | — | `Mutex` 0.14 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 2 workers, shared, 8 B | 23.02 ns/op | [slower] | `Mutex` 52.09 ns/op | — | — | `Mutex` 20.27 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 2 workers, shared, 8 B (p99) | 0.50 µs/op | [faster] | `Mutex` 1.41 µs/op | — | — | `Mutex` 0.78 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 2 workers, shared, 8 B | 7.11 ns/op | [faster] | `Mutex` 56.76 ns/op | — | — | `Mutex` 20.39 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 2 workers, shared, 8 B (p99) | 0.07 µs/op | [faster] | `Mutex` 1.54 µs/op | — | — | `Mutex` 0.74 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 8 B | 27.36 ns/op | [faster] | `Mutex` 76.31 ns/op | — | — | `Mutex` 49.95 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 8 B (p99) | 1.36 µs/op | [faster] | `Mutex` 5.24 µs/op | — | — | `Mutex` 4.02 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, shared, 8 B | 8.28 ns/op | [faster] | `Mutex` 73.07 ns/op | — | — | `Mutex` 70.91 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, shared, 8 B (p99) | 0.19 µs/op | [faster] | `Mutex` 5.73 µs/op | — | — | `Mutex` 4.48 µs/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 8 B | 28.17 ns/op | [faster] | — | — | — | `ReentrantMutex` 70.19 ns/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 8 B (p99) | 0.77 µs/op | [faster] | — | — | — | `ReentrantMutex` 4.90 µs/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 4096 B | 24.63 ns/op | [faster] | — | — | — | `ReentrantMutex` 90.58 ns/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 4096 B (p99) | 0.93 µs/op | [faster] | — | — | — | `ReentrantMutex` 4.35 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 4096 B | 21.82 ns/op | [faster] | `Mutex` 80.22 ns/op | — | — | `Mutex` 69.64 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 4096 B (p99) | 1.02 µs/op | [faster] | `Mutex` 7.73 µs/op | — | — | `Mutex` 5.98 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, disjoint, 64 B | 4.99 ns/op | [faster] | `Mutex` 9.50 ns/op | — | — | `Mutex` 9.89 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, disjoint, 64 B (p99) | 0.12 µs/op | [faster] | `Mutex` 0.17 µs/op | — | — | `Mutex` 0.18 µs/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 16 B | 43.54 ns/op | [faster] | `Mutex` 164.47 ns/op | — | — | `Mutex` 162.66 ns/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 16 B (p99) | 3.39 µs/op | [faster] | `Mutex` 6.74 µs/op | — | — | `Mutex` 10.21 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 16 B | 18.66 ns/op | [faster] | `Mutex` 170.02 ns/op | — | — | `Mutex` 190.63 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 16 B (p99) | 0.22 µs/op | [faster] | `Mutex` 22.26 µs/op | — | — | `Mutex` 10.91 µs/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 4096 B | 83.15 ns/op | [faster] | `Mutex` 197.85 ns/op | — | — | `Mutex` 283.53 ns/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 4096 B (p99) | 16.06 µs/op | [slower] | `Mutex` 7.82 µs/op | — | — | `Mutex` 17.05 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 4096 B | 16.01 ns/op | [faster] | `Mutex` 167.31 ns/op | — | — | `Mutex` 151.00 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 4096 B (p99) | 0.14 µs/op | [faster] | `Mutex` 14.06 µs/op | — | — | `Mutex` 10.14 µs/op | — |
| `Atomic` | `load String` · matrix, 4 workers, disjoint, 256 B | 27.22 ns/op | [slower] | `Mutex` 32.25 ns/op | — | — | `Mutex` 25.23 ns/op | — |
| `Atomic` | `load String` · matrix, 4 workers, disjoint, 256 B (p99) | 0.20 µs/op | — | `Mutex` 0.20 µs/op | — | — | `Mutex` 0.21 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 8 workers, shared, 8 B | 36.54 ns/op | [faster] | `Mutex` 76.86 ns/op | — | — | `Mutex` 308.66 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 8 workers, shared, 8 B (p99) | 3.39 µs/op | [faster] | `Mutex` 10.52 µs/op | — | — | `Mutex` 31.70 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 8 workers, shared, 8 B | 10.10 ns/op | [faster] | `Mutex` 82.88 ns/op | — | — | `Mutex` 356.59 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 8 workers, shared, 8 B (p99) | 0.87 µs/op | [faster] | `Mutex` 11.63 µs/op | — | — | `Mutex` 30.77 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 8 B | 46.04 ns/op | [faster] | `Mutex` 85.99 ns/op | — | — | `Mutex` 324.30 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 8 B (p99) | 17.63 µs/op | [faster] | `Mutex` 27.35 µs/op | — | — | `Mutex` 49.90 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, shared, 8 B | 17.88 ns/op | [faster] | `Mutex` 94.24 ns/op | — | — | `Mutex` 382.84 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, shared, 8 B (p99) | 1.96 µs/op | [faster] | `Mutex` 28.98 µs/op | — | — | `Mutex` 49.26 µs/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 8 B | 45.13 ns/op | [faster] | — | — | — | `ReentrantMutex` 459.97 ns/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 8 B (p99) | 28.57 µs/op | [faster] | — | — | — | `ReentrantMutex` 53.12 µs/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 4096 B | 38.11 ns/op | [faster] | — | — | — | `ReentrantMutex` 509.66 ns/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 4096 B (p99) | 19.59 µs/op | [faster] | — | — | — | `ReentrantMutex` 51.12 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 4096 B | 35.76 ns/op | [faster] | `Mutex` 103.51 ns/op | — | — | `Mutex` 413.26 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 4096 B (p99) | 43.27 µs/op | [slower] | `Mutex` 30.12 µs/op | — | — | `Mutex` 51.55 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, disjoint, 64 B | 3.44 ns/op | [faster] | `Mutex` 4.49 ns/op | — | — | `Mutex` 4.92 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, disjoint, 64 B (p99) | 0.13 µs/op | [faster] | `Mutex` 0.17 µs/op | — | — | `Mutex` 0.16 µs/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 16 B | 112.83 ns/op | [faster] | `Mutex` 209.49 ns/op | — | — | `Mutex` 999.86 ns/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 16 B (p99) | 76.91 µs/op | [slower] | `Mutex` 46.91 µs/op | — | — | `Mutex` 79.26 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 16 B | 29.30 ns/op | [faster] | `Mutex` 170.64 ns/op | — | — | `Mutex` 1034.55 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 16 B (p99) | 68.89 µs/op | [slower] | `Mutex` 56.04 µs/op | — | — | `Mutex` 94.83 µs/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 4096 B | 155.79 ns/op | [faster] | `Mutex` 301.23 ns/op | — | — | `Mutex` 1197.03 ns/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 4096 B (p99) | 83.29 µs/op | [slower] | `Mutex` 61.82 µs/op | — | — | `Mutex` 88.13 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 4096 B | 30.83 ns/op | [faster] | `Mutex` 171.27 ns/op | — | — | `Mutex` 963.24 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 4096 B (p99) | 17.43 µs/op | [faster] | `Mutex` 52.75 µs/op | — | — | `Mutex` 95.15 µs/op | — |
| `Atomic` | `load String` · matrix, 16 workers, disjoint, 256 B | 15.84 ns/op | [slower] | `Mutex` 17.14 ns/op | — | — | `Mutex` 13.96 ns/op | — |
| `Atomic` | `load String` · matrix, 16 workers, disjoint, 256 B (p99) | 0.34 µs/op | [slower] | `Mutex` 0.27 µs/op | — | — | `Mutex` 0.30 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 32 workers, shared, 8 B | 48.87 ns/op | [faster] | `Mutex` 90.84 ns/op | — | — | `Mutex` 289.67 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 32 workers, shared, 8 B (p99) | 22.48 µs/op | [faster] | `Mutex` 32.93 µs/op | — | — | `Mutex` 75.21 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 32 workers, shared, 8 B | 19.87 ns/op | [faster] | `Mutex` 100.97 ns/op | — | — | `Mutex` 223.72 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 32 workers, shared, 8 B (p99) | 1.91 µs/op | [faster] | `Mutex` 35.63 µs/op | — | — | `Mutex` 48.17 µs/op | — |
| `Atomic` | `fetch_add` · 4 writers, one shared counter | 8.05 ns/op | [faster] | `AtomicUsize` 12.52 ns/op<br>`Mutex` 70.40 ns/op | — | — | — | — |
| `AtomicArray` | `new` · construct and drop a cloneable handle to 32 empty slots | 35.55 ns/op | [faster] | `Arc<Mutex<Vec>>` 68.36 ns/op | — | — | `Arc<Mutex<Vec>>` 67.97 ns/op | — |
| `AtomicArray` | `with_capacity` · construct and drop a cloneable handle to 256 empty slots | 37.50 ns/op | [faster] | `Arc<Mutex<Vec>>` 65.62 ns/op | — | — | `Arc<Mutex<Vec>>` 65.62 ns/op | — |
| `AtomicArray` | `init_with` · initialize 256 usize values and drop | 165.23 ns/op | [faster] | `Arc<Mutex<Vec>>` 194.92 ns/op | — | — | `Arc<Mutex<Vec>>` 195.70 ns/op | — |
| `AtomicArray` | `init_with` · initialize 64 values of 4 KiB each and drop | 5478.12 ns/op | [faster] | `Arc<Mutex<Vec>>` 5737.50 ns/op | — | — | `Arc<Mutex<Vec>>` 5800.00 ns/op | — |
| `AtomicArray` | `push` · full array, return the rejected value | 7.17 ns/op | [faster] | `Mutex<Vec>` 10.81 ns/op | — | — | `Mutex<Vec>` 12.66 ns/op | — |
| `AtomicArray` | `reset_with` · replace 256 elements with new storage | 143.36 ns/op | [faster] | `Mutex<Vec>` 157.81 ns/op | — | — | `Mutex<Vec>` 157.81 ns/op | — |
| `AtomicArray` | `len` · 256 elements | 0.47 ns/op | [faster] | `Mutex<Vec>` 9.37 ns/op | — | — | `Mutex<Vec>` 11.21 ns/op | — |
| `AtomicArray` | `capacity` · 256 slots | 0.47 ns/op | [faster] | `Mutex<Vec>` 9.36 ns/op | — | — | `Mutex<Vec>` 11.19 ns/op | — |
| `AtomicArray` | `get` · guarded indexed copy | 10.48 ns/op | [slower] | `Mutex<Vec>` 9.59 ns/op | — | — | `Mutex<Vec>` 11.47 ns/op | — |
| `AtomicArray` | `get_mut` · guarded indexed write | 10.33 ns/op | [slower] | `Mutex<Vec>` 9.59 ns/op | — | — | `Mutex<Vec>` 11.49 ns/op | — |
| `AtomicArray` | `get` · out-of-bounds index in a populated array | 1.84 ns/op | [faster] | `Mutex<Vec>` 10.96 ns/op | — | — | `Mutex<Vec>` 11.34 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, shared slot, one write per eight ops, 8 B | 11.38 ns/op | [slower] | `Mutex<Vec>` 10.96 ns/op<br>`Vec<Mutex>` 11.14 ns/op | — | — | `Mutex<Vec>` 9.66 ns/op<br>`Vec<Mutex>` 9.86 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, shared slot, one write per eight ops, 8 B (p99) | 0.03 µs/op | — | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — | — | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 8 B | 11.59 ns/op | [slower] | `Mutex<Vec>` 11.06 ns/op<br>`Vec<Mutex>` 10.93 ns/op | — | — | `Mutex<Vec>` 9.70 ns/op<br>`Vec<Mutex>` 10.14 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.03 µs/op | — | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — | — | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — |
| `AtomicArray` | `push` · matrix, 1 producers, 8 B, 100000 appends each | 5.45 ns/op | [faster] | `Mutex<Vec>` 10.80 ns/op | — | — | `Mutex<Vec>` 9.52 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 4096 B | 11.90 ns/op | [slower] | `Mutex<Vec>` 10.96 ns/op<br>`Vec<Mutex>` 10.99 ns/op | — | — | `Mutex<Vec>` 9.68 ns/op<br>`Vec<Mutex>` 9.86 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 4096 B (p99) | 0.04 µs/op | [slower] | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — | — | `Mutex<Vec>` 0.03 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — |
| `AtomicArray` | `push` · matrix, 1 producers, 64 B, 512 appends each | 9.18 ns/op | [faster] | `Mutex<Vec>` 13.87 ns/op | — | — | `Mutex<Vec>` 14.06 ns/op | — |
| `AtomicArray` | `push` · matrix, 1 producers, 4096 B, 128 appends each | 246.09 ns/op | [slower] | `Mutex<Vec>` 243.75 ns/op | — | — | `Mutex<Vec>` 253.12 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, shared slot, one write per eight ops, 8 B | 13.83 ns/op | [faster] | `Mutex<Vec>` 66.96 ns/op<br>`Vec<Mutex>` 66.82 ns/op | — | — | `Mutex<Vec>` 20.51 ns/op<br>`Vec<Mutex>` 21.23 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, shared slot, one write per eight ops, 8 B (p99) | 0.08 µs/op | [faster] | `Mutex<Vec>` 2.54 µs/op<br>`Vec<Mutex>` 1.72 µs/op | — | — | `Mutex<Vec>` 1.20 µs/op<br>`Vec<Mutex>` 1.13 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, disjoint slots, one write per eight ops, 8 B | 6.25 ns/op | [slower] | `Mutex<Vec>` 57.48 ns/op<br>`Vec<Mutex>` 5.68 ns/op | — | — | `Mutex<Vec>` 19.57 ns/op<br>`Vec<Mutex>` 5.17 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.06 µs/op | [slower] | `Mutex<Vec>` 2.39 µs/op<br>`Vec<Mutex>` 0.03 µs/op | — | — | `Mutex<Vec>` 0.95 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — |
| `AtomicArray` | `push` · matrix, 2 producers, 8 B, 50000 appends each | 9.58 ns/op | [faster] | `Mutex<Vec>` 66.08 ns/op | — | — | `Mutex<Vec>` 20.43 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, shared slot, one write per eight ops, 8 B | 13.62 ns/op | [faster] | `Mutex<Vec>` 81.33 ns/op<br>`Vec<Mutex>` 68.83 ns/op | — | — | `Mutex<Vec>` 66.48 ns/op<br>`Vec<Mutex>` 58.16 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, shared slot, one write per eight ops, 8 B (p99) | 0.13 µs/op | [faster] | `Mutex<Vec>` 20.36 µs/op<br>`Vec<Mutex>` 9.10 µs/op | — | — | `Mutex<Vec>` 4.80 µs/op<br>`Vec<Mutex>` 4.25 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 8 B | 6.88 ns/op | [slower] | `Mutex<Vec>` 73.30 ns/op<br>`Vec<Mutex>` 5.83 ns/op | — | — | `Mutex<Vec>` 59.89 ns/op<br>`Vec<Mutex>` 3.16 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.07 µs/op | [slower] | `Mutex<Vec>` 14.66 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — | — | `Mutex<Vec>` 2.85 µs/op<br>`Vec<Mutex>` 0.07 µs/op | — |
| `AtomicArray` | `push` · matrix, 4 producers, 8 B, 25000 appends each | 8.75 ns/op | [faster] | `Mutex<Vec>` 72.00 ns/op | — | — | `Mutex<Vec>` 76.21 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 4096 B | 4.71 ns/op | [slower] | `Mutex<Vec>` 74.29 ns/op<br>`Vec<Mutex>` 5.16 ns/op | — | — | `Mutex<Vec>` 57.13 ns/op<br>`Vec<Mutex>` 3.30 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 4096 B (p99) | 0.09 µs/op | [slower] | `Mutex<Vec>` 10.46 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — | — | `Mutex<Vec>` 6.94 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — |
| `AtomicArray` | `push` · matrix, 4 producers, 64 B, 512 appends each | 27.20 ns/op | [faster] | `Mutex<Vec>` 127.78 ns/op | — | — | `Mutex<Vec>` 126.76 ns/op | — |
| `AtomicArray` | `push` · matrix, 4 producers, 4096 B, 128 appends each | 873.24 ns/op | [faster] | `Mutex<Vec>` 1362.50 ns/op | — | — | `Mutex<Vec>` 1275.00 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, shared slot, one write per eight ops, 8 B | 17.62 ns/op | [faster] | `Mutex<Vec>` 95.03 ns/op<br>`Vec<Mutex>` 85.81 ns/op | — | — | `Mutex<Vec>` 386.94 ns/op<br>`Vec<Mutex>` 371.61 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, shared slot, one write per eight ops, 8 B (p99) | 0.92 µs/op | [faster] | `Mutex<Vec>` 34.64 µs/op<br>`Vec<Mutex>` 19.79 µs/op | — | — | `Mutex<Vec>` 30.65 µs/op<br>`Vec<Mutex>` 34.25 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, disjoint slots, one write per eight ops, 8 B | 4.09 ns/op | [slower] | `Mutex<Vec>` 93.18 ns/op<br>`Vec<Mutex>` 4.59 ns/op | — | — | `Mutex<Vec>` 384.27 ns/op<br>`Vec<Mutex>` 3.63 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.11 µs/op | [slower] | `Mutex<Vec>` 21.09 µs/op<br>`Vec<Mutex>` 0.10 µs/op | — | — | `Mutex<Vec>` 32.95 µs/op<br>`Vec<Mutex>` 0.09 µs/op | — |
| `AtomicArray` | `push` · matrix, 8 producers, 8 B, 12500 appends each | 12.09 ns/op | [faster] | `Mutex<Vec>` 96.69 ns/op | — | — | `Mutex<Vec>` 419.34 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, shared slot, one write per eight ops, 8 B | 30.08 ns/op | [faster] | `Mutex<Vec>` 89.11 ns/op<br>`Vec<Mutex>` 82.65 ns/op | — | — | `Mutex<Vec>` 434.29 ns/op<br>`Vec<Mutex>` 376.19 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, shared slot, one write per eight ops, 8 B (p99) | 3.84 µs/op | [faster] | `Mutex<Vec>` 35.97 µs/op<br>`Vec<Mutex>` 32.75 µs/op | — | — | `Mutex<Vec>` 45.72 µs/op<br>`Vec<Mutex>` 56.27 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 8 B | 3.71 ns/op | [slower] | `Mutex<Vec>` 87.69 ns/op<br>`Vec<Mutex>` 3.59 ns/op | — | — | `Mutex<Vec>` 439.35 ns/op<br>`Vec<Mutex>` 3.84 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.13 µs/op | [slower] | `Mutex<Vec>` 31.28 µs/op<br>`Vec<Mutex>` 0.09 µs/op | — | — | `Mutex<Vec>` 47.02 µs/op<br>`Vec<Mutex>` 0.10 µs/op | — |
| `AtomicArray` | `push` · matrix, 16 producers, 8 B, 6250 appends each | 14.31 ns/op | [faster] | `Mutex<Vec>` 82.27 ns/op | — | — | `Mutex<Vec>` 504.61 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 4096 B | 3.29 ns/op | [slower] | `Mutex<Vec>` 89.74 ns/op<br>`Vec<Mutex>` 3.33 ns/op | — | — | `Mutex<Vec>` 475.68 ns/op<br>`Vec<Mutex>` 3.16 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 4096 B (p99) | 0.14 µs/op | [slower] | `Mutex<Vec>` 36.14 µs/op<br>`Vec<Mutex>` 0.08 µs/op | — | — | `Mutex<Vec>` 73.37 µs/op<br>`Vec<Mutex>` 0.15 µs/op | — |
| `AtomicArray` | `push` · matrix, 16 producers, 64 B, 512 appends each | 30.16 ns/op | [faster] | `Mutex<Vec>` 102.61 ns/op | — | — | `Mutex<Vec>` 534.52 ns/op | — |
| `AtomicArray` | `push` · matrix, 16 producers, 4096 B, 128 appends each | 1043.85 ns/op | [faster] | `Mutex<Vec>` 1306.05 ns/op | — | — | `Mutex<Vec>` 2168.90 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, shared slot, one write per eight ops, 8 B | 32.24 ns/op | [faster] | `Mutex<Vec>` 91.16 ns/op<br>`Vec<Mutex>` 86.66 ns/op | — | — | `Mutex<Vec>` 557.99 ns/op<br>`Vec<Mutex>` 386.43 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, shared slot, one write per eight ops, 8 B (p99) | 5.21 µs/op | [faster] | `Mutex<Vec>` 37.70 µs/op<br>`Vec<Mutex>` 33.98 µs/op | — | — | `Mutex<Vec>` 96.07 µs/op<br>`Vec<Mutex>` 80.01 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, disjoint slots, one write per eight ops, 8 B | 5.43 ns/op | [faster] | `Mutex<Vec>` 97.88 ns/op<br>`Vec<Mutex>` 5.75 ns/op | — | — | `Mutex<Vec>` 630.55 ns/op<br>`Vec<Mutex>` 6.35 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.16 µs/op | [slower] | `Mutex<Vec>` 35.47 µs/op<br>`Vec<Mutex>` 0.10 µs/op | — | — | `Mutex<Vec>` 111.54 µs/op<br>`Vec<Mutex>` 0.15 µs/op | — |
| `AtomicArray` | `push` · matrix, 32 producers, 8 B, 3125 appends each | 16.30 ns/op | [faster] | `Mutex<Vec>` 85.61 ns/op | — | — | `Mutex<Vec>` 794.41 ns/op | — |
| `AtomicArray` | `reset_with` · matrix, sparse 4096 slots, handoff after live guard | 1200.00 ns/op | [faster] | `Mutex<Vec>` 29100.00 ns/op | — | — | `Mutex<Vec>` 22800.00 ns/op | — |
| `AtomicArray` | `reset_with` · matrix, sparse 65536 slots, handoff after live guard | 1100.00 ns/op | [faster] | `Mutex<Vec>` 5700.00 ns/op | — | — | `Mutex<Vec>` 7000.00 ns/op | — |
| `AtomicArray` | `as_vec` · clone 256 usize values into a Vec | 53.91 ns/op | [slower] | `Mutex<Vec>` 50.00 ns/op | — | — | `Mutex<Vec>` 49.22 ns/op | — |
| `AtomicArray` | `for_each` · read all 256 elements | 1194.53 ns/op | [slower] | `Mutex<Vec>` 72.27 ns/op | — | — | `Mutex<Vec>` 70.31 ns/op | — |
| `AtomicArray` | `for_each_mut` · increment all 256 elements | 1204.30 ns/op | [slower] | `Mutex<Vec>` 35.55 ns/op | — | — | `Mutex<Vec>` 35.94 ns/op | — |
| `AtomicArray` | `chunk_indices` · split 256 indices into up to 6 chunks | 35.94 ns/op | [faster] | `Mutex<Vec>` 45.70 ns/op | — | — | `Mutex<Vec>` 44.53 ns/op | — |
| `AtomicArray` | `FromIterator::from_iter` · collect 256 values and drop | 70.31 ns/op | [faster] | `Arc<Mutex<Vec>>` 80.08 ns/op | — | — | `Arc<Mutex<Vec>>` 80.08 ns/op | — |
| `AtomicArray` | `FromIterator::from_iter` · collect 256 filtered values with unknown length and drop | 483.59 ns/op | [faster] | `Arc<Mutex<Vec>>` 634.38 ns/op | — | — | `Arc<Mutex<Vec>>` 641.41 ns/op | — |
| `AtomicArray` | `FromIterator::from_iter` · collect four 2 KiB values with 32 slots and drop | 210.55 ns/op | [faster] | `Arc<Mutex<Vec>>` 294.14 ns/op | — | — | `Arc<Mutex<Vec>>` 295.70 ns/op | — |
| `AtomicArray` | `Drop::drop` · last handle with 256 elements | 44.53 ns/op | [faster] | `Arc<Mutex<Vec>>` 45.70 ns/op | — | — | `Arc<Mutex<Vec>>` 45.70 ns/op | — |
| `AtomicArray` | `Drop::drop` · last handle with 8 boxed values in 4,096 slots | 250.00 ns/op | [faster] | `Arc<Mutex<Vec>>` 251.56 ns/op | — | — | `Arc<Mutex<Vec>>` 254.69 ns/op | — |
| `AtomicArray` | `get_mut` · 4 writers, disjoint initialized slots | 7.16 ns/op | [slower] | `RwLock<Vec>` 61.49 ns/op<br>`Vec<Mutex>` 7.33 ns/op | — | — | `RwLock<Vec>` 38.43 ns/op<br>`Vec<Mutex>` 5.81 ns/op | — |
| `AtomicBuffer` | `new` · construct and drop a cloneable handle to 32 empty slots | 48.05 ns/op | [faster] | — | `Arc<ArrayQueue>` 104.30 ns/op | — | — | — |
| `AtomicBuffer` | `with_capacity` · construct and retain a cloneable handle to 256 empty slots | 86.72 ns/op | [faster] | — | `Arc<ArrayQueue>` 189.45 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · destroy a queue with 256 empty slots | 24.22 ns/op | [faster] | — | `Arc<ArrayQueue>` 55.08 ns/op | — | — | — |
| `AtomicBuffer` | `push_box` · transfer preallocated Box | 8.20 ns/op | [slower] | — | `ArrayQueue` 7.81 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` · pop and drop one Box | 48.05 ns/op | [slower] | — | `ArrayQueue` 42.58 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` · poll empty one-slot buffer | 0.76 ns/op | [faster] | — | `ArrayQueue` 8.22 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` · pop and drop one Box from a one-slot buffer | 30.47 ns/op | [slower] | — | `ArrayQueue` 23.44 ns/op | — | — | — |
| `AtomicBuffer` | `len_approx` · stable queue with 256 entries | 0.89 ns/op | [faster] | — | `ArrayQueue` 1.33 ns/op | — | — | — |
| `AtomicBuffer` | `is_empty_fast` · stable queue with 256 entries | 0.69 ns/op | [slower] | — | `ArrayQueue` 0.59 ns/op | — | — | — |
| `AtomicBuffer` | `drain_all` · consume iterator and free all 256 boxes | 5128.91 ns/op | [faster] | — | `ArrayQueue` 5260.94 ns/op | — | — | — |
| `AtomicBuffer` | `drain_to_vec` · collect 256 pointers, then free all boxes | 4257.42 ns/op | [faster] | — | `ArrayQueue` 7258.59 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · last handle with 256 boxed values | 4145.70 ns/op | [slower] | — | `Arc<ArrayQueue>` 4110.94 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · last handle with 8 boxed values in 4,096 slots | 459.38 ns/op | [slower] | — | `Arc<ArrayQueue>` 348.44 ns/op | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 1 | 224.77 ns/item | [faster] | — | `ArrayQueue` 236.62 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 1 (p99) | 25.30 µs/burst | [faster] | — | `ArrayQueue` 25.40 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 1 | 1.88 retries/item | — | — | `ArrayQueue` 1.02 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 1 | 1.73 retries/item | — | — | `ArrayQueue` 1.08 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 2 | 115.26 ns/item | [faster] | — | `ArrayQueue` 164.75 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 2 (p99) | 17.30 µs/burst | [faster] | — | `ArrayQueue` 19.90 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 2 | 0.71 retries/item | — | — | `ArrayQueue` 0.15 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 2 | 0.70 retries/item | — | — | `ArrayQueue` 0.37 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 32 | 31.57 ns/item | [faster] | — | `ArrayQueue` 66.68 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 32 (p99) | 5.50 µs/burst | [faster] | — | `ArrayQueue` 10.90 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 32 | 0.01 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 32 | 0.01 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 256 | 37.79 ns/item | [faster] | — | `ArrayQueue` 66.82 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 256 (p99) | 18.60 µs/burst | [faster] | — | `ArrayQueue` 37.60 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 256 | 0.07 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 256 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 4096 | 33.37 ns/item | [slower] | — | `ArrayQueue` 21.14 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 4096 (p99) | 6.60 µs/burst | [faster] | — | `ArrayQueue` 41.20 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 4096 | 0.03 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 1 | 201.28 ns/item | [faster] | — | `ArrayQueue` 225.05 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 1 (p99) | 50.90 µs/burst | [faster] | — | `ArrayQueue` 95.20 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 1 | 1.89 retries/item | — | — | `ArrayQueue` 1.06 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 1 | 1.71 retries/item | — | — | `ArrayQueue` 1.06 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 2 | 122.76 ns/item | [faster] | — | `ArrayQueue` 167.53 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 2 (p99) | 37.50 µs/burst | [faster] | — | `ArrayQueue` 59.90 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 2 | 0.55 retries/item | — | — | `ArrayQueue` 0.14 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 2 | 0.58 retries/item | — | — | `ArrayQueue` 0.15 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 32 | 56.23 ns/item | [faster] | — | `ArrayQueue` 78.27 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 32 (p99) | 33.40 µs/burst | [faster] | — | `ArrayQueue` 41.10 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 32 | 0.05 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 32 | 0.05 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 256 | 52.47 ns/item | [faster] | — | `ArrayQueue` 57.31 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 256 (p99) | 34.30 µs/burst | [faster] | — | `ArrayQueue` 60.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 256 | 0.02 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 256 | 0.07 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 4096 | 43.55 ns/item | [slower] | — | `ArrayQueue` 25.09 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 4096 (p99) | 33.20 µs/burst | [faster] | — | `ArrayQueue` 70.80 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 4096 | 0.08 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 1 | 202.57 ns/item | [faster] | — | `ArrayQueue` 235.78 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 1 (p99) | 95.50 µs/burst | [faster] | — | `ArrayQueue` 152.60 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 1 | 2.39 retries/item | — | — | `ArrayQueue` 1.20 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 1 | 2.22 retries/item | — | — | `ArrayQueue` 1.16 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 2 | 132.76 ns/item | [faster] | — | `ArrayQueue` 167.99 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 2 (p99) | 100.30 µs/burst | [faster] | — | `ArrayQueue` 144.10 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 2 | 0.44 retries/item | — | — | `ArrayQueue` 0.14 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 2 | 0.44 retries/item | — | — | `ArrayQueue` 0.17 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 32 | 93.75 ns/item | [slower] | — | `ArrayQueue` 80.58 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 32 (p99) | 88.90 µs/burst | [slower] | — | `ArrayQueue` 70.60 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 32 | 0.06 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 32 | 0.19 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 256 | 76.25 ns/item | [faster] | — | `ArrayQueue` 87.33 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 256 (p99) | 110.90 µs/burst | [faster] | — | `ArrayQueue` 116.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 256 | 0.05 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 256 | 0.17 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 4096 | 59.23 ns/item | [slower] | — | `ArrayQueue` 33.98 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 4096 (p99) | 89.60 µs/burst | [faster] | — | `ArrayQueue` 139.30 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 4096 | 0.11 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4 threads, Box round trip, 256-slot capacity | 168.88 ns/pair | [slower] | — | `ArrayQueue` 110.54 ns/pair | — | — | — |
| `AtomicCell` | `new` · usize, construct and drop a cloneable handle | 43.81 ns/op | [faster] | `Arc<Mutex>` 49.12 ns/op | `Arc<Crossbeam AtomicCell>` 50.71 ns/op | — | — | — |
| `AtomicCell` | `get` · usize | 11.75 ns/op | [faster] | `Mutex` 13.68 ns/op | — | — | — | — |
| `AtomicCell` | `get_mut` · usize | 10.32 ns/op | [faster] | `Mutex` 13.56 ns/op | — | — | — | — |
| `AtomicCell` | `into_inner` · usize, sole owner | 13.67 ns/op | [faster] | `Arc<Mutex>` 31.25 ns/op | `Arc<Crossbeam AtomicCell>` 22.27 ns/op | — | — | — |
| `AtomicCell` | `swap` · usize | 6.68 ns/op | [slower] | — | `AtomicCell` 6.44 ns/op | — | — | — |
| `AtomicCell` | `store` · usize | 6.37 ns/op | [slower] | — | `AtomicCell` 0.31 ns/op | — | — | — |
| `AtomicCell` | `compare_exchange` · usize | 6.32 ns/op | [faster] | — | `AtomicCell` 6.55 ns/op | — | — | — |
| `AtomicCell` | `compare_exchange` · usize, mismatch and drop returned guard | 10.51 ns/op | [faster] | `Mutex` 11.20 ns/op | — | — | — | — |
| `AtomicCell` | `Clone::clone` · clone and drop nonfinal handle | 9.57 ns/op | — | `Arc<Mutex>` 9.57 ns/op | — | — | — | — |
| `AtomicCell` | `Drop::drop` · last handle, usize | 17.97 ns/op | [faster] | `Arc<Mutex>` 32.42 ns/op | — | — | — | — |
| `AtomicCell` | `swap` · 4 writers, one shared usize | 9.03 ns/op | [faster] | `Mutex` 45.88 ns/op | `AtomicCell` 19.92 ns/op | — | — | — |
| `AtomicHashMap` | `new` · empty cloneable map with 64 shards, construct and drop | 46.09 ns/op | [faster] | — | — | `Arc<DashMap>` 175.00 ns/op | — | — |
| `AtomicHashMap` | `with_capacity + insert` · construct with a 256-entry hint, insert 256 pairs, and drop | 2930.86 ns/op | [faster] | `Arc<std RwLock<HashMap>>` 5070.31 ns/op | — | `Arc<DashMap>` 10162.50 ns/op | — | — |
| `AtomicHashMap` | `with_shard_amount` · 16 shards, construct and drop | 54.30 ns/op | [faster] | — | — | `Arc<DashMap>` 121.88 ns/op | — | — |
| `AtomicHashMap` | `insert` · replace existing value | 10.07 ns/op | [faster] | `RwLock<HashMap>` 21.26 ns/op | — | `(64 shards)` 22.14 ns/op | — | — |
| `AtomicHashMap` | `get` · guarded copy for an existing key | 15.59 ns/op | [faster] | `RwLock<HashMap>` 22.46 ns/op | — | `(64 shards)` 20.91 ns/op | — | — |
| `AtomicHashMap` | `get_mut` · guarded write for an existing key | 12.28 ns/op | [faster] | `RwLock<HashMap>` 19.24 ns/op | — | `(64 shards)` 20.42 ns/op | — | — |
| `AtomicHashMap` | `contains_key` · existing key | 6.92 ns/op | [faster] | `RwLock<HashMap>` 22.46 ns/op | — | `(64 shards)` 20.94 ns/op | — | — |
| `AtomicHashMap` | `len` · 256 entries | 0.52 ns/op | [faster] | `RwLock<HashMap>` 11.76 ns/op | — | `(64 shards)` 540.76 ns/op | — | — |
| `AtomicHashMap` | `is_empty` · 256 entries | 0.57 ns/op | [faster] | `RwLock<HashMap>` 12.82 ns/op | — | `(64 shards)` 584.60 ns/op | — | — |
| `AtomicHashMap` | `capacity` · query the configured bucket capacity | 0.47 ns/op | — | — | — | — | — | — |
| `AtomicHashMap` | `remove` · remove an existing key and return value | 9.77 ns/op | [faster] | `RwLock<HashMap>` 33.98 ns/op | — | `(64 shards)` 45.70 ns/op | — | — |
| `AtomicHashMap` | `insert` · insert 256 new key/value pairs | 12.50 ns/op | [faster] | `RwLock<HashMap>` 51.17 ns/op | — | `(64 shards)` 49.22 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear 256 key/value pairs | 8.59 ns/op | [faster] | `RwLock<HashMap>` 24.61 ns/op | — | `(64 shards)` 2658.98 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair | 7.81 ns/op | [faster] | `RwLock<HashMap>` 12.89 ns/op | — | `(64 shards)` 766.80 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair, 4,096-entry capacity hint | 84.38 ns/op | [faster] | `RwLock<HashMap>` 142.19 ns/op | — | `(64 shards)` 673.44 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair, 65,536-entry capacity hint | 125.00 ns/op | [faster] | `RwLock<HashMap>` 3500.00 ns/op | — | `(64 shards)` 775.00 ns/op | — | — |
| `AtomicHashMap` | `clear + insert` · clear and refill 256 key/value pairs | 2254.69 ns/op | [faster] | `RwLock<HashMap>` 3915.63 ns/op | — | `(64 shards)` 7245.31 ns/op | — | — |
| `AtomicHashMap` | `as_vec` · collect 256 key/value pairs (order unspecified) | 104.30 ns/op | [faster] | `RwLock<HashMap>` 319.92 ns/op | — | `(64 shards)` 6984.38 ns/op | — | — |
| `AtomicHashMap` | `hasher` · hash a key with the same builder under a read guard | 15.78 ns/op | [faster] | `RwLock<HashMap>` 19.35 ns/op | — | — | — | — |
| `AtomicHashMap` | `Drop::drop` · last handle with 256 entries | 64.06 ns/op | [faster] | — | — | `Arc<DashMap>` 1473.83 ns/op | — | — |
| `AtomicHashMap` | `Drop::drop` · last handle with one entry, 4,096-entry capacity hint | 217.19 ns/op | [faster] | — | — | `Arc<DashMap>` 2987.50 ns/op | — | — |
| `AtomicHashMap` | `get` · miss in a reserved map with 16 keys and a 4,096-entry capacity hint | 15.05 ns/op | [faster] | `RwLock<HashMap>` 20.96 ns/op | — | `(64 shards)` 17.81 ns/op | — | — |
| `AtomicHashMap` | `get + insert` · 4 threads, 50% lookup and 50% replace, 256 keys | 20.83 ns/op | [faster] | `RwLock<HashMap>` 90.11 ns/op | — | `(64 shards)` 21.49 ns/op | — | — |
| `AtomicVec` | `new` · construct and drop a cloneable empty FIFO | 36.33 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 40.62 ns/op | `Arc<Crossbeam SegQueue>` 45.70 ns/op | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 256 elements, construct and drop | 292.19 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 2,048 elements, construct and drop | 287.89 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 2,048 16 KiB elements, construct and drop | 426559.38 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `with_capacity + push_batch` · reserve and fill 256 16 KiB elements, then drop | 209881.25 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 893543.75 ns/op | — | — | — | — |
| `AtomicVec` | `init_with` · initialize 256 usize values and drop | 175.78 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 207.42 ns/op | — | — | — | — |
| `AtomicVec` | `push` · append a new value after 30 queued values | 8.20 ns/op | [faster] | `Mutex<VecDeque>` 83.20 ns/op | `SegQueue` 44.53 ns/op | — | — | — |
| `AtomicVec` | `push_batch` · append 64 individually published values to an empty FIFO | 737.50 ns/op | [faster] | `Mutex<VecDeque>` 1033.98 ns/op | — | — | — | — |
| `AtomicVec` | `pop` · empty FIFO | 0.81 ns/op | [faster] | `Mutex<VecDeque>` 13.01 ns/op | `SegQueue` 7.32 ns/op | — | — | — |
| `AtomicVec` | `pop` · remove oldest value from a prefilled FIFO | 7.03 ns/op | [faster] | `Mutex<VecDeque>` 11.33 ns/op | `SegQueue` 19.92 ns/op | — | — | — |
| `AtomicVec` | `pop + push` · rotate a FIFO with 8 queued values | 14.90 ns/pair | [faster] | `Mutex<VecDeque>` 21.75 ns/pair | `SegQueue` 30.24 ns/pair | — | — | — |
| `AtomicVec` | `pop_batch` · return 8 oldest values in a Vec | 45.31 ns/op | [faster] | `Mutex<VecDeque>` 58.59 ns/op | — | — | — | — |
| `AtomicVec` | `pop_batch` · return 64 oldest values in a Vec | 60.94 ns/op | [faster] | `Mutex<VecDeque>` 135.16 ns/op | — | — | — | — |
| `AtomicVec` | `pop_batch` · request 512 values from a FIFO with 256 values | 32.03 ns/op | [faster] | `Mutex<VecDeque>` 376.17 ns/op | — | — | — | — |
| `AtomicVec` | `as_vec` · consume all 256 queued values into a Vec | 46.09 ns/op | [faster] | `Mutex<VecDeque>` 380.08 ns/op | — | — | — | — |
| `AtomicVec` | `drain` · consume all 4,096 queued values into a Vec | 131.25 ns/op | [faster] | `Mutex<VecDeque>` 6250.00 ns/op | `SegQueue` 65393.75 ns/op | — | — | — |
| `AtomicVec` | `reset_with` · replace 256 values with new values | 168.75 ns/op | [slower] | `Mutex<VecDeque>` 150.39 ns/op | — | — | — | — |
| `AtomicVec` | `len` · 256 elements | 0.60 ns/op | [faster] | `Mutex<VecDeque>` 11.14 ns/op | — | — | — | — |
| `AtomicVec` | `capacity` · 256 elements, block-based capacity | 2.12 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `get` · copy a value by index | 6.35 ns/op | [faster] | `Mutex<VecDeque>` 10.85 ns/op | — | — | — | — |
| `AtomicVec` | `swap` · exchange first and last positions | 8.99 ns/op | [faster] | `Mutex<VecDeque>` 12.37 ns/op | — | — | — | — |
| `AtomicVec` | `remove` · remove middle element | 23.83 ns/op | [faster] | `Mutex<VecDeque>` 25.78 ns/op | — | — | — | — |
| `AtomicVec` | `reverse` · reverse all 256 elements | 35.16 ns/op | [faster] | `Mutex<VecDeque>` 37.50 ns/op | — | — | — | — |
| `AtomicVec` | `index_of` · search for an element | 46.15 ns/op | [faster] | `Mutex<VecDeque>` 52.86 ns/op | — | — | — | — |
| `AtomicVec` | `find` · search and copy an element | 66.08 ns/op | [faster] | `Mutex<VecDeque>` 67.56 ns/op | — | — | — | — |
| `AtomicVec` | `for_each` · read all 256 elements | 49.22 ns/op | [faster] | `Mutex<VecDeque>` 85.16 ns/op | — | — | — | — |
| `AtomicVec` | `fold` · sum all 256 elements | 41.41 ns/op | [faster] | `Mutex<VecDeque>` 42.97 ns/op | — | — | — | — |
| `AtomicVec` | `pop` · consume from one warm prefilled FIFO | 6.64 ns/op | [faster] | `Mutex<VecDeque>` 14.84 ns/op | `SegQueue` 14.06 ns/op | — | — | — |
| `AtomicVec` | `pop_batch` · empty FIFO, request 4,096 values | 1.56 ns/op | [faster] | `Mutex<VecDeque>` 15.62 ns/op | — | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 8 B payload | 14.84 ns/pair | [faster] | `Mutex<VecDeque>` 21.48 ns/pair | `SegQueue` 27.41 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 8 B payload (p99) | 0.03 µs/pair | [faster] | `Mutex<VecDeque>` 0.04 µs/pair | `SegQueue` 0.09 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 4096 B payload | 214.65 ns/pair | [faster] | `Mutex<VecDeque>` 215.43 ns/pair | `SegQueue` 333.40 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 4096 B payload (p99) | 4.52 µs/pair | [slower] | `Mutex<VecDeque>` 4.12 µs/pair | `SegQueue` 13.45 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 2 workers, 8 B payload | 13.07 ns/pair | [faster] | `Mutex<VecDeque>` 132.31 ns/pair | `SegQueue` 32.30 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 2 workers, 8 B payload (p99) | 0.04 µs/pair | [faster] | `Mutex<VecDeque>` 3.78 µs/pair | `SegQueue` 0.12 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 8 B payload | 23.68 ns/pair | [faster] | `Mutex<VecDeque>` 256.31 ns/pair | `SegQueue` 50.57 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 8 B payload (p99) | 0.19 µs/pair | [faster] | `Mutex<VecDeque>` 18.98 µs/pair | `SegQueue` 0.25 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 4096 B payload | 314.99 ns/pair | [faster] | `Mutex<VecDeque>` 849.76 ns/pair | `SegQueue` 569.29 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 4096 B payload (p99) | 9.52 µs/pair | [faster] | `Mutex<VecDeque>` 18.32 µs/pair | `SegQueue` 22.29 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 8 workers, 8 B payload | 21.74 ns/pair | [faster] | `Mutex<VecDeque>` 210.45 ns/pair | `SegQueue` 41.02 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 8 workers, 8 B payload (p99) | 0.21 µs/pair | [faster] | `Mutex<VecDeque>` 40.53 µs/pair | `SegQueue` 0.23 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 8 B payload | 27.07 ns/pair | [faster] | `Mutex<VecDeque>` 190.53 ns/pair | `SegQueue` 53.31 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 8 B payload (p99) | 0.28 µs/pair | [faster] | `Mutex<VecDeque>` 61.13 µs/pair | `SegQueue` 0.29 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 4096 B payload | 316.33 ns/pair | [faster] | `Mutex<VecDeque>` 1017.19 ns/pair | `SegQueue` 715.43 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 4096 B payload (p99) | 22.57 µs/pair | [faster] | `Mutex<VecDeque>` 95.59 µs/pair | `SegQueue` 31.41 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 8 B payload | 35.56 ns/pair | [faster] | `Mutex<VecDeque>` 189.10 ns/pair | `SegQueue` 56.64 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 8 B payload (p99) | 0.35 µs/pair | [faster] | `Mutex<VecDeque>` 70.36 µs/pair | `SegQueue` 0.38 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 4096 B payload | 308.36 ns/pair | [faster] | `Mutex<VecDeque>` 993.49 ns/pair | `SegQueue` 670.95 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 4096 B payload (p99) | 27.24 µs/pair | [faster] | `Mutex<VecDeque>` 120.92 µs/pair | `SegQueue` 103.49 µs/pair | — | — | — |
| `AtomicVec` | `FromIterator::from_iter` · collect 256 values and drop | 116.02 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 151.95 ns/op | — | — | — | — |
| `AtomicVec` | `FromIterator::from_iter` · collect 256 filtered values with unknown length and drop | 619.92 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 665.62 ns/op | — | — | — | — |
| `AtomicVec` | `Drop::drop` · last handle with 256 queued values | 33.20 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 35.55 ns/op | — | — | — | — |
| `AtomicVec` | `push` · 1 writer, 1.2M appends from empty | 8.54 ns/push | [faster] | `Mutex<Vec>` 14.80 ns/push | `SegQueue` 13.69 ns/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M appends from empty | 13.13 ns/push | [faster] | `Mutex<Vec>` 95.99 ns/push | `SegQueue` 15.53 ns/push | — | — | — |
| `AtomicVec` | `push` · 12 writers, 1.2M appends from empty | 16.45 ns/push | [faster] | `Mutex<Vec>` 97.81 ns/push | `SegQueue` 23.12 ns/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M byte appends from empty | 13.16 ns/push | [faster] | `Mutex<Vec>` 93.77 ns/push | `SegQueue` 14.58 ns/push | — | — | — |
| `AtomicVec` | `push + pop` · 4 threads, shared FIFO round trip | 16.92 ns/pair | [faster] | `Mutex<VecDeque>` 110.54 ns/pair | `SegQueue` 38.30 ns/pair | — | — | — |
| `AtomicVec` | `pop_batch` · 4 consumers, remove batches of 64 values from a prefilled FIFO | 136.23 ns/batch | [faster] | `Mutex<VecDeque>` 348.83 ns/batch | — | — | — | — |
| `AtomicVec` | `push` · 1 writer, 1.2M appends from empty (p99) | 0.03 µs/push | [faster] | `Mutex<Vec>` 0.04 µs/push | `SegQueue` 0.09 µs/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M appends from empty (p99) | 0.05 µs/push | [faster] | `Mutex<Vec>` 8.64 µs/push | `SegQueue` 0.10 µs/push | — | — | — |
| `AtomicVec` | `push` · 12 writers, 1.2M appends from empty (p99) | 0.10 µs/push | [faster] | `Mutex<Vec>` 34.97 µs/push | `SegQueue` 0.17 µs/push | — | — | — |
| `Barrier` | `new` / `Default::default` · default one-shot barrier, construct and drop | 45.32 ns/op | — | — | — | — | — | — |
| `Barrier` | `with_capacity` · four participants per phase, construct and drop | 44.94 ns/op | [slower] | `Arc<std Barrier>` 44.86 ns/op | — | — | — | — |
| `Barrier` | `wait` · one participant, repeated phases | 6.94 ns/op | [faster] | `Barrier` 24.77 ns/op | — | — | — | — |
| `Barrier` | `release` · advance a phase with no waiters | 9.53 ns/op | — | — | — | — | — | — |
| `Barrier` | `wait` · 2 participants, 4,000 phases | 32.50 ns/phase | [faster] | `Barrier` 96.65 ns/phase | — | — | — | — |
| `Barrier` | `wait` · 4 participants, 4,000 phases | 205.10 ns/phase | [faster] | `Barrier` 782.70 ns/phase | — | — | — | — |
| `Barrier` | `wait` · 8 participants, 4,000 phases | 707.23 ns/phase | [faster] | `Barrier` 8372.12 ns/phase | — | — | — | — |
| `Mpmc` | `new` · unbounded channel, construct and drop | 41.02 ns/op | [faster] | — | `channel` 82.81 ns/op | — | — | — |
| `Mpmc` | `bounded` · 256-slot channel, construct and drop | 41.41 ns/op | [faster] | — | `channel` 188.28 ns/op | — | — | — |
| `Mpmc` | `bounded` · one-slot channel, construct and drop | 41.80 ns/op | [faster] | — | `channel` 145.31 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · unbounded channel, first value | 26.17 ns/op | [faster] | — | `channel` 78.52 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · one-slot channel, first value | 16.41 ns/op | [faster] | — | `channel` 19.53 ns/op | — | — | — |
| `Mpmc` | `send` · unbounded channel, 100,000 successful sends | 10.59 ns/op | [faster] | — | `try_send` 17.67 ns/op | — | — | — |
| `Mpmc` | `send` · bounded channel full, return unsent value | 2.70 ns/op | [faster] | — | `try_send` 7.41 ns/op | — | — | — |
| `Mpmc` | `try_recv` · queued value | 13.28 ns/op | [faster] | — | `channel` 22.66 ns/op | — | — | — |
| `Mpmc` | `try_recv` · empty open channel | 2.44 ns/op | [faster] | — | `channel` 9.51 ns/op | — | — | — |
| `Mpmc` | `try_recv` · empty after close and drain | 2.51 ns/op | [faster] | — | `channel` 11.17 ns/op | — | — | — |
| `Mpmc` | `recv` · queued value, no blocking | 14.84 ns/op | [faster] | — | `channel` 24.22 ns/op | — | — | — |
| `Mpmc` | `close` · close empty channel without waiters | 13.28 ns/op | — | — | — | — | — | — |
| `Mpmc` | `close` · close a previously used, drained unbounded channel without waiters | 13.28 ns/op | — | — | — | — | — | — |
| `Mpmc` | `Clone::clone` · clone and drop a live bidirectional handle | 10.84 ns/op | [faster] | — | `sender + receiver` 22.45 ns/op | — | — | — |
| `Mpmc` | `Drop::drop` · last handle to an empty unbounded channel | 23.83 ns/op | [faster] | — | `sender + receiver` 67.58 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · unbounded channel, first 4 KiB message | 381.25 ns/op | [faster] | — | `channel` 3737.50 ns/op | — | — | — |
| `Mpmc` | `send + recv` · one producer and one consumer, unbounded | 12.78 ns/message | [faster] | — | `channel` 23.29 ns/message | — | — | — |
| `Mpmc` | `send + recv` · one producer and one consumer, one-slot channel | 55.22 ns/message | [faster] | — | `channel` 64.84 ns/message | — | — | — |
| `Mpmc` | `send + recv` · two producers and two consumers, unbounded | 14.19 ns/message | [faster] | — | `channel` 25.71 ns/message | — | — | — |
| `RwLock` | `new` · usize, construct and drop | 36.70 ns/op | [faster] | `Arc<std RwLock>` 41.80 ns/op | — | — | `Arc<parking_lot RwLock>` 41.74 ns/op | — |
| `RwLock` | `lock_exclusive` · uncontended write | 10.46 ns/op | [faster] | `RwLock` 13.27 ns/op | — | — | `RwLock` 11.79 ns/op | — |
| `RwLock` | `try_lock` · successful write acquisition | 9.41 ns/op | [faster] | `RwLock` 14.10 ns/op | — | — | `RwLock` 12.51 ns/op | — |
| `RwLock` | `lock_shared` · uncontended read | 9.36 ns/op | [faster] | `RwLock` 12.81 ns/op | — | — | `RwLock` 13.44 ns/op | — |
| `RwLock` | `try_lock_shared` · successful read acquisition | 9.58 ns/op | [faster] | `RwLock` 12.89 ns/op | — | — | `RwLock` 13.78 ns/op | — |
| `RwLock` | `Drop::drop` · last handle, usize | 15.62 ns/op | [faster] | `Arc<std RwLock>` 20.31 ns/op | — | — | — | — |
| `RwLock` | `lock_shared + lock_exclusive` · 3 readers and 1 writer, shared usize | 38.93 ns/op | [faster] | `RwLock` 75.40 ns/op | — | — | `RwLock` 61.90 ns/op | — |
| `RwLock` | `lock_shared` · 4 readers, one shared usize | 44.27 ns/op | [faster] | `RwLock` 60.85 ns/op | — | — | `RwLock` 56.33 ns/op | — |
| `SCondVar` | `new` · construct and drop | 0.24 ns/op | — | `Condvar` 0.24 ns/op | — | — | `Condvar` 0.24 ns/op | — |
| `SCondVar` | `wait_until` · predicate already true | 23.60 ns/op | — | — | — | — | — | — |
| `SCondVar` | `wait_for_waiters` · zero timeout, no waiters | 48.39 ns/op | — | — | — | — | — | — |
| `SCondVar` | `notify_one` · no waiters | 0.30 ns/op | [faster] | `Condvar` 10.29 ns/op | — | — | `Condvar` 0.33 ns/op | — |
| `SpinCell` | `new` · usize, construct and drop | 0.68 ns/op | [slower] | — | — | — | — | `RwLock` 0.46 ns/op |
| `SpinCell` | `unlock_exclusive` · release preacquired writer | 0.39 ns/op | [faster] | — | — | — | — | `RwLock` 4.69 ns/op |
| `SpinCell` | `unlock_shared` · release preacquired reader | 4.69 ns/op | — | — | — | — | — | `RwLock` 4.69 ns/op |
| `SpinCell` | `unlock_all_shared` · release four preacquired readers | 4.69 ns/op | [faster] | — | — | — | — | `RwLock` 19.14 ns/op |
| `SpinCell` | `lock_shared + lock_exclusive` · 3 readers and 1 writer, shared usize | 27.28 ns/op | [faster] | — | — | — | — | `RwLock` 57.36 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 1 cells, 8 B payload | 15.54 ns/op | [slower] | `RwLock` 16.04 ns/op | — | — | `RwLock` 17.89 ns/op | `RwLock` 11.89 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, writes only, 1 cells, 8 B payload | 8.50 ns/op | [faster] | `RwLock` 14.68 ns/op | — | — | `RwLock` 12.85 ns/op | `RwLock` 13.03 ns/op |
| `SpinCell` | `read/write matrix` · 2 workers, reads only, 1 cells, 8 B payload | 30.99 ns/op | [faster] | `RwLock` 48.76 ns/op | — | — | `RwLock` 48.30 ns/op | `RwLock` 38.07 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, reads only, 1 cells, 8 B payload | 39.87 ns/op | [slower] | `RwLock` 56.69 ns/op | — | — | `RwLock` 55.56 ns/op | `RwLock` 38.17 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, reads only, 1 cells, 8 B payload | 47.11 ns/op | [slower] | `RwLock` 60.99 ns/op | — | — | `RwLock` 68.53 ns/op | `RwLock` 37.33 ns/op |
| `SpinCell` | `read/write matrix` · 16 workers, reads only, 1 cells, 8 B payload | 52.26 ns/op | [slower] | `RwLock` 71.44 ns/op | — | — | `RwLock` 74.92 ns/op | `RwLock` 35.92 ns/op |
| `SpinCell` | `read/write matrix` · 2 workers, 1 write per 8 operations, 1 cells, 8 B payload | 18.95 ns/op | [faster] | `RwLock` 61.94 ns/op | — | — | `RwLock` 31.81 ns/op | `RwLock` 34.04 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 1 cells, 8 B payload | 28.76 ns/op | [faster] | `RwLock` 103.77 ns/op | — | — | `RwLock` 77.72 ns/op | `RwLock` 82.96 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, 1 write per 2 operations, 1 cells, 8 B payload | 15.33 ns/op | [faster] | `RwLock` 154.29 ns/op | — | — | `RwLock` 262.58 ns/op | `RwLock` 223.17 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, writes only, 1 cells, 8 B payload | 14.13 ns/op | [faster] | `RwLock` 117.09 ns/op | — | — | `RwLock` 423.71 ns/op | `RwLock` 216.53 ns/op |
| `SpinCell` | `read/write matrix` · 32 workers, 1 write per 8 operations, 1 cells, 8 B payload | 67.98 ns/op | [faster] | `RwLock` 126.66 ns/op | — | — | `RwLock` 158.46 ns/op | `RwLock` 628.14 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 4096 cells, 8 B payload | 17.09 ns/op | [slower] | `RwLock` 16.98 ns/op | — | — | `RwLock` 18.65 ns/op | `RwLock` 15.39 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 4096 cells, 8 B payload | 8.38 ns/op | [faster] | `RwLock` 10.19 ns/op | — | — | `RwLock` 8.97 ns/op | `RwLock` 10.75 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 1 cells, 4096 B payload | 70.80 ns/op | [faster] | `RwLock` 80.24 ns/op | — | — | `RwLock` 89.77 ns/op | `RwLock` 90.90 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, reads only, 1 cells, 4096 B payload | 63.21 ns/op | [slower] | `RwLock` 84.94 ns/op | — | — | `RwLock` 85.57 ns/op | `RwLock` 63.17 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 1 cells, 4096 B payload | 92.16 ns/op | [faster] | `RwLock` 196.31 ns/op | — | — | `RwLock` 183.89 ns/op | `RwLock` 148.99 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, 1 write per 2 operations, 1 cells, 4096 B payload | 128.42 ns/op | [faster] | `RwLock` 312.51 ns/op | — | — | `RwLock` 558.66 ns/op | `RwLock` 416.89 ns/op |
| `WatchGuardMut` | `downcast` · acquire, downcast Box&lt;dyn Any> to usize, release | 11.76 ns/op | — | — | — | — | — | — |
| `WatchGuardMut` | `downcast only` · matching payload in a preacquired writer | 7.81 ns/op | — | — | — | — | — | — |
| `WatchGuardMut` | `downcast only` · mismatched payload in a preacquired writer | 7.42 ns/op | — | — | — | — | — | — |
| `WatchGuardMut` | `release only` · 256 preacquired RwLock writers, guard buffer retained | 5.47 ns/op | — | `RwLock` 5.47 ns/op | — | — | `RwLock` 5.47 ns/op | — |
| `WatchGuardMut` | `release only` · 256 preacquired AtomicCell writers, guard buffer retained | 5.47 ns/op | [slower] | `Mutex` 5.08 ns/op | — | — | `Mutex` 5.86 ns/op | — |
| `WatchGuardMut` | `release only` · 4096 preacquired RwLock writers, guard buffer retained | 5.81 ns/op | [faster] | `RwLock` 6.03 ns/op | — | — | `RwLock` 5.96 ns/op | — |
| `WatchGuardMut` | `release only` · 4096 preacquired AtomicCell writers, guard buffer retained | 5.93 ns/op | [slower] | `Mutex` 5.71 ns/op | — | — | `Mutex` 6.81 ns/op | — |
| `WatchGuardMut` | `RwLock handoff` · 4 workers, contended write handoff on one lock (p99) | 0.05 µs/op | [faster] | `RwLock` 7.72 µs/op | — | — | `RwLock` 9.71 µs/op | — |
| `WatchGuardMut` | `AtomicCell handoff` · 4 workers, contended write handoff on one lock (p99) | 0.15 µs/op | [faster] | `Mutex` 10.30 µs/op | — | — | `Mutex` 10.63 µs/op | — |
| `WatchGuardMut` | `RwLock handoff` · 32 workers, contended write handoff on one lock (p99) | 0.08 µs/op | [faster] | `RwLock` 35.34 µs/op | — | — | `RwLock` 61.96 µs/op | — |
| `WatchGuardMut` | `AtomicCell handoff` · 32 workers, contended write handoff on one lock (p99) | 1.18 µs/op | [faster] | `Mutex` 43.42 µs/op | — | — | `Mutex` 67.29 µs/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 1 shared lock, 8 B payload | 13.05 ns/op | [faster] | `RwLock` 14.20 ns/op | — | — | `RwLock` 13.61 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 1 shared lock, 8 B payload | 16.69 ns/op | [slower] | `Mutex` 17.04 ns/op | — | — | `Mutex` 16.43 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 4096 disjoint locks, 8 B payload | 17.36 ns/op | [faster] | `RwLock` 17.62 ns/op | — | — | `RwLock` 17.90 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 4096 disjoint locks, 8 B payload | 13.97 ns/op | [faster] | `Mutex` 15.87 ns/op | — | — | `Mutex` 14.22 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, writes only, 1 shared lock, 8 B payload | 17.04 ns/op | [faster] | `RwLock` 92.31 ns/op | — | — | `RwLock` 66.87 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, writes only, 1 shared lock, 8 B payload | 16.82 ns/op | [faster] | `Mutex` 63.66 ns/op | — | — | `Mutex` 51.01 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 1 shared lock, 8 B payload | 22.32 ns/op | [faster] | `RwLock` 114.18 ns/op | — | — | `RwLock` 81.69 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 1 shared lock, 8 B payload | 17.78 ns/op | [faster] | `Mutex` 87.21 ns/op | — | — | `Mutex` 73.10 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 6.07 ns/op | [slower] | `RwLock` 6.10 ns/op | — | — | `RwLock` 5.95 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 6.29 ns/op | [faster] | `Mutex` 6.49 ns/op | — | — | `Mutex` 6.37 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, writes only, 1 shared lock, 8 B payload | 19.52 ns/op | [faster] | `RwLock` 112.59 ns/op | — | — | `RwLock` 386.54 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, writes only, 1 shared lock, 8 B payload | 22.94 ns/op | [faster] | `Mutex` 88.90 ns/op | — | — | `Mutex` 357.35 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 4.43 ns/op | [faster] | `RwLock` 4.56 ns/op | — | — | `RwLock` 5.05 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 4.33 ns/op | [faster] | `Mutex` 4.54 ns/op | — | — | `Mutex` 4.44 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, writes only, 1 shared lock, 8 B payload | 24.66 ns/op | [faster] | `RwLock` 117.25 ns/op | — | — | `RwLock` 360.81 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, writes only, 1 shared lock, 8 B payload | 28.17 ns/op | [faster] | `Mutex` 90.94 ns/op | — | — | `Mutex` 352.67 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, one write per eight operations, 1 shared lock, 8 B payload | 27.27 ns/op | [faster] | `RwLock` 126.32 ns/op | — | — | `RwLock` 181.72 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, one write per eight operations, 1 shared lock, 8 B payload | 27.97 ns/op | [faster] | `Mutex` 90.47 ns/op | — | — | `Mutex` 231.21 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 1 shared lock, 4096 B payload | 101.74 ns/op | [slower] | `RwLock` 92.18 ns/op | — | — | `RwLock` 112.41 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 1 shared lock, 4096 B payload | 111.10 ns/op | [faster] | `Mutex` 128.36 ns/op | — | — | `Mutex` 121.77 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 1 shared lock, 4096 B payload | 69.58 ns/op | [faster] | `RwLock` 170.59 ns/op | — | — | `RwLock` 166.13 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 1 shared lock, 4096 B payload | 68.06 ns/op | [faster] | `Mutex` 154.56 ns/op | — | — | `Mutex` 315.62 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, writes only, 4096 disjoint locks, 4096 B payload | 91.34 ns/op | [slower] | `RwLock` 78.81 ns/op | — | — | `RwLock` 80.33 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, writes only, 4096 disjoint locks, 4096 B payload | 85.44 ns/op | [slower] | `Mutex` 78.73 ns/op | — | — | `Mutex` 81.57 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, writes only, 1 shared lock, 4096 B payload | 108.88 ns/op | [faster] | `RwLock` 326.26 ns/op | — | — | `RwLock` 1377.13 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, writes only, 1 shared lock, 4096 B payload | 111.77 ns/op | [faster] | `Mutex` 334.53 ns/op | — | — | `Mutex` 1213.93 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, one write per eight operations, 1 shared lock, 4096 B payload | 94.84 ns/op | [faster] | `RwLock` 229.18 ns/op | — | — | `RwLock` 312.21 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, one write per eight operations, 1 shared lock, 4096 B payload | 93.14 ns/op | [faster] | `Mutex` 223.88 ns/op | — | — | `Mutex` 929.27 ns/op | — |
| `WatchGuardRef` | `downcast` · acquire, downcast Box&lt;dyn Any> to usize, release | 10.05 ns/op | — | — | — | — | — | — |
| `WatchGuardRef` | `Drop::drop` · release a preacquired AtomicCell reader, guard buffer retained | 5.47 ns/op | [slower] | `MutexGuard` 5.08 ns/op | — | — | — | — |
| `WatchGuardRef` | `Drop::drop` · release a preacquired RwLock reader, guard buffer retained | 5.47 ns/op | — | `RwLockReadGuard` 5.47 ns/op | — | — | — | — |

<!-- END BENCHMARK RESULTS -->
