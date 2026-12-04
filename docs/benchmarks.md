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
| `Atomic` | `with` · sum two words under one read lock | 15.19 ns/op | [slower] | `Mutex` 13.04 ns/op | — | — | — | — |
| `Atomic` | `load_copy` · usize | 7.54 ns/op | [slower] | `Mutex` 13.54 ns/op<br>`AtomicUsize` 0.45 ns/op | — | — | — | — |
| `Atomic` | `with_mut` · usize | 15.04 ns/op | [faster] | `Mutex` 17.00 ns/op | — | — | — | — |
| `Atomic` | `replace_with` · usize | 17.84 ns/op | [slower] | `Mutex` 17.75 ns/op | — | — | — | — |
| `Atomic` | `load` · usize | 8.50 ns/op | [slower] | `AtomicUsize` 0.51 ns/op | — | — | — | — |
| `Atomic` | `store` · usize | 8.48 ns/op | — | `AtomicUsize` 8.48 ns/op | — | — | — | — |
| `Atomic` | `swap_copy` · usize | 8.47 ns/op | [faster] | `AtomicUsize` 8.49 ns/op | — | — | — | — |
| `Atomic` | `compare_exchange` · usize, replace the expected value | 8.49 ns/op | [faster] | `AtomicUsize` 8.83 ns/op | — | — | — | — |
| `Atomic` | `compare_exchange` · usize, mismatch | 8.24 ns/op | [faster] | `AtomicUsize` 8.53 ns/op | — | — | — | — |
| `Atomic` | `fetch_update` · usize | 14.68 ns/op | [slower] | `AtomicUsize` 11.04 ns/op | — | — | — | — |
| `Atomic` | `fetch_add` · usize | 9.13 ns/op | [faster] | `AtomicUsize` 9.77 ns/op | — | — | — | — |
| `Atomic` | `fetch_sub` · usize, decrement from 100,000 | 9.39 ns/op | [faster] | `AtomicUsize` 9.86 ns/op | — | — | — | — |
| `Atomic` | `fetch_and_bits` · usize | 9.33 ns/op | [faster] | `AtomicUsize` 12.75 ns/op | — | — | — | — |
| `Atomic` | `fetch_or_bits` · usize | 9.49 ns/op | [faster] | `AtomicUsize` 12.71 ns/op | — | — | — | — |
| `Atomic` | `fetch_xor_bits` · usize | 9.45 ns/op | [faster] | `AtomicUsize` 12.83 ns/op | — | — | — | — |
| `Atomic` | `fetch_max` · usize | 9.13 ns/op | [faster] | `AtomicUsize` 12.74 ns/op | — | — | — | — |
| `Atomic` | `fetch_min` · usize, decreasing operands | 9.18 ns/op | [faster] | `AtomicUsize` 12.95 ns/op | — | — | — | — |
| `Atomic` | `fetch_and` · bool | 9.32 ns/op | [faster] | `AtomicBool` 12.39 ns/op | — | — | — | — |
| `Atomic` | `fetch_or` · bool | 9.12 ns/op | [faster] | `AtomicBool` 12.29 ns/op | — | — | — | — |
| `Atomic` | `fetch_xor` · bool | 9.18 ns/op | [faster] | `AtomicBool` 12.30 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · bool | 9.05 ns/op | [faster] | `AtomicBool` 10.85 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · i32 | 9.33 ns/op | [faster] | `AtomicI32` 13.04 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · usize | 9.20 ns/op | [faster] | `AtomicUsize` 12.81 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · u128 | 9.23 ns/op | [faster] | `Mutex` 19.02 ns/op | — | — | — | — |
| `Atomic` | `push_str` · String, initially 16 bytes | 10.25 ns/op | [faster] | `Mutex` 19.10 ns/op | — | — | — | — |
| `Atomic` | `push` · Vec&lt;usize>, initially 8 elements | 11.60 ns/op | [faster] | `Mutex` 18.70 ns/op | — | — | — | — |
| `Atomic` | `pop` · Vec&lt;usize>, initially 8 elements | 9.38 ns/op | [faster] | `Mutex` 16.41 ns/op | — | — | — | — |
| `Atomic` | `clear` · Vec&lt;usize>, initially 8 elements | 9.77 ns/op | [faster] | `Mutex` 16.02 ns/op | — | — | — | — |
| `Atomic` | `extend` · Vec&lt;usize>, initially 8 elements | 47.85 ns/op | [faster] | `Mutex` 51.20 ns/op | — | — | — | — |
| `Atomic` | `len` · Vec&lt;usize>, initially 8 elements | 8.85 ns/op | [faster] | `Mutex` 16.71 ns/op | — | — | — | — |
| `Atomic` | `take` · Option&lt;usize>, initially Some(1) | 9.77 ns/op | [faster] | `Mutex` 16.02 ns/op | — | — | — | — |
| `Atomic` | `replace` · Option&lt;usize>, initially Some(1) | 9.49 ns/op | [faster] | `Mutex` 15.18 ns/op | — | — | — | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 8 B | 15.49 ns/op | [slower] | `Mutex` 14.07 ns/op | — | — | `Mutex` 12.70 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 8 B (p99) | 0.04 µs/op | — | `Mutex` 0.04 µs/op | — | — | `Mutex` 0.05 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, shared, 8 B | 8.36 ns/op | [faster] | `Mutex` 15.82 ns/op | — | — | `Mutex` 13.60 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, shared, 8 B (p99) | 0.04 µs/op | — | `Mutex` 0.04 µs/op | — | — | `Mutex` 0.05 µs/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 8 B | 19.86 ns/op | [slower] | — | — | — | `ReentrantMutex` 15.35 ns/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 8 B (p99) | 0.04 µs/op | — | — | — | — | `ReentrantMutex` 0.04 µs/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 4096 B | 19.71 ns/op | [slower] | — | — | — | `ReentrantMutex` 17.65 ns/op | — |
| `Atomic` | `nested read` · matrix, 1 workers, shared, 4096 B (p99) | 0.04 µs/op | — | — | — | — | `ReentrantMutex` 0.04 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 4096 B | 21.96 ns/op | [slower] | `Mutex` 18.06 ns/op | — | — | `Mutex` 18.89 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 1 workers, shared, 4096 B (p99) | 0.05 µs/op | [slower] | `Mutex` 0.04 µs/op | — | — | `Mutex` 0.04 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, disjoint, 64 B | 10.96 ns/op | [faster] | `Mutex` 21.79 ns/op | — | — | `Mutex` 18.19 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 1 workers, disjoint, 64 B (p99) | 0.08 µs/op | — | `Mutex` 0.08 µs/op | — | — | `Mutex` 0.08 µs/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 16 B | 50.04 ns/op | [faster] | `Mutex` 64.98 ns/op | — | — | `Mutex` 50.49 ns/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 16 B (p99) | 0.10 µs/op | — | `Mutex` 0.10 µs/op | — | — | `Mutex` 0.10 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 16 B | 16.97 ns/op | [faster] | `Mutex` 30.18 ns/op | — | — | `Mutex` 28.39 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 16 B (p99) | 0.04 µs/op | [faster] | `Mutex` 0.06 µs/op | — | — | `Mutex` 0.06 µs/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 4096 B | 103.31 ns/op | [slower] | `Mutex` 110.20 ns/op | — | — | `Mutex` 99.07 ns/op | — |
| `Atomic` | `load String` · matrix, 1 workers, shared, 4096 B (p99) | 0.15 µs/op | [faster] | `Mutex` 0.20 µs/op | — | — | `Mutex` 0.19 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 4096 B | 16.88 ns/op | [faster] | `Mutex` 31.70 ns/op | — | — | `Mutex` 29.93 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 1 workers, shared, 4096 B (p99) | 0.05 µs/op | [faster] | `Mutex` 0.06 µs/op | — | — | `Mutex` 0.06 µs/op | — |
| `Atomic` | `load String` · matrix, 1 workers, disjoint, 256 B | 51.49 ns/op | [faster] | `Mutex` 72.17 ns/op | — | — | `Mutex` 56.25 ns/op | — |
| `Atomic` | `load String` · matrix, 1 workers, disjoint, 256 B (p99) | 0.17 µs/op | — | `Mutex` 0.17 µs/op | — | — | `Mutex` 0.18 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 2 workers, shared, 8 B | 23.88 ns/op | [faster] | `Mutex` 36.65 ns/op | — | — | `Mutex` 24.79 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 2 workers, shared, 8 B (p99) | 0.81 µs/op | [faster] | `Mutex` 1.41 µs/op | — | — | `Mutex` 1.46 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 2 workers, shared, 8 B | 8.82 ns/op | [faster] | `Mutex` 56.10 ns/op | — | — | `Mutex` 20.11 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 2 workers, shared, 8 B (p99) | 0.08 µs/op | [faster] | `Mutex` 1.98 µs/op | — | — | `Mutex` 1.68 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 8 B | 29.99 ns/op | [faster] | `Mutex` 81.69 ns/op | — | — | `Mutex` 51.38 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 8 B (p99) | 1.63 µs/op | [faster] | `Mutex` 6.03 µs/op | — | — | `Mutex` 4.94 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, shared, 8 B | 11.22 ns/op | [faster] | `Mutex` 95.84 ns/op | — | — | `Mutex` 58.65 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, shared, 8 B (p99) | 0.65 µs/op | [faster] | `Mutex` 5.99 µs/op | — | — | `Mutex` 5.40 µs/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 8 B | 36.05 ns/op | [faster] | — | — | — | `ReentrantMutex` 87.63 ns/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 8 B (p99) | 1.63 µs/op | [faster] | — | — | — | `ReentrantMutex` 4.98 µs/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 4096 B | 28.90 ns/op | [faster] | — | — | — | `ReentrantMutex` 103.35 ns/op | — |
| `Atomic` | `nested read` · matrix, 4 workers, shared, 4096 B (p99) | 0.72 µs/op | [faster] | — | — | — | `ReentrantMutex` 5.87 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 4096 B | 27.83 ns/op | [faster] | `Mutex` 107.78 ns/op | — | — | `Mutex` 81.46 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 4 workers, shared, 4096 B (p99) | 1.24 µs/op | [faster] | `Mutex` 8.32 µs/op | — | — | `Mutex` 7.48 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, disjoint, 64 B | 7.03 ns/op | [faster] | `Mutex` 11.70 ns/op | — | — | `Mutex` 10.00 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 4 workers, disjoint, 64 B (p99) | 0.12 µs/op | [faster] | `Mutex` 0.17 µs/op | — | — | `Mutex` 0.15 µs/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 16 B | 88.81 ns/op | [faster] | `Mutex` 251.63 ns/op | — | — | `Mutex` 262.94 ns/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 16 B (p99) | 3.25 µs/op | [faster] | `Mutex` 12.63 µs/op | — | — | `Mutex` 18.73 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 16 B | 29.01 ns/op | [faster] | `Mutex` 273.73 ns/op | — | — | `Mutex` 265.92 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 16 B (p99) | 0.66 µs/op | [faster] | `Mutex` 19.21 µs/op | — | — | `Mutex` 16.81 µs/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 4096 B | 166.42 ns/op | [faster] | `Mutex` 440.82 ns/op | — | — | `Mutex` 632.19 ns/op | — |
| `Atomic` | `load String` · matrix, 4 workers, shared, 4096 B (p99) | 31.10 µs/op | [slower] | `Mutex` 17.57 µs/op | — | — | `Mutex` 48.46 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 4096 B | 20.16 ns/op | [faster] | `Mutex` 208.55 ns/op | — | — | `Mutex` 193.87 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 4 workers, shared, 4096 B (p99) | 0.35 µs/op | [faster] | `Mutex` 15.41 µs/op | — | — | `Mutex` 16.15 µs/op | — |
| `Atomic` | `load String` · matrix, 4 workers, disjoint, 256 B | 38.85 ns/op | [slower] | `Mutex` 36.76 ns/op | — | — | `Mutex` 44.26 ns/op | — |
| `Atomic` | `load String` · matrix, 4 workers, disjoint, 256 B (p99) | 0.31 µs/op | [slower] | `Mutex` 0.33 µs/op | — | — | `Mutex` 0.30 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 8 workers, shared, 8 B | 38.93 ns/op | [faster] | `Mutex` 102.44 ns/op | — | — | `Mutex` 269.47 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 8 workers, shared, 8 B (p99) | 4.24 µs/op | [faster] | `Mutex` 15.00 µs/op | — | — | `Mutex` 26.16 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 8 workers, shared, 8 B | 13.96 ns/op | [faster] | `Mutex` 108.57 ns/op | — | — | `Mutex` 219.81 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 8 workers, shared, 8 B (p99) | 0.71 µs/op | [faster] | `Mutex` 14.32 µs/op | — | — | `Mutex` 28.74 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 8 B | 46.63 ns/op | [faster] | `Mutex` 106.62 ns/op | — | — | `Mutex` 104.99 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 8 B (p99) | 12.78 µs/op | [faster] | `Mutex` 26.50 µs/op | — | — | `Mutex` 18.34 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, shared, 8 B | 18.22 ns/op | [faster] | `Mutex` 113.38 ns/op | — | — | `Mutex` 174.80 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, shared, 8 B (p99) | 2.21 µs/op | [faster] | `Mutex` 27.09 µs/op | — | — | `Mutex` 27.04 µs/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 8 B | 39.11 ns/op | [faster] | — | — | — | `ReentrantMutex` 339.41 ns/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 8 B (p99) | 12.03 µs/op | [faster] | — | — | — | `ReentrantMutex` 43.89 µs/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 4096 B | 37.94 ns/op | [faster] | — | — | — | `ReentrantMutex` 313.04 ns/op | — |
| `Atomic` | `nested read` · matrix, 16 workers, shared, 4096 B (p99) | 6.78 µs/op | [faster] | — | — | — | `ReentrantMutex` 41.38 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 4096 B | 36.18 ns/op | [faster] | `Mutex` 114.47 ns/op | — | — | `Mutex` 174.59 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 16 workers, shared, 4096 B (p99) | 12.46 µs/op | [faster] | `Mutex` 25.56 µs/op | — | — | `Mutex` 32.01 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, disjoint, 64 B | 4.77 ns/op | [faster] | `Mutex` 6.00 ns/op | — | — | `Mutex` 5.98 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 16 workers, disjoint, 64 B (p99) | 0.16 µs/op | — | `Mutex` 0.16 µs/op | — | — | `Mutex` 0.16 µs/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 16 B | 125.64 ns/op | [faster] | `Mutex` 237.50 ns/op | — | — | `Mutex` 787.71 ns/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 16 B (p99) | 47.55 µs/op | [slower] | `Mutex` 47.47 µs/op | — | — | `Mutex` 81.70 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 16 B | 34.17 ns/op | [faster] | `Mutex` 197.94 ns/op | — | — | `Mutex` 560.55 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 16 B (p99) | 2.19 µs/op | [faster] | `Mutex` 56.33 µs/op | — | — | `Mutex` 68.30 µs/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 4096 B | 174.08 ns/op | [faster] | `Mutex` 333.87 ns/op | — | — | `Mutex` 1122.64 ns/op | — |
| `Atomic` | `load String` · matrix, 16 workers, shared, 4096 B (p99) | 80.41 µs/op | [slower] | `Mutex` 53.04 µs/op | — | — | `Mutex` 126.35 µs/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 4096 B | 30.32 ns/op | [faster] | `Mutex` 194.35 ns/op | — | — | `Mutex` 642.66 ns/op | — |
| `Atomic` | `pop` / `push Vec` · matrix, 16 workers, shared, 4096 B (p99) | 10.90 µs/op | [faster] | `Mutex` 52.00 µs/op | — | — | `Mutex` 74.85 µs/op | — |
| `Atomic` | `load String` · matrix, 16 workers, disjoint, 256 B | 18.93 ns/op | [slower] | `Mutex` 19.21 ns/op | — | — | `Mutex` 18.50 ns/op | — |
| `Atomic` | `load String` · matrix, 16 workers, disjoint, 256 B (p99) | 0.34 µs/op | [slower] | `Mutex` 0.33 µs/op | — | — | `Mutex` 0.33 µs/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 32 workers, shared, 8 B | 49.72 ns/op | [faster] | `Mutex` 91.75 ns/op | — | — | `Mutex` 184.75 ns/op | — |
| `Atomic` | `with` / `with_mut` · matrix, 32 workers, shared, 8 B (p99) | 12.97 µs/op | [faster] | `Mutex` 25.78 µs/op | — | — | `Mutex` 45.08 µs/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 32 workers, shared, 8 B | 19.68 ns/op | [faster] | `Mutex` 101.43 ns/op | — | — | `Mutex` 39.23 ns/op | — |
| `Atomic` | `load_copy` / `swap_copy` · matrix, 32 workers, shared, 8 B (p99) | 1.44 µs/op | [faster] | `Mutex` 23.82 µs/op | — | — | `Mutex` 32.80 µs/op | — |
| `Atomic` | `fetch_add` · 4 writers, one shared counter | 9.09 ns/op | [faster] | `AtomicUsize` 12.62 ns/op<br>`Mutex` 94.25 ns/op | — | — | — | — |
| `AtomicArray` | `new` · construct and drop a cloneable handle to 32 empty slots | 57.42 ns/op | [faster] | `Arc<Mutex<Vec>>` 104.30 ns/op | — | — | `Arc<Mutex<Vec>>` 103.91 ns/op | — |
| `AtomicArray` | `with_capacity` · construct and drop a cloneable handle to 256 empty slots | 80.47 ns/op | [faster] | `Arc<Mutex<Vec>>` 100.78 ns/op | — | — | `Arc<Mutex<Vec>>` 101.56 ns/op | — |
| `AtomicArray` | `init_with` · initialize 256 usize values and drop | 207.81 ns/op | [slower] | `Arc<Mutex<Vec>>` 196.48 ns/op | — | — | `Arc<Mutex<Vec>>` 196.09 ns/op | — |
| `AtomicArray` | `init_with` · initialize 64 values of 4 KiB each and drop | 7654.69 ns/op | [slower] | `Arc<Mutex<Vec>>` 6167.19 ns/op | — | — | `Arc<Mutex<Vec>>` 6128.12 ns/op | — |
| `AtomicArray` | `push` · full array, return the rejected value | 8.64 ns/op | [faster] | `Mutex<Vec>` 14.37 ns/op | — | — | `Mutex<Vec>` 16.04 ns/op | — |
| `AtomicArray` | `reset_with` · replace 256 elements with new storage | 239.84 ns/op | [faster] | `Mutex<Vec>` 305.86 ns/op | — | — | `Mutex<Vec>` 309.38 ns/op | — |
| `AtomicArray` | `len` · 256 elements | 0.91 ns/op | [faster] | `Mutex<Vec>` 15.12 ns/op | — | — | `Mutex<Vec>` 17.38 ns/op | — |
| `AtomicArray` | `capacity` · 256 slots | 0.80 ns/op | [faster] | `Mutex<Vec>` 15.43 ns/op | — | — | `Mutex<Vec>` 17.27 ns/op | — |
| `AtomicArray` | `get` · guarded indexed copy | 14.53 ns/op | [slower] | `Mutex<Vec>` 12.51 ns/op | — | — | `Mutex<Vec>` 15.02 ns/op | — |
| `AtomicArray` | `get_mut` · guarded indexed write | 16.68 ns/op | [slower] | `Mutex<Vec>` 15.26 ns/op | — | — | `Mutex<Vec>` 16.84 ns/op | — |
| `AtomicArray` | `get` · out-of-bounds index in a populated array | 3.92 ns/op | [faster] | `Mutex<Vec>` 15.51 ns/op | — | — | `Mutex<Vec>` 16.33 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, shared slot, one write per eight ops, 8 B | 21.95 ns/op | [slower] | `Mutex<Vec>` 15.87 ns/op<br>`Vec<Mutex>` 19.36 ns/op | — | — | `Mutex<Vec>` 16.81 ns/op<br>`Vec<Mutex>` 16.96 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, shared slot, one write per eight ops, 8 B (p99) | 0.07 µs/op | [slower] | `Mutex<Vec>` 0.07 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — | — | `Mutex<Vec>` 0.08 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 8 B | 20.46 ns/op | [slower] | `Mutex<Vec>` 18.10 ns/op<br>`Vec<Mutex>` 18.09 ns/op | — | — | `Mutex<Vec>` 15.91 ns/op<br>`Vec<Mutex>` 14.14 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.06 µs/op | [slower] | `Mutex<Vec>` 0.06 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — | — | `Mutex<Vec>` 0.06 µs/op<br>`Vec<Mutex>` 0.05 µs/op | — |
| `AtomicArray` | `push` · matrix, 1 producers, 8 B, 100000 appends each | 7.02 ns/op | [faster] | `Mutex<Vec>` 13.62 ns/op | — | — | `Mutex<Vec>` 12.62 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 4096 B | 20.18 ns/op | [slower] | `Mutex<Vec>` 18.27 ns/op<br>`Vec<Mutex>` 14.80 ns/op | — | — | `Mutex<Vec>` 13.45 ns/op<br>`Vec<Mutex>` 15.39 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 1 workers, disjoint slots, one write per eight ops, 4096 B (p99) | 0.07 µs/op | [slower] | `Mutex<Vec>` 0.05 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — | — | `Mutex<Vec>` 0.06 µs/op<br>`Vec<Mutex>` 0.06 µs/op | — |
| `AtomicArray` | `push` · matrix, 1 producers, 64 B, 512 appends each | 29.49 ns/op | [faster] | `Mutex<Vec>` 41.80 ns/op | — | — | `Mutex<Vec>` 37.89 ns/op | — |
| `AtomicArray` | `push` · matrix, 1 producers, 4096 B, 128 appends each | 403.91 ns/op | [slower] | `Mutex<Vec>` 380.47 ns/op | — | — | `Mutex<Vec>` 379.69 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, shared slot, one write per eight ops, 8 B | 18.41 ns/op | [faster] | `Mutex<Vec>` 88.46 ns/op<br>`Vec<Mutex>` 77.92 ns/op | — | — | `Mutex<Vec>` 21.17 ns/op<br>`Vec<Mutex>` 25.42 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, shared slot, one write per eight ops, 8 B (p99) | 0.16 µs/op | [faster] | `Mutex<Vec>` 2.89 µs/op<br>`Vec<Mutex>` 1.25 µs/op | — | — | `Mutex<Vec>` 1.99 µs/op<br>`Vec<Mutex>` 1.27 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, disjoint slots, one write per eight ops, 8 B | 9.45 ns/op | [slower] | `Mutex<Vec>` 66.30 ns/op<br>`Vec<Mutex>` 7.32 ns/op | — | — | `Mutex<Vec>` 26.27 ns/op<br>`Vec<Mutex>` 10.51 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 2 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.08 µs/op | [slower] | `Mutex<Vec>` 1.45 µs/op<br>`Vec<Mutex>` 0.07 µs/op | — | — | `Mutex<Vec>` 1.36 µs/op<br>`Vec<Mutex>` 0.07 µs/op | — |
| `AtomicArray` | `push` · matrix, 2 producers, 8 B, 50000 appends each | 9.34 ns/op | [faster] | `Mutex<Vec>` 18.77 ns/op | — | — | `Mutex<Vec>` 16.10 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, shared slot, one write per eight ops, 8 B | 20.74 ns/op | [faster] | `Mutex<Vec>` 91.78 ns/op<br>`Vec<Mutex>` 97.16 ns/op | — | — | `Mutex<Vec>` 75.34 ns/op<br>`Vec<Mutex>` 71.75 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, shared slot, one write per eight ops, 8 B (p99) | 0.51 µs/op | [faster] | `Mutex<Vec>` 8.65 µs/op<br>`Vec<Mutex>` 6.90 µs/op | — | — | `Mutex<Vec>` 6.75 µs/op<br>`Vec<Mutex>` 7.03 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 8 B | 6.00 ns/op | [faster] | `Mutex<Vec>` 109.05 ns/op<br>`Vec<Mutex>` 6.09 ns/op | — | — | `Mutex<Vec>` 73.89 ns/op<br>`Vec<Mutex>` 9.43 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.10 µs/op | [slower] | `Mutex<Vec>` 7.49 µs/op<br>`Vec<Mutex>` 0.11 µs/op | — | — | `Mutex<Vec>` 5.08 µs/op<br>`Vec<Mutex>` 0.09 µs/op | — |
| `AtomicArray` | `push` · matrix, 4 producers, 8 B, 25000 appends each | 11.45 ns/op | [faster] | `Mutex<Vec>` 90.71 ns/op | — | — | `Mutex<Vec>` 89.44 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 4096 B | 5.37 ns/op | [faster] | `Mutex<Vec>` 90.83 ns/op<br>`Vec<Mutex>` 7.05 ns/op | — | — | `Mutex<Vec>` 63.52 ns/op<br>`Vec<Mutex>` 6.92 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 4 workers, disjoint slots, one write per eight ops, 4096 B (p99) | 0.12 µs/op | [slower] | `Mutex<Vec>` 7.14 µs/op<br>`Vec<Mutex>` 0.08 µs/op | — | — | `Mutex<Vec>` 8.17 µs/op<br>`Vec<Mutex>` 0.07 µs/op | — |
| `AtomicArray` | `push` · matrix, 4 producers, 64 B, 512 appends each | 26.22 ns/op | [faster] | `Mutex<Vec>` 122.90 ns/op | — | — | `Mutex<Vec>` 74.51 ns/op | — |
| `AtomicArray` | `push` · matrix, 4 producers, 4096 B, 128 appends each | 1141.21 ns/op | [faster] | `Mutex<Vec>` 1839.06 ns/op | — | — | `Mutex<Vec>` 1934.38 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, shared slot, one write per eight ops, 8 B | 25.23 ns/op | [faster] | `Mutex<Vec>` 107.61 ns/op<br>`Vec<Mutex>` 102.73 ns/op | — | — | `Mutex<Vec>` 367.32 ns/op<br>`Vec<Mutex>` 326.93 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, shared slot, one write per eight ops, 8 B (p99) | 1.96 µs/op | [faster] | `Mutex<Vec>` 20.89 µs/op<br>`Vec<Mutex>` 14.59 µs/op | — | — | `Mutex<Vec>` 39.53 µs/op<br>`Vec<Mutex>` 38.28 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, disjoint slots, one write per eight ops, 8 B | 5.18 ns/op | [slower] | `Mutex<Vec>` 117.45 ns/op<br>`Vec<Mutex>` 5.13 ns/op | — | — | `Mutex<Vec>` 365.78 ns/op<br>`Vec<Mutex>` 5.88 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 8 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.16 µs/op | [slower] | `Mutex<Vec>` 19.84 µs/op<br>`Vec<Mutex>` 0.09 µs/op | — | — | `Mutex<Vec>` 36.37 µs/op<br>`Vec<Mutex>` 0.10 µs/op | — |
| `AtomicArray` | `push` · matrix, 8 producers, 8 B, 12500 appends each | 12.31 ns/op | [faster] | `Mutex<Vec>` 104.70 ns/op | — | — | `Mutex<Vec>` 341.75 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, shared slot, one write per eight ops, 8 B | 29.93 ns/op | [faster] | `Mutex<Vec>` 98.68 ns/op<br>`Vec<Mutex>` 96.41 ns/op | — | — | `Mutex<Vec>` 172.26 ns/op<br>`Vec<Mutex>` 176.58 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, shared slot, one write per eight ops, 8 B (p99) | 2.96 µs/op | [faster] | `Mutex<Vec>` 34.34 µs/op<br>`Vec<Mutex>` 26.70 µs/op | — | — | `Mutex<Vec>` 36.94 µs/op<br>`Vec<Mutex>` 35.03 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 8 B | 4.90 ns/op | [slower] | `Mutex<Vec>` 111.44 ns/op<br>`Vec<Mutex>` 4.68 ns/op | — | — | `Mutex<Vec>` 360.46 ns/op<br>`Vec<Mutex>` 3.96 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.16 µs/op | [slower] | `Mutex<Vec>` 39.59 µs/op<br>`Vec<Mutex>` 0.13 µs/op | — | — | `Mutex<Vec>` 37.84 µs/op<br>`Vec<Mutex>` 0.12 µs/op | — |
| `AtomicArray` | `push` · matrix, 16 producers, 8 B, 6250 appends each | 14.10 ns/op | [faster] | `Mutex<Vec>` 104.45 ns/op | — | — | `Mutex<Vec>` 360.08 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 4096 B | 5.45 ns/op | [slower] | `Mutex<Vec>` 118.19 ns/op<br>`Vec<Mutex>` 5.36 ns/op | — | — | `Mutex<Vec>` 303.52 ns/op<br>`Vec<Mutex>` 4.96 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 16 workers, disjoint slots, one write per eight ops, 4096 B (p99) | 0.19 µs/op | [slower] | `Mutex<Vec>` 37.38 µs/op<br>`Vec<Mutex>` 0.15 µs/op | — | — | `Mutex<Vec>` 43.45 µs/op<br>`Vec<Mutex>` 0.16 µs/op | — |
| `AtomicArray` | `push` · matrix, 16 producers, 64 B, 512 appends each | 41.00 ns/op | [faster] | `Mutex<Vec>` 146.53 ns/op | — | — | `Mutex<Vec>` 447.97 ns/op | — |
| `AtomicArray` | `push` · matrix, 16 producers, 4096 B, 128 appends each | 1340.48 ns/op | [faster] | `Mutex<Vec>` 1931.25 ns/op | — | — | `Mutex<Vec>` 2738.43 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, shared slot, one write per eight ops, 8 B | 38.72 ns/op | [faster] | `Mutex<Vec>` 99.82 ns/op<br>`Vec<Mutex>` 107.76 ns/op | — | — | `Mutex<Vec>` 346.31 ns/op<br>`Vec<Mutex>` 244.41 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, shared slot, one write per eight ops, 8 B (p99) | 7.25 µs/op | [faster] | `Mutex<Vec>` 38.10 µs/op<br>`Vec<Mutex>` 32.26 µs/op | — | — | `Mutex<Vec>` 69.53 µs/op<br>`Vec<Mutex>` 53.22 µs/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, disjoint slots, one write per eight ops, 8 B | 8.01 ns/op | [slower] | `Mutex<Vec>` 100.60 ns/op<br>`Vec<Mutex>` 7.39 ns/op | — | — | `Mutex<Vec>` 171.36 ns/op<br>`Vec<Mutex>` 6.88 ns/op | — |
| `AtomicArray` | `get` / `get_mut` · matrix, 32 workers, disjoint slots, one write per eight ops, 8 B (p99) | 0.14 µs/op | [slower] | `Mutex<Vec>` 36.22 µs/op<br>`Vec<Mutex>` 0.13 µs/op | — | — | `Mutex<Vec>` 50.99 µs/op<br>`Vec<Mutex>` 0.11 µs/op | — |
| `AtomicArray` | `push` · matrix, 32 producers, 8 B, 3125 appends each | 15.07 ns/op | [faster] | `Mutex<Vec>` 102.97 ns/op | — | — | `Mutex<Vec>` 83.38 ns/op | — |
| `AtomicArray` | `reset_with` · matrix, sparse 4096 slots, handoff after live guard | 2800.00 ns/op | [faster] | `Mutex<Vec>` 14600.00 ns/op | — | — | `Mutex<Vec>` 20100.00 ns/op | — |
| `AtomicArray` | `reset_with` · matrix, sparse 65536 slots, handoff after live guard | 1700.00 ns/op | [faster] | `Mutex<Vec>` 12600.00 ns/op | — | — | `Mutex<Vec>` 18900.00 ns/op | — |
| `AtomicArray` | `as_vec` · clone 256 usize values into a Vec | 75.39 ns/op | [slower] | `Mutex<Vec>` 69.53 ns/op | — | — | `Mutex<Vec>` 67.19 ns/op | — |
| `AtomicArray` | `for_each` · read all 256 elements | 1686.33 ns/op | [slower] | `Mutex<Vec>` 98.05 ns/op | — | — | `Mutex<Vec>` 96.88 ns/op | — |
| `AtomicArray` | `for_each_mut` · increment all 256 elements | 1794.53 ns/op | [slower] | `Mutex<Vec>` 51.95 ns/op | — | — | `Mutex<Vec>` 49.22 ns/op | — |
| `AtomicArray` | `chunk_indices` · split 256 indices into up to 6 chunks | 54.30 ns/op | [faster] | `Mutex<Vec>` 63.28 ns/op | — | — | `Mutex<Vec>` 62.11 ns/op | — |
| `AtomicArray` | `FromIterator::from_iter` · collect 256 values and drop | 99.61 ns/op | [faster] | `Arc<Mutex<Vec>>` 119.92 ns/op | — | — | `Arc<Mutex<Vec>>` 119.92 ns/op | — |
| `AtomicArray` | `FromIterator::from_iter` · collect 256 filtered values with unknown length and drop | 696.48 ns/op | [faster] | `Arc<Mutex<Vec>>` 934.77 ns/op | — | — | `Arc<Mutex<Vec>>` 951.17 ns/op | — |
| `AtomicArray` | `FromIterator::from_iter` · collect four 2 KiB values with 32 slots and drop | 287.50 ns/op | [faster] | `Arc<Mutex<Vec>>` 335.16 ns/op | — | — | `Arc<Mutex<Vec>>` 337.11 ns/op | — |
| `AtomicArray` | `Drop::drop` · last handle with 256 elements | 78.91 ns/op | [slower] | `Arc<Mutex<Vec>>` 56.25 ns/op | — | — | `Arc<Mutex<Vec>>` 49.22 ns/op | — |
| `AtomicArray` | `Drop::drop` · last handle with 8 boxed values in 4,096 slots | 450.00 ns/op | [slower] | `Arc<Mutex<Vec>>` 428.12 ns/op | — | — | `Arc<Mutex<Vec>>` 448.44 ns/op | — |
| `AtomicArray` | `get_mut` · 4 writers, disjoint initialized slots | 7.62 ns/op | [slower] | `RwLock<Vec>` 117.45 ns/op<br>`Vec<Mutex>` 6.79 ns/op | — | — | `RwLock<Vec>` 60.29 ns/op<br>`Vec<Mutex>` 6.40 ns/op | — |
| `AtomicBuffer` | `new` · construct and drop a cloneable handle to 32 empty slots | 90.23 ns/op | [faster] | — | `Arc<ArrayQueue>` 138.28 ns/op | — | — | — |
| `AtomicBuffer` | `with_capacity` · construct and retain a cloneable handle to 256 empty slots | 138.67 ns/op | [faster] | — | `Arc<ArrayQueue>` 482.03 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · destroy a queue with 256 empty slots | 27.34 ns/op | [faster] | — | `Arc<ArrayQueue>` 59.38 ns/op | — | — | — |
| `AtomicBuffer` | `push_box` · transfer preallocated Box | 9.77 ns/op | [slower] | — | `ArrayQueue` 8.98 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` · pop and drop one Box | 171.48 ns/op | [slower] | — | `ArrayQueue` 155.86 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` · poll empty one-slot buffer | 0.79 ns/op | [faster] | — | `ArrayQueue` 8.82 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` · pop and drop one Box from a one-slot buffer | 32.03 ns/op | [slower] | — | `ArrayQueue` 24.22 ns/op | — | — | — |
| `AtomicBuffer` | `len_approx` · stable queue with 256 entries | 0.97 ns/op | [faster] | — | `ArrayQueue` 1.55 ns/op | — | — | — |
| `AtomicBuffer` | `is_empty_fast` · stable queue with 256 entries | 0.76 ns/op | [slower] | — | `ArrayQueue` 0.65 ns/op | — | — | — |
| `AtomicBuffer` | `drain_all` · consume iterator and free all 256 boxes | 5992.97 ns/op | [slower] | — | `ArrayQueue` 5479.30 ns/op | — | — | — |
| `AtomicBuffer` | `drain_to_vec` · collect 256 pointers, then free all boxes | 6723.83 ns/op | [faster] | — | `ArrayQueue` 6770.70 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · last handle with 256 boxed values | 3410.55 ns/op | [faster] | — | `Arc<ArrayQueue>` 4071.88 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · last handle with 8 boxed values in 4,096 slots | 6843.75 ns/op | [slower] | — | `Arc<ArrayQueue>` 537.50 ns/op | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 1 | 178.55 ns/item | [faster] | — | `ArrayQueue` 238.22 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 1 (p99) | 23.90 µs/burst | [faster] | — | `ArrayQueue` 29.40 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 1 | 1.30 retries/item | — | — | `ArrayQueue` 1.03 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 1 | 1.21 retries/item | — | — | `ArrayQueue` 1.02 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 2 | 108.76 ns/item | [faster] | — | `ArrayQueue` 168.84 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 2 (p99) | 20.10 µs/burst | [faster] | — | `ArrayQueue` 26.60 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 2 | 0.70 retries/item | — | — | `ArrayQueue` 0.27 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 2 | 0.63 retries/item | — | — | `ArrayQueue` 0.31 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 32 | 40.35 ns/item | [faster] | — | `ArrayQueue` 48.00 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 32 (p99) | 6.10 µs/burst | [faster] | — | `ArrayQueue` 8.40 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 32 | 0.02 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 32 | 0.01 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 256 | 41.42 ns/item | [faster] | — | `ArrayQueue` 48.68 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 256 (p99) | 24.50 µs/burst | [faster] | — | `ArrayQueue` 26.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 256 | 0.03 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 256 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 4096 | 23.24 ns/item | [slower] | — | `ArrayQueue` 16.02 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 4096 (p99) | 20.50 µs/burst | [slower] | — | `ArrayQueue` 20.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 1 | 201.93 ns/item | [faster] | — | `ArrayQueue` 263.15 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 1 (p99) | 72.40 µs/burst | [faster] | — | `ArrayQueue` 119.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 1 | 1.66 retries/item | — | — | `ArrayQueue` 1.14 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 1 | 1.50 retries/item | — | — | `ArrayQueue` 1.07 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 2 | 117.30 ns/item | [faster] | — | `ArrayQueue` 166.10 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 2 (p99) | 48.10 µs/burst | [faster] | — | `ArrayQueue` 70.30 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 2 | 0.54 retries/item | — | — | `ArrayQueue` 0.20 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 2 | 0.57 retries/item | — | — | `ArrayQueue` 0.20 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 32 | 50.62 ns/item | [faster] | — | `ArrayQueue` 64.39 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 32 (p99) | 32.00 µs/burst | [faster] | — | `ArrayQueue` 40.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 32 | 0.08 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 32 | 0.04 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 256 | 46.58 ns/item | [faster] | — | `ArrayQueue` 52.57 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 256 (p99) | 41.30 µs/burst | [faster] | — | `ArrayQueue` 44.80 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 256 | 0.03 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 256 | 0.01 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 4096 | 29.70 ns/item | [slower] | — | `ArrayQueue` 18.44 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 4096 (p99) | 33.80 µs/burst | [faster] | — | `ArrayQueue` 36.30 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 4096 | 0.04 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 1 | 270.81 ns/item | [faster] | — | `ArrayQueue` 275.41 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 1 (p99) | 137.70 µs/burst | [faster] | — | `ArrayQueue` 241.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 1 | 2.32 retries/item | — | — | `ArrayQueue` 1.22 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 1 | 2.11 retries/item | — | — | `ArrayQueue` 1.20 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 2 | 152.39 ns/item | [faster] | — | `ArrayQueue` 189.47 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 2 (p99) | 80.90 µs/burst | [faster] | — | `ArrayQueue` 142.90 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 2 | 0.45 retries/item | — | — | `ArrayQueue` 0.16 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 2 | 0.48 retries/item | — | — | `ArrayQueue` 0.16 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 32 | 82.97 ns/item | [faster] | — | `ArrayQueue` 86.63 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 32 (p99) | 70.30 µs/burst | [faster] | — | `ArrayQueue` 87.20 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 32 | 0.08 retries/item | — | — | `ArrayQueue` 0.02 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 32 | 0.06 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 256 | 64.92 ns/item | [faster] | — | `ArrayQueue` 75.79 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 256 (p99) | 83.10 µs/burst | [faster] | — | `ArrayQueue` 90.30 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 256 | 0.03 retries/item | — | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 256 | 0.10 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 4096 | 40.99 ns/item | [faster] | — | `ArrayQueue` 44.73 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 4096 (p99) | 85.40 µs/burst | [faster] | — | `ArrayQueue` 346.90 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 4096 | 0.00 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 4096 | 0.02 retries/item | — | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4 threads, Box round trip, 256-slot capacity | 208.80 ns/pair | [slower] | — | `ArrayQueue` 164.04 ns/pair | — | — | — |
| `AtomicCell` | `new` · usize, construct and drop a cloneable handle | 42.25 ns/op | [faster] | `Arc<Mutex>` 49.13 ns/op | `Arc<Crossbeam AtomicCell>` 47.40 ns/op | — | — | — |
| `AtomicCell` | `get` · usize | 11.77 ns/op | [faster] | `Mutex` 14.03 ns/op | — | — | — | — |
| `AtomicCell` | `get_mut` · usize | 15.93 ns/op | [faster] | `Mutex` 19.16 ns/op | — | — | — | — |
| `AtomicCell` | `into_inner` · usize, sole owner | 27.73 ns/op | [faster] | `Arc<Mutex>` 37.89 ns/op | `Arc<Crossbeam AtomicCell>` 35.94 ns/op | — | — | — |
| `AtomicCell` | `swap` · usize | 9.09 ns/op | [faster] | — | `AtomicCell` 9.59 ns/op | — | — | — |
| `AtomicCell` | `store` · usize | 9.39 ns/op | [slower] | — | `AtomicCell` 0.43 ns/op | — | — | — |
| `AtomicCell` | `compare_exchange` · usize | 9.18 ns/op | [faster] | — | `AtomicCell` 9.27 ns/op | — | — | — |
| `AtomicCell` | `compare_exchange` · usize, mismatch and drop returned guard | 13.36 ns/op | [faster] | `Mutex` 14.57 ns/op | — | — | — | — |
| `AtomicCell` | `Clone::clone` · clone and drop nonfinal handle | 10.88 ns/op | [slower] | `Arc<Mutex>` 10.87 ns/op | — | — | — | — |
| `AtomicCell` | `Drop::drop` · last handle, usize | 19.14 ns/op | [faster] | `Arc<Mutex>` 26.17 ns/op | — | — | — | — |
| `AtomicCell` | `swap` · 4 writers, one shared usize | 9.38 ns/op | [faster] | `Mutex` 107.10 ns/op | `AtomicCell` 31.47 ns/op | — | — | — |
| `AtomicHashMap` | `new` · empty cloneable map with 64 shards, construct and drop | 282.81 ns/op | [faster] | — | — | `Arc<DashMap>` 360.94 ns/op | — | — |
| `AtomicHashMap` | `with_capacity + insert` · construct with a 256-entry hint, insert 256 pairs, and drop | 2779.69 ns/op | [faster] | `Arc<std RwLock<HashMap>>` 4861.33 ns/op | — | `Arc<DashMap>` 10201.56 ns/op | — | — |
| `AtomicHashMap` | `with_shard_amount` · 16 shards, construct and drop | 51.17 ns/op | [faster] | — | — | `Arc<DashMap>` 114.06 ns/op | — | — |
| `AtomicHashMap` | `insert` · replace existing value | 9.79 ns/op | [faster] | `RwLock<HashMap>` 25.02 ns/op | — | `(64 shards)` 22.36 ns/op | — | — |
| `AtomicHashMap` | `get` · guarded copy for an existing key | 18.10 ns/op | [faster] | `RwLock<HashMap>` 32.62 ns/op | — | `(64 shards)` 31.55 ns/op | — | — |
| `AtomicHashMap` | `get_mut` · guarded write for an existing key | 12.26 ns/op | [faster] | `RwLock<HashMap>` 20.94 ns/op | — | `(64 shards)` 20.90 ns/op | — | — |
| `AtomicHashMap` | `contains_key` · existing key | 6.36 ns/op | [faster] | `RwLock<HashMap>` 20.84 ns/op | — | `(64 shards)` 19.51 ns/op | — | — |
| `AtomicHashMap` | `len` · 256 entries | 0.74 ns/op | [faster] | `RwLock<HashMap>` 15.40 ns/op | — | `(64 shards)` 709.44 ns/op | — | — |
| `AtomicHashMap` | `is_empty` · 256 entries | 0.64 ns/op | [faster] | `RwLock<HashMap>` 14.86 ns/op | — | `(64 shards)` 695.86 ns/op | — | — |
| `AtomicHashMap` | `capacity` · query the configured bucket capacity | 0.53 ns/op | — | — | — | — | — | — |
| `AtomicHashMap` | `remove` · remove an existing key and return value | 13.28 ns/op | [faster] | `RwLock<HashMap>` 66.41 ns/op | — | `(64 shards)` 78.12 ns/op | — | — |
| `AtomicHashMap` | `insert` · insert 256 new key/value pairs | 14.06 ns/op | [faster] | `RwLock<HashMap>` 56.25 ns/op | — | `(64 shards)` 55.47 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear 256 key/value pairs | 10.94 ns/op | [faster] | `RwLock<HashMap>` 36.33 ns/op | — | `(64 shards)` 3461.72 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair | 8.98 ns/op | [faster] | `RwLock<HashMap>` 14.84 ns/op | — | `(64 shards)` 827.73 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair, 4,096-entry capacity hint | 107.81 ns/op | [faster] | `RwLock<HashMap>` 178.12 ns/op | — | `(64 shards)` 839.06 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair, 65,536-entry capacity hint | 168.75 ns/op | [faster] | `RwLock<HashMap>` 5000.00 ns/op | — | `(64 shards)` 918.75 ns/op | — | — |
| `AtomicHashMap` | `clear + insert` · clear and refill 256 key/value pairs | 2625.00 ns/op | [faster] | `RwLock<HashMap>` 4503.12 ns/op | — | `(64 shards)` 8403.12 ns/op | — | — |
| `AtomicHashMap` | `as_vec` · collect 256 key/value pairs (order unspecified) | 116.80 ns/op | [faster] | `RwLock<HashMap>` 308.20 ns/op | — | `(64 shards)` 7801.95 ns/op | — | — |
| `AtomicHashMap` | `hasher` · hash a key with the same builder under a read guard | 18.00 ns/op | [faster] | `RwLock<HashMap>` 23.90 ns/op | — | — | — | — |
| `AtomicHashMap` | `Drop::drop` · last handle with 256 entries | 73.05 ns/op | [faster] | — | — | `Arc<DashMap>` 1978.12 ns/op | — | — |
| `AtomicHashMap` | `Drop::drop` · last handle with one entry, 4,096-entry capacity hint | 251.56 ns/op | [faster] | — | — | `Arc<DashMap>` 4615.62 ns/op | — | — |
| `AtomicHashMap` | `get` · miss in a reserved map with 16 keys and a 4,096-entry capacity hint | 18.32 ns/op | [faster] | `RwLock<HashMap>` 25.09 ns/op | — | `(64 shards)` 21.12 ns/op | — | — |
| `AtomicHashMap` | `get + insert` · 4 threads, 50% lookup and 50% replace, 256 keys | 20.63 ns/op | [faster] | `RwLock<HashMap>` 185.64 ns/op | — | `(64 shards)` 22.99 ns/op | — | — |
| `AtomicVec` | `new` · construct and drop a cloneable empty FIFO | 58.59 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 62.89 ns/op | `Arc<Crossbeam SegQueue>` 67.58 ns/op | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 256 elements, construct and drop | 281.64 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 2,048 elements, construct and drop | 230.47 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 2,048 16 KiB elements, construct and drop | 531562.50 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `with_capacity + push_batch` · reserve and fill 256 16 KiB elements, then drop | 1172362.50 ns/op | [slower] | `Arc<Mutex<VecDeque>>` 1049812.50 ns/op | — | — | — | — |
| `AtomicVec` | `init_with` · initialize 256 usize values and drop | 360.16 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 442.19 ns/op | — | — | — | — |
| `AtomicVec` | `push` · append a new value after 30 queued values | 15.23 ns/op | [faster] | `Mutex<VecDeque>` 212.11 ns/op | `SegQueue` 109.38 ns/op | — | — | — |
| `AtomicVec` | `push_batch` · append 64 individually published values to an empty FIFO | 1062.50 ns/op | [faster] | `Mutex<VecDeque>` 1743.36 ns/op | — | — | — | — |
| `AtomicVec` | `pop` · empty FIFO | 1.24 ns/op | [faster] | `Mutex<VecDeque>` 17.08 ns/op | `SegQueue` 10.83 ns/op | — | — | — |
| `AtomicVec` | `pop` · remove oldest value from a prefilled FIFO | 12.11 ns/op | [faster] | `Mutex<VecDeque>` 20.31 ns/op | `SegQueue` 37.89 ns/op | — | — | — |
| `AtomicVec` | `pop + push` · rotate a FIFO with 8 queued values | 23.49 ns/pair | [faster] | `Mutex<VecDeque>` 34.20 ns/pair | `SegQueue` 50.30 ns/pair | — | — | — |
| `AtomicVec` | `pop_batch` · return 8 oldest values in a Vec | 96.88 ns/op | [faster] | `Mutex<VecDeque>` 118.75 ns/op | — | — | — | — |
| `AtomicVec` | `pop_batch` · return 64 oldest values in a Vec | 118.75 ns/op | [faster] | `Mutex<VecDeque>` 249.61 ns/op | — | — | — | — |
| `AtomicVec` | `pop_batch` · request 512 values from a FIFO with 256 values | 66.80 ns/op | [faster] | `Mutex<VecDeque>` 708.98 ns/op | — | — | — | — |
| `AtomicVec` | `as_vec` · consume all 256 queued values into a Vec | 70.70 ns/op | [faster] | `Mutex<VecDeque>` 714.84 ns/op | — | — | — | — |
| `AtomicVec` | `drain` · consume all 4,096 queued values into a Vec | 190.62 ns/op | [faster] | `Mutex<VecDeque>` 7812.50 ns/op | `SegQueue` 83378.12 ns/op | — | — | — |
| `AtomicVec` | `reset_with` · replace 256 values with new values | 254.30 ns/op | [slower] | `Mutex<VecDeque>` 218.75 ns/op | — | — | — | — |
| `AtomicVec` | `len` · 256 elements | 0.70 ns/op | [faster] | `Mutex<VecDeque>` 12.51 ns/op | — | — | — | — |
| `AtomicVec` | `capacity` · 256 elements, block-based capacity | 2.23 ns/op | — | — | — | — | — | — |
| `AtomicVec` | `get` · copy a value by index | 6.66 ns/op | [faster] | `Mutex<VecDeque>` 11.04 ns/op | — | — | — | — |
| `AtomicVec` | `swap` · exchange first and last positions | 10.67 ns/op | [faster] | `Mutex<VecDeque>` 13.54 ns/op | — | — | — | — |
| `AtomicVec` | `remove` · remove middle element | 32.42 ns/op | [faster] | `Mutex<VecDeque>` 37.50 ns/op | — | — | — | — |
| `AtomicVec` | `reverse` · reverse all 256 elements | 64.06 ns/op | [faster] | `Mutex<VecDeque>` 71.88 ns/op | — | — | — | — |
| `AtomicVec` | `index_of` · search for an element | 48.06 ns/op | [faster] | `Mutex<VecDeque>` 53.79 ns/op | — | — | — | — |
| `AtomicVec` | `find` · search and copy an element | 76.34 ns/op | [faster] | `Mutex<VecDeque>` 81.66 ns/op | — | — | — | — |
| `AtomicVec` | `for_each` · read all 256 elements | 53.12 ns/op | [faster] | `Mutex<VecDeque>` 88.67 ns/op | — | — | — | — |
| `AtomicVec` | `fold` · sum all 256 elements | 44.53 ns/op | [faster] | `Mutex<VecDeque>` 45.70 ns/op | — | — | — | — |
| `AtomicVec` | `pop` · consume from one warm prefilled FIFO | 7.03 ns/op | [faster] | `Mutex<VecDeque>` 13.28 ns/op | `SegQueue` 14.84 ns/op | — | — | — |
| `AtomicVec` | `pop_batch` · empty FIFO, request 4,096 values | 1.56 ns/op | [faster] | `Mutex<VecDeque>` 16.02 ns/op | — | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 8 B payload | 20.08 ns/pair | [faster] | `Mutex<VecDeque>` 31.39 ns/pair | `SegQueue` 34.14 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 8 B payload (p99) | 0.07 µs/pair | [slower] | `Mutex<VecDeque>` 0.06 µs/pair | `SegQueue` 0.14 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 4096 B payload | 271.68 ns/pair | [faster] | `Mutex<VecDeque>` 325.39 ns/pair | `SegQueue` 487.70 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 1 workers, 4096 B payload (p99) | 8.58 µs/pair | [faster] | `Mutex<VecDeque>` 8.63 µs/pair | `SegQueue` 16.07 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 2 workers, 8 B payload | 17.88 ns/pair | [faster] | `Mutex<VecDeque>` 178.34 ns/pair | `SegQueue` 39.66 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 2 workers, 8 B payload (p99) | 0.12 µs/pair | [faster] | `Mutex<VecDeque>` 4.72 µs/pair | `SegQueue` 0.20 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 8 B payload | 20.32 ns/pair | [faster] | `Mutex<VecDeque>` 216.87 ns/pair | `SegQueue` 47.47 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 8 B payload (p99) | 0.17 µs/pair | [faster] | `Mutex<VecDeque>` 16.40 µs/pair | `SegQueue` 0.22 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 4096 B payload | 312.84 ns/pair | [faster] | `Mutex<VecDeque>` 981.98 ns/pair | `SegQueue` 643.80 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 4 workers, 4096 B payload (p99) | 14.99 µs/pair | [faster] | `Mutex<VecDeque>` 17.18 µs/pair | `SegQueue` 26.17 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 8 workers, 8 B payload | 23.96 ns/pair | [faster] | `Mutex<VecDeque>` 213.37 ns/pair | `SegQueue` 47.70 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 8 workers, 8 B payload (p99) | 0.21 µs/pair | [faster] | `Mutex<VecDeque>` 36.92 µs/pair | `SegQueue` 0.28 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 8 B payload | 30.24 ns/pair | [faster] | `Mutex<VecDeque>` 207.56 ns/pair | `SegQueue` 59.74 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 8 B payload (p99) | 0.29 µs/pair | [faster] | `Mutex<VecDeque>` 64.98 µs/pair | `SegQueue` 0.38 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 4096 B payload | 289.77 ns/pair | [faster] | `Mutex<VecDeque>` 1128.47 ns/pair | `SegQueue` 697.80 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 16 workers, 4096 B payload (p99) | 13.81 µs/pair | [faster] | `Mutex<VecDeque>` 90.86 µs/pair | `SegQueue` 109.97 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 8 B payload | 37.00 ns/pair | [faster] | `Mutex<VecDeque>` 196.77 ns/pair | `SegQueue` 59.17 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 8 B payload (p99) | 0.31 µs/pair | [faster] | `Mutex<VecDeque>` 58.71 µs/pair | `SegQueue` 0.38 µs/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 4096 B payload | 376.20 ns/pair | [faster] | `Mutex<VecDeque>` 1070.00 ns/pair | `SegQueue` 802.21 ns/pair | — | — | — |
| `AtomicVec` | `push` / `pop` · FIFO matrix, 32 workers, 4096 B payload (p99) | 9.61 µs/pair | [faster] | `Mutex<VecDeque>` 115.62 µs/pair | `SegQueue` 120.19 µs/pair | — | — | — |
| `AtomicVec` | `FromIterator::from_iter` · collect 256 values and drop | 124.61 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 152.34 ns/op | — | — | — | — |
| `AtomicVec` | `FromIterator::from_iter` · collect 256 filtered values with unknown length and drop | 810.16 ns/op | [faster] | `Arc<Mutex<VecDeque>>` 1079.69 ns/op | — | — | — | — |
| `AtomicVec` | `Drop::drop` · last handle with 256 queued values | 54.69 ns/op | [slower] | `Arc<Mutex<VecDeque>>` 51.17 ns/op | — | — | — | — |
| `AtomicVec` | `push` · 1 writer, 1.2M appends from empty | 10.27 ns/push | [faster] | `Mutex<Vec>` 17.04 ns/push | `SegQueue` 18.05 ns/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M appends from empty | 18.18 ns/push | [faster] | `Mutex<Vec>` 114.69 ns/push | `SegQueue` 21.18 ns/push | — | — | — |
| `AtomicVec` | `push` · 12 writers, 1.2M appends from empty | 22.97 ns/push | [faster] | `Mutex<Vec>` 126.71 ns/push | `SegQueue` 33.58 ns/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M byte appends from empty | 16.49 ns/push | [faster] | `Mutex<Vec>` 106.30 ns/push | `SegQueue` 19.06 ns/push | — | — | — |
| `AtomicVec` | `push + pop` · 4 threads, shared FIFO round trip | 18.40 ns/pair | [faster] | `Mutex<VecDeque>` 236.06 ns/pair | `SegQueue` 44.52 ns/pair | — | — | — |
| `AtomicVec` | `pop_batch` · 4 consumers, remove batches of 64 values from a prefilled FIFO | 162.01 ns/batch | [faster] | `Mutex<VecDeque>` 389.16 ns/batch | — | — | — | — |
| `AtomicVec` | `push` · 1 writer, 1.2M appends from empty (p99) | 0.05 µs/push | — | `Mutex<Vec>` 0.05 µs/push | `SegQueue` 0.11 µs/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M appends from empty (p99) | 0.07 µs/push | [faster] | `Mutex<Vec>` 12.95 µs/push | `SegQueue` 0.16 µs/push | — | — | — |
| `AtomicVec` | `push` · 12 writers, 1.2M appends from empty (p99) | 0.14 µs/push | [faster] | `Mutex<Vec>` 59.57 µs/push | `SegQueue` 0.22 µs/push | — | — | — |
| `Barrier` | `new` / `Default::default` · default one-shot barrier, construct and drop | 88.17 ns/op | — | — | — | — | — | — |
| `Barrier` | `with_capacity` · four participants per phase, construct and drop | 52.19 ns/op | [slower] | `Arc<std Barrier>` 48.76 ns/op | — | — | — | — |
| `Barrier` | `wait` · one participant, repeated phases | 7.55 ns/op | [faster] | `Barrier` 27.60 ns/op | — | — | — | — |
| `Barrier` | `release` · advance a phase with no waiters | 12.61 ns/op | — | — | — | — | — | — |
| `Barrier` | `wait` · 2 participants, 4,000 phases | 36.60 ns/phase | [faster] | `Barrier` 96.60 ns/phase | — | — | — | — |
| `Barrier` | `wait` · 4 participants, 4,000 phases | 341.15 ns/phase | [faster] | `Barrier` 1340.62 ns/phase | — | — | — | — |
| `Barrier` | `wait` · 8 participants, 4,000 phases | 1020.73 ns/phase | [faster] | `Barrier` 9183.85 ns/phase | — | — | — | — |
| `Mpmc` | `new` · unbounded channel, construct and drop | 85.16 ns/op | [faster] | — | `channel` 169.14 ns/op | — | — | — |
| `Mpmc` | `bounded` · 256-slot channel, construct and drop | 88.67 ns/op | [faster] | — | `channel` 412.50 ns/op | — | — | — |
| `Mpmc` | `bounded` · one-slot channel, construct and drop | 84.77 ns/op | [faster] | — | `channel` 297.27 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · unbounded channel, first value | 37.89 ns/op | [faster] | — | `channel` 146.09 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · one-slot channel, first value | 21.88 ns/op | [faster] | — | `channel` 33.59 ns/op | — | — | — |
| `Mpmc` | `send` · unbounded channel, 100,000 successful sends | 14.75 ns/op | [faster] | — | `try_send` 28.57 ns/op | — | — | — |
| `Mpmc` | `send` · bounded channel full, return unsent value | 6.35 ns/op | [faster] | — | `try_send` 11.77 ns/op | — | — | — |
| `Mpmc` | `try_recv` · queued value | 20.31 ns/op | [faster] | — | `channel` 33.98 ns/op | — | — | — |
| `Mpmc` | `try_recv` · empty open channel | 4.96 ns/op | [faster] | — | `channel` 16.09 ns/op | — | — | — |
| `Mpmc` | `try_recv` · empty after close and drain | 4.81 ns/op | [faster] | — | `channel` 19.59 ns/op | — | — | — |
| `Mpmc` | `recv` · queued value, no blocking | 21.48 ns/op | [faster] | — | `channel` 36.72 ns/op | — | — | — |
| `Mpmc` | `close` · close empty channel without waiters | 19.53 ns/op | — | — | — | — | — | — |
| `Mpmc` | `close` · close a previously used, drained unbounded channel without waiters | 19.14 ns/op | — | — | — | — | — | — |
| `Mpmc` | `Clone::clone` · clone and drop a live bidirectional handle | 14.51 ns/op | [faster] | — | `sender + receiver` 33.30 ns/op | — | — | — |
| `Mpmc` | `Drop::drop` · last handle to an empty unbounded channel | 29.69 ns/op | [faster] | — | `sender + receiver` 84.77 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · unbounded channel, first 4 KiB message | 512.50 ns/op | [faster] | — | `channel` 5250.00 ns/op | — | — | — |
| `Mpmc` | `send + recv` · one producer and one consumer, unbounded | 19.75 ns/message | [faster] | — | `channel` 42.09 ns/message | — | — | — |
| `Mpmc` | `send + recv` · one producer and one consumer, one-slot channel | 97.40 ns/message | [faster] | — | `channel` 126.48 ns/message | — | — | — |
| `Mpmc` | `send + recv` · two producers and two consumers, unbounded | 21.30 ns/message | [faster] | — | `channel` 30.34 ns/message | — | — | — |
| `RwLock` | `new` · usize, construct and drop | 45.88 ns/op | [faster] | `Arc<std RwLock>` 61.51 ns/op | — | — | `Arc<parking_lot RwLock>` 65.11 ns/op | — |
| `RwLock` | `lock_exclusive` · uncontended write | 17.99 ns/op | [faster] | `RwLock` 19.62 ns/op | — | — | `RwLock` 18.42 ns/op | — |
| `RwLock` | `try_lock` · successful write acquisition | 17.92 ns/op | [faster] | `RwLock` 21.40 ns/op | — | — | `RwLock` 19.08 ns/op | — |
| `RwLock` | `lock_shared` · uncontended read | 16.52 ns/op | [faster] | `RwLock` 20.33 ns/op | — | — | `RwLock` 22.11 ns/op | — |
| `RwLock` | `try_lock_shared` · successful read acquisition | 14.69 ns/op | [faster] | `RwLock` 18.24 ns/op | — | — | `RwLock` 19.58 ns/op | — |
| `RwLock` | `Drop::drop` · last handle, usize | 31.64 ns/op | [faster] | `Arc<std RwLock>` 35.94 ns/op | — | — | — | — |
| `RwLock` | `lock_shared + lock_exclusive` · 3 readers and 1 writer, shared usize | 47.92 ns/op | [faster] | `RwLock` 88.67 ns/op | — | — | `RwLock` 73.83 ns/op | — |
| `RwLock` | `lock_shared` · 4 readers, one shared usize | 62.95 ns/op | [slower] | `RwLock` 60.87 ns/op | — | — | `RwLock` 69.94 ns/op | — |
| `SCondVar` | `new` · construct and drop | 0.46 ns/op | — | `Condvar` 0.53 ns/op | — | — | `Condvar` 0.46 ns/op | — |
| `SCondVar` | `wait_until` · predicate already true | 34.01 ns/op | — | — | — | — | — | — |
| `SCondVar` | `wait_for_waiters` · zero timeout, no waiters | 65.92 ns/op | — | — | — | — | — | — |
| `SCondVar` | `notify_one` · no waiters | 0.53 ns/op | — | `Condvar` 14.97 ns/op | — | — | `Condvar` 0.53 ns/op | — |
| `SpinCell` | `new` · usize, construct and drop | 0.91 ns/op | [slower] | — | — | — | — | `RwLock` 0.71 ns/op |
| `SpinCell` | `unlock_exclusive` · release preacquired writer | 0.78 ns/op | [faster] | — | — | — | — | `RwLock` 6.25 ns/op |
| `SpinCell` | `unlock_shared` · release preacquired reader | 6.64 ns/op | [slower] | — | — | — | — | `RwLock` 5.86 ns/op |
| `SpinCell` | `unlock_all_shared` · release four preacquired readers | 5.86 ns/op | [faster] | — | — | — | — | `RwLock` 25.00 ns/op |
| `SpinCell` | `lock_shared + lock_exclusive` · 3 readers and 1 writer, shared usize | 38.62 ns/op | [faster] | — | — | — | — | `RwLock` 57.85 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 1 cells, 8 B payload | 18.38 ns/op | [slower] | `RwLock` 20.46 ns/op | — | — | `RwLock` 22.11 ns/op | `RwLock` 15.71 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, writes only, 1 cells, 8 B payload | 9.66 ns/op | [faster] | `RwLock` 20.27 ns/op | — | — | `RwLock` 18.48 ns/op | `RwLock` 18.20 ns/op |
| `SpinCell` | `read/write matrix` · 2 workers, reads only, 1 cells, 8 B payload | 39.48 ns/op | [slower] | `RwLock` 63.09 ns/op | — | — | `RwLock` 63.19 ns/op | `RwLock` 38.29 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, reads only, 1 cells, 8 B payload | 51.56 ns/op | [slower] | `RwLock` 74.58 ns/op | — | — | `RwLock` 73.13 ns/op | `RwLock` 44.62 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, reads only, 1 cells, 8 B payload | 66.72 ns/op | [slower] | `RwLock` 91.74 ns/op | — | — | `RwLock` 95.98 ns/op | `RwLock` 52.65 ns/op |
| `SpinCell` | `read/write matrix` · 16 workers, reads only, 1 cells, 8 B payload | 79.34 ns/op | [slower] | `RwLock` 96.87 ns/op | — | — | `RwLock` 105.49 ns/op | `RwLock` 53.81 ns/op |
| `SpinCell` | `read/write matrix` · 2 workers, 1 write per 8 operations, 1 cells, 8 B payload | 20.84 ns/op | [faster] | `RwLock` 35.23 ns/op | — | — | `RwLock` 24.36 ns/op | `RwLock` 23.20 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 1 cells, 8 B payload | 43.60 ns/op | [faster] | `RwLock` 132.56 ns/op | — | — | `RwLock` 113.83 ns/op | `RwLock` 110.55 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, 1 write per 2 operations, 1 cells, 8 B payload | 18.70 ns/op | [faster] | `RwLock` 168.97 ns/op | — | — | `RwLock` 320.79 ns/op | `RwLock` 235.04 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, writes only, 1 cells, 8 B payload | 20.57 ns/op | [faster] | `RwLock` 157.10 ns/op | — | — | `RwLock` 542.04 ns/op | `RwLock` 266.91 ns/op |
| `SpinCell` | `read/write matrix` · 32 workers, 1 write per 8 operations, 1 cells, 8 B payload | 100.32 ns/op | [faster] | `RwLock` 127.88 ns/op | — | — | `RwLock` 174.99 ns/op | `RwLock` 802.33 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 4096 cells, 8 B payload | 13.29 ns/op | [slower] | `RwLock` 12.36 ns/op | — | — | `RwLock` 12.03 ns/op | `RwLock` 11.41 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 4096 cells, 8 B payload | 8.25 ns/op | [slower] | `RwLock` 8.58 ns/op | — | — | `RwLock` 9.80 ns/op | `RwLock` 6.86 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 1 cells, 4096 B payload | 49.24 ns/op | [faster] | `RwLock` 64.77 ns/op | — | — | `RwLock` 67.82 ns/op | `RwLock` 54.10 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, reads only, 1 cells, 4096 B payload | 51.83 ns/op | [slower] | `RwLock` 61.49 ns/op | — | — | `RwLock` 69.52 ns/op | `RwLock` 49.49 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 1 cells, 4096 B payload | 79.60 ns/op | [faster] | `RwLock` 181.80 ns/op | — | — | `RwLock` 173.55 ns/op | `RwLock` 131.90 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, 1 write per 2 operations, 1 cells, 4096 B payload | 127.96 ns/op | [faster] | `RwLock` 285.19 ns/op | — | — | `RwLock` 514.61 ns/op | `RwLock` 368.80 ns/op |
| `WatchGuardMut` | `downcast` · acquire, downcast Box&lt;dyn Any> to usize, release | 16.53 ns/op | — | — | — | — | — | — |
| `WatchGuardMut` | `downcast only` · matching payload in a preacquired writer | 7.42 ns/op | — | — | — | — | — | — |
| `WatchGuardMut` | `downcast only` · mismatched payload in a preacquired writer | 7.42 ns/op | — | — | — | — | — | — |
| `WatchGuardMut` | `release only` · 256 preacquired RwLock writers, guard buffer retained | 5.08 ns/op | [faster] | `RwLock` 5.47 ns/op | — | — | `RwLock` 5.47 ns/op | — |
| `WatchGuardMut` | `release only` · 256 preacquired AtomicCell writers, guard buffer retained | 5.47 ns/op | — | `Mutex` 7.03 ns/op | — | — | `Mutex` 5.47 ns/op | — |
| `WatchGuardMut` | `release only` · 4096 preacquired RwLock writers, guard buffer retained | 5.30 ns/op | [faster] | `RwLock` 5.47 ns/op | — | — | `RwLock` 5.49 ns/op | — |
| `WatchGuardMut` | `release only` · 4096 preacquired AtomicCell writers, guard buffer retained | 5.27 ns/op | [slower] | `Mutex` 5.00 ns/op | — | — | `Mutex` 5.49 ns/op | — |
| `WatchGuardMut` | `RwLock handoff` · 4 workers, contended write handoff on one lock (p99) | 0.05 µs/op | [faster] | `RwLock` 8.37 µs/op | — | — | `RwLock` 6.39 µs/op | — |
| `WatchGuardMut` | `AtomicCell handoff` · 4 workers, contended write handoff on one lock (p99) | 0.17 µs/op | [faster] | `Mutex` 9.31 µs/op | — | — | `Mutex` 7.53 µs/op | — |
| `WatchGuardMut` | `RwLock handoff` · 32 workers, contended write handoff on one lock (p99) | 0.11 µs/op | [faster] | `RwLock` 48.09 µs/op | — | — | `RwLock` 75.44 µs/op | — |
| `WatchGuardMut` | `AtomicCell handoff` · 32 workers, contended write handoff on one lock (p99) | 1.61 µs/op | [faster] | `Mutex` 45.17 µs/op | — | — | `Mutex` 60.92 µs/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 1 shared lock, 8 B payload | 15.77 ns/op | [faster] | `RwLock` 18.50 ns/op | — | — | `RwLock` 17.22 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 1 shared lock, 8 B payload | 16.33 ns/op | [faster] | `Mutex` 17.64 ns/op | — | — | `Mutex` 16.80 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 4096 disjoint locks, 8 B payload | 14.66 ns/op | [faster] | `RwLock` 16.37 ns/op | — | — | `RwLock` 15.21 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 4096 disjoint locks, 8 B payload | 14.62 ns/op | [faster] | `Mutex` 17.60 ns/op | — | — | `Mutex` 15.62 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, writes only, 1 shared lock, 8 B payload | 19.56 ns/op | [faster] | `RwLock` 132.65 ns/op | — | — | `RwLock` 77.72 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, writes only, 1 shared lock, 8 B payload | 23.65 ns/op | [faster] | `Mutex` 100.46 ns/op | — | — | `Mutex` 70.36 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 1 shared lock, 8 B payload | 17.77 ns/op | [faster] | `RwLock` 101.87 ns/op | — | — | `RwLock` 76.06 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 1 shared lock, 8 B payload | 23.28 ns/op | [faster] | `Mutex` 89.50 ns/op | — | — | `Mutex` 57.25 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 6.38 ns/op | [slower] | `RwLock` 6.77 ns/op | — | — | `RwLock` 6.24 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 6.43 ns/op | [slower] | `Mutex` 6.28 ns/op | — | — | `Mutex` 6.42 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, writes only, 1 shared lock, 8 B payload | 22.56 ns/op | [faster] | `RwLock` 128.98 ns/op | — | — | `RwLock` 378.41 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, writes only, 1 shared lock, 8 B payload | 30.23 ns/op | [faster] | `Mutex` 105.02 ns/op | — | — | `Mutex` 341.39 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 4.91 ns/op | [slower] | `RwLock` 4.64 ns/op | — | — | `RwLock` 4.90 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 4.59 ns/op | [faster] | `Mutex` 4.66 ns/op | — | — | `Mutex` 4.84 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, writes only, 1 shared lock, 8 B payload | 28.12 ns/op | [faster] | `RwLock` 148.22 ns/op | — | — | `RwLock` 368.82 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, writes only, 1 shared lock, 8 B payload | 37.95 ns/op | [faster] | `Mutex` 116.40 ns/op | — | — | `Mutex` 450.96 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, one write per eight operations, 1 shared lock, 8 B payload | 30.44 ns/op | [faster] | `RwLock` 150.21 ns/op | — | — | `RwLock` 224.84 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, one write per eight operations, 1 shared lock, 8 B payload | 41.99 ns/op | [faster] | `Mutex` 115.03 ns/op | — | — | `Mutex` 494.09 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 1 shared lock, 4096 B payload | 87.21 ns/op | [slower] | `RwLock` 85.81 ns/op | — | — | `RwLock` 114.72 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 1 shared lock, 4096 B payload | 74.15 ns/op | [faster] | `Mutex` 107.22 ns/op | — | — | `Mutex` 106.56 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 1 shared lock, 4096 B payload | 64.20 ns/op | [faster] | `RwLock` 173.56 ns/op | — | — | `RwLock` 173.57 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 1 shared lock, 4096 B payload | 60.13 ns/op | [faster] | `Mutex` 148.47 ns/op | — | — | `Mutex` 289.22 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, writes only, 4096 disjoint locks, 4096 B payload | 79.81 ns/op | [slower] | `RwLock` 78.87 ns/op | — | — | `RwLock` 80.28 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, writes only, 4096 disjoint locks, 4096 B payload | 72.91 ns/op | [faster] | `Mutex` 82.86 ns/op | — | — | `Mutex` 78.56 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, writes only, 1 shared lock, 4096 B payload | 98.80 ns/op | [faster] | `RwLock` 340.53 ns/op | — | — | `RwLock` 1347.96 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, writes only, 1 shared lock, 4096 B payload | 119.14 ns/op | [faster] | `Mutex` 337.70 ns/op | — | — | `Mutex` 1277.69 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, one write per eight operations, 1 shared lock, 4096 B payload | 97.26 ns/op | [faster] | `RwLock` 222.25 ns/op | — | — | `RwLock` 314.45 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, one write per eight operations, 1 shared lock, 4096 B payload | 89.59 ns/op | [faster] | `Mutex` 223.44 ns/op | — | — | `Mutex` 1128.10 ns/op | — |
| `WatchGuardRef` | `downcast` · acquire, downcast Box&lt;dyn Any> to usize, release | 18.02 ns/op | — | — | — | — | — | — |
| `WatchGuardRef` | `Drop::drop` · release a preacquired AtomicCell reader, guard buffer retained | 8.59 ns/op | [slower] | `MutexGuard` 7.03 ns/op | — | — | — | — |
| `WatchGuardRef` | `Drop::drop` · release a preacquired RwLock reader, guard buffer retained | 8.20 ns/op | — | `RwLockReadGuard` 8.20 ns/op | — | — | — | — |

<!-- END BENCHMARK RESULTS -->
