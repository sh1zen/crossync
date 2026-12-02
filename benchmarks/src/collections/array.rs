use crate::{BATCH, Component, FAST, Report, SIZE, case};
use crossync::atomic::AtomicArray;
use parking_lot::Mutex as ParkingMutex;
use std::hint::black_box;
use std::sync::{Arc, Mutex};

mod matrix;

fn filled() -> AtomicArray<usize> {
    (0..SIZE).collect()
}

fn locked() -> Mutex<Vec<usize>> {
    Mutex::new((0..SIZE).collect())
}

fn parking_locked() -> ParkingMutex<Vec<usize>> {
    ParkingMutex::new((0..SIZE).collect())
}

fn push_within<T>(values: &mut Vec<T>, capacity: usize, value: T) -> Result<(), T> {
    if values.len() == capacity {
        return Err(value);
    }
    values.push(value);
    Ok(())
}

fn push_bounded<T>(array: &Mutex<Vec<T>>, capacity: usize, value: T) -> Result<(), T> {
    push_within(&mut array.lock().unwrap(), capacity, value)
}

fn reset_locked<T>(array: &Mutex<Vec<T>>, count: usize, initializer: impl FnMut() -> T) -> usize {
    let replacement = std::iter::repeat_with(initializer).take(count).collect();
    let old = std::mem::replace(&mut *array.lock().unwrap(), replacement);
    drop(old);
    count
}

fn reset_parking<T>(
    array: &ParkingMutex<Vec<T>>,
    count: usize,
    initializer: impl FnMut() -> T,
) -> usize {
    let replacement = std::iter::repeat_with(initializer).take(count).collect();
    let old = std::mem::replace(&mut *array.lock(), replacement);
    drop(old);
    count
}

pub fn run(report: &mut Report) {
    let mut component = report.component("AtomicArray");
    case!(component, "new", "construct and drop a cloneable handle to 32 empty slots", repeat(BATCH),
        || () => |_, _| AtomicArray::<usize>::new(),
        "Arc<Mutex<Vec>>", || () => |_, _| Arc::new(Mutex::new(Vec::<usize>::with_capacity(32))),
        "parking_lot Arc<Mutex<Vec>>", || () => |_, _| Arc::new(ParkingMutex::new(Vec::<usize>::with_capacity(32))));
    case!(component, "with_capacity", "construct and drop a cloneable handle to 256 empty slots", repeat(BATCH),
        || () => |_, _| AtomicArray::<usize>::with_capacity(SIZE),
        "Arc<Mutex<Vec>>", || () => |_, _| Arc::new(Mutex::new(Vec::<usize>::with_capacity(SIZE))),
        "parking_lot Arc<Mutex<Vec>>", || () => |_, _| Arc::new(ParkingMutex::new(Vec::<usize>::with_capacity(SIZE))));
    case!(component, "init_with", "initialize 256 usize values and drop", repeat(BATCH),
    || () => |_, i| AtomicArray::init_with(SIZE, || black_box(i)),
    "Arc<Mutex<Vec>>", || () => |_, i| {
        Arc::new(Mutex::new(std::iter::repeat_with(|| black_box(i)).take(SIZE).collect::<Vec<_>>()))
    },
    "parking_lot Arc<Mutex<Vec>>", || () => |_, i| {
        Arc::new(ParkingMutex::new(std::iter::repeat_with(|| black_box(i)).take(SIZE).collect::<Vec<_>>()))
    });
    case!(component, "init_with", "initialize 64 values of 4 KiB each and drop", repeat(64),
    || black_box([1u64; 512]) => |value, _| AtomicArray::init_with(64, || black_box(*value)),
    "Arc<Mutex<Vec>>", || black_box([1u64; 512]) => |value, _| {
        Arc::new(Mutex::new(std::iter::repeat_with(|| black_box(*value)).take(64).collect::<Vec<_>>()))
    },
    "parking_lot Arc<Mutex<Vec>>", || black_box([1u64; 512]) => |value, _| {
        Arc::new(ParkingMutex::new(std::iter::repeat_with(|| black_box(*value)).take(64).collect::<Vec<_>>()))
    });
    case!(component, "push", "full array, return the rejected value", repeat(FAST),
        filled => |a, i| a.push(i).unwrap_err(),
        "std Mutex<Vec>", locked => |a, i| push_bounded(a, SIZE, i).unwrap_err(),
        "parking_lot Mutex<Vec>", parking_locked => |a, i| push_within(&mut a.lock(), SIZE, i).unwrap_err());
    case!(component, "reset_with", "replace 256 elements with new storage", repeat(BATCH),
    filled => |a, i| a.reset_with(SIZE, || black_box(i)).unwrap(),
    "std Mutex<Vec>", locked => |a, i| reset_locked(a, SIZE, || black_box(i)),
    "parking_lot Mutex<Vec>", parking_locked => |a, i| reset_parking(a, SIZE, || black_box(i)));
    access(&mut component);
    matrix::run(&mut component);
    case!(component, "as_vec", "clone 256 usize values into a Vec", repeat(BATCH),
        filled => |a, _| a.as_vec(),
        "std Mutex<Vec>", locked => |a, _| a.lock().unwrap().clone(),
        "parking_lot Mutex<Vec>", parking_locked => |a, _| a.lock().clone());
    case!(component, "for_each", "read all 256 elements", repeat(BATCH),
        filled => |a, _| a.for_each(|v| { black_box(*v); }),
        "std Mutex<Vec>", locked => |a, _| a.lock().unwrap().iter().for_each(|v| { black_box(*v); }),
        "parking_lot Mutex<Vec>", parking_locked => |a, _| a.lock().iter().for_each(|v| { black_box(*v); }));
    case!(component, "for_each_mut", "increment all 256 elements", repeat(BATCH),
        filled => |a, _| a.for_each_mut(|v| *v += 1),
        "std Mutex<Vec>", locked => |a, _| a.lock().unwrap().iter_mut().for_each(|v| *v += 1),
        "parking_lot Mutex<Vec>", parking_locked => |a, _| a.lock().iter_mut().for_each(|v| *v += 1));
    case!(component, "chunk_indices", "split 256 indices into up to 6 chunks", repeat(BATCH),
    filled => |a, _| a.chunk_indices(6),
    "std Mutex<Vec>", locked => |a, _| chunks(a.lock().unwrap().len()),
    "parking_lot Mutex<Vec>", parking_locked => |a, _| chunks(a.lock().len()));
    case!(component, "FromIterator::from_iter", "collect 256 values and drop", repeat(BATCH),
        || () => |_, i| (i..i + SIZE).collect::<AtomicArray<_>>(),
        "Arc<Mutex<Vec>>", || () => |_, i| Arc::new(Mutex::new((i..i + SIZE).collect::<Vec<_>>())),
        "parking_lot Arc<Mutex<Vec>>", || () => |_, i| Arc::new(ParkingMutex::new((i..i + SIZE).collect::<Vec<_>>())));
    case!(component, "FromIterator::from_iter", "collect 256 filtered values with unknown length and drop", repeat(BATCH),
    || () => |_, i| (i..i + 2 * SIZE).filter(|value| value & 1 == 0).collect::<AtomicArray<_>>(),
    "Arc<Mutex<Vec>>", || () => |_, i| Arc::new(Mutex::new(
        (i..i + 2 * SIZE).filter(|value| value & 1 == 0).collect::<Vec<_>>()
    )),
    "parking_lot Arc<Mutex<Vec>>", || () => |_, i| Arc::new(ParkingMutex::new(
        (i..i + 2 * SIZE).filter(|value| value & 1 == 0).collect::<Vec<_>>()
    )));
    case!(component, "FromIterator::from_iter", "collect four 2 KiB values with 32 slots and drop", repeat(BATCH),
    || [0u64; 256] => |value, _| std::iter::repeat_n(black_box(*value), 4).collect::<AtomicArray<_>>(),
    "Arc<Mutex<Vec>>", || [0u64; 256] => |value, _| {
        let mut values = Vec::with_capacity(32);
        values.extend(std::iter::repeat_n(black_box(*value), 4));
        Arc::new(Mutex::new(values))
    },
    "parking_lot Arc<Mutex<Vec>>", || [0u64; 256] => |value, _| {
        let mut values = Vec::with_capacity(32);
        values.extend(std::iter::repeat_n(black_box(*value), 4));
        Arc::new(ParkingMutex::new(values))
    });
    case!(component, "Drop::drop", "last handle with 256 elements", batch(BATCH),
        || Some(filled()) => |a, _| drop(a.take()),
        "Arc<Mutex<Vec>>", || Some(Arc::new(locked())) => |a, _| drop(a.take()),
        "parking_lot Arc<Mutex<Vec>>", || Some(Arc::new(parking_locked())) => |a, _| drop(a.take()));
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
        } => |a, _| drop(a.take()),
        "parking_lot Arc<Mutex<Vec>>", || {
            let mut values = Vec::with_capacity(4_096);
            values.extend((0..8).map(Box::new));
            Some(Arc::new(ParkingMutex::new(values)))
        } => |a, _| drop(a.take()));
}

fn chunks(len: usize) -> Vec<(usize, usize)> {
    let size = len.div_ceil(6);
    (0..len)
        .step_by(size)
        .map(|start| (start, (start + size).min(len)))
        .collect()
}

fn access(component: &mut Component<'_>) {
    macro_rules! access {
        ($name:literal, $workload:literal, $op:expr, |$a:ident, $i:ident| $baseline:expr) => {
            case!(component, $name, $workload, repeat(FAST), filled => $op,
                "std Mutex<Vec>", locked => |array, $i| { #[allow(unused_mut)] let mut $a = array.lock().unwrap(); $baseline },
                "parking_lot Mutex<Vec>", parking_locked => |array, $i| { #[allow(unused_mut)] let mut $a = array.lock(); $baseline });
        };
    }
    access!("len", "256 elements", |a, _| a.len(), |a, _i| a.len());
    access!("capacity", "256 slots", |a, _| a.capacity(), |a, _i| a
        .capacity());
    access!(
        "get",
        "guarded indexed copy",
        |a, i| *a.get(i % SIZE).unwrap(),
        |a, i| *a.get(i % SIZE).unwrap()
    );
    access!(
        "get_mut",
        "guarded indexed write",
        |a, i| *a.get_mut(i % SIZE).unwrap() = i,
        |a, i| *a.get_mut(i % SIZE).unwrap() = i
    );
    access!(
        "get",
        "out-of-bounds index in a populated array",
        |a, i| a.get(SIZE + i).is_none(),
        |a, i| a.get(SIZE + i).is_none()
    );
}
