use crate::{BATCH, FAST, Report, SIZE, case};
use crossbeam_queue::ArrayQueue;
use crossync::atomic::AtomicBuffer;
use std::hint::black_box;
use std::sync::Arc;

fn filled() -> AtomicBuffer<usize> {
    let buffer = AtomicBuffer::with_capacity(SIZE);
    for i in 0..SIZE {
        buffer.push_box(Box::new(i)).unwrap();
    }
    buffer
}

fn queue() -> ArrayQueue<Box<usize>> {
    let queue = ArrayQueue::new(SIZE);
    for i in 0..SIZE {
        queue.push(Box::new(i)).unwrap();
    }
    queue
}

pub fn run(report: &mut Report) {
    let mut component = report.component("AtomicBuffer");
    case!(component, "new", "construct and drop a cloneable handle to 32 empty slots", repeat(BATCH),
        || () => |_, _| AtomicBuffer::<usize>::new(),
        "Arc<ArrayQueue>", || () => |_, _| Arc::new(ArrayQueue::<Box<usize>>::new(32)));
    case!(component, "with_capacity", "construct and retain a cloneable handle to 256 empty slots", batch(BATCH),
        || None => |a, _| *a = Some(AtomicBuffer::<usize>::with_capacity(SIZE)),
        "Arc<ArrayQueue>", || None => |a, _| *a = Some(Arc::new(ArrayQueue::<Box<usize>>::new(SIZE))));
    case!(component, "Drop::drop", "destroy a queue with 256 empty slots", batch(BATCH),
        || Some(AtomicBuffer::<usize>::with_capacity(SIZE)) => |a, _| drop(a.take()),
        "Arc<ArrayQueue>", || Some(Arc::new(ArrayQueue::<Box<usize>>::new(SIZE))) => |a, _| drop(a.take()));
    case!(component, "push_box", "transfer preallocated Box", batch(BATCH),
        || (AtomicBuffer::with_capacity(32), Some(Box::new(1usize))) =>
            |(a, v), _| a.push_box(v.take().unwrap()).unwrap(),
        "Crossbeam ArrayQueue", || (ArrayQueue::new(32), Some(Box::new(1usize))) =>
            |(a, v), _| a.push(v.take().unwrap()).unwrap());
    case!(component, "pop_box", "pop and drop one Box", batch(BATCH),
        filled => |a, _| a.pop_box().unwrap(),
        "Crossbeam ArrayQueue", queue => |a, _| a.pop().unwrap());
    case!(component, "pop_box", "poll empty one-slot buffer", repeat(FAST),
        || AtomicBuffer::<usize>::with_capacity(1) => |a, _| a.pop_box(),
        "Crossbeam ArrayQueue", || ArrayQueue::<Box<usize>>::new(1) => |a, _| a.pop());
    case!(component, "pop_box", "pop and drop one Box from a one-slot buffer", batch(BATCH),
        || {
            let buffer = AtomicBuffer::with_capacity(1);
            buffer.push_box(Box::new(1usize)).unwrap();
            buffer
        } => |a, _| a.pop_box().unwrap(),
        "Crossbeam ArrayQueue", || {
            let queue = ArrayQueue::new(1);
            queue.push(Box::new(1usize)).unwrap();
            queue
        } => |a, _| a.pop().unwrap());
    case!(component, "len_approx", "stable queue with 256 entries", repeat(FAST),
        filled => |a, _| a.len_approx(), "Crossbeam ArrayQueue", queue => |a, _| a.len());
    case!(component, "is_empty_fast", "stable queue with 256 entries", repeat(FAST),
        filled => |a, _| a.is_empty_fast(), "Crossbeam ArrayQueue", queue => |a, _| a.is_empty());
    case!(component, "drain_all", "consume iterator and free all 256 boxes", batch(BATCH),
    filled => |a, _| {
        for ptr in a.drain_all() { black_box(unsafe { Box::from_raw(ptr) }); }
    },
    "Crossbeam ArrayQueue", queue => |a, _| {
        for ptr in std::iter::from_fn(|| a.pop().map(Box::into_raw)).take(SIZE) {
            black_box(unsafe { Box::from_raw(ptr) });
        }
    });
    case!(component, "drain_to_vec", "collect 256 pointers, then free all boxes", batch(BATCH),
    filled => |a, _| free_boxes(a.drain_to_vec()),
    "Crossbeam ArrayQueue", queue => |a, _| {
        let mut pointers = Vec::with_capacity(a.capacity());
        pointers.extend(std::iter::from_fn(|| a.pop().map(Box::into_raw)).take(a.capacity()));
        free_boxes(pointers)
    });
    case!(component, "Drop::drop", "last handle with 256 boxed values", batch(BATCH),
        || Some(filled()) => |a, _| drop(a.take()),
        "Arc<ArrayQueue>", || Some(Arc::new(queue())) => |a, _| drop(a.take()));
    case!(component, "Drop::drop", "last handle with 8 boxed values in 4,096 slots", batch(BATCH / 4),
        || {
            let buffer = AtomicBuffer::with_capacity(4_096);
            for value in 0..8 { buffer.push_box(Box::new(value)).unwrap(); }
            Some(buffer)
        } => |a, _| drop(a.take()),
        "Arc<ArrayQueue>", || {
            let queue = ArrayQueue::new(4_096);
            for value in 0..8 { queue.push(Box::new(value)).unwrap(); }
            Some(Arc::new(queue))
        } => |a, _| drop(a.take()));
}

fn free_boxes(pointers: Vec<*mut usize>) {
    for ptr in pointers {
        black_box(unsafe { Box::from_raw(ptr) });
    }
}
