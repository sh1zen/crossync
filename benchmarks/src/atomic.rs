use crate::{BATCH, Component, FAST, Report, case};
use crossbeam_utils::atomic::AtomicCell as BeamCell;
use crossync::atomic::{Atomic, AtomicCell};
use std::mem;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

pub fn run(report: &mut Report) {
    let mut component = report.component("Atomic");
    word(&mut component);
    boolean_and_nand(&mut component);
    owned_values(&mut component);
    let mut component = report.component("AtomicCell");
    cell(&mut component);
}

fn word(component: &mut Component<'_>) {
    macro_rules! word {
        ($name:literal, $op:expr, $baseline:expr) => {
            case!(component, $name, "usize", repeat(FAST),
                || Atomic::new(1usize) => $op,
                "std AtomicUsize", || AtomicUsize::new(1) => $baseline);
        };
    }
    macro_rules! locked {
        ($name:literal, $op:expr, $baseline:expr) => {
            case!(component, $name, "usize", repeat(FAST),
                || Atomic::new(1usize) => $op,
                "std Mutex", || Mutex::new(1usize) => $baseline);
        };
    }
    case!(component, "with", "sum two words under one read lock", repeat(FAST),
    || Atomic::new([1usize, 2]) => |a, _| a.with(|v| v[0] + v[1]),
    "std Mutex", || Mutex::new([1usize, 2]) => |a, _| {
        let v = a.lock().unwrap();
        v[0] + v[1]
    });
    case!(component, "load_copy", "usize", repeat(FAST),
        || Atomic::new(1usize) => |a, _| a.load_copy(),
        "std Mutex", || Mutex::new(1usize) => |a, _| *a.lock().unwrap(),
        "std AtomicUsize", || AtomicUsize::new(1) => |a, _| a.load(SeqCst));
    locked!("with_mut", |a, i| a.with_mut(|v| *v = i), |a, i| *a
        .lock()
        .unwrap() =
        i);
    locked!("replace_with", |a, _| a.replace_with(|v| v + 1), |a, _| {
        let mut v = a.lock().unwrap();
        let new = *v + 1;
        mem::replace(&mut *v, new)
    });
    word!("load", |a, _| a.load(), |a, _| a.load(SeqCst));
    word!("store", |a, i| a.store(i), |a, i| a.store(i, SeqCst));
    word!("swap_copy", |a, i| a.swap_copy(i), |a, i| a.swap(i, SeqCst));
    case!(component, "compare_exchange", "usize, replace the expected value", repeat(FAST),
        || Atomic::new(0usize) => |a, i| a.compare_exchange(i, i + 1).unwrap(),
        "std AtomicUsize", || AtomicUsize::new(0) =>
            |a, i| a.compare_exchange(i, i + 1, SeqCst, SeqCst).unwrap());
    case!(component, "compare_exchange", "usize, mismatch", repeat(FAST),
        || Atomic::new(1usize) => |a, _| a.compare_exchange(0, 2),
        "std AtomicUsize", || AtomicUsize::new(1) =>
            |a, _| a.compare_exchange(0, 2, SeqCst, SeqCst));
    word!(
        "fetch_update",
        |a, _| a.fetch_update(|v| Some(v + 1)),
        |a, _| { a.try_update(SeqCst, SeqCst, |v| Some(v + 1)) }
    );
    word!("fetch_add", |a, _| a.fetch_add(1), |a, _| a
        .fetch_add(1, SeqCst));
    case!(component, "fetch_sub", "usize, decrement from 100,000", repeat(FAST),
        || Atomic::new(FAST) => |a, _| a.fetch_sub(1),
        "std AtomicUsize", || AtomicUsize::new(FAST) => |a, _| a.fetch_sub(1, SeqCst));
    word!("fetch_and_bits", |a, i| a.fetch_and_bits(i), |a, i| a
        .fetch_and(i, SeqCst));
    word!("fetch_or_bits", |a, i| a.fetch_or_bits(i), |a, i| a
        .fetch_or(i, SeqCst));
    word!("fetch_xor_bits", |a, i| a.fetch_xor_bits(i), |a, i| a
        .fetch_xor(i, SeqCst));
    word!("fetch_max", |a, i| a.fetch_max(i), |a, i| a
        .fetch_max(i, SeqCst));
    case!(component, "fetch_min", "usize, decreasing operands", repeat(FAST),
        || Atomic::new(FAST) => |a, i| a.fetch_min(FAST - i),
        "std AtomicUsize", || AtomicUsize::new(FAST) => |a, i| a.fetch_min(FAST - i, SeqCst));
}

fn boolean_and_nand(component: &mut Component<'_>) {
    macro_rules! boolean {
        ($method:ident) => {
            case!(component, stringify!($method), "bool", repeat(FAST),
                || Atomic::new(true) => |a, i| a.$method(i % 2 == 0),
                "std AtomicBool", || AtomicBool::new(true) => |a, i| a.$method(i % 2 == 0, SeqCst));
        };
    }
    boolean!(fetch_and);
    boolean!(fetch_or);
    boolean!(fetch_xor);
    boolean!(fetch_nand);

    macro_rules! nand {
        ($ty:ty, $atomic:ident) => {
            case!(component, "fetch_nand", stringify!($ty), repeat(FAST),
                || Atomic::new(1 as $ty) => |a, i| a.fetch_nand(i as $ty),
                concat!("std ", stringify!($atomic)),
                || $atomic::new(1) => |a, i| a.fetch_nand(i as $ty, SeqCst));
        };
    }
    nand!(i32, AtomicI32);
    nand!(usize, AtomicUsize);
    case!(component, "fetch_nand", "u128", repeat(FAST),
    || Atomic::new(1u128) => |a, i| a.fetch_nand(i as u128),
    "std Mutex", || Mutex::new(1u128) => |a, i| {
        let mut guard = a.lock().unwrap();
        let old = *guard;
        *guard = !(old & i as u128);
        old
    });
}

fn owned_values(component: &mut Component<'_>) {
    case!(component, "push_str", "String, initially 16 bytes", repeat(2_000),
        || Atomic::new("crossync example".to_owned()) => |a, _| a.push_str("abc"),
        "std Mutex", || Mutex::new("crossync example".to_owned()) =>
            |a, _| a.lock().unwrap().push_str("abc"));

    macro_rules! vec {
        ($method:ident($($arg:expr),*), $mode:ident($count:expr)) => {
            case!(component, stringify!($method), "Vec<usize>, initially 8 elements", $mode($count),
                || Atomic::new((0usize..8).collect::<Vec<_>>()) => |a, _| a.$method($($arg),*),
                "std Mutex", || Mutex::new((0usize..8).collect::<Vec<_>>()) =>
                    |a, _| a.lock().unwrap().$method($($arg),*));
        };
    }
    vec![push(1), repeat(2_000)];
    vec![pop(), batch(BATCH)];
    vec![clear(), batch(BATCH)];
    vec![extend(0..8), repeat(2_000)];
    vec![len(), repeat(FAST)];

    macro_rules! option {
        ($method:ident($($arg:expr),*), $mode:ident($count:expr)) => {
            case!(component, stringify!($method), "Option<usize>, initially Some(1)", $mode($count),
                || Atomic::new(Some(1usize)) => |a, _| a.$method($($arg),*),
                "std Mutex", || Mutex::new(Some(1usize)) => |a, _| a.lock().unwrap().$method($($arg),*));
        };
    }
    option!(take(), batch(BATCH));
    option!(replace(2), repeat(FAST));
}

fn cell(component: &mut Component<'_>) {
    case!(component, "new", "usize, construct and drop a cloneable handle", repeat(FAST),
        || () => |_, i| AtomicCell::new(i),
        "Arc<Crossbeam AtomicCell>", || () => |_, i| Arc::new(BeamCell::new(i)),
        "Arc<Mutex>", || () => |_, i| Arc::new(Mutex::new(i)));
    macro_rules! access {
        ($method:literal, $op:expr, $baseline:expr) => {
            case!(component, $method, "usize", repeat(FAST),
                || AtomicCell::new(1usize) => $op,
                "std Mutex", || Mutex::new(1usize) => $baseline);
        };
    }
    access!("get", |a, _| *a.get(), |a, _| *a.lock().unwrap());
    access!("get_mut", |a, i| *a.get_mut() = i, |a, i| *a
        .lock()
        .unwrap() = i);
    case!(component, "into_inner", "usize, sole owner", batch(BATCH),
        || Some(AtomicCell::new(1usize)) => |a, _| a.take().unwrap().into_inner(),
        "Arc<Crossbeam AtomicCell>", || Some(Arc::new(BeamCell::new(1usize))) =>
            |a, _| Arc::try_unwrap(a.take().unwrap()).unwrap().into_inner(),
        "Arc<Mutex>", || Some(Arc::new(Mutex::new(1usize))) =>
            |a, _| Arc::try_unwrap(a.take().unwrap()).unwrap().into_inner().unwrap());
    macro_rules! copy {
        ($method:literal, $op:expr, $baseline:expr) => {
            case!(component, $method, "usize", repeat(FAST),
                || AtomicCell::new(1usize) => $op,
                "Crossbeam AtomicCell", || BeamCell::new(1usize) => $baseline);
        };
    }
    copy!("swap", |a, i| a.swap(i), |a, i| a.swap(i));
    copy!("store", |a, i| a.store(i), |a, i| a.store(i));
    copy!(
        "compare_exchange",
        |a, i| a.compare_exchange(i + 1, i + 2).unwrap(),
        |a, i| a.compare_exchange(i + 1, i + 2).unwrap()
    );
    case!(component, "compare_exchange", "usize, mismatch and drop returned guard", repeat(FAST),
    || AtomicCell::new(1usize) => |a, _| *a.compare_exchange(0, 2).unwrap_err(),
    "std Mutex", || Mutex::new(1usize) => |a, _| {
        let mut guard = a.lock().unwrap();
        let result = if *guard == 0 {
            Ok(mem::replace(&mut *guard, 2))
        } else {
            Err(guard)
        };
        *result.unwrap_err()
    });
    case!(component, "Clone::clone", "clone and drop nonfinal handle", repeat(FAST),
        || AtomicCell::new(1usize) => |a, _| a.clone(),
        "Arc<Mutex>", || Arc::new(Mutex::new(1usize)) => |a, _| Arc::clone(a));
    case!(component, "Drop::drop", "last handle, usize", batch(BATCH),
        || Some(AtomicCell::new(1usize)) => |a, _| drop(a.take()),
        "Arc<Mutex>", || Some(Arc::new(Mutex::new(1usize))) => |a, _| drop(a.take()));
}
