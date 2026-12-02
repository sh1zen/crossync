use crate::{Component, FAST, Report, concurrent::parallel, latency::Clock};
use crossync::atomic::Atomic;
use std::{hint::black_box, sync::Mutex};

#[derive(Clone, Copy)]
struct Workload {
    threads: usize,
    cells: usize,
}

impl Workload {
    fn cell(self, worker: usize, index: usize) -> usize {
        (index * self.threads + worker) % self.cells
    }

    fn label(self, bytes: usize) -> String {
        let layout = if self.cells == 1 {
            "shared"
        } else {
            "disjoint"
        };
        format!("matrix, {} workers, {layout}, {bytes} B", self.threads)
    }
}

fn measure<L: Sync, R>(
    workload: Workload,
    make: impl Fn() -> L,
    operation: impl Fn(&L, usize) -> R + Sync,
    verify: impl Fn(&[L], usize),
) -> [f64; 2] {
    const SAMPLE_EVERY: usize = 97;
    let Workload { threads, cells } = workload;
    let iterations = FAST / threads;
    let values: Vec<_> = (0..cells).map(|_| make()).collect();
    let time = parallel(threads, |worker| {
        for index in 0..iterations {
            let cell = workload.cell(worker, index);
            black_box(operation(black_box(&values[cell]), index));
        }
    });
    verify(&values, threads * iterations.div_ceil(8));

    let values: Vec<_> = (0..cells).map(|_| make()).collect();
    let clock = Clock::calibrated();
    let samples: Vec<_> = (0..threads)
        .map(|_| Mutex::new(Vec::with_capacity(iterations.div_ceil(SAMPLE_EVERY))))
        .collect();
    parallel(threads, |worker| {
        let mut samples = samples[worker].lock().unwrap();
        for index in 0..iterations {
            let cell = workload.cell(worker, index);
            if index % SAMPLE_EVERY == worker % SAMPLE_EVERY {
                clock.sample(&mut samples, || {
                    black_box(operation(black_box(&values[cell]), index));
                });
            } else {
                black_box(operation(black_box(&values[cell]), index));
            }
        }
    });
    verify(&values, threads * iterations.div_ceil(8));
    let samples = samples
        .into_iter()
        .flat_map(|samples| samples.into_inner().unwrap())
        .collect();
    [
        time / (threads * iterations) as f64,
        clock.p99_micros(samples),
    ]
}

trait Access<T>: Sync {
    fn new(value: T) -> Self;
    fn read<R>(&self, operation: impl FnOnce(&T) -> R) -> R;
    fn write<R>(&self, operation: impl FnOnce(&mut T) -> R) -> R;

    fn copy(&self) -> T
    where
        T: Copy,
    {
        self.read(|value| *value)
    }

    fn swap(&self, new: T) -> T
    where
        T: Copy,
    {
        self.write(|value| std::mem::replace(value, new))
    }

    fn clone_value(&self) -> T
    where
        T: Clone,
    {
        self.read(T::clone)
    }
}

impl<T: Send> Access<T> for Atomic<T> {
    fn new(value: T) -> Self {
        Self::new(value)
    }

    fn read<R>(&self, operation: impl FnOnce(&T) -> R) -> R {
        self.with(operation)
    }

    fn write<R>(&self, operation: impl FnOnce(&mut T) -> R) -> R {
        self.with_mut(operation)
    }

    fn copy(&self) -> T
    where
        T: Copy,
    {
        self.load_copy()
    }

    fn swap(&self, new: T) -> T
    where
        T: Copy,
    {
        self.swap_copy(new)
    }

    fn clone_value(&self) -> T
    where
        T: Clone,
    {
        self.load()
    }
}

macro_rules! mutex_access {
    ($lock:ty, $lock_value:expr) => {
        impl<T: Send> Access<T> for $lock {
            fn new(value: T) -> Self {
                Self::new(value)
            }

            fn read<R>(&self, operation: impl FnOnce(&T) -> R) -> R {
                operation(&*$lock_value(self))
            }

            fn write<R>(&self, operation: impl FnOnce(&mut T) -> R) -> R {
                operation(&mut *$lock_value(self))
            }
        }
    };
}

// Functions preserve the guard lifetime through the benchmark trait's calls.
fn std_lock<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    lock.lock().unwrap()
}
mutex_access!(Mutex<T>, std_lock);
mutex_access!(parking_lot::Mutex<T>, parking_lot::Mutex::lock);

fn mixed<const WORDS: usize, L: Access<[u64; WORDS]>>(workload: Workload) -> [f64; 2] {
    measure(
        workload,
        || L::new([0; WORDS]),
        |cell, index| {
            if index % 8 == 0 {
                cell.write(|words| words[0] += 1);
                0
            } else {
                cell.read(|words| words[0] ^ words[WORDS - 1])
            }
        },
        |cells, writes| {
            let total: u64 = cells.iter().map(|cell| cell.read(|words| words[0])).sum();
            assert_eq!(total, writes as u64);
        },
    )
}

fn copies<const WORDS: usize, L: Access<[u64; WORDS]>>(workload: Workload) -> [f64; 2] {
    let mut expected = vec![0; workload.cells];
    for index in (0..FAST / workload.threads).step_by(8) {
        for worker in 0..workload.threads {
            // Every worker writes the same value on its last step when shared.
            expected[workload.cell(worker, index)] = index as u64 + 1;
        }
    }
    measure(
        workload,
        || L::new([0; WORDS]),
        |cell, index| {
            if index % 8 == 0 {
                cell.swap(black_box([index as u64 + 1; WORDS]))
            } else {
                cell.copy()
            }
        },
        |cells, _| {
            for (cell, value) in cells.iter().zip(&expected) {
                assert_eq!(cell.copy(), [*value; WORDS]);
            }
        },
    )
}

fn clones<L: Access<String>>(workload: Workload, bytes: usize) -> [f64; 2] {
    measure(
        workload,
        || L::new("x".repeat(bytes)),
        |cell, _| cell.clone_value(),
        |cells, _| assert!(cells.iter().all(|cell| cell.read(String::len) == bytes)),
    )
}

fn nested<const WORDS: usize>(component: &mut Component<'_>, workload: Workload) {
    component.measure_many(
        &workload.label(WORDS * size_of::<u64>()),
        [("nested read", "ns/op"), ("nested read", "p99 µs/op")],
        &|| {
            measure(
                workload,
                || Atomic::new([7u64; WORDS]),
                |cell, _| cell.with(|first| cell.with(|last| first[0] + last[WORDS - 1])),
                |cells, _| assert_eq!(cells[0].with(|words| words[0]), 7),
            )
        },
        &[("parking_lot ReentrantMutex", &|| {
            measure(
                workload,
                || parking_lot::ReentrantMutex::new([7u64; WORDS]),
                |cell, _| {
                    let first = cell.lock();
                    let last = cell.lock();
                    first[0] + last[WORDS - 1]
                },
                |cells, _| assert_eq!(cells[0].lock()[0], 7),
            )
        })],
    );
}

fn vector<L: Sync>(
    workload: Workload,
    bytes: usize,
    wrap: impl Fn(Vec<usize>) -> L,
    pop: impl Fn(&L) -> Option<usize> + Sync,
    push: impl Fn(&L, usize) + Sync,
    len: impl Fn(&L) -> usize,
) -> [f64; 2] {
    let items = bytes / size_of::<usize>();
    measure(
        workload,
        || wrap(vec![1; items + workload.threads]),
        |cell, _| {
            let item = pop(cell).expect("at most one pop is outstanding per worker");
            push(cell, item);
        },
        |cells, _| {
            assert!(
                cells
                    .iter()
                    .all(|cell| len(cell) == items + workload.threads)
            )
        },
    )
}

pub fn run(report: &mut Report) {
    let mut component = report.component("Atomic");
    macro_rules! matrix {
        ($name:literal, $workload:expr, $bytes:expr, $own:expr, $std:expr, $parking:expr) => {
            component.measure_many(
                &$workload.label($bytes),
                [($name, "ns/op"), ($name, "p99 µs/op")],
                &$own,
                &[("std Mutex", &$std), ("parking_lot Mutex", &$parking)],
            );
        };
    }
    macro_rules! words {
        ($name:literal, $measure:ident, $words:literal, $workload:expr) => {
            matrix!(
                $name,
                $workload,
                $words * size_of::<u64>(),
                || $measure::<$words, Atomic<_>>($workload),
                || $measure::<$words, Mutex<_>>($workload),
                || $measure::<$words, parking_lot::Mutex<_>>($workload)
            );
        };
    }
    for threads in [1, 2, 4, 8, 16, 32] {
        let shared = Workload { threads, cells: 1 };
        words!("with / with_mut", mixed, 1, shared);
        words!("load_copy / swap_copy", copies, 1, shared);
        if [1, 4, 16].contains(&threads) {
            let disjoint = Workload {
                threads,
                cells: 4096,
            };
            nested::<1>(&mut component, shared);
            nested::<512>(&mut component, shared);
            words!("with / with_mut", mixed, 512, shared);
            words!("load_copy / swap_copy", copies, 8, disjoint);
            for (workload, bytes) in [(shared, 16), (shared, 4096), (disjoint, 256)] {
                matrix!(
                    "load String",
                    workload,
                    bytes,
                    || clones::<Atomic<_>>(workload, bytes),
                    || clones::<Mutex<_>>(workload, bytes),
                    || clones::<parking_lot::Mutex<_>>(workload, bytes)
                );
                if workload.cells == 1 {
                    matrix!(
                        "pop / push Vec",
                        workload,
                        bytes,
                        || vector(
                            workload,
                            bytes,
                            Atomic::new,
                            Atomic::pop,
                            Atomic::push,
                            |a| a.len()
                        ),
                        || vector(
                            workload,
                            bytes,
                            Mutex::new,
                            |a| std_lock(a).pop(),
                            |a, item| std_lock(a).push(item),
                            |a| std_lock(a).len()
                        ),
                        || vector(
                            workload,
                            bytes,
                            parking_lot::Mutex::new,
                            |a| a.lock().pop(),
                            |a, item| a.lock().push(item),
                            |a| a.lock().len()
                        )
                    );
                }
            }
        }
    }
}
