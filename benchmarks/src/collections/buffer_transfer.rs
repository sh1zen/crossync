use crate::Report;
use crossbeam_queue::ArrayQueue;
use crossbeam_utils::Backoff;
use crossync::atomic::AtomicBuffer;
use std::sync::Barrier;
use std::thread;
use std::time::Instant;

const TRANSFERS: usize = 16_384;
const BURST: usize = 64;

struct Message {
    id: usize,
    burst_started: Option<Instant>,
}

pub(super) fn run(report: &mut Report) {
    let mut component = report.component("AtomicBuffer");
    for workers in [1, 2, 4] {
        for capacity in [1, 2, 32, 256, 4_096] {
            let workload = format!("{workers}+{workers} split transfer, capacity {capacity}");
            component.measure_many(
                &workload,
                [
                    ("push_box + pop_box", "ns/item"),
                    ("burst delivery latency", "p99 µs/burst"),
                    ("full queue", "retries/item"),
                    ("empty queue", "retries/item"),
                ],
                &|| {
                    let queue = AtomicBuffer::with_capacity(capacity);
                    let measures =
                        transfer(workers, |value| queue.push_box(value), || queue.pop_box());
                    assert!(queue.pop_box().is_none());
                    measures
                },
                &[("Crossbeam ArrayQueue", &|| {
                    let queue = ArrayQueue::new(capacity);
                    let measures = transfer(workers, |value| queue.push(value), || queue.pop());
                    assert!(queue.pop().is_none());
                    measures
                })],
            );
        }
    }
}

fn transfer(
    workers: usize,
    push: impl Fn(Box<Message>) -> Result<(), Box<Message>> + Sync,
    pop: impl Fn() -> Option<Box<Message>> + Sync,
) -> [f64; 4] {
    let count = TRANSFERS / workers;
    let ready = Barrier::new(2 * workers + 1);
    let start = Barrier::new(2 * workers + 1);

    thread::scope(|scope| {
        let producers: Vec<_> = (0..workers)
            .map(|worker| {
                let mut pending: Vec<_> = (worker * count..(worker + 1) * count)
                    .map(|id| {
                        Some(Box::new(Message {
                            id,
                            burst_started: None,
                        }))
                    })
                    .collect();
                let (push, ready, start) = (&push, &ready, &start);
                scope.spawn(move || {
                    let mut retries = 0;
                    let mut burst_started = None;
                    let backoff = Backoff::new();
                    ready.wait();
                    start.wait();
                    for (index, message) in pending.iter_mut().enumerate() {
                        let mut message = message.take().unwrap();
                        if index % BURST == 0 {
                            burst_started = Some(Instant::now());
                        }
                        if index % BURST == BURST - 1 {
                            message.burst_started = burst_started;
                        }
                        while let Err(returned) = push(message) {
                            message = returned;
                            retries += 1;
                            backoff.snooze();
                        }
                        backoff.reset();
                    }
                    (Instant::now(), retries, pending)
                })
            })
            .collect();
        let consumers: Vec<_> = (0..workers)
            .map(|_| {
                let mut received = Vec::with_capacity(count);
                let mut latencies = Vec::with_capacity(TRANSFERS / BURST);
                let (pop, ready, start) = (&pop, &ready, &start);
                scope.spawn(move || {
                    let mut retries = 0;
                    let backoff = Backoff::new();
                    ready.wait();
                    start.wait();
                    for _ in 0..count {
                        let message = loop {
                            if let Some(message) = pop() {
                                break message;
                            }
                            retries += 1;
                            backoff.snooze();
                        };
                        backoff.reset();
                        if let Some(started) = message.burst_started {
                            latencies.push(started.elapsed());
                        }
                        received.push(message);
                    }
                    (Instant::now(), retries, received, latencies)
                })
            })
            .collect();

        ready.wait();
        let started = Instant::now();
        start.wait();
        let producers: Vec<_> = producers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();
        let consumers: Vec<_> = consumers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();

        let mut last = started;
        let mut full_retries = 0;
        for (ended, retries, _) in producers {
            last = last.max(ended);
            full_retries += retries;
        }
        let mut empty_retries = 0;
        let mut seen = vec![false; TRANSFERS];
        let mut latencies = Vec::with_capacity(TRANSFERS / BURST);
        for (ended, retries, received, mut samples) in consumers {
            last = last.max(ended);
            empty_retries += retries;
            latencies.append(&mut samples);
            for message in received {
                assert!(!std::mem::replace(&mut seen[message.id], true));
            }
        }
        assert!(seen.into_iter().all(|seen| seen));
        assert_eq!(latencies.len(), TRANSFERS / BURST);
        latencies.sort_unstable();
        let p99 = latencies[(latencies.len() * 99).div_ceil(100) - 1];
        [
            (last - started).as_secs_f64() * 1e9 / TRANSFERS as f64,
            p99.as_secs_f64() * 1e6,
            full_retries as f64 / TRANSFERS as f64,
            empty_retries as f64 / TRANSFERS as f64,
        ]
    })
}
