use crate::{FAST, Report, SIZE, collections::locked_pop_batch, latency::Clock};
use crossbeam_queue::{ArrayQueue, SegQueue};
use crossbeam_utils::atomic::AtomicCell as BeamCell;
use crossync::atomic::{Atomic, AtomicArray, AtomicBuffer, AtomicCell, AtomicHashMap, AtomicVec};
use crossync::channels::mpmc::Mpmc;
use crossync::lock_free::SpinCell;
use crossync::sync::{Barrier, RwLock};
use dashmap::DashMap;
use std::collections::{HashMap, VecDeque};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Barrier as StdBarrier, Mutex, RwLock as StdLock};
use std::thread;
use std::time::Instant;

const THREADS: usize = 4;
const PER_THREAD: usize = FAST / THREADS;
const APPENDS: usize = 1_200_000;
const SAMPLE_INTERVAL: usize = 67;
const MESSAGES: usize = 100_000;
const PHASES: usize = 4_000;

// Setup, thread creation and teardown are outside the timed interval.
pub(crate) fn parallel(writers: usize, work: impl Fn(usize) + Sync) -> f64 {
    let ready = StdBarrier::new(writers + 1);
    let start = StdBarrier::new(writers + 1);
    thread::scope(|scope| {
        let workers: Vec<_> = (0..writers)
            .map(|worker| {
                let (ready, start, work) = (&ready, &start, &work);
                scope.spawn(move || {
                    ready.wait();
                    start.wait();
                    work(worker);
                    Instant::now()
                })
            })
            .collect();
        ready.wait();
        let started = Instant::now();
        start.wait();
        let last = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .max()
            .unwrap();
        (last - started).as_secs_f64() * 1e9
    })
}

fn append<const SAMPLE: bool>(writers: usize, push: impl Fn(usize) + Sync) -> f64 {
    let count = APPENDS / writers;
    if !SAMPLE {
        return parallel(writers, |worker| {
            for value in worker * count..(worker + 1) * count {
                push(value);
            }
        }) / APPENDS as f64;
    }

    let clock = Clock::calibrated();
    let samples: Vec<_> = (0..writers)
        .map(|_| Mutex::new(Vec::with_capacity(count.div_ceil(SAMPLE_INTERVAL))))
        .collect();
    parallel(writers, |worker| {
        let mut local = samples[worker].lock().unwrap();
        let first = worker * count;
        let mut next_sample = first + worker;
        for value in first..first + count {
            if value == next_sample {
                clock.sample(&mut local, || push(value));
                next_sample += SAMPLE_INTERVAL;
            } else {
                push(value);
            }
        }
    });
    let samples = samples
        .into_iter()
        .flat_map(|local| local.into_inner().unwrap())
        .collect();
    clock.p99_micros(samples)
}

fn four_workers(op: impl Fn(usize, usize) + Sync) -> f64 {
    parallel(THREADS, |worker| {
        for index in 0..PER_THREAD {
            op(worker, index);
        }
    }) / FAST as f64
}

pub fn run(report: &mut Report) {
    append_only::<false>(report);
    append_payload::<u8, false>(
        report,
        4,
        "4 writers, 1.2M byte appends from empty",
        |value| value as u8,
    );
    atomic_values(report);
    collections(report);
    coordination(report);
    append_only::<true>(report);
}

fn append_only<const SAMPLE: bool>(report: &mut Report) {
    for writers in [1, 4, 12] {
        let unit = if writers == 1 { "writer" } else { "writers" };
        let workload = format!("{writers} {unit}, 1.2M appends from empty");
        append_payload::<usize, SAMPLE>(report, writers, &workload, |value| value);
    }
}

fn append_payload<T: Send, const SAMPLE: bool>(
    report: &mut Report,
    writers: usize,
    workload: &str,
    make_value: impl Fn(usize) -> T + Sync,
) {
    report.component("AtomicVec").measure_in(
        "push",
        workload,
        if SAMPLE { "p99 µs/push" } else { "ns/push" },
        &|| {
            let queue = AtomicVec::new();
            let time = append::<SAMPLE>(writers, |value| queue.push(make_value(value)));
            assert_eq!(queue.len(), APPENDS);
            time
        },
        &[
            ("std Mutex<Vec>", &|| {
                let vec = Mutex::new(Vec::new());
                let time = append::<SAMPLE>(writers, |value| {
                    vec.lock().unwrap().push(make_value(value));
                });
                assert_eq!(vec.into_inner().unwrap().len(), APPENDS);
                time
            }),
            ("Crossbeam SegQueue", &|| {
                let queue = SegQueue::new();
                let time = append::<SAMPLE>(writers, |value| queue.push(make_value(value)));
                assert_eq!(queue.len(), APPENDS);
                time
            }),
        ],
    );
}

fn atomic_values(report: &mut Report) {
    report.component("Atomic").measure(
        "fetch_add",
        "4 writers, one shared counter",
        &|| {
            let value = Atomic::new(0usize);
            let time = four_workers(|_, _| {
                black_box(value.fetch_add(1));
            });
            assert_eq!(value.load(), FAST);
            time
        },
        &[
            ("std AtomicUsize", &|| {
                let value = AtomicUsize::new(0);
                let time = four_workers(|_, _| {
                    black_box(value.fetch_add(1, SeqCst));
                });
                assert_eq!(value.into_inner(), FAST);
                time
            }),
            ("std Mutex", &|| {
                let value = Mutex::new(0usize);
                let time = four_workers(|_, _| {
                    let old = {
                        let mut guard = value.lock().unwrap();
                        let old = *guard;
                        *guard += 1;
                        old
                    };
                    black_box(old);
                });
                assert_eq!(value.into_inner().unwrap(), FAST);
                time
            }),
        ],
    );
    report.component("AtomicCell").measure(
        "swap",
        "4 writers, one shared usize",
        &|| {
            let value = AtomicCell::new(0usize);
            four_workers(|worker, i| {
                black_box(value.swap(worker * PER_THREAD + i));
            })
        },
        &[
            ("Crossbeam AtomicCell", &|| {
                let value = BeamCell::new(0usize);
                four_workers(|worker, i| {
                    black_box(value.swap(worker * PER_THREAD + i));
                })
            }),
            ("std Mutex", &|| {
                let value = Mutex::new(0usize);
                four_workers(|worker, i| {
                    let old =
                        std::mem::replace(&mut *value.lock().unwrap(), worker * PER_THREAD + i);
                    black_box(old);
                })
            }),
        ],
    );
}

fn collections(report: &mut Report) {
    fn update_slots(increment: impl Fn(usize) + Sync, value_at: impl Fn(usize) -> usize) -> f64 {
        const SLOTS_PER_WORKER: usize = SIZE / THREADS;
        let elapsed = four_workers(|worker, i| {
            increment(worker * SLOTS_PER_WORKER + i % SLOTS_PER_WORKER);
        });
        for index in 0..SIZE {
            let visits = (PER_THREAD - index % SLOTS_PER_WORKER).div_ceil(SLOTS_PER_WORKER);
            assert_eq!(value_at(index), visits);
        }
        elapsed
    }

    report.component("AtomicArray").measure(
        "get_mut",
        "4 writers, disjoint initialized slots",
        &|| {
            let array = AtomicArray::init_with(SIZE, || 0usize);
            update_slots(
                |index| *array.get_mut(index).unwrap() += 1,
                |index| *array.get(index).unwrap(),
            )
        },
        &[
            ("std RwLock<Vec>", &|| {
                let array = StdLock::new(vec![0usize; SIZE]);
                update_slots(
                    |index| *array.write().unwrap().get_mut(index).unwrap() += 1,
                    |index| *array.read().unwrap().get(index).unwrap(),
                )
            }),
            ("std Vec<Mutex>", &|| {
                let values: Vec<_> = (0..SIZE).map(|_| Mutex::new(0usize)).collect();
                update_slots(
                    |index| *values[index].lock().unwrap() += 1,
                    |index| *values[index].lock().unwrap(),
                )
            }),
            ("parking_lot RwLock<Vec>", &|| {
                let array = parking_lot::RwLock::new(vec![0usize; SIZE]);
                update_slots(
                    |index| *array.write().get_mut(index).unwrap() += 1,
                    |index| *array.read().get(index).unwrap(),
                )
            }),
            ("parking_lot Vec<Mutex>", &|| {
                let values: Vec<_> = (0..SIZE).map(|_| parking_lot::Mutex::new(0usize)).collect();
                update_slots(
                    |index| *values[index].lock() += 1,
                    |index| *values[index].lock(),
                )
            }),
        ],
    );
    report.component("AtomicBuffer").measure_in(
        "push_box + pop_box",
        "4 threads, Box round trip, 256-slot capacity",
        "ns/pair",
        &|| {
            let queue = AtomicBuffer::with_capacity(SIZE);
            let time = box_round_trip(|value| queue.push_box(value), || queue.pop_box());
            assert!(queue.pop_box().is_none());
            time
        },
        &[("Crossbeam ArrayQueue", &|| {
            let queue = ArrayQueue::new(SIZE);
            let time = box_round_trip(|value| queue.push(value), || queue.pop());
            assert!(queue.pop().is_none());
            time
        })],
    );
    report.component("AtomicVec").measure_in(
        "push + pop",
        "4 threads, shared FIFO round trip",
        "ns/pair",
        &|| {
            let queue = AtomicVec::new();
            let time = fifo_round_trip(|value| queue.push(value), || queue.pop());
            assert!(queue.pop().is_none());
            time
        },
        &[
            ("std Mutex<VecDeque>", &|| {
                let queue = Mutex::new(VecDeque::new());
                let time = fifo_round_trip(
                    |value| queue.lock().unwrap().push_back(value),
                    || queue.lock().unwrap().pop_front(),
                );
                assert!(queue.into_inner().unwrap().is_empty());
                time
            }),
            ("Crossbeam SegQueue", &|| {
                let queue = SegQueue::new();
                let time = fifo_round_trip(|value| queue.push(value), || queue.pop());
                assert!(queue.pop().is_none());
                time
            }),
        ],
    );
    fifo_batches(report);
    map_replace(report);
}

fn map_replace(report: &mut Report) {
    fn measure(
        get: impl Fn(usize) -> usize + Sync,
        insert: impl Fn(usize, usize) -> Option<usize> + Sync,
    ) -> f64 {
        let elapsed = four_workers(|worker, i| {
            let key = (i / 2 + worker * 13) % SIZE;
            if i % 2 == 0 {
                black_box(get(key));
            } else {
                black_box(insert(key, key + SIZE));
            }
        });
        for key in 0..SIZE {
            assert_eq!(get(key), key + SIZE);
        }
        elapsed
    }

    report.component("AtomicHashMap").measure(
        "get + insert",
        "4 threads, 50% lookup and 50% replace, 256 keys",
        &|| {
            let map = AtomicHashMap::with_shard_amount(64);
            for key in 0..SIZE {
                map.insert(key, key);
            }
            measure(
                |key| *map.get(&key).unwrap(),
                |key, value| map.insert(key, value),
            )
        },
        &[
            ("DashMap (64 shards)", &|| {
                let map = DashMap::with_shard_amount(64);
                for key in 0..SIZE {
                    map.insert(key, key);
                }
                measure(
                    |key| *map.get(&key).unwrap(),
                    |key, value| map.insert(key, value),
                )
            }),
            ("std RwLock<HashMap>", &|| {
                let map = StdLock::new((0..SIZE).map(|i| (i, i)).collect::<HashMap<_, _>>());
                measure(
                    |key| *map.read().unwrap().get(&key).unwrap(),
                    |key, value| map.write().unwrap().insert(key, value),
                )
            }),
        ],
    );
}

fn fifo_batches(report: &mut Report) {
    const BATCH: usize = 64;
    const PER_WORKER: usize = 256;
    const VALUES: usize = THREADS * PER_WORKER * BATCH;

    fn pop_batches(pop: impl Fn() -> Vec<usize> + Sync) -> f64 {
        let outputs: [_; THREADS] =
            std::array::from_fn(|_| Mutex::new(Vec::with_capacity(PER_WORKER)));
        let elapsed = parallel(THREADS, |worker| {
            let mut output = outputs[worker].lock().unwrap();
            for _ in 0..PER_WORKER {
                output.push(pop());
            }
        });
        let mut seen = vec![false; VALUES];
        for batch in outputs
            .into_iter()
            .flat_map(|output| output.into_inner().unwrap())
        {
            assert_eq!(batch.len(), BATCH);
            assert!(batch.is_sorted());
            for value in batch {
                assert!(!std::mem::replace(&mut seen[value], true));
            }
        }
        assert!(seen.into_iter().all(|delivered| delivered));
        elapsed / (THREADS * PER_WORKER) as f64
    }

    report.component("AtomicVec").measure_in(
        "pop_batch",
        "4 consumers, remove batches of 64 values from a prefilled FIFO",
        "ns/batch",
        &|| {
            let queue: AtomicVec<_> = (0..VALUES).collect();
            let time = pop_batches(|| queue.pop_batch(BATCH));
            assert!(queue.is_empty());
            time
        },
        &[("std Mutex<VecDeque>", &|| {
            let queue = Mutex::new((0..VALUES).collect::<VecDeque<_>>());
            let time = pop_batches(|| locked_pop_batch(&queue, BATCH));
            assert!(queue.into_inner().unwrap().is_empty());
            time
        })],
    );
}

fn fifo_round_trip(push: impl Fn(usize) + Sync, pop: impl Fn() -> Option<usize> + Sync) -> f64 {
    four_workers(|worker, i| {
        push(worker * PER_THREAD + i);
        loop {
            if let Some(value) = pop() {
                black_box(value);
                break;
            }
            std::hint::spin_loop();
        }
    })
}

fn box_round_trip(
    push: impl Fn(Box<usize>) -> Result<(), Box<usize>> + Sync,
    pop: impl Fn() -> Option<Box<usize>> + Sync,
) -> f64 {
    four_workers(|worker, i| {
        let mut value = Box::new(worker * PER_THREAD + i);
        while let Err(returned) = push(value) {
            value = returned;
            std::hint::spin_loop();
        }
        loop {
            if let Some(value) = pop() {
                black_box(value);
                break;
            }
            std::hint::spin_loop();
        }
    })
}

fn coordination(report: &mut Report) {
    report.component("RwLock").measure(
        "lock_shared + lock_exclusive",
        "3 readers and 1 writer, shared usize",
        &|| {
            let lock = RwLock::new(0usize);
            four_workers(|worker, _| {
                if worker == 0 {
                    *lock.lock_exclusive() += 1;
                } else {
                    black_box(*lock.lock_shared());
                }
            })
        },
        &[
            ("std RwLock", &|| {
                let lock = StdLock::new(0usize);
                four_workers(|worker, _| {
                    if worker == 0 {
                        *lock.write().unwrap() += 1;
                    } else {
                        black_box(*lock.read().unwrap());
                    }
                })
            }),
            ("parking_lot RwLock", &|| {
                let lock = parking_lot::RwLock::new(0usize);
                four_workers(|worker, _| {
                    if worker == 0 {
                        *lock.write() += 1;
                    } else {
                        black_box(*lock.read());
                    }
                })
            }),
        ],
    );
    report.component("SpinCell").measure(
        "lock_shared + lock_exclusive",
        "3 readers and 1 writer, shared usize",
        &|| {
            let lock = SpinCell::new(0usize);
            four_workers(|worker, _| {
                if worker == 0 {
                    *lock.lock_exclusive() += 1;
                } else {
                    black_box(*lock.lock_shared());
                }
            })
        },
        &[("spin RwLock", &|| {
            let lock = spin::RwLock::new(0usize);
            four_workers(|worker, _| {
                if worker == 0 {
                    *lock.write() += 1;
                } else {
                    black_box(*lock.read());
                }
            })
        })],
    );
    report.component("RwLock").measure(
        "lock_shared",
        "4 readers, one shared usize",
        &|| {
            let lock = RwLock::new(0usize);
            four_workers(|_, _| {
                black_box(*lock.lock_shared());
            })
        },
        &[
            ("std RwLock", &|| {
                let lock = StdLock::new(0usize);
                four_workers(|_, _| {
                    black_box(*lock.read().unwrap());
                })
            }),
            ("parking_lot RwLock", &|| {
                let lock = parking_lot::RwLock::new(0usize);
                four_workers(|_, _| {
                    black_box(*lock.read());
                })
            }),
        ],
    );
    for participants in [2, THREADS, 8] {
        report.component("Barrier").measure_in(
            "wait",
            &format!("{participants} participants, 4,000 phases"),
            "ns/phase",
            &|| {
                let barrier = Barrier::with_capacity(participants, participants);
                barrier_phases(participants, || barrier.wait())
            },
            &[("std Barrier", &|| {
                let barrier = StdBarrier::new(participants);
                barrier_phases(participants, || {
                    barrier.wait();
                })
            })],
        );
    }
    report.component("Mpmc").measure_in(
        "send + recv",
        "one producer and one consumer, unbounded",
        "ns/message",
        &|| {
            let channel = Mpmc::new();
            handoff(|i| channel.send(i).unwrap(), || channel.recv().unwrap())
        },
        &[("Crossbeam channel", &|| {
            let (tx, rx) = crossbeam_channel::unbounded();
            handoff(|i| tx.try_send(i).unwrap(), || rx.recv().unwrap())
        })],
    );
    report.component("Mpmc").measure_in(
        "send + recv",
        "one producer and one consumer, one-slot channel",
        "ns/message",
        &|| {
            let channel = Mpmc::bounded(1);
            handoff(
                |mut value| {
                    while let Err(unsent) = channel.send(value) {
                        value = unsent;
                        std::hint::spin_loop();
                    }
                },
                || channel.recv().unwrap(),
            )
        },
        &[("Crossbeam channel", &|| {
            let (tx, rx) = crossbeam_channel::bounded(1);
            handoff(
                |mut value| {
                    while let Err(err) = tx.try_send(value) {
                        value = err.into_inner();
                        std::hint::spin_loop();
                    }
                },
                || rx.recv().unwrap(),
            )
        })],
    );
    report.component("Mpmc").measure_in(
        "send + recv",
        "two producers and two consumers, unbounded",
        "ns/message",
        &|| {
            let channel = Mpmc::new();
            multi_handoff(
                |value| channel.send(value).unwrap(),
                || channel.recv().unwrap(),
            )
        },
        &[("Crossbeam channel", &|| {
            let (tx, rx) = crossbeam_channel::unbounded();
            multi_handoff(|value| tx.try_send(value).unwrap(), || rx.recv().unwrap())
        })],
    );
}

fn barrier_phases(participants: usize, wait: impl Fn() + Sync) -> f64 {
    parallel(participants, |_| {
        for _ in 0..PHASES {
            wait();
        }
    }) / PHASES as f64
}

fn handoff(send: impl Fn(usize) + Sync, recv: impl Fn() -> usize + Sync) -> f64 {
    let received = Mutex::new(Vec::with_capacity(MESSAGES));
    let elapsed = parallel(2, |worker| {
        if worker == 0 {
            for value in 0..MESSAGES {
                send(value);
            }
        } else {
            let mut output = received.lock().unwrap();
            for _ in 0..MESSAGES {
                output.push(recv());
            }
        }
    });
    assert!(received.into_inner().unwrap().into_iter().eq(0..MESSAGES));
    elapsed / MESSAGES as f64
}

fn multi_handoff(send: impl Fn(usize) + Sync, recv: impl Fn() -> usize + Sync) -> f64 {
    const PAIRS: usize = 2;
    const PER_WORKER: usize = MESSAGES / PAIRS;
    let received: [Mutex<Vec<usize>>; PAIRS] =
        std::array::from_fn(|_| Mutex::new(Vec::with_capacity(PER_WORKER)));
    let elapsed = parallel(PAIRS * 2, |worker| {
        if worker < PAIRS {
            let start = worker * PER_WORKER;
            for value in start..start + PER_WORKER {
                send(value);
            }
        } else {
            let mut messages = received[worker - PAIRS].lock().unwrap();
            for _ in 0..PER_WORKER {
                messages.push(recv());
            }
        }
    });
    let mut seen = vec![false; MESSAGES];
    for messages in received {
        for value in messages.into_inner().unwrap() {
            assert!(
                !std::mem::replace(&mut seen[value], true),
                "duplicate message {value}"
            );
        }
    }
    assert!(seen.into_iter().all(|delivered| delivered));
    elapsed / MESSAGES as f64
}
