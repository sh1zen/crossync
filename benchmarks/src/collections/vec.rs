use crate::{BATCH, Component, FAST, Report, SIZE, case};
use crossbeam_queue::SegQueue;
use crossync::atomic::AtomicVec;
use std::collections::VecDeque;
use std::hint::black_box;
use std::sync::{Arc, Mutex};

mod matrix;

fn filled() -> AtomicVec<usize> {
    (0..SIZE).collect()
}

fn locked() -> Mutex<VecDeque<usize>> {
    Mutex::new((0..SIZE).collect())
}

fn segmented(len: usize) -> SegQueue<usize> {
    let queue = SegQueue::new();
    for value in 0..len {
        queue.push(value);
    }
    queue
}

pub(crate) fn pop_batch<T>(queue: &Mutex<VecDeque<T>>, count: usize) -> Vec<T> {
    let mut queue = queue.lock().unwrap();
    let count = count.min(queue.len());
    queue.drain(..count).collect()
}

pub fn run(report: &mut Report) {
    let mut component = report.component("AtomicVec");
    case!(component, "new", "construct and drop a cloneable empty FIFO", repeat(BATCH),
        || () => |_, _| AtomicVec::<usize>::new(),
        "Arc<Mutex<VecDeque>>", || () => |_, _| Arc::new(Mutex::new(VecDeque::<usize>::new())),
        "Arc<Crossbeam SegQueue>", || () => |_, _| Arc::new(SegQueue::<usize>::new()));
    case!(component, "with_capacity", "hint of 256 elements, construct and drop", repeat(BATCH),
        || () => |_, _| AtomicVec::<usize>::with_capacity(SIZE));
    case!(component, "with_capacity", "hint of 2,048 elements, construct and drop", repeat(BATCH),
        || () => |_, _| AtomicVec::<usize>::with_capacity(2_048));
    case!(component, "with_capacity", "hint of 2,048 16 KiB elements, construct and drop", repeat(32),
        || () => |_, _| AtomicVec::<[u8; 16_384]>::with_capacity(2_048));
    let large_values = || (0..SIZE).map(|i| [black_box(i as u8); 16_384]);
    case!(component, "with_capacity + push_batch", "reserve and fill 256 16 KiB elements, then drop", repeat(16),
    || () => |_, _| {
        let queue = AtomicVec::with_capacity(SIZE);
        queue.push_batch(large_values());
        queue
    },
    "Arc<Mutex<VecDeque>>", || () => |_, _| {
        let queue = Arc::new(Mutex::new(VecDeque::with_capacity(SIZE)));
        for value in large_values() {
            queue.lock().unwrap().push_back(value);
        }
        queue
    });
    case!(component, "init_with", "initialize 256 usize values and drop", repeat(BATCH),
    || () => |_, i| AtomicVec::init_with(SIZE, || black_box(i)),
    "Arc<Mutex<VecDeque>>", || () => |_, i| {
        Arc::new(Mutex::new(std::iter::repeat_with(|| black_box(i)).take(SIZE).collect::<VecDeque<_>>()))
    });
    case!(component, "push", "append a new value after 30 queued values", batch(BATCH),
        || (0usize..30).collect::<AtomicVec<_>>() => |a, i| a.push(i),
        "std Mutex<VecDeque>", || Mutex::new((0usize..30).collect::<VecDeque<_>>()) =>
            |a, i| a.lock().unwrap().push_back(i),
        "Crossbeam SegQueue", || segmented(30) => |a, i| a.push(i));
    case!(component, "push_batch", "append 64 individually published values to an empty FIFO", batch(BATCH),
    AtomicVec::new => |a, i| a.push_batch(i..i + 64),
    "std Mutex<VecDeque>", || Mutex::new(VecDeque::new()) => |a, i| {
        for value in i..i + 64 {
            a.lock().unwrap().push_back(value);
        }
    });
    case!(component, "pop", "empty FIFO", repeat(FAST),
        AtomicVec::<usize>::new => |a, _| a.pop(),
        "std Mutex<VecDeque>", || Mutex::new(VecDeque::<usize>::new()) => |a, _| a.lock().unwrap().pop_front(),
        "Crossbeam SegQueue", SegQueue::<usize>::new => |a, _| a.pop());
    case!(component, "pop", "remove oldest value from a prefilled FIFO", batch(BATCH),
        filled => |a, _| a.pop().unwrap(),
        "std Mutex<VecDeque>", locked => |a, _| a.lock().unwrap().pop_front().unwrap(),
        "Crossbeam SegQueue", || segmented(SIZE) => |a, _| a.pop().unwrap());
    component.measure_in(
        "pop + push",
        "rotate a FIFO with 8 queued values",
        "ns/pair",
        &|| {
            crate::repeat(
                FAST,
                || (0usize..8).collect::<AtomicVec<_>>(),
                |queue, _| {
                    let value = queue.pop().unwrap();
                    queue.push(value);
                },
            )
        },
        &[
            ("std Mutex<VecDeque>", &|| {
                crate::repeat(
                    FAST,
                    || Mutex::new((0usize..8).collect::<VecDeque<_>>()),
                    |queue, _| {
                        let value = queue.lock().unwrap().pop_front().unwrap();
                        queue.lock().unwrap().push_back(value);
                    },
                )
            }),
            ("Crossbeam SegQueue", &|| {
                crate::repeat(
                    FAST,
                    || segmented(8),
                    |queue, _| {
                        let value = queue.pop().unwrap();
                        queue.push(value);
                    },
                )
            }),
        ],
    );
    case!(component, "pop_batch", "return 8 oldest values in a Vec", batch(BATCH),
        filled => |a, _| a.pop_batch(8),
        "std Mutex<VecDeque>", locked => |a, _| pop_batch(a, 8));
    case!(component, "pop_batch", "return 64 oldest values in a Vec", batch(BATCH),
        filled => |a, _| a.pop_batch(64),
        "std Mutex<VecDeque>", locked => |a, _| pop_batch(a, 64));
    case!(component, "pop_batch", "request 512 values from a FIFO with 256 values", batch(BATCH),
        filled => |a, _| a.pop_batch(2 * SIZE),
        "std Mutex<VecDeque>", locked => |a, _| pop_batch(a, 2 * SIZE));
    case!(component, "as_vec", "consume all 256 queued values into a Vec", batch(BATCH),
        filled => |a, _| a.as_vec(),
        "std Mutex<VecDeque>", locked => |a, _| a.lock().unwrap().drain(..).collect::<Vec<_>>());
    const LARGE: usize = 4_096;
    case!(component, "drain", "consume all 4,096 queued values into a Vec", batch(32),
    || (0..LARGE).collect::<AtomicVec<_>>() => |a, _| a.drain(),
    "std Mutex<VecDeque>", || Mutex::new((0..LARGE).collect::<VecDeque<_>>()) =>
        |a, _| a.lock().unwrap().drain(..).collect::<Vec<_>>(),
    "Crossbeam SegQueue", || segmented(LARGE) => |a, _| {
        let mut values = Vec::with_capacity(LARGE);
        while let Some(value) = a.pop() {
            values.push(value);
        }
        values
    });
    case!(component, "reset_with", "replace 256 values with new values", repeat(BATCH),
    filled => |a, i| a.reset_with(SIZE, || black_box(i)),
    "std Mutex<VecDeque>", locked => |a, i| {
        let mut queue = a.lock().unwrap();
        queue.clear();
        queue.extend(std::iter::repeat_with(|| black_box(i)).take(SIZE));
        queue.len()
    });
    access(&mut component);
    matrix::run(&mut component);
    case!(component, "FromIterator::from_iter", "collect 256 values and drop", repeat(BATCH),
        || () => |_, i| (i..i + SIZE).collect::<AtomicVec<_>>(),
        "Arc<Mutex<VecDeque>>", || () => |_, i| Arc::new(Mutex::new((i..i + SIZE).collect::<VecDeque<_>>())));
    case!(component, "FromIterator::from_iter", "collect 256 filtered values with unknown length and drop", repeat(BATCH),
    || () => |_, i| (i..i + 2 * SIZE).filter(|value| value & 1 == 0).collect::<AtomicVec<_>>(),
    "Arc<Mutex<VecDeque>>", || () => |_, i| Arc::new(Mutex::new(
        (i..i + 2 * SIZE).filter(|value| value & 1 == 0).collect::<VecDeque<_>>()
    )));
    case!(component, "Drop::drop", "last handle with 256 queued values", batch(BATCH),
        || Some(filled()) => |a, _| drop(a.take()),
        "Arc<Mutex<VecDeque>>", || Some(Arc::new(locked())) => |a, _| drop(a.take()));
}

fn access(component: &mut Component<'_>) {
    macro_rules! read {
        ($name:literal, $workload:literal, $op:expr, $baseline:expr) => {
            case!(component, $name, $workload, repeat(FAST), filled => $op, "std Mutex<VecDeque>", locked => $baseline);
        };
    }
    read!("len", "256 elements", |a, _| a.len(), |a, _| a
        .lock()
        .unwrap()
        .len());
    case!(component, "capacity", "256 elements, block-based capacity", repeat(FAST), filled => |a, _| a.capacity());
    read!(
        "get",
        "copy a value by index",
        |a, i| a.get(i % SIZE),
        |a, i| a.lock().unwrap().get(i % SIZE).copied()
    );
    read!(
        "swap",
        "exchange first and last positions",
        |a, _| a.swap(0, SIZE - 1),
        |a, _| {
            let mut queue = a.lock().unwrap();
            let j = SIZE - 1;
            if j < queue.len() {
                queue.swap(0, j);
                true
            } else {
                false
            }
        }
    );
    case!(component, "remove", "remove middle element", batch(BATCH),
        filled => |a, _| a.remove(SIZE / 2),
        "std Mutex<VecDeque>", locked => |a, _| a.lock().unwrap().remove(SIZE / 2));
    case!(component, "reverse", "reverse all 256 elements", repeat(BATCH),
    filled => |a, _| a.reverse(),
    "std Mutex<VecDeque>", locked => |a, _| a.lock().unwrap().make_contiguous().reverse());
    read!(
        "index_of",
        "search for an element",
        |a, i| a.index_of(&(i % SIZE)),
        |a, i| { a.lock().unwrap().iter().position(|v| *v == i % SIZE) }
    );
    read!(
        "find",
        "search and copy an element",
        |a, i| a.find(|v| *v == i % SIZE),
        |a, i| { a.lock().unwrap().iter().copied().find(|v| *v == i % SIZE) }
    );
    case!(component, "for_each", "read all 256 elements", repeat(BATCH),
        filled => |a, _| a.for_each(|v| { black_box(*v); }),
        "std Mutex<VecDeque>", locked => |a, _| a.lock().unwrap().iter().for_each(|v| { black_box(*v); }));
    case!(component, "fold", "sum all 256 elements", repeat(BATCH),
        filled => |a, _| a.fold(0, |sum, v| sum + v),
        "std Mutex<VecDeque>", locked => |a, _| a.lock().unwrap().iter().copied().fold(0, |sum, v| sum + v));
}
