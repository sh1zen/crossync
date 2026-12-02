use crate::{BATCH, Component, FAST, SIZE, case, concurrent::parallel, latency::Clock};
use crossbeam_queue::SegQueue;
use crossync::atomic::AtomicVec;
use std::{collections::VecDeque, hint::black_box, sync::Mutex};

fn round_trip<Q: Sync, const WORDS: usize>(
    threads: usize,
    new: impl Fn() -> Q,
    push: impl Fn(&Q, [u64; WORDS]) + Sync,
    pop: impl Fn(&Q) -> Option<[u64; WORDS]> + Sync,
    is_empty: impl Fn(&Q) -> bool,
) -> [f64; 2] {
    const SAMPLE_EVERY: usize = 67;
    let iterations = if WORDS == 1 { FAST / threads } else { 512 };
    let queue = new();
    let run_pair = |queue: &Q, value| {
        push(queue, black_box(value));
        black_box(pop(queue).expect("each pop follows a push"));
    };
    let elapsed = parallel(threads, |worker| {
        let value = [worker as u64; WORDS];
        for _ in 0..iterations {
            run_pair(&queue, value);
        }
    });
    assert!(is_empty(&queue));

    let queue = new();
    let clock = Clock::calibrated();
    let samples: Vec<_> = (0..threads)
        .map(|_| Mutex::new(Vec::with_capacity(iterations.div_ceil(SAMPLE_EVERY))))
        .collect();
    parallel(threads, |worker| {
        let mut samples = samples[worker].lock().unwrap();
        let value = [worker as u64; WORDS];
        for index in 0..iterations {
            if index % SAMPLE_EVERY == worker % SAMPLE_EVERY {
                clock.sample(&mut samples, || run_pair(&queue, value));
            } else {
                run_pair(&queue, value);
            }
        }
    });
    assert!(is_empty(&queue));
    let samples = samples
        .into_iter()
        .flat_map(|samples| samples.into_inner().unwrap())
        .collect();
    [
        elapsed / (threads * iterations) as f64,
        clock.p99_micros(samples),
    ]
}

fn mixed<const WORDS: usize>(component: &mut Component<'_>, threads: usize) {
    let workload = format!("FIFO matrix, {threads} workers, {} B payload", WORDS * 8);
    component.measure_many(
        &workload,
        [("push / pop", "ns/pair"), ("push / pop", "p99 µs/pair")],
        &|| {
            round_trip::<_, WORDS>(
                threads,
                AtomicVec::new,
                AtomicVec::push,
                AtomicVec::pop,
                AtomicVec::is_empty,
            )
        },
        &[
            ("std Mutex<VecDeque>", &|| {
                round_trip::<_, WORDS>(
                    threads,
                    || Mutex::new(VecDeque::new()),
                    |queue, value| queue.lock().unwrap().push_back(value),
                    |queue| queue.lock().unwrap().pop_front(),
                    |queue| queue.lock().unwrap().is_empty(),
                )
            }),
            ("Crossbeam SegQueue", &|| {
                round_trip::<_, WORDS>(
                    threads,
                    SegQueue::new,
                    SegQueue::push,
                    SegQueue::pop,
                    SegQueue::is_empty,
                )
            }),
        ],
    );
}

pub(super) fn run(component: &mut Component<'_>) {
    case!(component, "pop", "consume from one warm prefilled FIFO", repeat(SIZE),
        || { let queue = super::filled(); queue.push(SIZE); black_box(queue.pop()); queue } => |queue, _| queue.pop().unwrap(),
        "std Mutex<VecDeque>", || { let queue = super::locked(); let mut values = queue.lock().unwrap(); values.push_back(SIZE); black_box(values.pop_front()); drop(values); queue } => |queue, _| queue.lock().unwrap().pop_front().unwrap(),
        "Crossbeam SegQueue", || { let queue = super::segmented(SIZE + 1); black_box(queue.pop()); queue } => |queue, _| queue.pop().unwrap());
    case!(component, "pop_batch", "empty FIFO, request 4,096 values", repeat(BATCH),
    AtomicVec::<usize>::new => |queue, _| queue.pop_batch(4_096),
    "std Mutex<VecDeque>", || Mutex::new(VecDeque::<usize>::new()) => |queue, _| {
        let mut values = queue.lock().unwrap();
        let count = values.len().min(4_096);
        values.drain(..count).collect::<Vec<_>>()
    });
    for threads in [1, 2, 4, 8, 16, 32] {
        mixed::<1>(component, threads);
        if [1, 4, 16, 32].contains(&threads) {
            mixed::<512>(component, threads);
        }
    }
}
