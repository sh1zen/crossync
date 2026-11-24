use crate::{
    BATCH, FAST, Report,
    concurrent::parallel,
    spin_cell::{Lock, Workload, measure},
};
use crossync::atomic::AtomicCell;
use crossync::sync::{RwLock, WatchGuardMut};
use std::any::Any;
use std::hint::black_box;
use std::sync::{Mutex, RwLock as StdRwLock};
use std::time::Instant;

fn release<G>(mut guards: Vec<G>) -> f64 {
    let count = guards.len();
    let start = Instant::now();
    for guard in guards.drain(..) {
        drop(black_box(guard));
    }
    start.elapsed().as_secs_f64() * 1e9 / count as f64
}

fn downcast<U: Any>(cells: &[AtomicCell<Box<dyn Any>>], matches: bool) -> f64 {
    let mut guards: Vec<_> = cells.iter().map(AtomicCell::get_mut).collect();
    let mut results = Vec::with_capacity(guards.len());
    let start = Instant::now();
    for guard in guards.drain(..) {
        results.push(unsafe { WatchGuardMut::downcast::<U>(black_box(guard)) });
    }
    let elapsed = start.elapsed();
    assert!(results.iter().all(|result| result.is_ok() == matches));
    black_box(&results);
    elapsed.as_secs_f64() * 1e9 / results.len() as f64
}

fn matrix<const WORDS: usize>(report: &mut Report, cases: &[(usize, usize, usize)]) {
    for &(threads, write_every, cells) in cases {
        let workload = Workload {
            threads,
            write_every,
            cells,
            disjoint: cells > 1,
        };
        let access = if write_every == 1 {
            "writes only"
        } else {
            "one write per eight operations"
        };
        let distribution = if cells == 1 {
            "shared lock"
        } else {
            "disjoint locks"
        };
        let name = format!(
            "{threads} workers, {access}, {cells} {distribution}, {} B payload",
            WORDS * 8
        );
        let mut component = report.component("WatchGuardMut");
        component.measure(
            "RwLock write matrix",
            &name,
            &|| measure::<WORDS, RwLock<_>>(workload),
            &[
                ("std RwLock", &|| measure::<WORDS, StdRwLock<_>>(workload)),
                ("parking_lot RwLock", &|| {
                    measure::<WORDS, parking_lot::RwLock<_>>(workload)
                }),
            ],
        );
        component.measure(
            "AtomicCell write matrix",
            &name,
            &|| measure::<WORDS, AtomicCell<_>>(workload),
            &[
                ("std Mutex", &|| measure::<WORDS, Mutex<_>>(workload)),
                ("parking_lot Mutex", &|| {
                    measure::<WORDS, parking_lot::Mutex<_>>(workload)
                }),
            ],
        );
    }
}

fn handoff_latency<L: Lock<usize>>(threads: usize) -> f64 {
    const SAMPLE_INTERVAL: usize = 64;
    let lock = L::new(0);
    let iterations = FAST / threads;
    let samples: Vec<_> = (0..threads)
        .map(|_| Mutex::new(Vec::with_capacity(iterations.div_ceil(SAMPLE_INTERVAL))))
        .collect();
    parallel(threads, |worker| {
        let mut samples = samples[worker].lock().unwrap();
        for index in 0..iterations {
            if index % SAMPLE_INTERVAL == worker % SAMPLE_INTERVAL {
                let start = Instant::now();
                *lock.write() += 1;
                samples.push(start.elapsed());
            } else {
                *lock.write() += 1;
            }
        }
    });
    assert_eq!(*lock.read(), threads * iterations);
    let mut samples: Vec<_> = samples
        .into_iter()
        .flat_map(|sample| sample.into_inner().unwrap())
        .collect();
    samples.sort_unstable();
    samples[(samples.len() * 99).div_ceil(100) - 1].as_secs_f64() * 1e6
}

pub(crate) fn run(report: &mut Report) {
    let mut component = report.component("WatchGuardMut");
    component.measure(
        "downcast only",
        "matching payload in a preacquired writer",
        &|| {
            let cells: Vec<_> = (0..BATCH)
                .map(|n| AtomicCell::new(Box::new(n) as Box<dyn Any>))
                .collect();
            downcast::<usize>(&cells, true)
        },
        &[],
    );
    component.measure(
        "downcast only",
        "mismatched payload in a preacquired writer",
        &|| {
            let cells: Vec<_> = (0..BATCH)
                .map(|n| AtomicCell::new(Box::new(n) as Box<dyn Any>))
                .collect();
            downcast::<String>(&cells, false)
        },
        &[],
    );

    for count in [BATCH, 4096] {
        let raw = &format!("{count} preacquired RwLock writers, guard buffer retained");
        let serial = &format!("{count} preacquired AtomicCell writers, guard buffer retained");
        component.measure(
            "release only",
            raw,
            &|| {
                let locks: Vec<_> = (0..count).map(RwLock::new).collect();
                release(locks.iter().map(RwLock::lock_exclusive).collect())
            },
            &[
                ("std RwLock", &|| {
                    let locks: Vec<_> = (0..count).map(StdRwLock::new).collect();
                    release(locks.iter().map(|lock| lock.write().unwrap()).collect())
                }),
                ("parking_lot RwLock", &|| {
                    let locks: Vec<_> = (0..count).map(parking_lot::RwLock::new).collect();
                    release(locks.iter().map(parking_lot::RwLock::write).collect())
                }),
            ],
        );
        component.measure(
            "release only",
            serial,
            &|| {
                let locks: Vec<_> = (0..count).map(AtomicCell::new).collect();
                release(locks.iter().map(AtomicCell::get_mut).collect())
            },
            &[
                ("std Mutex", &|| {
                    let locks: Vec<_> = (0..count).map(Mutex::new).collect();
                    release(locks.iter().map(|lock| lock.lock().unwrap()).collect())
                }),
                ("parking_lot Mutex", &|| {
                    let locks: Vec<_> = (0..count).map(parking_lot::Mutex::new).collect();
                    release(locks.iter().map(parking_lot::Mutex::lock).collect())
                }),
            ],
        );
    }

    for threads in [4, 32] {
        let name = &format!("{threads} workers, contended write handoff on one lock");
        component.measure_in(
            "RwLock handoff",
            name,
            "p99 µs/op",
            &|| handoff_latency::<RwLock<_>>(threads),
            &[
                ("std RwLock", &|| handoff_latency::<StdRwLock<_>>(threads)),
                ("parking_lot RwLock", &|| {
                    handoff_latency::<parking_lot::RwLock<_>>(threads)
                }),
            ],
        );
        component.measure_in(
            "AtomicCell handoff",
            name,
            "p99 µs/op",
            &|| handoff_latency::<AtomicCell<_>>(threads),
            &[
                ("std Mutex", &|| handoff_latency::<Mutex<_>>(threads)),
                ("parking_lot Mutex", &|| {
                    handoff_latency::<parking_lot::Mutex<_>>(threads)
                }),
            ],
        );
    }

    matrix::<1>(
        report,
        &[
            (1, 1, 1),
            (1, 1, 4096),
            (4, 1, 1),
            (4, 8, 1),
            (4, 8, 4096),
            (16, 1, 1),
            (16, 8, 4096),
            (32, 1, 1),
            (32, 8, 1),
        ],
    );
    matrix::<512>(
        report,
        &[(1, 1, 1), (4, 8, 1), (4, 1, 4096), (16, 1, 1), (32, 8, 1)],
    );
}
