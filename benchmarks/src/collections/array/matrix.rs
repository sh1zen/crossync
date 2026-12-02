use super::{push_bounded, push_within, reset_locked, reset_parking};
use crate::{Component, FAST, concurrent::parallel, latency::Clock};
use crossync::atomic::AtomicArray;
use parking_lot::Mutex as ParkingMutex;
use std::{
    hint::black_box,
    sync::{Barrier, Mutex},
    thread,
    time::{Duration, Instant},
};

fn indexed<L: Sync>(
    threads: usize,
    slots_per_worker: usize,
    make: impl Fn() -> L,
    touch: impl Fn(&L, usize, bool) -> u64 + Sync,
    read: impl Fn(&L, usize) -> u64,
) -> [f64; 2] {
    const SAMPLE_EVERY: usize = 97;
    let iterations = FAST / threads;
    let slot = |worker, step| {
        if slots_per_worker == 0 {
            0
        } else {
            worker * slots_per_worker + step % slots_per_worker
        }
    };
    let mut expected = vec![0; (threads * slots_per_worker).max(1)];
    for worker in 0..threads {
        for step in (0..iterations).step_by(8) {
            expected[slot(worker, step)] += 1;
        }
    }
    let verify = |values: &L| {
        for (index, &value) in expected.iter().enumerate() {
            assert_eq!(read(values, index), value);
        }
    };
    let values = make();
    let throughput = parallel(threads, |worker| {
        for step in 0..iterations {
            black_box(touch(&values, slot(worker, step), step % 8 == 0));
        }
    });
    verify(&values);
    drop(values);

    let values = make();
    let clock = Clock::calibrated();
    let samples: Vec<_> = (0..threads)
        .map(|_| Mutex::new(Vec::with_capacity(iterations.div_ceil(SAMPLE_EVERY))))
        .collect();
    parallel(threads, |worker| {
        let mut samples = samples[worker].lock().unwrap();
        for step in 0..iterations {
            let index = slot(worker, step);
            let write = step % 8 == 0;
            if step % SAMPLE_EVERY == worker % SAMPLE_EVERY {
                clock.sample(&mut samples, || {
                    black_box(touch(&values, index, write));
                });
            } else {
                black_box(touch(&values, index, write));
            }
        }
    });
    verify(&values);
    let samples = samples
        .into_iter()
        .flat_map(|values| values.into_inner().unwrap())
        .collect();
    [
        throughput / (threads * iterations) as f64,
        clock.p99_micros(samples),
    ]
}

fn touch<const WORDS: usize>(value: &mut [u64; WORDS]) -> u64 {
    value[0] += 1;
    value[0]
}

fn accesses<const WORDS: usize>(component: &mut Component<'_>, threads: usize, disjoint: bool) {
    let per_worker = if disjoint { 64 } else { 0 };
    let slots = (threads * per_worker).max(1);
    let placement = if disjoint {
        "disjoint slots"
    } else {
        "shared slot"
    };
    let workload = format!(
        "matrix, {threads} workers, {placement}, one write per eight ops, {} B",
        WORDS * 8
    );
    component.measure_many(
        &workload,
        [("get / get_mut", "ns/op"), ("get / get_mut", "p99 µs/op")],
        &|| {
            indexed(
                threads,
                per_worker,
                || AtomicArray::init_with(slots, || [0u64; WORDS]),
                |array, index, write| {
                    if write {
                        touch(&mut array.get_mut(index).unwrap())
                    } else {
                        array.get(index).unwrap()[0]
                    }
                },
                |array, index| array.get(index).unwrap()[0],
            )
        },
        &[
            ("std Mutex<Vec>", &|| {
                indexed(
                    threads,
                    per_worker,
                    || Mutex::new(vec![[0u64; WORDS]; slots]),
                    |array, index, write| {
                        let mut guard = array.lock().unwrap();
                        if write {
                            touch(guard.get_mut(index).unwrap())
                        } else {
                            guard.get(index).unwrap()[0]
                        }
                    },
                    |array, index| array.lock().unwrap()[index][0],
                )
            }),
            ("std Vec<Mutex>", &|| {
                indexed(
                    threads,
                    per_worker,
                    || {
                        (0..slots)
                            .map(|_| Mutex::new([0u64; WORDS]))
                            .collect::<Vec<_>>()
                    },
                    |array, index, write| {
                        let mut guard = array[index].lock().unwrap();
                        if write { touch(&mut guard) } else { guard[0] }
                    },
                    |array, index| array[index].lock().unwrap()[0],
                )
            }),
            ("parking_lot Mutex<Vec>", &|| {
                indexed(
                    threads,
                    per_worker,
                    || ParkingMutex::new(vec![[0u64; WORDS]; slots]),
                    |array, index, write| {
                        let mut guard = array.lock();
                        if write {
                            touch(guard.get_mut(index).unwrap())
                        } else {
                            guard.get(index).unwrap()[0]
                        }
                    },
                    |array, index| array.lock()[index][0],
                )
            }),
            ("parking_lot Vec<Mutex>", &|| {
                indexed(
                    threads,
                    per_worker,
                    || {
                        (0..slots)
                            .map(|_| ParkingMutex::new([0u64; WORDS]))
                            .collect::<Vec<_>>()
                    },
                    |array, index, write| {
                        let mut guard = array[index].lock();
                        if write { touch(&mut guard) } else { guard[0] }
                    },
                    |array, index| array[index].lock()[0],
                )
            }),
        ],
    );
}

fn append<const WORDS: usize, L: Sync>(
    threads: usize,
    iterations: usize,
    make: impl FnOnce(usize) -> L,
    push: impl Fn(&L, [u64; WORDS]) + Sync,
    into_values: impl FnOnce(L) -> Vec<[u64; WORDS]>,
) -> f64 {
    let count = threads * iterations;
    let array = make(count);
    let duration = parallel(threads, |worker| {
        let value = black_box([worker as u64; WORDS]);
        for _ in 0..iterations {
            push(&array, black_box(value));
        }
    });
    let mut counts = vec![0; threads];
    for value in into_values(array) {
        let worker = value[0] as usize;
        assert!(value.iter().all(|&word| word == worker as u64));
        counts[worker] += 1;
    }
    assert_eq!(counts, vec![iterations; threads]);
    duration / count as f64
}

fn appends<const WORDS: usize>(component: &mut Component<'_>, threads: usize, iterations: usize) {
    let bytes = WORDS * 8;
    component.measure(
        "push",
        &format!("matrix, {threads} producers, {bytes} B, {iterations} appends each"),
        &|| {
            append(
                threads,
                iterations,
                AtomicArray::with_capacity,
                |array, value: [u64; WORDS]| array.push(value).unwrap(),
                |array| array.as_vec(),
            )
        },
        &[
            ("std Mutex<Vec>", &|| {
                append(
                    threads,
                    iterations,
                    |cap| Mutex::new(Vec::with_capacity(cap)),
                    |array, value: [u64; WORDS]| {
                        push_bounded(array, threads * iterations, value).unwrap()
                    },
                    |array| array.into_inner().unwrap(),
                )
            }),
            ("parking_lot Mutex<Vec>", &|| {
                append(
                    threads,
                    iterations,
                    |cap| ParkingMutex::new(Vec::with_capacity(cap)),
                    |array, value: [u64; WORDS]| {
                        push_within(&mut array.lock(), threads * iterations, value).unwrap()
                    },
                    |array| array.into_inner(),
                )
            }),
        ],
    );
}

fn reset_handoff<G>(guard: G, reset: impl FnOnce(&Barrier) -> usize + Send) -> f64 {
    let ready = Barrier::new(2);
    thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let count = reset(&ready);
            (Instant::now(), count)
        });
        ready.wait();
        // Both initializers rendezvous here before either reset can publish.
        thread::sleep(Duration::from_millis(1));
        let started = Instant::now();
        drop(guard);
        let (finished, count) = worker.join().unwrap();
        assert_eq!(count, 1);
        finished.duration_since(started).as_secs_f64() * 1e9
    })
}

fn handoffs(component: &mut Component<'_>, capacity: usize) {
    component.measure(
        "reset_with",
        &format!("matrix, sparse {capacity} slots, handoff after live guard"),
        &|| {
            let array = AtomicArray::with_capacity(capacity);
            array.push(1usize).unwrap();
            let time = reset_handoff(array.get(0).unwrap(), |ready| {
                array
                    .reset_with(1, || {
                        ready.wait();
                        2
                    })
                    .unwrap()
            });
            assert_eq!(array.as_vec(), [2]);
            time
        },
        &[
            ("std Mutex<Vec>", &|| {
                let mut values = Vec::with_capacity(capacity);
                values.push(1usize);
                let array = Mutex::new(values);
                let time = reset_handoff(array.lock().unwrap(), |ready| {
                    reset_locked(&array, 1, || {
                        ready.wait();
                        2
                    })
                });
                assert_eq!(array.into_inner().unwrap(), [2]);
                time
            }),
            ("parking_lot Mutex<Vec>", &|| {
                let mut values = Vec::with_capacity(capacity);
                values.push(1usize);
                let array = ParkingMutex::new(values);
                let time = reset_handoff(array.lock(), |ready| {
                    reset_parking(&array, 1, || {
                        ready.wait();
                        2
                    })
                });
                assert_eq!(array.into_inner(), [2]);
                time
            }),
        ],
    );
}

pub(super) fn run(component: &mut Component<'_>) {
    for threads in [1, 2, 4, 8, 16, 32] {
        accesses::<1>(component, threads, false);
        accesses::<1>(component, threads, true);
        appends::<1>(component, threads, FAST / threads);
        if [1, 4, 16].contains(&threads) {
            accesses::<512>(component, threads, true);
            appends::<8>(component, threads, 512);
            appends::<512>(component, threads, 128);
        }
    }
    for capacity in [4_096, 65_536] {
        handoffs(component, capacity);
    }
}
