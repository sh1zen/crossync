# Rust concurrency benchmark results

The suite compares crossync with the Rust standard library, Crossbeam,
DashMap, parking_lot, and spin. A lower time is better.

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

The benchmark profile uses `opt-level = 3`, `lto = "fat"`, and
`codegen-units = 1` for crossync and the comparison libraries.

## AtomicBuffer split transfers

Run this command to compare transfers between producers and consumers at
different queue capacities.

```sh
cargo bench -- AtomicBuffer split transfer
```

The benchmark allocates payloads and result storage before it starts the timer.
Each burst sample starts at its first push attempt.
It ends when a consumer takes the last item of that burst.
The benchmark then makes sure that the consumers received each payload once.
The retry counts give the number of full or empty results per item.

See the [benchmark studies](benchmark-studies.md) for historical results and
details about `SpinCell` and `WatchGuardMut`.

## Latest run

<!-- BEGIN BENCHMARK RESULTS -->

Crossync 0.3.0 · windows/x86_64. Median of 7 trials after one warm-up.

| crossync component | Workload | crossync | std | Crossbeam | DashMap | parking_lot | spin |
| --- | --- | ---: | --- | --- | --- | --- | --- |
| `Atomic` | `with` · usize | 14.98 ns/op | `Mutex` 12.56 ns/op | — | — | — | — |
| `Atomic` | `with_mut` / `update` · usize | 16.76 ns/op | `Mutex` 17.03 ns/op | — | — | — | — |
| `Atomic` | `replace_with` · usize | 16.96 ns/op | `Mutex` 12.83 ns/op | — | — | — | — |
| `Atomic` | `load` / `load_copy` · usize | 14.97 ns/op | `AtomicUsize` 0.53 ns/op | — | — | — | — |
| `Atomic` | `store` · usize | 16.77 ns/op | `AtomicUsize` 8.56 ns/op | — | — | — | — |
| `Atomic` | `swap` / `swap_copy` · usize | 16.79 ns/op | `AtomicUsize` 8.24 ns/op | — | — | — | — |
| `Atomic` | `compare_exchange` / `compare_exchange_weak` · usize | 15.35 ns/op | `AtomicUsize` 9.30 ns/op | — | — | — | — |
| `Atomic` | `fetch_update` · usize | 17.32 ns/op | `AtomicUsize` 11.00 ns/op | — | — | — | — |
| `Atomic` | `fetch_add` · usize | 17.22 ns/op | `AtomicUsize` 10.16 ns/op | — | — | — | — |
| `Atomic` | `fetch_sub` · usize, decrement from 100,000 | 16.60 ns/op | `AtomicUsize` 7.99 ns/op | — | — | — | — |
| `Atomic` | `fetch_and_bits` · usize | 16.39 ns/op | `AtomicUsize` 10.89 ns/op | — | — | — | — |
| `Atomic` | `fetch_or_bits` · usize | 16.32 ns/op | `AtomicUsize` 11.13 ns/op | — | — | — | — |
| `Atomic` | `fetch_xor_bits` · usize | 16.66 ns/op | `AtomicUsize` 10.98 ns/op | — | — | — | — |
| `Atomic` | `fetch_max` · usize | 16.44 ns/op | `AtomicUsize` 11.29 ns/op | — | — | — | — |
| `Atomic` | `fetch_min` · usize, decreasing operands | 16.33 ns/op | `AtomicUsize` 11.54 ns/op | — | — | — | — |
| `Atomic` | `fetch_and` · bool | 16.49 ns/op | `AtomicBool` 10.74 ns/op | — | — | — | — |
| `Atomic` | `fetch_or` · bool | 17.34 ns/op | `AtomicBool` 10.71 ns/op | — | — | — | — |
| `Atomic` | `fetch_xor` · bool | 17.35 ns/op | `AtomicBool` 10.69 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · bool | 16.13 ns/op | `AtomicBool` 8.48 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · i32 | 17.37 ns/op | `AtomicI32` 11.06 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · usize | 15.99 ns/op | `AtomicUsize` 10.95 ns/op | — | — | — | — |
| `Atomic` | `fetch_nand` · u128 | 17.84 ns/op | `Mutex` 15.88 ns/op | — | — | — | — |
| `Atomic` | `push_str` · String, initially 16 bytes | 15.55 ns/op | `Mutex` 15.00 ns/op | — | — | — | — |
| `Atomic` | `clear` · String, initially 16 bytes | 12.89 ns/op | `Mutex` 12.89 ns/op | — | — | — | — |
| `Atomic` | `load` · clone a 16-byte String | 50.49 ns/op | `Mutex` 55.78 ns/op | — | — | — | — |
| `Atomic` | `push` · Vec&lt;usize>, initially 8 elements | 14.25 ns/op | `Mutex` 14.35 ns/op | — | — | — | — |
| `Atomic` | `pop` · Vec&lt;usize>, initially 8 elements | 13.28 ns/op | `Mutex` 15.62 ns/op | — | — | — | — |
| `Atomic` | `clear` · Vec&lt;usize>, initially 8 elements | 12.50 ns/op | `Mutex` 13.67 ns/op | — | — | — | — |
| `Atomic` | `extend` · Vec&lt;usize>, initially 8 elements | 16.95 ns/op | `Mutex` 17.30 ns/op | — | — | — | — |
| `Atomic` | `take` · Option&lt;usize>, initially Some(1) | 19.53 ns/op | `Mutex` 19.53 ns/op | — | — | — | — |
| `Atomic` | `replace` · Option&lt;usize>, initially Some(1) | 13.99 ns/op | `Mutex` 16.48 ns/op | — | — | — | — |
| `Atomic` | `fetch_add` · 4 writers, one shared counter | 14.28 ns/op | `AtomicUsize` 10.71 ns/op<br>`Mutex` 69.46 ns/op | — | — | — | — |
| `AtomicArray` | `new` / `Default::default` · empty, 32 slots, construct and drop | 129.69 ns/op | `Mutex<Vec>` 28.52 ns/op | — | — | — | — |
| `AtomicArray` | `with_capacity` · empty, 256 slots, construct and drop | 162.50 ns/op | `Mutex<Vec>` 31.25 ns/op | — | — | — | — |
| `AtomicArray` | `init_with` · initialize 256 usize values and drop | 292.58 ns/op | `Mutex<Vec>` 155.08 ns/op | — | — | — | — |
| `AtomicArray` | `init_with` · initialize 64 values of 4 KiB each and drop | 8601.56 ns/op | `Mutex<Vec>` 5331.25 ns/op | — | — | — | — |
| `AtomicArray` | `push` · append 256 values into preallocated storage | 22.66 ns/op | `Mutex<Vec>` 10.16 ns/op | — | — | — | — |
| `AtomicArray` | `reset_with` · replace 256 elements with new storage | 214.45 ns/op | `Mutex<Vec>` 166.41 ns/op | — | — | — | — |
| `AtomicArray` | `len` · 256 elements | 0.49 ns/op | `Mutex<Vec>` 11.51 ns/op | — | — | — | — |
| `AtomicArray` | `capacity` · 256 slots | 15.09 ns/op | `Mutex<Vec>` 13.38 ns/op | — | — | — | — |
| `AtomicArray` | `get` · guarded indexed copy | 35.01 ns/op | `Mutex<Vec>` 13.48 ns/op | — | — | — | — |
| `AtomicArray` | `get_mut` · guarded indexed write | 27.28 ns/op | `Mutex<Vec>` 13.64 ns/op | — | — | — | — |
| `AtomicArray` | `get` · out-of-bounds index in a populated array | 12.97 ns/op | `Mutex<Vec>` 10.50 ns/op | — | — | — | — |
| `AtomicArray` | `as_vec` · clone 256 usize values into a Vec | 2900.39 ns/op | `Mutex<Vec>` 86.72 ns/op | — | — | — | — |
| `AtomicArray` | `for_each` · read all 256 elements | 2891.80 ns/op | `Mutex<Vec>` 94.53 ns/op | — | — | — | — |
| `AtomicArray` | `for_each_mut` · increment all 256 elements | 3098.83 ns/op | `Mutex<Vec>` 56.64 ns/op | — | — | — | — |
| `AtomicArray` | `chunk_indices` · split 256 indices into up to 6 chunks | 39.06 ns/op | `Mutex<Vec>` 40.23 ns/op | — | — | — | — |
| `AtomicArray` | `FromIterator::from_iter` · collect 256 values and drop | 391.41 ns/op | `Mutex<Vec>` 55.86 ns/op | — | — | — | — |
| `AtomicArray` | `FromIterator::from_iter` · collect 256 filtered values with unknown length and drop | 1022.66 ns/op | `Mutex<Vec>` 703.91 ns/op | — | — | — | — |
| `AtomicArray` | `FromIterator::from_iter` · collect four 2 KiB values with 32 slots and drop | 392.97 ns/op | `Mutex<Vec>` 242.19 ns/op | — | — | — | — |
| `AtomicArray` | `Drop::drop` · last handle with 256 elements | 96.88 ns/op | `Arc<Mutex<Vec>>` 39.45 ns/op | — | — | — | — |
| `AtomicArray` | `Drop::drop` · last handle with 8 boxed values in 4,096 slots | 409.38 ns/op | `Arc<Mutex<Vec>>` 223.44 ns/op | — | — | — | — |
| `AtomicArray` | `get_mut` · 4 writers, disjoint initialized slots | 44.94 ns/op | `RwLock<Vec>` 87.86 ns/op<br>`Vec<Mutex>` 5.20 ns/op | — | — | — | — |
| `AtomicBuffer` | `new` / `Default::default` · construct and drop 32 empty slots | 111.72 ns/op | — | `ArrayQueue` 37.11 ns/op | — | — | — |
| `AtomicBuffer` | `with_capacity` · construct 256 empty slots and retain the queue | 131.64 ns/op | — | `ArrayQueue` 103.91 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · destroy a queue with 256 empty slots | 20.31 ns/op | — | `ArrayQueue` 17.58 ns/op | — | — | — |
| `AtomicBuffer` | `push_box` / `push` · transfer preallocated Box | 5.86 ns/op | — | `ArrayQueue` 7.03 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` / `pop` / `try_pop_weak` · pop and drop one Box | 42.97 ns/op | — | `ArrayQueue` 37.50 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` / `pop` / `try_pop_weak` · poll empty one-slot buffer | 0.79 ns/op | — | `ArrayQueue` 7.16 ns/op | — | — | — |
| `AtomicBuffer` | `pop_box` / `pop` / `try_pop_weak` · pop and drop one Box from a one-slot buffer | 26.95 ns/op | — | `ArrayQueue` 21.09 ns/op | — | — | — |
| `AtomicBuffer` | `len_approx` · stable queue with 256 entries | 0.71 ns/op | — | `ArrayQueue` 1.19 ns/op | — | — | — |
| `AtomicBuffer` | `is_empty_fast` · stable queue with 256 entries | 0.66 ns/op | — | `ArrayQueue` 0.51 ns/op | — | — | — |
| `AtomicBuffer` | `drain_all` · consume iterator and free all 256 boxes | 4074.22 ns/op | — | `ArrayQueue` 4086.72 ns/op | — | — | — |
| `AtomicBuffer` | `drain_to_vec` · collect 256 pointers, then free all boxes | 3674.61 ns/op | — | `ArrayQueue` 6156.64 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · last handle with 256 boxed values | 3108.59 ns/op | — | `Arc<ArrayQueue>` 3107.81 ns/op | — | — | — |
| `AtomicBuffer` | `Drop::drop` · last handle with 8 boxed values in 4,096 slots | 214.06 ns/op | — | `Arc<ArrayQueue>` 239.06 ns/op | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 1 | 121.16 ns/item | — | `ArrayQueue` 165.02 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 1 (p99) | 18.70 µs/burst | — | `ArrayQueue` 20.20 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 1 | 1.02 retries/item | — | `ArrayQueue` 1.08 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 1 | 0.97 retries/item | — | `ArrayQueue` 1.04 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 2 | 188.53 ns/item | — | `ArrayQueue` 133.89 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 2 (p99) | 115.50 µs/burst | — | `ArrayQueue` 26.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 2 | 1.94 retries/item | — | `ArrayQueue` 0.44 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 2 | 0.57 retries/item | — | `ArrayQueue` 0.23 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 32 | 31.26 ns/item | — | `ArrayQueue` 39.10 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 32 (p99) | 3.80 µs/burst | — | `ArrayQueue` 5.20 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 32 | 0.04 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 32 | 0.00 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 256 | 31.48 ns/item | — | `ArrayQueue` 51.15 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 256 (p99) | 13.00 µs/burst | — | `ArrayQueue` 20.50 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 256 | 0.06 retries/item | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 256 | 0.00 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 1+1 split transfer, capacity 4096 | 13.10 ns/item | — | `ArrayQueue` 13.43 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 1+1 split transfer, capacity 4096 (p99) | 11.40 µs/burst | — | `ArrayQueue` 29.10 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 1+1 split transfer, capacity 4096 | 0.00 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 1+1 split transfer, capacity 4096 | 0.00 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 1 | 127.87 ns/item | — | `ArrayQueue` 204.72 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 1 (p99) | 36.10 µs/burst | — | `ArrayQueue` 86.30 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 1 | 1.22 retries/item | — | `ArrayQueue` 1.17 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 1 | 1.06 retries/item | — | `ArrayQueue` 1.13 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 2 | 141.61 ns/item | — | `ArrayQueue` 132.95 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 2 (p99) | 20.10 µs/burst | — | `ArrayQueue` 63.00 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 2 | 0.60 retries/item | — | `ArrayQueue` 0.20 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 2 | 0.26 retries/item | — | `ArrayQueue` 0.21 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 32 | 89.65 ns/item | — | `ArrayQueue` 42.29 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 32 (p99) | 19.30 µs/burst | — | `ArrayQueue` 30.10 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 32 | 0.25 retries/item | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 32 | 0.00 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 256 | 80.46 ns/item | — | `ArrayQueue` 34.88 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 256 (p99) | 36.00 µs/burst | — | `ArrayQueue` 34.20 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 256 | 0.17 retries/item | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 256 | 0.00 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 2+2 split transfer, capacity 4096 | 72.02 ns/item | — | `ArrayQueue` 18.88 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 2+2 split transfer, capacity 4096 (p99) | 387.30 µs/burst | — | `ArrayQueue` 46.20 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 2+2 split transfer, capacity 4096 | 0.08 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 2+2 split transfer, capacity 4096 | 0.00 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 1 | 160.66 ns/item | — | `ArrayQueue` 212.56 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 1 (p99) | 84.70 µs/burst | — | `ArrayQueue` 147.80 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 1 | 1.42 retries/item | — | `ArrayQueue` 1.23 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 1 | 1.43 retries/item | — | `ArrayQueue` 1.19 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 2 | 202.62 ns/item | — | `ArrayQueue` 159.34 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 2 (p99) | 869.90 µs/burst | — | `ArrayQueue` 118.80 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 2 | 0.70 retries/item | — | `ArrayQueue` 0.15 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 2 | 0.50 retries/item | — | `ArrayQueue` 0.18 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 32 | 147.12 ns/item | — | `ArrayQueue` 79.68 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 32 (p99) | 821.60 µs/burst | — | `ArrayQueue` 76.70 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 32 | 0.27 retries/item | — | `ArrayQueue` 0.02 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 32 | 0.01 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 256 | 131.37 ns/item | — | `ArrayQueue` 61.61 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 256 (p99) | 550.20 µs/burst | — | `ArrayQueue` 96.10 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 256 | 0.31 retries/item | — | `ArrayQueue` 0.01 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 256 | 0.00 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4+4 split transfer, capacity 4096 | 121.14 ns/item | — | `ArrayQueue` 31.51 ns/item | — | — | — |
| `AtomicBuffer` | `burst delivery latency` · 4+4 split transfer, capacity 4096 (p99) | 552.80 µs/burst | — | `ArrayQueue` 122.80 µs/burst | — | — | — |
| `AtomicBuffer` | `full queue` · 4+4 split transfer, capacity 4096 | 0.18 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `empty queue` · 4+4 split transfer, capacity 4096 | 0.00 retries/item | — | `ArrayQueue` 0.00 retries/item | — | — | — |
| `AtomicBuffer` | `push_box + pop_box` · 4 threads, Box round trip, 256-slot capacity | 48.53 ns/pair | — | `ArrayQueue` 111.19 ns/pair | — | — | — |
| `AtomicCell` | `new` · usize, construct and drop | 40.12 ns/op | `Arc<Mutex>` 47.21 ns/op | `AtomicCell` 0.31 ns/op | — | — | — |
| `AtomicCell` | `get` / `with` · usize | 13.74 ns/op | `Mutex` 11.64 ns/op | — | — | — | — |
| `AtomicCell` | `get_mut` / `with_mut` / `update` · usize | 13.52 ns/op | `Mutex` 15.45 ns/op | — | — | — | — |
| `AtomicCell` | `into_inner` · usize, sole owner | 62.89 ns/op | `Arc<Mutex>` 26.95 ns/op | `AtomicCell` 0.78 ns/op | — | — | — |
| `AtomicCell` | `swap` · usize | 13.89 ns/op | — | `AtomicCell` 8.78 ns/op | — | — | — |
| `AtomicCell` | `store` · usize | 13.46 ns/op | — | `AtomicCell` 0.37 ns/op | — | — | — |
| `AtomicCell` | `compare_exchange` · usize | 11.55 ns/op | — | `AtomicCell` 7.88 ns/op | — | — | — |
| `AtomicCell` | `compare_exchange` · usize, mismatch and drop returned guard | 11.50 ns/op | — | — | — | — | — |
| `AtomicCell` | `Clone::clone` · clone and drop nonfinal handle | 11.22 ns/op | `Arc<Mutex>` 11.22 ns/op | — | — | — | — |
| `AtomicCell` | `Drop::drop` · last handle, usize | 57.03 ns/op | `Arc<Mutex>` 37.11 ns/op | — | — | — | — |
| `AtomicCell` | `swap` · 4 writers, one shared usize | 12.76 ns/op | `Mutex` 72.92 ns/op | `AtomicCell` 18.23 ns/op | — | — | — |
| `AtomicHashMap` | `new` / `Default::default` · default configuration, construct and drop | 349.22 ns/op | — | — | `DashMap` 145.70 ns/op | — | — |
| `AtomicHashMap` | `with_capacity` · hint of 256 entries, construct and drop | 300.78 ns/op | — | — | `DashMap` 2778.91 ns/op | — | — |
| `AtomicHashMap` | `with_capacity` · hint of 4,096 entries, construct and drop | 267.58 ns/op | — | — | `DashMap` 3022.27 ns/op | — | — |
| `AtomicHashMap` | `with_capacity` · hint of 65,536 entries, construct and drop | 443.75 ns/op | — | — | `DashMap` 33556.25 ns/op | — | — |
| `AtomicHashMap` | `with_shard_amount` · 16 shards, construct and drop | 226.56 ns/op | — | — | `DashMap` 93.36 ns/op | — | — |
| `AtomicHashMap` | `with_hasher` · RandomState, construct and drop | 397.66 ns/op | — | — | `DashMap` 199.22 ns/op | — | — |
| `AtomicHashMap` | `with_capacity_and_hasher` · 256 entry hint, RandomState, construct and drop | 414.84 ns/op | — | — | `DashMap` 4214.84 ns/op | — | — |
| `AtomicHashMap` | `with_capacity_hasher_and_shard_amount` · 256 entry hint, RandomState, 16 shards, construct and drop | 202.73 ns/op | — | — | `DashMap` 1123.83 ns/op | — | — |
| `AtomicHashMap` | `insert` · replace existing value | 29.52 ns/op | `RwLock<HashMap>` 26.98 ns/op | — | `(64 shards)` 23.86 ns/op | — | — |
| `AtomicHashMap` | `get` · guarded copy for an existing key | 23.45 ns/op | `RwLock<HashMap>` 18.23 ns/op | — | `(64 shards)` 17.09 ns/op | — | — |
| `AtomicHashMap` | `get_mut` · guarded write for an existing key | 15.80 ns/op | `RwLock<HashMap>` 15.99 ns/op | — | `(64 shards)` 16.64 ns/op | — | — |
| `AtomicHashMap` | `contains_key` · existing key | 16.75 ns/op | `RwLock<HashMap>` 18.69 ns/op | — | `(64 shards)` 17.24 ns/op | — | — |
| `AtomicHashMap` | `len` · 256 entries | 10.34 ns/op | `RwLock<HashMap>` 12.83 ns/op | — | `(64 shards)` 605.21 ns/op | — | — |
| `AtomicHashMap` | `is_empty` · 256 entries | 0.98 ns/op | `RwLock<HashMap>` 13.78 ns/op | — | `(64 shards)` 645.55 ns/op | — | — |
| `AtomicHashMap` | `capacity` · query capacity of populated map | 0.74 ns/op | `RwLock<HashMap>` 16.58 ns/op | — | `(64 shards)` 714.62 ns/op | — | — |
| `AtomicHashMap` | `remove` · remove an existing key and return value | 390.23 ns/op | `RwLock<HashMap>` 73.05 ns/op | — | `(64 shards)` 116.80 ns/op | — | — |
| `AtomicHashMap` | `insert` · insert 256 new key/value pairs | 78.52 ns/op | `RwLock<HashMap>` 51.56 ns/op | — | `(64 shards)` 55.08 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear 256 key/value pairs | 16700.39 ns/op | `RwLock<HashMap>` 39.84 ns/op | — | `(64 shards)` 3316.41 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair | 263.28 ns/op | `RwLock<HashMap>` 13.67 ns/op | — | `(64 shards)` 759.38 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair, 4,096-entry capacity hint | 231.25 ns/op | `RwLock<HashMap>` 162.50 ns/op | — | `(64 shards)` 825.00 ns/op | — | — |
| `AtomicHashMap` | `clear` · clear one key/value pair, 65,536-entry capacity hint | 256.25 ns/op | `RwLock<HashMap>` 4575.00 ns/op | — | `(64 shards)` 937.50 ns/op | — | — |
| `AtomicHashMap` | `clear + insert` · clear and refill 256 key/value pairs | 29246.88 ns/op | `RwLock<HashMap>` 5034.38 ns/op | — | `(64 shards)` 10598.44 ns/op | — | — |
| `AtomicHashMap` | `as_vec` · collect 256 key/value pairs (order unspecified) | 4767.97 ns/op | `RwLock<HashMap>` 322.66 ns/op | — | `(64 shards)` 8837.89 ns/op | — | — |
| `AtomicHashMap` | `hasher` · borrow builder under guard | 15.60 ns/op | — | — | — | — | — |
| `AtomicHashMap` | `Drop::drop` · last handle with 256 entries | 19410.55 ns/op | — | — | `Arc<DashMap>` 4364.84 ns/op | — | — |
| `AtomicHashMap` | `Drop::drop` · last handle with one entry, 4,096-entry capacity hint | 560.94 ns/op | — | — | `Arc<DashMap>` 3801.56 ns/op | — | — |
| `AtomicHashMap` | `get` · miss in a reserved map with 16 keys and a 4,096-entry capacity hint | 24.08 ns/op | `RwLock<HashMap>` 29.84 ns/op | — | `(64 shards)` 29.33 ns/op | — | — |
| `AtomicHashMap` | `get + insert` · 4 threads, 50% lookup and 50% replace, 256 keys | 23.09 ns/op | `RwLock<HashMap>` 147.94 ns/op | — | `(64 shards)` 16.82 ns/op | — | — |
| `AtomicVec` | `new` / `Default::default` · empty FIFO, construct and drop | 676.56 ns/op | `Mutex<VecDeque>` 1.17 ns/op | `SegQueue` 7.81 ns/op | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 256 elements, construct and drop | 1156.64 ns/op | `Mutex<VecDeque>` 36.33 ns/op | — | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 2,048 elements, construct and drop | 7730.08 ns/op | `Mutex<VecDeque>` 37.11 ns/op | — | — | — | — |
| `AtomicVec` | `with_capacity` · hint of 2,048 16 KiB elements, construct and drop | 373215.62 ns/op | `Mutex<VecDeque>` 17509.38 ns/op | — | — | — | — |
| `AtomicVec` | `with_capacity + push_batch` · reserve and fill 256 16 KiB elements, then drop | 200325.00 ns/op | `Mutex<VecDeque>` 1024612.50 ns/op | — | — | — | — |
| `AtomicVec` | `init_with` · initialize 256 usize values and drop | 1744.92 ns/op | `Mutex<VecDeque>` 228.52 ns/op | — | — | — | — |
| `AtomicVec` | `push` · first block rollover, append after 30 values | 191.80 ns/op | `Mutex<VecDeque>` 141.80 ns/op | `SegQueue` 73.05 ns/op | — | — | — |
| `AtomicVec` | `push_batch` · append a batch of 64 values to an empty FIFO | 1492.58 ns/op | `Mutex<VecDeque>` 96.09 ns/op | — | — | — | — |
| `AtomicVec` | `pop` · empty FIFO | 20.24 ns/op | `Mutex<VecDeque>` 13.78 ns/op | `SegQueue` 9.36 ns/op | — | — | — |
| `AtomicVec` | `pop` · remove oldest value from a prefilled FIFO | 72.66 ns/op | `Mutex<VecDeque>` 15.23 ns/op | `SegQueue` 25.00 ns/op | — | — | — |
| `AtomicVec` | `pop + push` · rotate a FIFO with 8 queued values | 41.99 ns/pair | `Mutex<VecDeque>` 24.83 ns/pair | `SegQueue` 30.32 ns/pair | — | — | — |
| `AtomicVec` | `pop_batch` · return 8 oldest values in a Vec | 128.52 ns/op | `Mutex<VecDeque>` 58.59 ns/op | — | — | — | — |
| `AtomicVec` | `pop_batch` · return 64 oldest values in a Vec | 319.53 ns/op | `Mutex<VecDeque>` 132.42 ns/op | — | — | — | — |
| `AtomicVec` | `drain` · consume all queued values into a Vec | 907.42 ns/op | `Mutex<VecDeque>` 371.88 ns/op | — | — | — | — |
| `AtomicVec` | `as_vec` · consume all queued values into a Vec | 817.97 ns/op | `Mutex<VecDeque>` 368.75 ns/op | — | — | — | — |
| `AtomicVec` | `drain` · consume all 4,096 queued values into a Vec | 20159.38 ns/op | `Mutex<VecDeque>` 6212.50 ns/op | `SegQueue` 62556.25 ns/op | — | — | — |
| `AtomicVec` | `reset_with` · replace 256 values with new values | 712.11 ns/op | `Mutex<VecDeque>` 150.39 ns/op | — | — | — | — |
| `AtomicVec` | `len` · 256 elements | 1.19 ns/op | `Mutex<VecDeque>` 12.76 ns/op | — | — | — | — |
| `AtomicVec` | `capacity` · 256 elements, block-based capacity | 0.70 ns/op | — | — | — | — | — |
| `AtomicVec` | `get` · copy a value by index | 47.75 ns/op | `Mutex<VecDeque>` 12.72 ns/op | — | — | — | — |
| `AtomicVec` | `swap` · exchange first and last positions | 48.66 ns/op | `Mutex<VecDeque>` 14.70 ns/op | — | — | — | — |
| `AtomicVec` | `remove` · remove middle element | 341.02 ns/op | `Mutex<VecDeque>` 25.78 ns/op | — | — | — | — |
| `AtomicVec` | `reverse` · reverse all 256 elements | 414.84 ns/op | `Mutex<VecDeque>` 197.66 ns/op | — | — | — | — |
| `AtomicVec` | `index_of` · search for an element | 136.51 ns/op | `Mutex<VecDeque>` 50.77 ns/op | — | — | — | — |
| `AtomicVec` | `find` · search and copy an element | 127.70 ns/op | `Mutex<VecDeque>` 61.51 ns/op | — | — | — | — |
| `AtomicVec` | `for_each` · read all 256 elements | 192.58 ns/op | `Mutex<VecDeque>` 76.17 ns/op | — | — | — | — |
| `AtomicVec` | `fold` · sum all 256 elements | 194.92 ns/op | `Mutex<VecDeque>` 38.67 ns/op | — | — | — | — |
| `AtomicVec` | `reduce` · reduce all 256 elements with addition | 221.09 ns/op | `Mutex<VecDeque>` 41.80 ns/op | — | — | — | — |
| `AtomicVec` | `FromIterator::from_iter` · collect 256 values and drop | 1030.47 ns/op | `Mutex<VecDeque>` 53.91 ns/op | — | — | — | — |
| `AtomicVec` | `FromIterator::from_iter` · collect 256 filtered values with unknown length and drop | 1178.12 ns/op | `Mutex<VecDeque>` 683.98 ns/op | — | — | — | — |
| `AtomicVec` | `Drop::drop` · last handle with 256 queued values | 289.45 ns/op | `Arc<Mutex<VecDeque>>` 36.33 ns/op | — | — | — | — |
| `AtomicVec` | `push` · 1 writer, 1.2M appends from empty | 27.84 ns/push | `Mutex<Vec>` 21.86 ns/push | `SegQueue` 20.92 ns/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M appends from empty | 27.31 ns/push | `Mutex<Vec>` 109.54 ns/push | `SegQueue` 20.76 ns/push | — | — | — |
| `AtomicVec` | `push` · 12 writers, 1.2M appends from empty | 25.81 ns/push | `Mutex<Vec>` 83.14 ns/push | `SegQueue` 22.79 ns/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M byte appends from empty | 19.37 ns/push | `Mutex<Vec>` 73.52 ns/push | `SegQueue` 15.31 ns/push | — | — | — |
| `AtomicVec` | `push + pop` · 4 threads, shared FIFO round trip | 49.69 ns/pair | `Mutex<VecDeque>` 182.20 ns/pair | `SegQueue` 35.21 ns/pair | — | — | — |
| `AtomicVec` | `pop_batch` · 4 consumers, remove batches of 64 values from a prefilled FIFO | 667.87 ns/batch | `Mutex<VecDeque>` 327.93 ns/batch | `SegQueue` 1186.62 ns/batch | — | — | — |
| `AtomicVec` | `push` · 1 writer, 1.2M appends from empty (p99) | 0.10 µs/push | `Mutex<Vec>` 0.10 µs/push | `SegQueue` 0.10 µs/push | — | — | — |
| `AtomicVec` | `push` · 4 writers, 1.2M appends from empty (p99) | 0.10 µs/push | `Mutex<Vec>` 8.40 µs/push | `SegQueue` 0.10 µs/push | — | — | — |
| `AtomicVec` | `push` · 12 writers, 1.2M appends from empty (p99) | 0.20 µs/push | `Mutex<Vec>` 51.10 µs/push | `SegQueue` 0.20 µs/push | — | — | — |
| `Barrier` | `new` / `Default::default` · default one-shot barrier, construct and drop | 49.87 ns/op | — | — | — | — | — |
| `Barrier` | `with_capacity` · four participants per phase, construct and drop | 50.30 ns/op | `Arc<std Barrier>` 52.95 ns/op | — | — | — | — |
| `Barrier` | `wait` · one participant, repeated phases | 8.43 ns/op | `Barrier` 29.87 ns/op | — | — | — | — |
| `Barrier` | `release` · advance a phase with no waiters | 12.17 ns/op | — | — | — | — | — |
| `Barrier` | `wait` · 2 participants, 4,000 phases | 102.20 ns/phase | `Barrier` 319.80 ns/phase | — | — | — | — |
| `Barrier` | `wait` · 4 participants, 4,000 phases | 389.80 ns/phase | `Barrier` 1248.35 ns/phase | — | — | — | — |
| `Barrier` | `wait` · 8 participants, 4,000 phases | 687.27 ns/phase | `Barrier` 8098.32 ns/phase | — | — | — | — |
| `Mpmc` | `new` · unbounded channel, construct and drop | 49.22 ns/op | — | `channel` 103.12 ns/op | — | — | — |
| `Mpmc` | `bounded` · 256-slot channel, construct and drop | 48.83 ns/op | — | `channel` 349.61 ns/op | — | — | — |
| `Mpmc` | `bounded` · one-slot channel, construct and drop | 48.83 ns/op | — | `channel` 182.42 ns/op | — | — | — |
| `Mpmc` | `bounded + send + try_recv + drop` · one-slot channel, full lifecycle | 118.36 ns/op | — | `channel` 199.61 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · unbounded channel, first value | 208.20 ns/op | — | `channel` 91.80 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · one-slot channel, first value | 63.67 ns/op | — | `channel` 24.22 ns/op | — | — | — |
| `Mpmc` | `send` · unbounded channel, 100,000 successful sends | 39.59 ns/op | — | `try_send` 21.64 ns/op | — | — | — |
| `Mpmc` | `send` · bounded channel full, return unsent value | 2.50 ns/op | — | `try_send` 8.79 ns/op | — | — | — |
| `Mpmc` | `try_recv` · queued value | 26.56 ns/op | — | `channel` 26.95 ns/op | — | — | — |
| `Mpmc` | `try_recv` · empty open channel | 0.94 ns/op | — | `channel` 10.99 ns/op | — | — | — |
| `Mpmc` | `try_recv` · empty after close and drain | 12.76 ns/op | — | `channel` 12.72 ns/op | — | — | — |
| `Mpmc` | `recv` · queued value, no blocking | 35.16 ns/op | — | `channel` 31.25 ns/op | — | — | — |
| `Mpmc` | `close` · close empty channel without waiters | 23.83 ns/op | — | — | — | — | — |
| `Mpmc` | `close` · close a previously used, drained unbounded channel without waiters | 70.70 ns/op | — | — | — | — | — |
| `Mpmc` | `Clone::clone` · clone and drop a live bidirectional handle | 14.54 ns/op | — | `sender + receiver` 28.73 ns/op | — | — | — |
| `Mpmc` | `Drop::drop` · last handle to an empty unbounded channel | 43.36 ns/op | — | `sender + receiver` 125.39 ns/op | — | — | — |
| `Mpmc` | `send + try_recv` · unbounded channel, first 4 KiB message | 718.75 ns/op | — | `channel` 6290.62 ns/op | — | — | — |
| `Mpmc` | `send + recv` · one producer and one consumer, unbounded | 47.20 ns/message | — | `channel` 27.29 ns/message | — | — | — |
| `Mpmc` | `send + recv` · one producer and one consumer, one-slot channel | 362.47 ns/message | — | `channel` 153.45 ns/message | — | — | — |
| `Mpmc` | `send + recv` · two producers and two consumers, unbounded | 51.02 ns/message | — | `channel` 32.30 ns/message | — | — | — |
| `RwLock` | `new` · usize, construct and drop | 70.05 ns/op | `Arc<std RwLock>` 70.78 ns/op | — | — | `Arc<parking_lot RwLock>` 56.12 ns/op | — |
| `RwLock` | `lock_exclusive` · uncontended write | 12.52 ns/op | `RwLock` 16.43 ns/op | — | — | `RwLock` 16.61 ns/op | — |
| `RwLock` | `try_lock` / `try_with_exclusive` · successful write acquisition | 12.53 ns/op | `RwLock` 18.74 ns/op | — | — | `RwLock` 16.69 ns/op | — |
| `RwLock` | `lock_shared` · uncontended read | 21.03 ns/op | `RwLock` 17.09 ns/op | — | — | `RwLock` 18.50 ns/op | — |
| `RwLock` | `try_lock_shared` / `try_with_shared` · successful read acquisition | 20.58 ns/op | `RwLock` 17.80 ns/op | — | — | `RwLock` 18.98 ns/op | — |
| `RwLock` | `Drop::drop` · last handle, usize | 25.00 ns/op | `Arc<std RwLock>` 27.73 ns/op | — | — | — | — |
| `RwLock` | `lock_shared + lock_exclusive` · 3 readers and 1 writer, shared usize | 36.35 ns/op | `RwLock` 72.35 ns/op | — | — | `RwLock` 48.89 ns/op | — |
| `RwLock` | `lock_shared` · 4 readers, one shared usize | 49.84 ns/op | `RwLock` 56.04 ns/op | — | — | `RwLock` 57.43 ns/op | — |
| `SCondVar` | `new` · construct and drop | 0.46 ns/op | `Condvar` 0.30 ns/op | — | — | `Condvar` 0.30 ns/op | — |
| `SCondVar` | `wait_until` · predicate already true | 30.48 ns/op | — | — | — | — | — |
| `SCondVar` | `wait_for_waiters` · zero timeout, no waiters | 65.46 ns/op | — | — | — | — | — |
| `SCondVar` | `notify_one` · no waiters | 0.43 ns/op | `Condvar` 17.94 ns/op | — | — | `Condvar` 0.70 ns/op | — |
| `SpinCell` | `new` · usize, construct and drop | 0.89 ns/op | — | — | — | — | `RwLock` 0.44 ns/op |
| `SpinCell` | `unlock_exclusive` · release preacquired writer | 2.34 ns/op | — | — | — | — | `RwLock` 5.86 ns/op |
| `SpinCell` | `unlock_shared` · release preacquired reader | 7.03 ns/op | — | — | — | — | `RwLock` 5.86 ns/op |
| `SpinCell` | `unlock_all_shared` · release four preacquired readers | 5.86 ns/op | — | — | — | — | `RwLock` 23.44 ns/op |
| `SpinCell` | `lock_shared + lock_exclusive` · 3 readers and 1 writer, shared usize | 12.33 ns/op | — | — | — | — | `RwLock` 41.64 ns/op |
| `SpinCell` | `lock_shared` · 4 readers, one shared usize | 25.18 ns/op | — | — | — | — | `RwLock` 37.67 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 1 cells, 8 B payload | 14.16 ns/op | `RwLock` 19.47 ns/op | — | — | `RwLock` 20.54 ns/op | `RwLock` 14.30 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, writes only, 1 cells, 8 B payload | 9.57 ns/op | `RwLock` 20.47 ns/op | — | — | `RwLock` 19.21 ns/op | `RwLock` 18.77 ns/op |
| `SpinCell` | `read/write matrix` · 2 workers, reads only, 1 cells, 8 B payload | 21.30 ns/op | `RwLock` 67.78 ns/op | — | — | `RwLock` 66.97 ns/op | `RwLock` 32.73 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, reads only, 1 cells, 8 B payload | 45.00 ns/op | `RwLock` 71.37 ns/op | — | — | `RwLock` 72.48 ns/op | `RwLock` 49.79 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, reads only, 1 cells, 8 B payload | 61.16 ns/op | `RwLock` 82.49 ns/op | — | — | `RwLock` 90.27 ns/op | `RwLock` 52.33 ns/op |
| `SpinCell` | `read/write matrix` · 16 workers, reads only, 1 cells, 8 B payload | 68.22 ns/op | `RwLock` 86.48 ns/op | — | — | `RwLock` 94.08 ns/op | `RwLock` 47.32 ns/op |
| `SpinCell` | `read/write matrix` · 2 workers, 1 write per 8 operations, 1 cells, 8 B payload | 19.06 ns/op | `RwLock` 45.52 ns/op | — | — | `RwLock` 43.60 ns/op | `RwLock` 40.81 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 1 cells, 8 B payload | 21.52 ns/op | `RwLock` 103.98 ns/op | — | — | `RwLock` 88.78 ns/op | `RwLock` 80.45 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, 1 write per 2 operations, 1 cells, 8 B payload | 17.45 ns/op | `RwLock` 132.86 ns/op | — | — | `RwLock` 225.80 ns/op | `RwLock` 168.70 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, writes only, 1 cells, 8 B payload | 9.89 ns/op | `RwLock` 98.54 ns/op | — | — | `RwLock` 378.84 ns/op | `RwLock` 152.79 ns/op |
| `SpinCell` | `read/write matrix` · 32 workers, 1 write per 8 operations, 1 cells, 8 B payload | 76.50 ns/op | `RwLock` 110.24 ns/op | — | — | `RwLock` 180.80 ns/op | `RwLock` 526.48 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 4096 cells, 8 B payload | 9.78 ns/op | `RwLock` 10.01 ns/op | — | — | `RwLock` 10.02 ns/op | `RwLock` 9.15 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 4096 cells, 8 B payload | 6.96 ns/op | `RwLock` 6.88 ns/op | — | — | `RwLock` 6.81 ns/op | `RwLock` 6.30 ns/op |
| `SpinCell` | `read/write matrix` · 1 workers, reads only, 1 cells, 4096 B payload | 47.91 ns/op | `RwLock` 45.77 ns/op | — | — | `RwLock` 54.14 ns/op | `RwLock` 68.46 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, reads only, 1 cells, 4096 B payload | 65.15 ns/op | `RwLock` 63.09 ns/op | — | — | `RwLock` 61.45 ns/op | `RwLock` 42.66 ns/op |
| `SpinCell` | `read/write matrix` · 4 workers, 1 write per 8 operations, 1 cells, 4096 B payload | 70.48 ns/op | `RwLock` 142.91 ns/op | — | — | `RwLock` 135.43 ns/op | `RwLock` 99.12 ns/op |
| `SpinCell` | `read/write matrix` · 8 workers, 1 write per 2 operations, 1 cells, 4096 B payload | 88.73 ns/op | `RwLock` 278.80 ns/op | — | — | `RwLock` 461.17 ns/op | `RwLock` 311.81 ns/op |
| `WatchGuardMut` | `downcast` · acquire, downcast Box&lt;dyn Any> to usize, release | 14.64 ns/op | — | — | — | — | — |
| `WatchGuardMut` | `downcast only` · matching payload in a preacquired writer | 6.25 ns/op | — | — | — | — | — |
| `WatchGuardMut` | `downcast only` · mismatched payload in a preacquired writer | 7.03 ns/op | — | — | — | — | — |
| `WatchGuardMut` | `release only` · 256 preacquired RwLock writers, guard buffer retained | 4.69 ns/op | `RwLock` 5.08 ns/op | — | — | `RwLock` 5.08 ns/op | — |
| `WatchGuardMut` | `release only` · 256 preacquired AtomicCell writers, guard buffer retained | 4.69 ns/op | `Mutex` 4.30 ns/op | — | — | `Mutex` 5.08 ns/op | — |
| `WatchGuardMut` | `release only` · 4096 preacquired RwLock writers, guard buffer retained | 4.79 ns/op | `RwLock` 5.69 ns/op | — | — | `RwLock` 5.62 ns/op | — |
| `WatchGuardMut` | `release only` · 4096 preacquired AtomicCell writers, guard buffer retained | 4.83 ns/op | `Mutex` 4.61 ns/op | — | — | `Mutex` 5.10 ns/op | — |
| `WatchGuardMut` | `RwLock handoff` · 4 workers, contended write handoff on one lock (p99) | 0.10 µs/op | `RwLock` 4.40 µs/op | — | — | `RwLock` 6.90 µs/op | — |
| `WatchGuardMut` | `AtomicCell handoff` · 4 workers, contended write handoff on one lock (p99) | 0.20 µs/op | `Mutex` 8.60 µs/op | — | — | `Mutex` 6.20 µs/op | — |
| `WatchGuardMut` | `RwLock handoff` · 32 workers, contended write handoff on one lock (p99) | 0.20 µs/op | `RwLock` 54.60 µs/op | — | — | `RwLock` 233.10 µs/op | — |
| `WatchGuardMut` | `AtomicCell handoff` · 32 workers, contended write handoff on one lock (p99) | 73.80 µs/op | `Mutex` 62.50 µs/op | — | — | `Mutex` 217.70 µs/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 1 shared lock, 8 B payload | 12.44 ns/op | `RwLock` 13.74 ns/op | — | — | `RwLock` 13.39 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 1 shared lock, 8 B payload | 14.44 ns/op | `Mutex` 14.12 ns/op | — | — | `Mutex` 13.67 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 4096 disjoint locks, 8 B payload | 14.23 ns/op | `RwLock` 13.75 ns/op | — | — | `RwLock` 13.96 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 4096 disjoint locks, 8 B payload | 14.65 ns/op | `Mutex` 13.45 ns/op | — | — | `Mutex` 12.33 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, writes only, 1 shared lock, 8 B payload | 14.33 ns/op | `RwLock` 90.67 ns/op | — | — | `RwLock` 56.12 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, writes only, 1 shared lock, 8 B payload | 15.54 ns/op | `Mutex` 70.14 ns/op | — | — | `Mutex` 60.62 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 1 shared lock, 8 B payload | 17.86 ns/op | `RwLock` 76.94 ns/op | — | — | `RwLock` 66.21 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 1 shared lock, 8 B payload | 16.60 ns/op | `Mutex` 75.50 ns/op | — | — | `Mutex` 54.05 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 5.34 ns/op | `RwLock` 5.52 ns/op | — | — | `RwLock` 5.26 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 5.51 ns/op | `Mutex` 5.25 ns/op | — | — | `Mutex` 5.06 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, writes only, 1 shared lock, 8 B payload | 18.62 ns/op | `RwLock` 106.08 ns/op | — | — | `RwLock` 410.52 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, writes only, 1 shared lock, 8 B payload | 22.90 ns/op | `Mutex` 85.66 ns/op | — | — | `Mutex` 398.53 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 3.91 ns/op | `RwLock` 3.50 ns/op | — | — | `RwLock` 3.64 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, one write per eight operations, 4096 disjoint locks, 8 B payload | 3.22 ns/op | `Mutex` 4.91 ns/op | — | — | `Mutex` 3.74 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, writes only, 1 shared lock, 8 B payload | 23.89 ns/op | `RwLock` 115.80 ns/op | — | — | `RwLock` 496.38 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, writes only, 1 shared lock, 8 B payload | 26.33 ns/op | `Mutex` 86.88 ns/op | — | — | `Mutex` 389.06 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, one write per eight operations, 1 shared lock, 8 B payload | 29.75 ns/op | `RwLock` 112.39 ns/op | — | — | `RwLock` 181.27 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, one write per eight operations, 1 shared lock, 8 B payload | 29.58 ns/op | `Mutex` 83.78 ns/op | — | — | `Mutex` 350.47 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 1 workers, writes only, 1 shared lock, 4096 B payload | 62.31 ns/op | `RwLock` 68.51 ns/op | — | — | `RwLock` 97.71 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 1 workers, writes only, 1 shared lock, 4096 B payload | 75.66 ns/op | `Mutex` 90.51 ns/op | — | — | `Mutex` 90.43 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, one write per eight operations, 1 shared lock, 4096 B payload | 60.98 ns/op | `RwLock` 147.60 ns/op | — | — | `RwLock` 145.06 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, one write per eight operations, 1 shared lock, 4096 B payload | 60.47 ns/op | `Mutex` 127.07 ns/op | — | — | `Mutex` 275.01 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 4 workers, writes only, 4096 disjoint locks, 4096 B payload | 75.36 ns/op | `RwLock` 73.12 ns/op | — | — | `RwLock` 71.44 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 4 workers, writes only, 4096 disjoint locks, 4096 B payload | 81.07 ns/op | `Mutex` 69.92 ns/op | — | — | `Mutex` 74.99 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 16 workers, writes only, 1 shared lock, 4096 B payload | 88.45 ns/op | `RwLock` 340.63 ns/op | — | — | `RwLock` 1411.48 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 16 workers, writes only, 1 shared lock, 4096 B payload | 100.12 ns/op | `Mutex` 339.37 ns/op | — | — | `Mutex` 1315.04 ns/op | — |
| `WatchGuardMut` | `RwLock write matrix` · 32 workers, one write per eight operations, 1 shared lock, 4096 B payload | 88.63 ns/op | `RwLock` 221.56 ns/op | — | — | `RwLock` 341.83 ns/op | — |
| `WatchGuardMut` | `AtomicCell write matrix` · 32 workers, one write per eight operations, 1 shared lock, 4096 B payload | 82.88 ns/op | `Mutex` 218.24 ns/op | — | — | `Mutex` 1125.19 ns/op | — |
| `WatchGuardRef` | `downcast` · acquire, downcast Box&lt;dyn Any> to usize, release | 15.28 ns/op | — | — | — | — | — |
| `WatchGuardRef` | `Drop::drop` · drop a preacquired read guard | 15.23 ns/op | `RwLockReadGuard` 6.64 ns/op | — | — | — | — |

<!-- END BENCHMARK RESULTS -->
