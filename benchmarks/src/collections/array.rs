use crate::{BATCH, Component, FAST, Report, SIZE, case};
use crossync::atomic::AtomicArray;
use std::hint::black_box;
use std::sync::{Arc, Mutex};

fn filled() -> AtomicArray<usize> {
    (0..SIZE).collect()
}

fn locked() -> Mutex<Vec<usize>> {
    Mutex::new((0..SIZE).collect())
}

pub fn run(report: &mut Report) {
    let mut component = report.component("AtomicArray");
    case!(component, "new / Default::default", "empty, 32 slots, construct and drop", repeat(BATCH),
        || () => |_, _| AtomicArray::<usize>::new(),
        "std Mutex<Vec>", || () => |_, _| Mutex::new(Vec::<usize>::with_capacity(32)));
    case!(component, "with_capacity", "empty, 256 slots, construct and drop", repeat(BATCH),
        || () => |_, _| AtomicArray::<usize>::with_capacity(SIZE),
        "std Mutex<Vec>", || () => |_, _| Mutex::new(Vec::<usize>::with_capacity(SIZE)));
    case!(component, "init_with", "initialize 256 usize values and drop", repeat(BATCH),
    || () => |_, i| AtomicArray::init_with(SIZE, || black_box(i)),
    "std Mutex<Vec>", || () => |_, i| {
        Mutex::new(std::iter::repeat_with(|| black_box(i)).take(SIZE).collect::<Vec<_>>())
    });
    case!(component, "init_with", "initialize 64 values of 4 KiB each and drop", repeat(64),
    || black_box([1u64; 512]) => |value, _| AtomicArray::init_with(64, || black_box(*value)),
    "std Mutex<Vec>", || black_box([1u64; 512]) => |value, _| {
        Mutex::new(std::iter::repeat_with(|| black_box(*value)).take(64).collect::<Vec<_>>())
    });
    case!(component, "push", "append 256 values into preallocated storage", repeat(SIZE),
    || AtomicArray::with_capacity(SIZE) => |a, i| a.push(i).unwrap(),
    "std Mutex<Vec>", || Mutex::new(Vec::with_capacity(SIZE)) => |a, i| {
        let mut vec = a.lock().unwrap();
        assert!(vec.len() < SIZE);
        vec.push(i);
    });
    case!(component, "reset_with", "replace 256 elements with new storage", repeat(BATCH),
    filled => |a, i| a.reset_with(SIZE, || black_box(i)).unwrap(),
    "std Mutex<Vec>", locked => |a, i| {
        let replacement = std::iter::repeat_with(|| black_box(i)).take(SIZE).collect();
        let old = std::mem::replace(&mut *a.lock().unwrap(), replacement);
        drop(old);
        SIZE
    });
    access(&mut component);
    case!(component, "as_vec", "clone 256 usize values into a Vec", repeat(BATCH),
        filled => |a, _| a.as_vec(),
        "std Mutex<Vec>", locked => |a, _| a.lock().unwrap().clone());
    case!(component, "for_each", "read all 256 elements", repeat(BATCH),
        filled => |a, _| a.for_each(|v| { black_box(*v); }),
        "std Mutex<Vec>", locked => |a, _| a.lock().unwrap().iter().for_each(|v| { black_box(*v); }));
    case!(component, "for_each_mut", "increment all 256 elements", repeat(BATCH),
        filled => |a, _| a.for_each_mut(|v| *v += 1),
        "std Mutex<Vec>", locked => |a, _| a.lock().unwrap().iter_mut().for_each(|v| *v += 1));
    case!(component, "chunk_indices", "split 256 indices into up to 6 chunks", repeat(BATCH),
    filled => |a, _| a.chunk_indices(6),
    "std Mutex<Vec>", locked => |a, _| {
        let len = a.lock().unwrap().len();
        let size = len.div_ceil(6);
        (0..len).step_by(size).map(|start| (start, (start + size).min(len))).collect::<Vec<_>>()
    });
    case!(component, "FromIterator::from_iter", "collect 256 values and drop", repeat(BATCH),
        || () => |_, i| (i..i + SIZE).collect::<AtomicArray<_>>(),
        "std Mutex<Vec>", || () => |_, i| Mutex::new((i..i + SIZE).collect::<Vec<_>>()));
    case!(component, "FromIterator::from_iter", "collect 256 filtered values with unknown length and drop", repeat(BATCH),
        || () => |_, i| (i..i + 2 * SIZE).filter(|value| value & 1 == 0).collect::<AtomicArray<_>>(),
        "std Mutex<Vec>", || () => |_, i| Mutex::new((i..i + 2 * SIZE).filter(|value| value & 1 == 0).collect::<Vec<_>>()));
    case!(component, "FromIterator::from_iter", "collect four 2 KiB values with 32 slots and drop", repeat(BATCH),
    || [0u64; 256] => |value, _| std::iter::repeat_n(black_box(*value), 4).collect::<AtomicArray<_>>(),
    "std Mutex<Vec>", || [0u64; 256] => |value, _| {
        let mut values = Vec::with_capacity(32);
        values.extend(std::iter::repeat_n(black_box(*value), 4));
        Mutex::new(values)
    });
    case!(component, "Drop::drop", "last handle with 256 elements", batch(BATCH),
        || Some(filled()) => |a, _| drop(a.take()),
        "Arc<Mutex<Vec>>", || Some(Arc::new(locked())) => |a, _| drop(a.take()));
    case!(component, "Drop::drop", "last handle with 8 boxed values in 4,096 slots", batch(64),
        || {
            let array = AtomicArray::with_capacity(4_096);
            for value in 0..8 {
                array.push(Box::new(value)).unwrap();
            }
            Some(array)
        } => |a, _| drop(a.take()),
        "Arc<Mutex<Vec>>", || {
            let mut values = Vec::with_capacity(4_096);
            values.extend((0..8).map(Box::new));
            Some(Arc::new(Mutex::new(values)))
        } => |a, _| drop(a.take()));
}

fn access(component: &mut Component<'_>) {
    macro_rules! access {
        ($name:literal, $workload:literal, $op:expr, $baseline:expr) => {
            case!(component, $name, $workload, repeat(FAST), filled => $op, "std Mutex<Vec>", locked => $baseline);
        };
    }
    access!("len", "256 elements", |a, _| a.len(), |a, _| a
        .lock()
        .unwrap()
        .len());
    access!("capacity", "256 slots", |a, _| a.capacity(), |a, _| a
        .lock()
        .unwrap()
        .capacity());
    access!(
        "get",
        "guarded indexed copy",
        |a, i| *a.get(i % SIZE).unwrap(),
        |a, i| a.lock().unwrap()[i % SIZE]
    );
    access!(
        "get_mut",
        "guarded indexed write",
        |a, i| *a.get_mut(i % SIZE).unwrap() = i,
        |a, i| a.lock().unwrap()[i % SIZE] = i
    );
    access!(
        "get",
        "out-of-bounds index in a populated array",
        |a, i| a.get(SIZE + i).is_none(),
        |a, i| a.lock().unwrap().get(SIZE + i).is_none()
    );
}
